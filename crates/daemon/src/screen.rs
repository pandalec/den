use crate::registry::{ScreenEvent, ScreenId, ScreenInfo};
use async_trait::async_trait;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

#[derive(Debug, thiserror::Error)]
pub enum ScreenError {
    #[error("compositor socket unavailable: {0}")]
    Unavailable(String),
    #[error("compositor protocol error: {0}")]
    Protocol(String),
    #[error("compositor action failed: {0}")]
    ActionFailed(String),
}

#[async_trait]
pub trait Screen: Send + Sync {
    fn backend(&self) -> &'static str;
    async fn snapshot(&self) -> Result<Vec<ScreenInfo>, ScreenError>;
    async fn focus(&self, id: ScreenId) -> Result<(), ScreenError>;
    /// Closes a screen (another screen claimed its workspace). Backends
    /// that cannot say so.
    async fn close(&self, _id: ScreenId) -> Result<(), ScreenError> {
        Err(ScreenError::ActionFailed(
            "this backend cannot close screens".into(),
        ))
    }
    /// Streams screen events into `tx` forever, reconnecting as needed.
    /// Every (re)connection starts with a [`ScreenEvent::Snapshot`], so the
    /// registry reconciles in order with the events that follow.
    async fn event_loop(
        &self,
        tx: tokio::sync::mpsc::Sender<ScreenEvent>,
    ) -> Result<(), ScreenError>;
}

#[derive(Default)]
pub struct NiriState {
    workspaces: HashMap<u64, String>,
}

pub struct NiriScreen {
    socket_path: PathBuf,
}

impl NiriState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, event: &niri_ipc::Event) -> Option<ScreenEvent> {
        match event {
            niri_ipc::Event::WindowOpenedOrChanged { window } => {
                Some(ScreenEvent::Opened(self.translate(window)))
            }
            niri_ipc::Event::WindowClosed { id } => Some(ScreenEvent::Closed(ScreenId(*id))),
            niri_ipc::Event::WindowFocusChanged { id } => Some(ScreenEvent::FocusChanged {
                id: id.map(ScreenId),
            }),
            niri_ipc::Event::WorkspacesChanged { workspaces } => {
                self.workspaces = workspaces
                    .iter()
                    .map(|w| {
                        (
                            w.id,
                            w.name.clone().unwrap_or_else(|| format!("WS{}", w.idx)),
                        )
                    })
                    .collect();
                None
            }
            // niri sends the full screen list first on every event-stream
            // connection (never for single-screen changes).
            niri_ipc::Event::WindowsChanged { windows } => Some(ScreenEvent::Snapshot(
                windows.iter().map(|w| self.translate(w)).collect(),
            )),
            _ => None,
        }
    }

    fn translate(&self, window: &niri_ipc::Window) -> ScreenInfo {
        ScreenInfo {
            id: ScreenId(window.id),
            title: window.title.clone().unwrap_or_default(),
            app_id: window.app_id.clone(),
            workspace: window
                .workspace_id
                .and_then(|id| self.workspaces.get(&id).cloned()),
            focused: window.is_focused,
        }
    }
}

/// A hung compositor must not hang focus or snapshot requests.
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const RECONNECT_MIN: std::time::Duration = std::time::Duration::from_millis(200);
const RECONNECT_MAX: std::time::Duration = std::time::Duration::from_secs(10);

/// Next reconnect delay: doubles per failed attempt, capped.
fn next_backoff(delay: std::time::Duration) -> std::time::Duration {
    (delay * 2).min(RECONNECT_MAX)
}

pub struct HeadlessScreen;

impl HeadlessScreen {
    pub const NO_SCREENS: &'static str =
        "this host has no compositor: there is no screen to focus or close";
}

#[async_trait]
impl Screen for HeadlessScreen {
    fn backend(&self) -> &'static str {
        "none"
    }

    async fn snapshot(&self) -> Result<Vec<ScreenInfo>, ScreenError> {
        Ok(Vec::new())
    }

    async fn focus(&self, _id: ScreenId) -> Result<(), ScreenError> {
        Err(ScreenError::ActionFailed(Self::NO_SCREENS.into()))
    }

    async fn close(&self, _id: ScreenId) -> Result<(), ScreenError> {
        Err(ScreenError::ActionFailed(Self::NO_SCREENS.into()))
    }

    async fn event_loop(
        &self,
        _tx: tokio::sync::mpsc::Sender<ScreenEvent>,
    ) -> Result<(), ScreenError> {
        std::future::pending::<()>().await;
        Ok(())
    }
}

