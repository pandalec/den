use crate::token::{Token, token_from_title};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

pub const GRACE_WINDOW_MS: u64 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WindowId(pub u64);

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub id: WindowId,
    pub title: String,
    pub app_id: Option<String>,
    pub workspace: Option<String>,
    pub focused: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum WmEvent {
    Opened(Window),
    Closed(WindowId),
    TitleChanged {
        id: WindowId,
        title: String,
    },
    FocusChanged {
        id: Option<WindowId>,
    },
    /// The full window list, as the compositor sends it when an event
    /// stream (re)connects: reconcile against it.
    Snapshot(Vec<Window>),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub session: String,
    pub token: Token,
    pub backend: String,
    pub window: Option<WindowId>,
    #[allow(dead_code)]
    pub display: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub launched_at: u64,
}

#[derive(Debug, Clone)]
struct Pending {
    session: String,
    deadline: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CoreEvent {
    WindowOpened { session: String, id: WindowId },
    WindowClosed { session: String },
    FocusChanged { id: Option<WindowId> },
    PendingExpired { session: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusDecision {
    FocusWindow(WindowId),
    Reattach,
    Unknown,
}

#[derive(Debug, Default, PartialEq)]
pub struct ReconcileSummary {
    pub correlated: usize,
    pub lost: usize,
    pub late_matched: usize,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Registry {
    entries: HashMap<String, Entry>,
    #[serde(skip)]
    pending: HashMap<Token, Pending>,
    #[serde(skip)]
    expired: HashMap<Token, Pending>,
    #[serde(skip)]
    focused: Option<WindowId>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads persisted state. `NotFound` means a first start; any other
    /// error means the file exists but cannot be used.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        serde_json::from_str(&raw)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    /// Loads persisted state for a daemon start. An unreadable file is moved
    /// aside, not overwritten, and the daemon starts empty: reconciling
    /// against the compositor rebuilds what can be rebuilt.
    pub fn load_or_quarantine(path: &Path) -> Self {
        match Self::load(path) {
            Ok(registry) => registry,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => {
                match crate::fsutil::quarantine(path) {
                    Ok(moved) => tracing::warn!(
                        "registry {} unreadable ({e}); moved to {} and starting empty",
                        path.display(),
                        moved.display()
                    ),
                    Err(move_err) => tracing::warn!(
                        "registry {} unreadable ({e}) and could not be moved aside ({move_err})",
                        path.display()
                    ),
                }
                Self::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let raw = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        crate::fsutil::write_atomic(path, &raw)
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.values()
    }

    pub fn entry(&self, session: &str) -> Option<&Entry> {
        self.entries.get(session)
    }

    pub fn session_by_window(&self, id: WindowId) -> Option<&str> {
        self.entries
            .values()
            .find(|e| e.window == Some(id))
            .map(|e| e.session.as_str())
    }

    pub fn focused(&self) -> Option<WindowId> {
        self.focused
    }

    /// Records a launch: the window carrying `token` in its title belongs to
    /// `session`. `now` is wall-clock unix milliseconds; the launch stays
    /// pending for [`GRACE_WINDOW_MS`]. A relaunch supersedes earlier tokens
    /// of the same session, so a late window from an abandoned launch can
    /// never take the session over.
    pub fn register_launch(&mut self, session: &str, token: Token, display: &str, now: u64) {
        self.pending.retain(|_, p| p.session != session);
        self.expired.retain(|_, p| p.session != session);
        self.pending.insert(
            token,
            Pending {
                session: session.to_string(),
                deadline: now + GRACE_WINDOW_MS,
            },
        );
        self.entries.insert(
            session.to_string(),
            Entry {
                session: session.to_string(),
                token,
                backend: String::new(),
                window: None,
                display: display.to_string(),
                title: String::new(),
                launched_at: now,
            },
        );
    }

    pub fn on_event(&mut self, event: &WmEvent) -> Vec<CoreEvent> {
        match event {
            WmEvent::Opened(w) => {
                if let Some(e) = self.entries.values_mut().find(|e| e.window == Some(w.id)) {
                    e.title = w.title.clone();
                }
                match self.correlate(w.id, &w.title) {
                    Some(session) => vec![CoreEvent::WindowOpened { session, id: w.id }],
                    None => Vec::new(),
                }
            }
            WmEvent::TitleChanged { id, title } => {
                if let Some(e) = self.entries.values_mut().find(|e| e.window == Some(*id)) {
                    e.title = title.clone();
                }
                match self.correlate(*id, title) {
                    Some(session) => vec![CoreEvent::WindowOpened { session, id: *id }],
                    None => Vec::new(),
                }
            }
            WmEvent::Closed(id) => {
                let mut out = Vec::new();
                for e in self.entries.values_mut() {
                    if e.window == Some(*id) {
                        e.window = None;
                        out.push(CoreEvent::WindowClosed {
                            session: e.session.clone(),
                        });
                    }
                }
                if self.focused == Some(*id) {
                    self.focused = None;
                }
                out
            }
            WmEvent::FocusChanged { id } => {
                self.focused = *id;
                vec![CoreEvent::FocusChanged { id: *id }]
            }
            WmEvent::Snapshot(windows) => {
                let summary = self.reconcile(windows);
                tracing::info!(
                    "reconciled against {} windows: {} correlated, {} late, {} lost",
                    windows.len(),
                    summary.correlated,
                    summary.late_matched,
                    summary.lost
                );
                self.focused = windows.iter().find(|w| w.focused).map(|w| w.id);
                vec![CoreEvent::FocusChanged { id: self.focused }]
            }
        }
    }

    fn correlate(&mut self, id: WindowId, title: &str) -> Option<String> {
        let token = token_from_title(title)?;
        if let Some(p) = self.pending.remove(&token)
            && let Some(e) = self.entries.get_mut(&p.session)
            && e.token == token
        {
            e.window = Some(id);
            e.title = title.to_string();
            return Some(p.session);
        }
        if let Some(e) = self
            .entries
            .values_mut()
            .find(|e| e.token == token && e.window.is_none())
        {
            e.window = Some(id);
            e.title = title.to_string();
            return Some(e.session.clone());
        }
        None
    }

    pub fn sweep_expired(&mut self, now: u64) -> Vec<CoreEvent> {
        let mut newly_expired: Vec<(Token, Pending)> = Vec::new();
        self.pending.retain(|token, p| {
            if p.deadline < now {
                newly_expired.push((*token, p.clone()));
                false
            } else {
                true
            }
        });
        newly_expired
            .into_iter()
            .map(|(token, p)| {
                self.expired.insert(token, p.clone());
                CoreEvent::PendingExpired { session: p.session }
            })
            .collect()
    }

    pub fn reconcile(&mut self, windows: &[Window]) -> ReconcileSummary {
        let mut summary = ReconcileSummary::default();
        let mut by_token: HashMap<Token, WindowId> = HashMap::new();
        for w in windows {
            if let Some(t) = token_from_title(&w.title) {
                by_token.insert(t, w.id);
            }
        }
        let expired = std::mem::take(&mut self.expired);
        for (token, p) in expired {
            if let Some(&id) = by_token.get(&token)
                && let Some(e) = self.entries.get_mut(&p.session)
                && e.window.is_none()
            {
                e.window = Some(id);
                summary.late_matched += 1;
            }
        }
        for e in self.entries.values_mut() {
            if let Some(id) = e.window
                && !windows.iter().any(|w| w.id == id)
            {
                e.window = None;
                summary.lost += 1;
            }
            if e.window.is_none()
                && let Some(&id) = by_token.get(&e.token)
            {
                e.window = Some(id);
                summary.correlated += 1;
            }
        }
        self.focused = self
            .focused
            .filter(|id| windows.iter().any(|w| w.id == *id));
        summary
    }

    pub fn retain_sessions(&mut self, live: &dyn Fn(&str) -> bool) {
        self.entries.retain(|name, _| live(name));
        self.pending.retain(|_, p| live(&p.session));
        self.expired.retain(|_, p| live(&p.session));
    }

    pub fn focus(&self, session: &str) -> FocusDecision {
        match self.entries.get(session) {
            Some(e) => match e.window {
                Some(id) => FocusDecision::FocusWindow(id),
                None => FocusDecision::Reattach,
            },
            None => FocusDecision::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token::title_for;

    const NOW: u64 = 1_000;

    fn launched(registry: &mut Registry, session: &str) -> (Token, String) {
        let token = Token::generate();
        let display = "proj";
        registry.register_launch(session, token, display, NOW);
        (token, title_for(&token, display))
    }

    fn window(id: u64, title: &str) -> Window {
        Window {
            id: WindowId(id),
            title: title.to_string(),
            app_id: None,
            workspace: None,
            focused: false,
        }
    }

    #[test]
    fn correlation_via_opened_with_title() {
        let mut r = Registry::new();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        let events = r.on_event(&WmEvent::Opened(window(7, &title)));
        assert_eq!(
            r.focus("abcd1234-proj"),
            FocusDecision::FocusWindow(WindowId(7))
        );
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn correlation_via_title_changed_inside_grace() {
        let mut r = Registry::new();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        let events = r.on_event(&WmEvent::TitleChanged {
            id: WindowId(9),
            title: title.clone(),
        });
        assert_eq!(
            r.focus("abcd1234-proj"),
            FocusDecision::FocusWindow(WindowId(9))
        );
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn correlation_after_grace_via_identity_not_deadline() {
        let mut r = Registry::new();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        let expired = r.sweep_expired(NOW + GRACE_WINDOW_MS + 1);
        assert_eq!(expired.len(), 1);
        let events = r.on_event(&WmEvent::TitleChanged {
            id: WindowId(3),
            title: title.clone(),
        });
        assert_eq!(events.len(), 1);
        assert_eq!(
            r.focus("abcd1234-proj"),
            FocusDecision::FocusWindow(WindowId(3))
        );
    }

    #[test]
    fn window_after_grace_without_events_caught_by_snapshot_sweep() {
        let mut r = Registry::new();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        r.sweep_expired(NOW + GRACE_WINDOW_MS + 1);
        let summary = r.reconcile(&[window(3, &title)]);
        assert_eq!(summary.late_matched, 1);
        assert_eq!(
            r.focus("abcd1234-proj"),
            FocusDecision::FocusWindow(WindowId(3))
        );
    }

    #[test]
    fn window_never_appears_expires_quietly() {
        let mut r = Registry::new();
        launched(&mut r, "abcd1234-proj");
        let expired = r.sweep_expired(NOW + GRACE_WINDOW_MS + 1);
        assert_eq!(expired.len(), 1);
        assert_eq!(r.focus("abcd1234-proj"), FocusDecision::Reattach);
    }

    #[test]
    fn relaunch_supersedes_the_abandoned_token() {
        let mut r = Registry::new();
        let (_, stale_title) = launched(&mut r, "abcd1234-proj");
        let (_, fresh_title) = launched(&mut r, "abcd1234-proj");
        let events = r.on_event(&WmEvent::Opened(window(4, &stale_title)));
        assert!(events.is_empty(), "abandoned launch must not correlate");
        assert_eq!(r.focus("abcd1234-proj"), FocusDecision::Reattach);
        r.on_event(&WmEvent::Opened(window(5, &fresh_title)));
        assert_eq!(
            r.focus("abcd1234-proj"),
            FocusDecision::FocusWindow(WindowId(5))
        );
        assert!(r.sweep_expired(NOW + GRACE_WINDOW_MS + 1).is_empty());
    }

    #[test]
    fn pending_expires_after_the_grace_window_not_before() {
        let mut r = Registry::new();
        launched(&mut r, "abcd1234-proj");
        assert!(r.sweep_expired(NOW + GRACE_WINDOW_MS).is_empty());
        assert_eq!(r.sweep_expired(NOW + GRACE_WINDOW_MS + 1).len(), 1);
    }

    #[test]
    fn closed_window_means_reattach_not_loss() {
        let mut r = Registry::new();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        r.on_event(&WmEvent::Opened(window(5, &title)));
        let events = r.on_event(&WmEvent::Closed(WindowId(5)));
        assert_eq!(
            events,
            vec![CoreEvent::WindowClosed {
                session: "abcd1234-proj".to_string()
            }]
        );
        assert_eq!(r.focus("abcd1234-proj"), FocusDecision::Reattach);
    }

    #[test]
    fn title_change_after_correlation_updates_display_only() {
        let mut r = Registry::new();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        r.on_event(&WmEvent::Opened(window(5, &title)));
        r.on_event(&WmEvent::TitleChanged {
            id: WindowId(5),
            title: "fish".to_string(),
        });
        assert_eq!(
            r.focus("abcd1234-proj"),
            FocusDecision::FocusWindow(WindowId(5))
        );
        assert_eq!(r.entry("abcd1234-proj").unwrap().title, "fish");
    }

    #[test]
    fn stream_death_reconcile_recovers_all_mappings() {
        let mut r = Registry::new();
        let (_, t1) = launched(&mut r, "aaaa1111-one");
        let (_, t2) = launched(&mut r, "bbbb2222-two");
        r.on_event(&WmEvent::Opened(window(1, &t1)));
        r.on_event(&WmEvent::Opened(window(2, &t2)));
        let summary = r.reconcile(&[window(1, &t1), window(2, &t2)]);
        assert_eq!(
            summary,
            ReconcileSummary {
                correlated: 0,
                lost: 0,
                late_matched: 0
            }
        );
        assert_eq!(
            r.focus("aaaa1111-one"),
            FocusDecision::FocusWindow(WindowId(1))
        );
        let summary = r.reconcile(&[window(2, &t2)]);
        assert_eq!(summary.lost, 1);
        assert_eq!(r.focus("aaaa1111-one"), FocusDecision::Reattach);
        assert_eq!(
            r.focus("bbbb2222-two"),
            FocusDecision::FocusWindow(WindowId(2))
        );
    }

    #[test]
    fn unguessable_title_from_other_window_is_ignored() {
        let mut r = Registry::new();
        launched(&mut r, "abcd1234-proj");
        let events = r.on_event(&WmEvent::Opened(window(
            1,
            "den:00000000000000000000000000000000 fake",
        )));
        assert!(events.is_empty());
        assert_eq!(r.focus("abcd1234-proj"), FocusDecision::Reattach);
    }

    #[test]
    fn snapshot_event_reconciles_and_seeds_focus() {
        let mut r = Registry::new();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        let mut focused = window(8, &title);
        focused.focused = true;
        let events = r.on_event(&WmEvent::Snapshot(vec![window(2, "other"), focused]));
        assert_eq!(
            events,
            vec![CoreEvent::FocusChanged {
                id: Some(WindowId(8))
            }]
        );
        assert_eq!(
            r.focus("abcd1234-proj"),
            FocusDecision::FocusWindow(WindowId(8))
        );
        r.on_event(&WmEvent::Snapshot(vec![]));
        assert_eq!(r.focus("abcd1234-proj"), FocusDecision::Reattach);
        assert_eq!(r.focused(), None);
    }

    #[test]
    fn focus_event_tracks_focus() {
        let mut r = Registry::new();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        r.on_event(&WmEvent::Opened(window(5, &title)));
        r.on_event(&WmEvent::FocusChanged {
            id: Some(WindowId(5)),
        });
        assert_eq!(r.focused(), Some(WindowId(5)));
        r.on_event(&WmEvent::Closed(WindowId(5)));
        assert_eq!(r.focused(), None);
    }

    #[test]
    fn opened_again_after_correlation_updates_title() {
        let mut r = Registry::new();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        r.on_event(&WmEvent::Opened(window(5, &title)));
        let new_title = format!("{title} [build]");
        r.on_event(&WmEvent::Opened(window(5, &new_title)));
        assert_eq!(r.entry("abcd1234-proj").unwrap().title, new_title);
        assert_eq!(
            r.focus("abcd1234-proj"),
            FocusDecision::FocusWindow(WindowId(5))
        );
    }

    #[test]
    fn corrupt_state_is_moved_aside_not_overwritten() {
        let dir = crate::testutil::unique_dir("registry-corrupt");
        let path = dir.join("registry.json");
        std::fs::write(&path, "{ truncated").unwrap();
        let r = Registry::load_or_quarantine(&path);
        assert_eq!(r.entries().count(), 0);
        assert!(!path.exists());
        let moved: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(moved.len(), 1);
        assert_eq!(std::fs::read_to_string(&moved[0]).unwrap(), "{ truncated");
    }

    #[test]
    fn persistence_round_trip_keeps_entries_not_pending() {
        let mut r = Registry::new();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        r.on_event(&WmEvent::Opened(window(5, &title)));
        let json = serde_json::to_string(&r).unwrap();
        let back: Registry = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back.focus("abcd1234-proj"),
            FocusDecision::FocusWindow(WindowId(5))
        );
    }
}
