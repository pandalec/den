use super::*;
use std::os::unix::fs::MetadataExt;

const MAX_REQUEST_LINE: usize = 24 << 20;

pub(super) const MAX_CONNECTIONS: usize = 128;

const MAX_ACCEPT_FAILURES: u32 = 20;

fn backoff(failures: u32) -> Duration {
    Duration::from_millis(50 << failures.min(6))
}

/// Reads one request line, refusing to buffer more than [`MAX_REQUEST_LINE`]:
/// a peer that never sends a newline gets its connection closed, not our memory.
pub(super) async fn next_line<R: tokio::io::AsyncBufRead + Unpin>(lines: &mut R) -> Option<String> {
    next_line_upto(lines, MAX_REQUEST_LINE).await
}

async fn next_line_upto<R: tokio::io::AsyncBufRead + Unpin>(
    lines: &mut R,
    cap: usize,
) -> Option<String> {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let available = match lines.fill_buf().await {
            Ok(available) => available,
            Err(e) => {
                tracing::debug!("request read failed: {e}");
                return None;
            }
        };
        if available.is_empty() {
            return String::from_utf8(buf).ok().filter(|line| !line.is_empty());
        }
        let (chunk, complete) = match available.iter().position(|b| *b == b'\n') {
            Some(end) => (&available[..=end], true),
            None => (available, false),
        };
        if buf.len() + chunk.len() > cap {
            tracing::warn!("refused a request line over {cap} bytes");
            return None;
        }
        buf.extend_from_slice(chunk);
        let used = chunk.len();
        lines.consume(used);
        if complete {
            break;
        }
    }
    let mut line = String::from_utf8(buf).ok()?;
    while line.ends_with(['\n', '\r']) {
        line.pop();
    }
    Some(line)
}

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("socket {} answers - another dend is running; refusing to claim it", .0.display())]
    AlreadyServing(PathBuf),
    #[error("{what}: {source}")]
    Io {
        what: &'static str,
        source: std::io::Error,
    },
}

impl ServeError {
    fn io(what: &'static str, source: std::io::Error) -> Self {
        Self::Io { what, source }
    }
}

