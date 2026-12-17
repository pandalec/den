//! Bridging this machine's clipboard with the machines its tabs connect to.
//!
//! Both sides of a remote tab read and write their own clipboard: the tool
//! asks the host's clipboard, the screen's terminal has the client's. den
//! carries an image across when one appears, in both directions, so a
//! screenshot copied on either side can be pasted on the other.
//!
//! - This machine views a session on a host: the image goes over the tab's
//!   own forward (`-L` to the host's socket) as a `clipboard` request.
//! - A client screen views one of this machine's sessions: the image goes
//!   over that session's route as a `clipboard` client request.

use super::*;
use crate::clipboard::{Image, decode_base64, encode_base64, is_image_type};

pub struct ClipboardBridge {
    local: Arc<dyn crate::clipboard::Clipboard>,
    /// The last image put on a clipboard, with when: reading it back right
    /// away must not start a loop, a later copy of it is a new copy.
    sent: std::sync::Mutex<Option<([u8; 32], std::time::Instant)>>,
    forwards: std::sync::Mutex<Vec<String>>,
}

impl ClipboardBridge {
    pub fn new(local: Arc<dyn crate::clipboard::Clipboard>) -> Self {
        Self {
            local,
            sent: std::sync::Mutex::new(None),
            forwards: std::sync::Mutex::new(Vec::new()),
        }
    }

    pub fn local(&self) -> &Arc<dyn crate::clipboard::Clipboard> {
        &self.local
    }

    pub fn claim(&self, fingerprint: [u8; 32]) -> bool {
        let mut sent = self.sent.lock_or_recover();
        if is_echo(&sent, fingerprint) {
            return false;
        }
        *sent = Some((fingerprint, std::time::Instant::now()));
        true
    }

    pub fn forget(&self) {
        *self.sent.lock_or_recover() = None;
    }

    #[cfg(test)]
    pub fn claim_at(&self, fingerprint: [u8; 32], at: std::time::Instant) {
        *self.sent.lock_or_recover() = Some((fingerprint, at));
    }

    pub fn add_forward(&self, socket: String) {
        self.forwards.lock_or_recover().push(socket);
    }

    pub fn forwards(&self, recovered: Option<&Path>) -> Vec<String> {
        let mut socks = self.forwards.lock_or_recover().clone();
        socks.retain(|sock| std::path::Path::new(sock).exists());
        // A restarted dend (an upgrade restarts it) forgot the tabs that are
        // still attached, and their forwards are the sockets ssh keeps in
        // this directory: take them back, or nothing copied here is carried.
        if let Some(dir) = recovered
            && let Ok(entries) = std::fs::read_dir(dir)
        {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.starts_with("clip-") || !name.ends_with(".sock") {
                    continue;
                }
                let sock = entry.path().display().to_string();
                if !socks.contains(&sock) {
                    socks.push(sock);
                }
            }
        }
        let mut live = self.forwards.lock_or_recover();
        live.retain(|sock| std::path::Path::new(sock).exists());
        for sock in &socks {
            if !live.contains(sock) {
                live.push(sock.clone());
            }
        }
        drop(live);
        socks.sort();
        socks.dedup();
        socks
    }
}

/// How long the other side may take to put an image on its clipboard: a
/// `wl-copy` spawn and an answer, not a keystroke's worth of patience.
const CLIPBOARD_REPLY_WITHIN: Duration = Duration::from_secs(10);

/// How long an image this dend put on a clipboard counts as an echo of its
/// own write: long enough for the local watcher to read it back, short
/// enough that copying the same picture again reaches the other side.
const ECHO_WITHIN: Duration = Duration::from_secs(5);

fn is_echo(sent: &Option<([u8; 32], std::time::Instant)>, fingerprint: [u8; 32]) -> bool {
    sent.is_some_and(|(seen, at)| seen == fingerprint && at.elapsed() < ECHO_WITHIN)
}