/// The screen backend for the configured `[wm] backend`. `auto` takes the
/// compositor this session runs under and falls back to `none`, which draws
/// nothing.
pub fn for_backend(backend: crate::config::Backend) -> Result<Arc<dyn Screen>, ScreenError> {
    for_backend_with(backend, std::env::var_os("NIRI_SOCKET"))
}

fn for_backend_with(
    backend: crate::config::Backend,
    niri_socket: Option<std::ffi::OsString>,
) -> Result<Arc<dyn Screen>, ScreenError> {
    use crate::config::Backend;
    match (backend, niri_socket) {
        (Backend::None, _) => Ok(Arc::new(HeadlessScreen)),
        (Backend::Niri | Backend::Auto, Some(socket)) => Ok(Arc::new(NiriScreen::new(socket))),
        (Backend::Niri, None) => Err(ScreenError::Unavailable(
            "wm.backend = \"niri\" but NIRI_SOCKET is not set (is dend running inside the niri session?)"
                .into(),
        )),
        (Backend::Auto, None) => {
            tracing::info!(
                "no NIRI_SOCKET: wm.backend = \"auto\" falls back to \"none\"; this host draws nothing \
                 and its sessions are shown on the screens that ask for them"
            );
            Ok(Arc::new(HeadlessScreen))
        }
    }
}

