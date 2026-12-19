use super::*;
use den_protocol::ClientRequest;
use std::os::unix::fs::FileTypeExt;

pub(super) const CLIENT_BUDGET: usize = 60;
pub(super) const CLIENT_OP_BUDGET: usize = 600;
const CLIENT_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SocketState {
    Live,
    Free,
    /// The probe did not finish. Treated as live: never take a socket from a
    /// daemon that may be serving it.
    Unknown,
}

impl SocketState {
    pub(super) fn is_free(self) -> bool {
        self == SocketState::Free
    }
}

/// Probes `path` without blocking the daemon: a connect to a socket whose
/// backlog is full waits forever, and an upgrade must not look like a hang.
pub(super) async fn socket_state(path: &Path) -> SocketState {
    let path = path.to_path_buf();
    let probe = tokio::task::spawn_blocking(move || match std::os::unix::net::UnixStream::connect(
        &path,
    ) {
        Ok(_) => SocketState::Live,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => SocketState::Free,
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            // A regular file refuses connects too; only a stale socket may be
            // taken over, anything else stays unknown and is never unlinked.
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.file_type().is_socket() => SocketState::Free,
                _ => SocketState::Unknown,
            }
        }
        Err(_) => SocketState::Unknown,
    });
    match tokio::time::timeout(Duration::from_millis(500), probe).await {
        Ok(Ok(state)) => state,
        _ => SocketState::Unknown,
    }
}

/// The file in the way is probed right before it is replaced: a socket another
/// daemon serves is an error, since taking it would send routes to the wrong dend.
async fn bind_private_socket(path: &Path) -> std::io::Result<UnixListener> {
    match bind_one_private_socket(path) {
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {}
        other => return other,
    }
    if !socket_state(path).await.is_free() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AddrInUse,
            "another daemon serves this socket",
        ));
    }
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    bind_one_private_socket(path)
}

fn bind_one_private_socket(path: &Path) -> std::io::Result<UnixListener> {
    let listener = UnixListener::bind(path)?;
    if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
        let _ = std::fs::remove_file(path);
        return Err(e);
    }
    Ok(listener)
}

async fn sweep_stale_client_sockets(dir: &Path, keep: &[PathBuf]) -> Vec<PathBuf> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let Ok(uid) = den_protocol::socket::current_uid() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let for_a_tab = name.starts_with("client-")
            || name.starts_with("den-client-")
            || name.starts_with("clip-");
        if !for_a_tab || !name.ends_with(".sock") {
            continue;
        }
        if keep.contains(&path) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.file_type().is_socket() || meta.uid() != uid {
            continue;
        }
        if socket_state(&path).await.is_free() && std::fs::remove_file(&path).is_ok() {
            removed.push(path);
        }
    }
    removed
}

impl<S: Sessions + 'static> Daemon<S> {
    /// One socket per host: which host a request comes from is which socket it
    /// came in on, never what the request says.
    pub(super) async fn client_socket(&self, host: &str) -> Option<PathBuf> {
        if let Some(path) = self.session_routes.client_socket(host) {
            return Some(path);
        }
        let _one_at_a_time = self.session_routes.binding().await;
        let path = self.client_socket_path(host)?;
        if let Some(path) = self.session_routes.client_socket(host) {
            return Some(path);
        }
        let listener = match bind_private_socket(&path).await {
            Ok(listener) => listener,
            Err(e) => {
                tracing::warn!("client socket {}: {e}", path.display());
                return self.session_routes.client_socket(host);
            }
        };
        self.client_sockets.send(host.to_string(), listener).ok()?;
        self.session_routes
            .remember_client_socket(host, path.clone());
        Some(path)
    }

    fn client_socket_path(&self, host: &str) -> Option<PathBuf> {
        let dir = self.client_sockets.dir()?;
        let key = naming::argv_hash(&[host.to_string()]);
        Some(dir.join(format!("client-{key}.sock")))
    }

    pub(super) async fn bind_client_sockets(&self) {
        let hosts = self.host_state.hosts.read().await.hosts.clone();
        for host in &hosts {
            self.client_socket(host).await;
        }
        self.drop_stale_client_sockets().await;
    }

    pub(super) async fn rebind_client_socket(&self, host: &str) -> bool {
        self.session_routes.forget_client_socket(host);
        self.client_socket(host).await.is_some()
    }

    pub(super) async fn unbind_client_socket(&self, host: &str) {
        let path = self
            .session_routes
            .client_socket(host)
            .or_else(|| self.client_socket_path(host));
        self.session_routes.forget_client_socket(host);
        if let Some(path) = path {
            let _ = std::fs::remove_file(path);
        }
    }

    pub(super) async fn client_socket_state(&self, host: &str) -> (Option<PathBuf>, bool) {
        let path = match self.client_socket_path(host) {
            Some(path) => path,
            None => return (None, false),
        };
        let listening = self.session_routes.has_client_socket(host)
            && socket_state(&path).await == SocketState::Live;
        (Some(path), listening)
    }

    async fn drop_stale_client_sockets(&self) {
        let Some(dir) = self.client_sockets.dir().map(PathBuf::from) else {
            return;
        };
        let bound: Vec<PathBuf> = self.session_routes.bound_client_sockets();
        for path in sweep_stale_client_sockets(&dir, &bound).await {
            tracing::info!("removed stale client socket {}", path.display());
        }
    }
}

