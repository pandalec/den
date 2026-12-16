//! The unix-socket front end: accepting clients, replies, event streams.

use super::*;

pub async fn serve<S: Sessions + 'static>(
    socket_path: PathBuf,
    daemon: Arc<Daemon<S>>,
) -> Result<(), String> {
    let socket_path = &socket_path;
    if socket_path.exists() {
        match UnixStream::connect(socket_path).await {
            Ok(_) => {
                return Err(format!(
                    "socket {} answers - another dend is running; refusing takeover",
                    socket_path.display()
                ));
            }
            Err(_) => {
                let _ = std::fs::remove_file(socket_path);
            }
        }
    }
    let listener = UnixListener::bind(socket_path).map_err(|e| e.to_string())?;
    let perms = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(socket_path, perms).map_err(|e| e.to_string())?;
    let uid = den_protocol::socket::current_uid().map_err(|e| e.to_string())?;
    daemon.bus.publish(|seq| Event::DaemonStarted { seq });
    if let Some(dir) = socket_path.parent() {
        let _ = daemon.socket_dir.set(dir.to_path_buf());
    }
    daemon.start_background();
    // Before the first request: a tab left open across this restart has a
    // route that dials these sockets.
    daemon.bind_client_sockets().await;
    // Listings and routes: which client screens draw this host's sessions.
    daemon.recover_viewers().await;
    daemon.recover_routes().await;
    spawn_window_open_restore(daemon.clone());
    Daemon::spawn_status_relay(daemon.clone());
    Daemon::spawn_clipboard(daemon.clone());
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            // Transient (EMFILE, ECONNABORTED, ...): one failed accept must
            // not take the daemon down.
            Err(e) => {
                tracing::warn!("accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        // Requests can open windows and run commands: only this user may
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
            let (rd, mut wr) = stream.into_split();
            let mut lines = BufReader::new(rd).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let reply = match serde_json::from_str::<Request>(&line) {
                    Ok(Request::Events { since }) => {
                        stream_events(daemon.bus.clone(), since, wr).await;
                        return;
                    }
                    // The connection is the `den attach-session` that becomes
                    // the `zmx attach`: its pid is how the host can end it.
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
}

/// Restores a project's detached tool tabs whenever its window opens. A
/// lagging subscription only skips events; it must never end the task,
/// or auto-restore would stop silently for the rest of the daemon's life.
pub(super) fn spawn_window_open_restore<S: Sessions + 'static>(
    daemon: Arc<Daemon<S>>,
) -> tokio::task::JoinHandle<()> {
    let mut live = daemon.bus.live();
    tokio::spawn(async move {
        loop {
            let event = match live.recv().await {
                Ok(event) => event,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                    tracing::warn!("auto-restore lagged, {missed} events skipped");
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            };
            let Event::WindowOpened { session, .. } = event else {
                continue;
            };
            if session.contains('/') || session.contains(':') {
                continue;
            }
            if daemon.recently_spawned(&session).await {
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