impl NiriScreen {
    pub fn from_env() -> Result<Self, ScreenError> {
        let path = std::env::var_os("NIRI_SOCKET")
            .ok_or_else(|| ScreenError::Unavailable("NIRI_SOCKET is not set".into()))?;
        Ok(Self::new(path))
    }

    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
        }
    }

    async fn request(&self, request: niri_ipc::Request) -> Result<niri_ipc::Response, ScreenError> {
        tokio::time::timeout(REQUEST_TIMEOUT, self.request_unbounded(request))
            .await
            .map_err(|_| {
                ScreenError::Unavailable(format!(
                    "niri did not answer within {}s",
                    REQUEST_TIMEOUT.as_secs()
                ))
            })?
    }

    async fn request_unbounded(
        &self,
        request: niri_ipc::Request,
    ) -> Result<niri_ipc::Response, ScreenError> {
        let mut stream = tokio::net::UnixStream::connect(&self.socket_path)
            .await
            .map_err(|e| ScreenError::Unavailable(e.to_string()))?;
        let mut buf = serde_json::to_string(&request).expect("request serializes");
        buf.push('\n');
        stream
            .write_all(buf.as_bytes())
            .await
            .map_err(|e| ScreenError::Protocol(e.to_string()))?;
        let mut lines = tokio::io::BufReader::new(stream).lines();
        let line = lines
            .next_line()
            .await
            .map_err(|e| ScreenError::Protocol(e.to_string()))?
            .ok_or_else(|| ScreenError::Protocol("niri closed without a reply".into()))?;
        let reply: niri_ipc::Reply =
            serde_json::from_str(&line).map_err(|e| ScreenError::Protocol(e.to_string()))?;
        reply.map_err(ScreenError::ActionFailed)
    }

    pub async fn snapshot(&self) -> Result<Vec<ScreenInfo>, ScreenError> {
        // Independent requests: one round of latency, not two.
        let (windows_reply, workspaces_reply) = tokio::try_join!(
            self.request(niri_ipc::Request::Windows),
            self.request(niri_ipc::Request::Workspaces),
        )?;
        let windows = match windows_reply {
            niri_ipc::Response::Windows(windows) => windows,
            other => {
                return Err(ScreenError::Protocol(format!(
                    "unexpected reply to Windows: {other:?}"
                )));
            }
        };
        let workspace_names = match workspaces_reply {
            niri_ipc::Response::Workspaces(workspaces) => workspaces
                .into_iter()
                .map(|w| (w.id, w.name.unwrap_or_else(|| format!("WS{}", w.idx))))
                .collect::<HashMap<_, _>>(),
            other => {
                return Err(ScreenError::Protocol(format!(
                    "unexpected reply to Workspaces: {other:?}"
                )));
            }
        };
        Ok(windows
            .iter()
            .map(|w| ScreenInfo {
                id: ScreenId(w.id),
                title: w.title.clone().unwrap_or_default(),
                app_id: w.app_id.clone(),
                workspace: w
                    .workspace_id
                    .and_then(|id| workspace_names.get(&id).cloned()),
                focused: w.is_focused,
            })
            .collect())
    }

    pub async fn focus(&self, id: ScreenId) -> Result<(), ScreenError> {
        match self
            .request(niri_ipc::Request::Action(niri_ipc::Action::FocusWindow {
                id: id.0,
            }))
            .await?
        {
            niri_ipc::Response::Handled => Ok(()),
            other => Err(ScreenError::Protocol(format!(
                "unexpected reply to FocusWindow: {other:?}"
            ))),
        }
    }

    pub async fn close(&self, id: ScreenId) -> Result<(), ScreenError> {
        match self
            .request(niri_ipc::Request::Action(niri_ipc::Action::CloseWindow {
                id: Some(id.0),
            }))
            .await?
        {
            niri_ipc::Response::Handled => Ok(()),
            other => Err(ScreenError::Protocol(format!(
                "unexpected reply to CloseWindow: {other:?}"
            ))),
        }
    }

    pub async fn event_loop(
        &self,
        tx: tokio::sync::mpsc::Sender<ScreenEvent>,
    ) -> Result<(), ScreenError> {
        let mut delay = RECONNECT_MIN;
        let mut failures = 0u32;
        loop {
            let mut connected = false;
            if let Err(e) = self.run_stream(&tx, &mut connected).await {
                if connected {
                    tracing::warn!("niri event stream died: {e}; reconnecting");
                } else if failures == 0 {
                    tracing::warn!("niri event stream unavailable: {e}; retrying with backoff");
                } else {
                    tracing::debug!("niri event stream still unavailable: {e}");
                }
            }
            if connected {
                delay = RECONNECT_MIN;
                failures = 0;
            } else {
                failures = failures.saturating_add(1);
            }
            tokio::time::sleep(delay).await;
            if !connected {
                delay = next_backoff(delay);
            }
        }
    }

    async fn run_stream(
        &self,
        tx: &tokio::sync::mpsc::Sender<ScreenEvent>,
        connected: &mut bool,
    ) -> Result<(), ScreenError> {
        let stream = tokio::net::UnixStream::connect(&self.socket_path)
            .await
            .map_err(|e| ScreenError::Unavailable(e.to_string()))?;
        let (rd, mut wr) = stream.into_split();
        let mut lines = tokio::io::BufReader::new(rd).lines();
        let mut request =
            serde_json::to_string(&niri_ipc::Request::EventStream).expect("request serializes");
        request.push('\n');
        wr.write_all(request.as_bytes())
            .await
            .map_err(|e| ScreenError::Protocol(e.to_string()))?;
        let reply_line = lines
            .next_line()
            .await
            .map_err(|e| ScreenError::Protocol(e.to_string()))?
            .ok_or_else(|| ScreenError::Protocol("niri closed without a reply".into()))?;
        let reply: niri_ipc::Reply =
            serde_json::from_str(&reply_line).map_err(|e| ScreenError::Protocol(e.to_string()))?;
        match reply {
            Ok(niri_ipc::Response::Handled) => {}
            Ok(other) => {
                return Err(ScreenError::Protocol(format!(
                    "unexpected reply to EventStream: {other:?}"
                )));
            }
            Err(msg) => return Err(ScreenError::ActionFailed(msg)),
        }
        *connected = true;
        tracing::info!("niri event stream connected");
        let mut state = NiriState::new();
        let mut skipped = 0u64;
        while let Some(line) = lines
            .next_line()
            .await
            .map_err(|e| ScreenError::Protocol(e.to_string()))?
        {
            let event: niri_ipc::Event = match serde_json::from_str(&line) {
                Ok(event) => event,
                Err(e) => {
                    // A newer niri may send events this niri-ipc version does
                    // not know. Skipping them keeps the stream (and focus
                    // tracking) alive instead of reconnecting forever.
                    skipped += 1;
                    if skipped.is_power_of_two() {
                        tracing::warn!(
                            "skipping niri event {} ({skipped} skipped so far): {e}",
                            event_name(&line)
                        );
                    }
                    continue;
                }
            };
            if let Some(wm_event) = state.apply(&event) {
                tracing::debug!("wm event translated: {wm_event:?}");
                tx.send(wm_event)
                    .await
                    .map_err(|_| ScreenError::Protocol("event channel closed".into()))?;
            }
        }
        Err(ScreenError::Protocol("event stream ended".into()))
    }
}