pub(super) async fn serve_client_socket<S: Sessions + 'static>(
    daemon: Arc<Daemon<S>>,
    host: String,
    listener: UnixListener,
) {
    let Ok(uid) = den_protocol::socket::current_uid() else {
        return;
    };
    let serving = Arc::new(tokio::sync::Semaphore::new(socket::MAX_CONNECTIONS));
    let mut stopping = daemon.shutdown.stopping();
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            _ = stopping.wait() => return,
        };
        let stream = match accepted {
            Ok((stream, _)) => stream,
            Err(e) => {
                tracing::warn!("client accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        if !matches!(stream.peer_cred(), Ok(cred) if cred.uid() == uid) {
            continue;
        }
        let Ok(permit) = Arc::clone(&serving).try_acquire_owned() else {
            tracing::warn!(
                "refused a connection on {host}: {} are being served",
                socket::MAX_CONNECTIONS
            );
            continue;
        };
        let (daemon, host) = (daemon.clone(), host.clone());
        tokio::spawn(async move {
            let _serving = permit;
            let (rd, mut wr) = stream.into_split();
            let mut lines = BufReader::new(rd);
            loop {
                let line =
                    tokio::time::timeout(CLIENT_IDLE_TIMEOUT, socket::next_line(&mut lines)).await;
                let Ok(Some(line)) = line else {
                    break;
                };
                let reply = match serde_json::from_str::<ClientRequest>(&line) {
                    Ok(request) => match daemon.handle_client(&host, request).await {
                        Ok(reply) => reply,
                        Err(error) => Reply::Err(error),
                    },
                    Err(e) => Reply::Err(ApiError::new(
                        ErrorCode::InvalidArgument,
                        format!("not a client request: {e}"),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn socket_in_dir(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = crate::testutil::unique_dir(name);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("client-1234.sock");
        (dir, path)
    }

    #[tokio::test]
    async fn a_client_socket_is_bound_private() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, path) = socket_in_dir("bind-private");
        let listener = bind_private_socket(&path).await.expect("bound");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "not private");
        assert_eq!(socket_state(&path).await, SocketState::Live);
        drop(listener);
    }

    #[tokio::test]
    async fn a_socket_another_daemon_serves_is_left_alone() {
        let (_dir, path) = socket_in_dir("bind-live");
        let _live = bind_private_socket(&path).await.expect("bound");
        assert_eq!(socket_state(&path).await, SocketState::Live);
        let err = bind_private_socket(&path)
            .await
            .expect_err("took a live socket");
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
        assert_eq!(socket_state(&path).await, SocketState::Live, "removed it");
    }

    #[tokio::test]
    async fn a_socket_that_appeared_while_deciding_is_not_unlinked() {
        let (_dir, path) = socket_in_dir("bind-race");
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        assert_eq!(socket_state(&path).await, SocketState::Free);
        let served = bind_private_socket(&path).await.expect("bound");
        let err = bind_private_socket(&path)
            .await
            .expect_err("unlinked a socket another dend bound");
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
        assert_eq!(
            socket_state(&path).await,
            SocketState::Live,
            "the socket of the other dend is gone"
        );
        drop(served);
    }

    #[tokio::test]
    async fn a_stale_socket_file_is_replaced() {
        let (_dir, path) = socket_in_dir("bind-stale");
        let listener = bind_private_socket(&path).await.expect("bound");
        drop(listener);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while socket_state(&path).await != SocketState::Free {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the stale socket never stopped looking live"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _fresh = bind_private_socket(&path).await.expect("rebound");
        assert_eq!(socket_state(&path).await, SocketState::Live);
    }

    #[tokio::test]
    async fn sweeping_keeps_bound_live_and_foreign_entries() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, bound) = socket_in_dir("sweep");
        let stale = dir.join("client-stale.sock");
        let other = dir.join("den.sock");
        let plain = dir.join("client-plain.sock");
        let _bound = bind_private_socket(&bound).await.expect("bound");
        let gone = bind_private_socket(&stale).await.expect("bound");
        drop(gone);
        std::os::unix::net::UnixListener::bind(&other).unwrap();
        std::fs::write(&plain, "not a socket").unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o600)).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let removed = loop {
            let removed = sweep_stale_client_sockets(&dir, std::slice::from_ref(&bound)).await;
            if !removed.is_empty() || tokio::time::Instant::now() >= deadline {
                break removed;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(removed, vec![stale.clone()], "removed the wrong files");
        assert!(
            bound.exists() && other.exists() && plain.exists(),
            "removed something that is not a stale socket"
        );
        assert!(!stale.exists());
    }

    #[tokio::test]
    async fn sweeping_takes_the_sockets_a_tabs_ssh_left_behind() {
        let (dir, bound) = socket_in_dir("sweep-tabs");
        let host_side = dir.join("den-client-0123abcd.sock");
        let client_side = dir.join("clip-0123abcd-00000000000000ff.sock");
        let live = dir.join("clip-0123abcd-00000000000000aa.sock");
        for path in [&host_side, &client_side] {
            drop(bind_private_socket(path).await.expect("bound"));
        }
        let _kept = bind_private_socket(&live).await.expect("bound");
        let removed = sweep_stale_client_sockets(&dir, std::slice::from_ref(&bound)).await;
        assert_eq!(removed.len(), 2, "{removed:?}");
        assert!(live.exists(), "removed the socket of a live tab");
    }

    #[tokio::test]
    async fn a_regular_file_at_a_socket_path_is_never_free() {
        let dir = crate::testutil::unique_dir("socket-state-file");
        let path = dir.join("route.sock");
        std::fs::write(&path, b"not a socket").unwrap();
        assert_eq!(socket_state(&path).await, SocketState::Unknown);
        assert!(path.exists(), "the probe must not remove a regular file");
        let missing = dir.join("missing.sock");
        assert_eq!(socket_state(&missing).await, SocketState::Free);
    }
}