impl<S: Sessions + 'static> Daemon<S> {
    /// Starts the bridge on this machine, once. It ends only when the
    /// daemon does: a machine with no clipboard to watch logs why and
    /// stops.
    pub(super) fn spawn_clipboard(daemon: Arc<Daemon<S>>) {
        let mut stopping = daemon.shutdown.stopping();
        tokio::spawn(async move {
            let Some(mut changes) = daemon.clipboard.local().watch().await else {
                tracing::info!(
                    "no clipboard to watch here (wl-clipboard missing or no Wayland session): images copied across machines stay where they are"
                );
                return;
            };
            loop {
                let image = tokio::select! {
                    image = changes.recv() => image,
                    _ = stopping.wait() => return,
                };
                let Some(image) = image else {
                    return;
                };
                daemon.push_clipboard(&image).await;
            }
        });
    }

    /// Sends a new image from this machine's clipboard to every screen that
    /// shows one of its sessions and to every host it views a session on.
    pub(super) async fn push_clipboard(&self, image: &Image) {
        if !self.config().remote.clipboard || !Image::is_bridgeable(&image.mime, &image.data) {
            return;
        }
        if !self.clipboard.claim(image.fingerprint()) {
            return;
        }
        tracing::debug!(
            "carrying a {} image ({} bytes) to the other side",
            image.mime,
            image.data.len()
        );
        let encoded = encode_base64(&image.data);
        let to_client = den_protocol::ClientRequest::Clipboard {
            mime: image.mime.clone(),
            data: encoded.clone(),
        };
        for route in self.viewed_routes().await {
            if let Err(fail) = self
                .send_route_raw(&route, &to_client, CLIPBOARD_REPLY_WITHIN)
                .await
            {
                tracing::debug!("clipboard not sent over {route}: {}", fail.reason());
            }
        }
        let to_host = Request::Clipboard {
            mime: image.mime.clone(),
            data: encoded,
        };
        for sock in self.clipboard_forwards() {
            if let Err(why) = ask_socket(&sock, &to_host).await {
                tracing::debug!("clipboard not sent over {sock}: {why}");
            }
        }
    }

    /// Writes an image another machine sent onto this machine's clipboard.
    pub(super) async fn write_clipboard(&self, mime: &str, data: &str) -> Result<usize, ApiError> {
        if !self.config().remote.clipboard {
            return Err(ApiError::new(
                ErrorCode::Unsupported,
                "the clipboard bridge is off here (config: remote.clipboard)",
            ));
        }
        if !is_image_type(mime) {
            return Err(ApiError::new(
                ErrorCode::InvalidArgument,
                format!("not an image type: {mime:?}"),
            ));
        }
        let bytes = decode_base64(data).ok_or_else(|| {
            ApiError::new(
                ErrorCode::InvalidArgument,
                "clipboard data is not base64 of an image den carries",
            )
        })?;
        if !Image::is_bridgeable(mime, &bytes) {
            return Err(ApiError::new(
                ErrorCode::InvalidArgument,
                format!("image of {} bytes is not carried", bytes.len()),
            ));
        }
        let image = Image {
            mime: mime.to_string(),
            data: bytes,
        };
        // Claimed before the write, so this machine's own watch of the result
        // does not send it back; a failed write forgets it again.
        if !self.clipboard.claim(image.fingerprint()) {
            return Ok(image.data.len());
        }
        if let Err(e) = self.clipboard.local().write(&image).await {
            self.clipboard.forget();
            return Err(ApiError::new(ErrorCode::Io, e));
        }
        Ok(image.data.len())
    }

    /// The routes of the sessions client screens view here, once each.
    async fn viewed_routes(&self) -> Vec<String> {
        let mut routes: Vec<String> = self.session_routes.route_paths().await;
        routes.sort();
        routes.dedup();
        routes
    }

    /// The local ends of the tabs' clipboard forwards, once each. ssh
    /// unsockets the one of a tab that ended, which is how a closed tab
    /// leaves the list.
    pub(super) fn clipboard_forwards(&self) -> Vec<String> {
        self.clipboard
            .forwards(self.socket_dir.get().map(PathBuf::as_path))
    }

    /// The forward for one tab of `host`, remembering its local end so a
    /// clipboard change here knows where to go. A fresh name per tab: two
    /// tabs of one host each keep their own forward. `None` when the host's
    /// dend did not say where its socket lives.
    pub(super) async fn clipboard_forward(
        &self,
        host: &str,
    ) -> Option<crate::ssh::ClipboardForward> {
        if !self.config().remote.clipboard {
            return None;
        }
        let probe = self.probe_host(host).await.ok().flatten()?;
        let runtime = probe.runtime_dir?;
        let dir = self.socket_dir.get()?;
        let key = naming::argv_hash(&[host.to_string()]);
        let nonce = format!("{:016x}", rand::random::<u64>());
        let forward = crate::ssh::ClipboardForward {
            local_sock: dir
                .join(format!("clip-{key}-{nonce}.sock"))
                .display()
                .to_string(),
            remote_sock: format!("{runtime}/den.sock"),
        };
        self.clipboard.add_forward(forward.local_sock.clone());
        Some(forward)
    }
}

/// One request and its reply over a socket this machine reaches through
/// a tab's forward (the host's own `den.sock` at the other end).
async fn ask_socket(sock: &str, request: &Request) -> Result<Reply, String> {
    let stream = match tokio::time::timeout(Duration::from_secs(3), UnixStream::connect(sock)).await
    {
        Ok(Ok(stream)) => stream,
        Ok(Err(e)) => return Err(e.to_string()),
        Err(_) => return Err("connect timed out".to_string()),
    };
    let (rd, mut wr) = stream.into_split();
    let mut line = serde_json::to_string(request).expect("request serializes");
    line.push('\n');
    wr.write_all(line.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(rd).lines();
    match tokio::time::timeout(CLIPBOARD_REPLY_WITHIN, lines.next_line()).await {
        Ok(Ok(Some(reply))) => serde_json::from_str::<Reply>(&reply).map_err(|e| e.to_string()),
        Ok(Ok(None)) => Err("closed without a reply".to_string()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("no reply in time".to_string()),
    }
}