pub async fn serve<S: Sessions + 'static>(
    socket_path: PathBuf,
    daemon: Arc<Daemon<S>>,
) -> Result<(), ServeError> {
    let socket_path = &socket_path;
    if socket_path.exists() {
        let probed = std::fs::symlink_metadata(socket_path)
            .ok()
            .map(|meta| meta.ino());
        match UnixStream::connect(socket_path).await {
            Ok(_) => {
                return Err(ServeError::AlreadyServing(socket_path.to_path_buf()));
            }
            Err(_) => {
                // Another dend may have replaced the socket while this one was
                // probing: only unlink the very file that refused the connect.
                let now = std::fs::symlink_metadata(socket_path)
                    .ok()
                    .map(|meta| meta.ino());
                if probed.is_some() && probed == now {
                    let _ = std::fs::remove_file(socket_path);
                }
            }
        }
    }
    let listener = UnixListener::bind(socket_path).map_err(|e| ServeError::io("bind", e))?;
    let perms = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(socket_path, perms).map_err(|e| ServeError::io("permissions", e))?;
    let uid = den_socket::current_uid().map_err(|e| ServeError::io("uid", e))?;
    daemon.bus.publish(|seq| Event::DaemonStarted { seq });
    if let Some(dir) = socket_path.parent() {
        let _ = daemon.client_sockets.set_dir(dir.to_path_buf());
    }
    daemon.start_background();
    daemon.bind_client_sockets().await;
    daemon.recover_viewers().await;
    daemon.recover_routes().await;
    spawn_screen_open_restore(daemon.clone());
    Daemon::spawn_status_relay(daemon.clone());
    Daemon::spawn_clipboard(daemon.clone());
    let serving = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
    let mut failures = 0u32;
    let mut stopping = daemon.shutdown.stopping();
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            _ = stopping.wait() => break,
        };
        let stream = match accepted {
            Ok((stream, _)) => {
                failures = 0;
                stream
            }
            // Transient (EMFILE, ECONNABORTED, ...): one failed accept must not take the
            // daemon down, but a permanent one must not be retried at a fixed rate forever.
            Err(e) => {
                failures += 1;
                if failures > MAX_ACCEPT_FAILURES {
                    tracing::error!("accept failed {failures} times in a row: {e}; stopping");
                    return Ok(());
                }
                let wait = backoff(failures);
                tracing::warn!("accept failed: {e}; retrying in {wait:?}");
                tokio::time::sleep(wait).await;
                continue;
            }
        };
        let Ok(permit) = Arc::clone(&serving).try_acquire_owned() else {
            tracing::warn!("refused a connection: {MAX_CONNECTIONS} are being served");
            continue;
        };
        // Requests can open screens and run commands: only this user may
        // talk to the daemon, whatever the socket's file mode says.
        let peer_pid: Option<u32> = match stream.peer_cred() {
            Ok(cred) if cred.uid() == uid => cred.pid().and_then(|p| u32::try_from(p).ok()),
            Ok(cred) => {
                tracing::warn!("refused a connection from uid {}", cred.uid());
                continue;
            }
            Err(e) => {
                tracing::warn!("refused a connection without peer credentials: {e}");
                continue;
            }
        };
        let daemon = daemon.clone();
        tokio::spawn(async move {
            let _serving = permit;
            let (rd, mut wr) = stream.into_split();
            let mut lines = BufReader::new(rd);
            while let Some(line) = next_line(&mut lines).await {
                let reply = match serde_json::from_str::<Request>(&line) {
                    Ok(Request::Events { since }) => {
                        stream_events(daemon.bus.clone(), since, wr).await;
                        return;
                    }
                    Ok(Request::AttachSession {
                        session,
                        route,
                        client,
                    }) => {
                        let bound = route.clone();
                        match daemon
                            .attach_session(&session, route, client, peer_pid)
                            .await
                        {
                            Ok(reply) => {
                                if let Some(route) = bound {
                                    Daemon::spawn_status_snapshot(daemon.clone(), route, session);
                                }
                                reply
                            }
                            Err(error) => Reply::Err(error),
                        }
                    }
                    Ok(Request::AttachExisting {
                        session,
                        created,
                        pid,
                        route,
                        client,
                    }) => {
                        let bound = route.clone();
                        match daemon
                            .attach_existing_session(
                                &session, created, pid, route, client, peer_pid,
                            )
                            .await
                        {
                            Ok(reply) => {
                                if let Some(route) = bound {
                                    Daemon::spawn_status_snapshot(daemon.clone(), route, session);
                                }
                                reply
                            }
                            Err(error) => Reply::Err(error),
                        }
                    }
                    Ok(request) => daemon.handle(request).await,
                    Err(e) => Reply::Err(ApiError::new(
                        ErrorCode::Io,
                        format!("malformed request: {e}"),
                    )),
                };
                let mut out = serde_json::to_string(&reply).expect("reply serializes");
                out.push('\n');
                if wr.write_all(out.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
    }
    tracing::info!("stopping: the accept loop has ended");
    daemon.flush_state().await;
    for path in daemon.session_routes.bound_client_sockets() {
        let _ = std::fs::remove_file(path);
    }
    let _ = std::fs::remove_file(socket_path);
    Ok(())
}

/// A lagging subscription only skips events; it must never end the task,
/// or auto-restore would stop silently for the rest of the daemon's life.
pub(super) fn spawn_screen_open_restore<S: Sessions + 'static>(
    daemon: Arc<Daemon<S>>,
) -> tokio::task::JoinHandle<()> {
    let mut live = daemon.bus.live();
    let mut stopping = daemon.shutdown.stopping();
    tokio::spawn(async move {
        loop {
            let event = tokio::select! {
                event = live.recv() => event,
                _ = stopping.wait() => return,
            };
            let event = match event {
                Ok(event) => event,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                    tracing::warn!("auto-restore lagged, {missed} events skipped");
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            };
            let Event::ScreenOpened { session, .. } = event else {
                continue;
            };
            if session.contains('/') || session.contains(':') {
                continue;
            }
            if daemon.is_recent_spawn(&session).await {
                continue;
            }
            daemon.queue_restore(Target::local(session));
        }
    })
}

pub(super) async fn write_event(wr: &mut tokio::net::unix::OwnedWriteHalf, event: &Event) -> bool {
    let mut out = serde_json::to_string(event).expect("event serializes");
    out.push('\n');
    wr.write_all(out.as_bytes()).await.is_ok()
}

pub(super) async fn stream_events(
    bus: EventBus,
    since: Option<u64>,
    mut wr: tokio::net::unix::OwnedWriteHalf,
) {
    let mut sub = bus.subscribe(since);
    let mut position = match sub.gap.as_ref() {
        Some(Event::Gap {
            last_contiguous, ..
        }) => *last_contiguous,
        _ => since.unwrap_or(0),
    };
    if let Some(gap) = sub.gap
        && !write_event(&mut wr, &gap).await
    {
        return;
    }
    for event in sub.replay.iter() {
        if !write_event(&mut wr, event).await {
            return;
        }
        position = event.seq();
    }
    loop {
        match sub.live.recv().await {
            Ok(event) => {
                if !write_event(&mut wr, &event).await {
                    return;
                }
                position = event.seq();
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                sub = bus.subscribe(Some(position));
                if let Some(gap) = sub.gap {
                    if !write_event(&mut wr, &gap).await {
                        return;
                    }
                    if let Event::Gap {
                        last_contiguous, ..
                    } = gap
                    {
                        position = last_contiguous;
                    }
                }
                for event in sub.replay.iter() {
                    if !write_event(&mut wr, event).await {
                        return;
                    }
                    position = event.seq();
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        }
    }
}

pub(super) struct ClientSockets {
    dir: std::sync::OnceLock<PathBuf>,
    tx: tokio::sync::mpsc::UnboundedSender<(String, UnixListener)>,
    rx: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<(String, UnixListener)>>>,
}

impl ClientSockets {
    pub(super) fn new() -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            dir: std::sync::OnceLock::new(),
            tx,
            rx: std::sync::Mutex::new(Some(rx)),
        }
    }

    pub(super) fn dir(&self) -> Option<&std::path::Path> {
        self.dir.get().map(PathBuf::as_path)
    }

    pub(super) fn set_dir(&self, dir: PathBuf) -> Result<(), PathBuf> {
        self.dir.set(dir)
    }

    pub(super) fn send(
        &self,
        host: String,
        listener: UnixListener,
    ) -> Result<(), tokio::sync::mpsc::error::SendError<(String, UnixListener)>> {
        self.tx.send((host, listener))
    }

    pub(super) fn take_rx(
        &self,
    ) -> Option<tokio::sync::mpsc::UnboundedReceiver<(String, UnixListener)>> {
        self.rx.lock_or_recover().take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn read_all(bytes: &[u8], cap: usize) -> Option<String> {
        let mut lines = BufReader::new(std::io::Cursor::new(bytes.to_vec()));
        next_line_upto(&mut lines, cap).await
    }

    #[test]
    fn the_accept_backoff_doubles_and_caps() {
        assert_eq!(backoff(0), Duration::from_millis(50));
        assert_eq!(backoff(1), Duration::from_millis(100));
        assert_eq!(backoff(3), Duration::from_millis(400));
        assert_eq!(backoff(MAX_ACCEPT_FAILURES), Duration::from_millis(3200));
    }

    #[tokio::test]
    async fn a_request_line_is_read_without_its_newline() {
        assert_eq!(
            read_all(b"{\"op\":\"ping\"}\n", 1024).await.as_deref(),
            Some("{\"op\":\"ping\"}")
        );
    }

    #[tokio::test]
    async fn a_line_over_the_cap_is_refused_not_buffered() {
        let too_long = vec![b'x'; 65];
        assert_eq!(read_all(&too_long, 64).await, None);
        let mut fits = vec![b'x'; 63];
        fits.push(b'\n');
        assert_eq!(read_all(&fits, 64).await.map(|l| l.len()), Some(63));
    }
}
