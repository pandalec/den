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
        // A restarted dend forgot the tabs still attached; their forwards are the
        // sockets ssh keeps in this directory: take them back or nothing is carried.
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

const CLIPBOARD_REPLY_WITHIN: Duration = Duration::from_secs(10);

const ECHO_WITHIN: Duration = Duration::from_secs(5);

fn is_echo(sent: &Option<([u8; 32], std::time::Instant)>, fingerprint: [u8; 32]) -> bool {
    sent.is_some_and(|(seen, at)| seen == fingerprint && at.elapsed() < ECHO_WITHIN)
}

impl<S: Sessions + 'static> Daemon<S> {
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

    pub(super) async fn push_clipboard(&self, image: &Image) {
        if !self.config().remote.clipboard || !Image::is_bridgeable(&image.mime, &image.data) {
            return;
        }
        // A 16 MiB image is hashed and base64-encoded off the runtime threads.
        let Ok(fingerprint) = tokio::task::spawn_blocking({
            let image = image.clone();
            move || image.fingerprint()
        })
        .await
        else {
            return;
        };
        if !self.clipboard.claim(fingerprint) {
            return;
        }
        tracing::debug!(
            "carrying a {} image ({} bytes) to the other side",
            image.mime,
            image.data.len()
        );
        let Ok(encoded) = tokio::task::spawn_blocking({
            let data = image.data.clone();
            move || encode_base64(&data)
        })
        .await
        else {
            return;
        };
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
        let decoded = tokio::task::spawn_blocking({
            let data = data.to_string();
            move || decode_base64(&data)
        })
        .await;
        let bytes = match decoded {
            Ok(Some(bytes)) => bytes,
            Ok(None) => {
                return Err(ApiError::new(
                    ErrorCode::InvalidArgument,
                    "clipboard data is not base64 of an image den carries",
                ));
            }
            Err(e) => return Err(ApiError::new(ErrorCode::Io, e.to_string())),
        };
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
        let Ok(fingerprint) = tokio::task::spawn_blocking({
            let image = image.clone();
            move || image.fingerprint()
        })
        .await
        else {
            return Err(ApiError::new(ErrorCode::Io, "clipboard fingerprint failed"));
        };
        if !self.clipboard.claim(fingerprint) {
            return Ok(image.data.len());
        }
        if let Err(e) = self.clipboard.local().write(&image).await {
            self.clipboard.forget();
            return Err(ApiError::new(ErrorCode::Io, e));
        }
        Ok(image.data.len())
    }

    async fn viewed_routes(&self) -> Vec<String> {
        let mut routes: Vec<String> = self.session_routes.route_paths().await;
        routes.sort();
        routes.dedup();
        routes
    }

    pub(super) fn clipboard_forwards(&self) -> Vec<String> {
        self.clipboard
            .forwards(self.socket_dir.get().map(PathBuf::as_path))
    }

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
    let mut lines = BufReader::new(rd);
    match tokio::time::timeout(CLIPBOARD_REPLY_WITHIN, super::socket::next_line(&mut lines)).await {
        Ok(Some(reply)) => serde_json::from_str::<Reply>(&reply).map_err(|e| e.to_string()),
        Ok(None) => Err("closed without a reply".to_string()),
        Err(_) => Err("no reply in time".to_string()),
    }
}