/// The variant name of a raw niri event line (`{"Name":{...}}`), for logs.
fn event_name(line: &str) -> String {
    serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(line)
        .ok()
        .and_then(|map| map.keys().next().cloned())
        .unwrap_or_else(|| "<unparsable>".to_string())
}

#[async_trait]
impl Screen for NiriScreen {
    fn backend(&self) -> &'static str {
        "niri"
    }

    async fn snapshot(&self) -> Result<Vec<ScreenInfo>, ScreenError> {
        NiriScreen::snapshot(self).await
    }

    async fn close(&self, id: ScreenId) -> Result<(), ScreenError> {
        NiriScreen::close(self, id).await
    }

    async fn focus(&self, id: ScreenId) -> Result<(), ScreenError> {
        NiriScreen::focus(self, id).await
    }

    async fn event_loop(
        &self,
        tx: tokio::sync::mpsc::Sender<ScreenEvent>,
    ) -> Result<(), ScreenError> {
        NiriScreen::event_loop(self, tx).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niri_ipc::{Event, WindowLayout};
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::net::UnixListener;

    fn niri_window(id: u64, title: Option<&str>, workspace_id: Option<u64>) -> niri_ipc::Window {
        niri_ipc::Window {
            id,
            title: title.map(String::from),
            app_id: Some("ghostty".to_string()),
            pid: Some(1000),
            workspace_id,
            is_focused: false,
            is_floating: false,
            is_urgent: false,
            layout: WindowLayout {
                pos_in_scrolling_layout: None,
                tile_size: (10.0, 10.0),
                window_size: (10, 10),
                tile_pos_in_workspace_view: None,
                window_offset_in_tile: (0.0, 0.0),
            },
            focus_timestamp: None,
        }
    }

    #[test]
    fn opened_event_translates_with_title() {
        let mut state = NiriState::new();
        let event = Event::WindowOpenedOrChanged {
            window: niri_window(7, Some("den:abcd proj"), Some(1)),
        };
        match state.apply(&event) {
            Some(ScreenEvent::Opened(w)) => {
                assert_eq!(w.id, ScreenId(7));
                assert_eq!(w.title, "den:abcd proj");
                assert_eq!(w.app_id.as_deref(), Some("ghostty"));
            }
            other => panic!("expected Opened, got {other:?}"),
        }
    }

    #[test]
    fn closed_and_focus_translate() {
        let mut state = NiriState::new();
        assert_eq!(
            state.apply(&Event::WindowClosed { id: 3 }),
            Some(ScreenEvent::Closed(ScreenId(3)))
        );
        assert_eq!(
            state.apply(&Event::WindowFocusChanged { id: Some(9) }),
            Some(ScreenEvent::FocusChanged {
                id: Some(ScreenId(9))
            })
        );
        assert_eq!(
            state.apply(&Event::WindowFocusChanged { id: None }),
            Some(ScreenEvent::FocusChanged { id: None })
        );
    }

    #[test]
    fn unrelated_events_are_ignored() {
        let mut state = NiriState::new();
        assert_eq!(state.apply(&Event::KeyboardLayoutSwitched { idx: 1 }), None);
        assert_eq!(
            state.apply(&Event::OverviewOpenedOrClosed { is_open: true }),
            None
        );
    }

    #[test]
    fn full_screen_list_becomes_a_snapshot() {
        let mut state = NiriState::new();
        let mut focused = niri_window(9, Some("focused one"), None);
        focused.is_focused = true;
        let windows = vec![niri_window(1, Some("a"), None), focused];
        let Some(ScreenEvent::Snapshot(snapshot)) = state.apply(&Event::WindowsChanged { windows })
        else {
            panic!("expected a snapshot");
        };
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot[1].id, ScreenId(9));
        assert!(snapshot[1].focused);
        assert_eq!(snapshot[0].title, "a");
    }

    #[test]
    fn workspaces_changed_updates_name_map() {
        let mut state = NiriState::new();
        let ws = niri_ipc::Workspace {
            id: 2,
            idx: 0,
            name: Some("main".to_string()),
            output: Some("DP-1".to_string()),
            is_urgent: false,
            is_active: true,
            is_focused: true,
            active_window_id: None,
        };
        assert_eq!(
            state.apply(&Event::WorkspacesChanged {
                workspaces: vec![ws]
            }),
            None
        );
        let event = Event::WindowOpenedOrChanged {
            window: niri_window(4, Some("x"), Some(2)),
        };
        match state.apply(&event) {
            Some(ScreenEvent::Opened(w)) => assert_eq!(w.workspace.as_deref(), Some("main")),
            other => panic!("expected Opened, got {other:?}"),
        }
    }

    #[test]
    fn focus_request_wire_shape() {
        let request = niri_ipc::Request::Action(niri_ipc::Action::FocusWindow { id: 7 });
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(json, r#"{"Action":{"FocusWindow":{"id":7}}}"#);
    }

    async fn write_line(
        stream: &mut (impl tokio::io::AsyncWriteExt + Unpin),
        value: &impl serde::Serialize,
    ) -> std::io::Result<()> {
        stream
            .write_all(serde_json::to_string(value).unwrap().as_bytes())
            .await?;
        stream.write_all(b"\n").await
    }

    async fn fake_niri(
        listener: UnixListener,
        connections: usize,
        windows: Vec<niri_ipc::Window>,
        then_events: Vec<Event>,
    ) {
        for _ in 0..connections {
            let (stream, _) = match listener.accept().await {
                Ok(s) => s,
                Err(_) => break,
            };
            let (rd, mut wr) = stream.into_split();
            let mut lines = BufReader::new(rd).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let request: niri_ipc::Request = serde_json::from_str(&line).unwrap();
                let reply: Result<niri_ipc::Response, String> = match &request {
                    niri_ipc::Request::Windows => Ok(niri_ipc::Response::Windows(windows.clone())),
                    niri_ipc::Request::Workspaces => Ok(niri_ipc::Response::Workspaces(vec![])),
                    niri_ipc::Request::Action(_) => Ok(niri_ipc::Response::Handled),
                    niri_ipc::Request::EventStream => {
                        write_line(&mut wr, &Ok::<_, String>(niri_ipc::Response::Handled))
                            .await
                            .unwrap();
                        for event in &then_events {
                            write_line(&mut wr, event).await.unwrap();
                        }
                        break;
                    }
                    _ => Err("unsupported request".to_string()),
                };
                if write_line(&mut wr, &reply).await.is_err() {
                    break;
                }
            }
        }
    }

    #[tokio::test]
    async fn snapshot_over_wire() {
        let dir = crate::testutil::unique_dir("test");
        let path = dir.join("snapshot.sock");
        std::fs::remove_file(&path).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let listener = UnixListener::bind(&path).unwrap();
        let windows = vec![
            niri_window(1, Some("a"), None),
            niri_window(2, Some("b"), None),
        ];
        let task = tokio::spawn(fake_niri(listener, 2, windows, vec![]));
        let screen = NiriScreen::new(&path);
        let snapshot = screen.snapshot().await.unwrap();
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot[0].id, ScreenId(1));
        assert_eq!(snapshot[1].title, "b");
        task.await.unwrap();
    }

    #[tokio::test]
    async fn focus_over_wire() {
        let dir = crate::testutil::unique_dir("test");
        let path = dir.join("focus.sock");
        std::fs::remove_file(&path).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let listener = UnixListener::bind(&path).unwrap();
        let task = tokio::spawn(fake_niri(listener, 1, vec![], vec![]));
        let screen = NiriScreen::new(&path);
        screen.focus(ScreenId(7)).await.unwrap();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn event_loop_translates_and_recovers_from_disconnect() {
        let dir = crate::testutil::unique_dir("test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("events.sock");
        std::fs::remove_file(&path).ok();

        let listener = UnixListener::bind(&path).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        let screen = NiriScreen::new(&path);

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (rd, mut wr) = stream.into_split();
            let mut lines = BufReader::new(rd).lines();
            let _: niri_ipc::Request =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            write_line(&mut wr, &Ok::<_, String>(niri_ipc::Response::Handled))
                .await
                .unwrap();
            write_line(
                &mut wr,
                &Event::WindowOpenedOrChanged {
                    window: niri_window(1, Some("first"), None),
                },
            )
            .await
            .unwrap();
            drop((wr, lines));

            let (stream2, _) = listener.accept().await.unwrap();
            let (rd, mut wr) = stream2.into_split();
            let mut lines = BufReader::new(rd).lines();
            let _: niri_ipc::Request =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            write_line(&mut wr, &Ok::<_, String>(niri_ipc::Response::Handled))
                .await
                .unwrap();
            write_line(&mut wr, &Event::WindowClosed { id: 1 })
                .await
                .unwrap();
        });

        let loop_task = tokio::spawn(async move { screen.event_loop(tx).await });

        let first = rx.recv().await.unwrap();
        assert!(matches!(first, ScreenEvent::Opened(ref w) if w.title == "first"));
        let second = rx.recv().await.unwrap();
        assert_eq!(second, ScreenEvent::Closed(ScreenId(1)), "stream resumed");
        loop_task.abort();
        server.await.unwrap();
    }

    #[test]
    fn backoff_doubles_and_caps() {
        assert_eq!(next_backoff(RECONNECT_MIN), RECONNECT_MIN * 2);
        assert_eq!(next_backoff(RECONNECT_MAX), RECONNECT_MAX);
        assert_eq!(event_name(r#"{"FutureEvent":{"x":1}}"#), "FutureEvent");
    }

    #[tokio::test]
    async fn unknown_events_are_skipped_not_fatal() {
        let dir = crate::testutil::unique_dir("unknown-event");
        let path = dir.join("events.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (rd, mut wr) = stream.into_split();
            let mut lines = BufReader::new(rd).lines();
            lines.next_line().await.unwrap();
            write_line(&mut wr, &Ok::<_, String>(niri_ipc::Response::Handled))
                .await
                .unwrap();
            wr.write_all(b"{\"SomeFutureEvent\":{\"x\":1}}\n")
                .await
                .unwrap();
            write_line(&mut wr, &Event::WindowClosed { id: 4 })
                .await
                .unwrap();
            // Keep the stream open: the closed event must arrive without a
            // reconnect.
            let _ = lines.next_line().await;
        });
        let screen = NiriScreen::new(&path);
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let loop_task = tokio::spawn(async move { screen.event_loop(tx).await });
        assert_eq!(rx.recv().await.unwrap(), ScreenEvent::Closed(ScreenId(4)));
        loop_task.abort();
        server.abort();
    }

    #[tokio::test]
    async fn missing_socket_is_typed_unavailable() {
        let screen = NiriScreen::new("/nonexistent/den-test-missing.sock");
        let err = screen.snapshot().await.unwrap_err();
        assert!(matches!(err, ScreenError::Unavailable(_)));
    }

    #[tokio::test]
    async fn headless_screen_has_no_screens_and_never_ends() {
        let screen = HeadlessScreen;
        assert_eq!(screen.backend(), "none");
        assert_eq!(screen.snapshot().await.unwrap(), Vec::new());
        let refused = screen.focus(ScreenId(1)).await.unwrap_err();
        assert_eq!(
            refused.to_string(),
            format!("compositor action failed: {}", HeadlessScreen::NO_SCREENS)
        );
        let refused = screen.close(ScreenId(1)).await.unwrap_err();
        assert_eq!(
            refused.to_string(),
            format!("compositor action failed: {}", HeadlessScreen::NO_SCREENS)
        );
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let pending = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            HeadlessScreen.event_loop(tx),
        )
        .await;
        assert!(pending.is_err(), "the event loop must never finish");
        assert!(rx.try_recv().is_err(), "and must send no event");
    }

    #[test]
    fn for_backend_picks_headless_or_niri() {
        let socket = || {
            Some(std::ffi::OsString::from(
                "/run/user/1000/niri.wayland-1.sock",
            ))
        };
        let headless = for_backend_with(crate::config::Backend::None, socket()).unwrap();
        assert_eq!(headless.backend(), "none");
        let headless = for_backend_with(crate::config::Backend::Auto, None).unwrap();
        assert_eq!(headless.backend(), "none");
        let niri = for_backend_with(crate::config::Backend::Auto, socket()).unwrap();
        assert_eq!(niri.backend(), "niri");
        let niri = for_backend_with(crate::config::Backend::Niri, socket()).unwrap();
        assert_eq!(niri.backend(), "niri");
    }

    #[test]
    fn explicit_niri_without_a_socket_still_fails() {
        let Err(err) = for_backend_with(crate::config::Backend::Niri, None) else {
            panic!("explicit niri without a socket must fail");
        };
        assert!(matches!(err, ScreenError::Unavailable(_)), "{err:?}");
    }
}
