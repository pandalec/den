use crate::token::{Token, token_from_title};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

pub const GRACE_SCREEN_MS: u64 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ScreenId(pub u64);

#[derive(Debug, Clone, PartialEq)]
pub struct ScreenInfo {
    pub id: ScreenId,
    pub title: String,
    pub app_id: Option<String>,
    pub workspace: Option<String>,
    pub focused: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ScreenEvent {
    /// A screen opened or changed (niri reports title changes this way).
    Opened(ScreenInfo),
    Closed(ScreenId),
    FocusChanged {
        id: Option<ScreenId>,
    },
    /// The full screen list, as the compositor sends it when an event
    /// stream (re)connects: reconcile against it.
    Snapshot(Vec<ScreenInfo>),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub session: String,
    pub token: Token,
    #[serde(alias = "window")]
    pub screen: Option<ScreenId>,
}

#[derive(Debug, Clone)]
struct Pending {
    session: String,
    expires_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CoreEvent {
    ScreenOpened { session: String, id: ScreenId },
    ScreenClosed { session: String },
    FocusChanged { id: Option<ScreenId> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusDecision {
    FocusScreen(ScreenId),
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
    focused: Option<ScreenId>,
}

impl Registry {
    /// Reads the legacy registry.json state for the one-time import.
    /// `NotFound` means there is nothing to import.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        serde_json::from_str(&raw)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    /// The journal entry types whose state a snapshot line captures, so
    /// compaction can drop them once the snapshot is written.
    pub fn folds_entry(entry: &Value) -> bool {
        matches!(
            entry["type"].as_str(),
            Some(
                "launch_registered"
                    | "screen_bound"
                    | "screen_unbound"
                    | "session_ended"
                    | "snapshot"
            )
        )
    }

    /// Builds the in-memory state from replayed journal entries. Pending
    /// launches, expiry and focus are runtime state, never restored.
    pub fn replay(entries: &[Value]) -> Self {
        let mut registry = Registry::default();
        for entry in entries {
            match entry["type"].as_str() {
                Some("launch_registered") => {
                    let (Some(session), Some(token)) = (
                        entry["session"].as_str(),
                        entry["token"].as_str().and_then(Token::from_hex),
                    ) else {
                        continue;
                    };
                    let screen = registry.entries.get(session).and_then(|e| e.screen);
                    registry.entries.insert(
                        session.to_string(),
                        Entry {
                            session: session.to_string(),
                            token,
                            screen,
                        },
                    );
                }
                Some("screen_bound") => {
                    let (Some(session), Some(screen)) = (
                        entry["session"].as_str(),
                        entry["screen"].as_u64().map(ScreenId),
                    ) else {
                        continue;
                    };
                    match registry.entries.get_mut(session) {
                        Some(e) => e.screen = Some(screen),
                        None => {
                            let Some(token) = entry["token"].as_str().and_then(Token::from_hex)
                            else {
                                continue;
                            };
                            registry.entries.insert(
                                session.to_string(),
                                Entry {
                                    session: session.to_string(),
                                    token,
                                    screen: Some(screen),
                                },
                            );
                        }
                    }
                }
                Some("screen_unbound") => {
                    if let Some(session) = entry["session"].as_str()
                        && let Some(e) = registry.entries.get_mut(session)
                    {
                        e.screen = None;
                    }
                }
                Some("session_ended") => {
                    if let Some(session) = entry["session"].as_str() {
                        registry.entries.remove(session);
                    }
                }
                Some("snapshot") => {
                    if let Ok(list) = serde_json::from_value::<Vec<Entry>>(entry["entries"].clone())
                    {
                        registry.entries =
                            list.into_iter().map(|e| (e.session.clone(), e)).collect();
                    }
                }
                _ => {}
            }
        }
        registry
    }

    /// The entries a snapshot line carries: the full binding state, sorted
    /// by session so compaction output is deterministic.
    pub fn snapshot_entries(&self) -> Vec<Value> {
        let mut entries: Vec<&Entry> = self.entries.values().collect();
        entries.sort_by(|a, b| a.session.cmp(&b.session));
        entries
            .into_iter()
            .map(|e| serde_json::to_value(e).unwrap_or(Value::Null))
            .collect()
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.values()
    }

    pub fn entry(&self, session: &str) -> Option<&Entry> {
        self.entries.get(session)
    }

    pub fn session_by_screen(&self, id: ScreenId) -> Option<&str> {
        self.entries
            .values()
            .find(|e| e.screen == Some(id))
            .map(|e| e.session.as_str())
    }

    pub fn focused(&self) -> Option<ScreenId> {
        self.focused
    }

    /// Records a launch: the screen carrying `token` in its title belongs to
    /// `session`. `now` is wall-clock unix milliseconds; the launch stays
    /// pending for [`GRACE_SCREEN_MS`]. A relaunch supersedes earlier tokens
    /// of the same session, so a late screen from an abandoned launch can
    /// never claim the session.
    pub fn register_launch(&mut self, session: &str, token: Token, now: u64) {
        self.pending.retain(|_, p| p.session != session);
        self.expired.retain(|_, p| p.session != session);
        self.pending.insert(
            token,
            Pending {
                session: session.to_string(),
                expires_at_ms: now + GRACE_SCREEN_MS,
            },
        );
        let screen = self.entries.get(session).and_then(|e| e.screen);
        self.entries.insert(
            session.to_string(),
            Entry {
                session: session.to_string(),
                token,
                screen,
            },
        );
    }

    pub fn on_event(&mut self, event: &ScreenEvent) -> Vec<CoreEvent> {
        match event {
            ScreenEvent::Opened(w) => match self.correlate(w.id, &w.title) {
                Some(session) => vec![CoreEvent::ScreenOpened { session, id: w.id }],
                None => Vec::new(),
            },
            ScreenEvent::Closed(id) => {
                let mut out = Vec::new();
                for e in self.entries.values_mut() {
                    if e.screen == Some(*id) {
                        e.screen = None;
                        out.push(CoreEvent::ScreenClosed {
                            session: e.session.clone(),
                        });
                    }
                }
                if self.focused == Some(*id) {
                    self.focused = None;
                }
                out
            }
            ScreenEvent::FocusChanged { id } => {
                self.focused = *id;
                vec![CoreEvent::FocusChanged { id: *id }]
            }
            ScreenEvent::Snapshot(windows) => {
                let summary = self.reconcile(windows);
                tracing::info!(
                    "reconciled against {} screens: {} correlated, {} late, {} lost",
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

    fn correlate(&mut self, id: ScreenId, title: &str) -> Option<String> {
        let token = token_from_title(title)?;
        if let Some(p) = self.pending.remove(&token)
            && let Some(e) = self.entries.get_mut(&p.session)
            && e.token == token
        {
            e.screen = Some(id);
            return Some(p.session);
        }
        if let Some(e) = self
            .entries
            .values_mut()
            .find(|e| e.token == token && e.screen.is_none())
        {
            e.screen = Some(id);
            return Some(e.session.clone());
        }
        None
    }

    pub fn sweep_expired(&mut self, now: u64) {
        let mut newly_expired: Vec<(Token, Pending)> = Vec::new();
        self.pending.retain(|token, p| {
            if p.expires_at_ms < now {
                newly_expired.push((*token, p.clone()));
                false
            } else {
                true
            }
        });
        for (token, pending) in newly_expired {
            self.expired.insert(token, pending);
        }
    }

    pub fn reconcile(&mut self, windows: &[ScreenInfo]) -> ReconcileSummary {
        let mut summary = ReconcileSummary::default();
        let mut by_token: HashMap<Token, ScreenId> = HashMap::new();
        for w in windows {
            if let Some(t) = token_from_title(&w.title) {
                by_token.insert(t, w.id);
            }
        }
        let expired = std::mem::take(&mut self.expired);
        for (token, p) in expired {
            if let Some(&id) = by_token.get(&token)
                && let Some(e) = self.entries.get_mut(&p.session)
                && e.screen.is_none()
            {
                e.screen = Some(id);
                summary.late_matched += 1;
            }
        }
        for e in self.entries.values_mut() {
            if let Some(id) = e.screen
                && !windows.iter().any(|w| w.id == id)
            {
                e.screen = None;
                summary.lost += 1;
            }
            if e.screen.is_none()
                && let Some(&id) = by_token.get(&e.token)
            {
                e.screen = Some(id);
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

    pub fn focus_decision_for(&self, session: &str) -> FocusDecision {
        match self.entries.get(session) {
            Some(e) => match e.screen {
                Some(id) => FocusDecision::FocusScreen(id),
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
        registry.register_launch(session, token, NOW);
        (token, title_for(&token, display))
    }

    fn screen(id: u64, title: &str) -> ScreenInfo {
        ScreenInfo {
            id: ScreenId(id),
            title: title.to_string(),
            app_id: None,
            workspace: None,
            focused: false,
        }
    }

    #[test]
    fn correlation_via_opened_with_title() {
        let mut r = Registry::default();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        let events = r.on_event(&ScreenEvent::Opened(screen(7, &title)));
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(7))
        );
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn a_relaunch_keeps_the_screen_it_already_has() {
        let mut r = Registry::default();
        let (_, first) = launched(&mut r, "abcd1234-proj");
        r.on_event(&ScreenEvent::Opened(screen(5, &first)));
        let (_, second) = launched(&mut r, "abcd1234-proj");
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(5)),
            "a second launch must not forget the screen that is still open"
        );
        let events = r.on_event(&ScreenEvent::Opened(screen(6, &second)));
        assert_eq!(events.len(), 1);
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(6))
        );
    }

    #[test]
    fn correlation_via_title_changed_inside_grace() {
        let mut r = Registry::default();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        let events = r.on_event(&ScreenEvent::Opened(screen(9, &title)));
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(9))
        );
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn correlation_after_grace_via_identity_not_deadline() {
        let mut r = Registry::default();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        r.sweep_expired(NOW + GRACE_SCREEN_MS + 1);
        assert_eq!(r.expired.len(), 1);
        let events = r.on_event(&ScreenEvent::Opened(screen(3, &title)));
        assert_eq!(events.len(), 1);
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(3))
        );
    }

    #[test]
    fn screen_after_grace_without_events_caught_by_snapshot_sweep() {
        let mut r = Registry::default();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        r.sweep_expired(NOW + GRACE_SCREEN_MS + 1);
        let summary = r.reconcile(&[screen(3, &title)]);
        assert_eq!(summary.late_matched, 1);
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(3))
        );
    }

    #[test]
    fn screen_never_appears_expires_quietly() {
        let mut r = Registry::default();
        launched(&mut r, "abcd1234-proj");
        r.sweep_expired(NOW + GRACE_SCREEN_MS + 1);
        assert_eq!(r.expired.len(), 1);
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::Reattach
        );
    }

    #[test]
    fn relaunch_supersedes_the_abandoned_token() {
        let mut r = Registry::default();
        let (_, stale_title) = launched(&mut r, "abcd1234-proj");
        let (_, fresh_title) = launched(&mut r, "abcd1234-proj");
        let events = r.on_event(&ScreenEvent::Opened(screen(4, &stale_title)));
        assert!(events.is_empty(), "abandoned launch must not correlate");
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::Reattach
        );
        r.on_event(&ScreenEvent::Opened(screen(5, &fresh_title)));
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(5))
        );
        r.sweep_expired(NOW + GRACE_SCREEN_MS + 1);
        assert_eq!(r.expired.len(), 0, "a correlated launch cannot expire");
    }

    #[test]
    fn pending_expires_after_the_grace_screen_not_before() {
        let mut r = Registry::default();
        launched(&mut r, "abcd1234-proj");
        r.sweep_expired(NOW + GRACE_SCREEN_MS);
        assert_eq!(r.expired.len(), 0);
        r.sweep_expired(NOW + GRACE_SCREEN_MS + 1);
        assert_eq!(r.expired.len(), 1);
    }

    #[test]
    fn closed_screen_means_reattach_not_loss() {
        let mut r = Registry::default();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        r.on_event(&ScreenEvent::Opened(screen(5, &title)));
        let events = r.on_event(&ScreenEvent::Closed(ScreenId(5)));
        assert_eq!(
            events,
            vec![CoreEvent::ScreenClosed {
                session: "abcd1234-proj".to_string()
            }]
        );
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::Reattach
        );
    }

    #[test]
    fn title_change_after_correlation_updates_display_only() {
        let mut r = Registry::default();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        r.on_event(&ScreenEvent::Opened(screen(5, &title)));
        r.on_event(&ScreenEvent::Opened(screen(5, "fish")));
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(5))
        );
    }

    #[test]
    fn stream_death_reconcile_recovers_all_mappings() {
        let mut r = Registry::default();
        let (_, t1) = launched(&mut r, "aaaa1111-one");
        let (_, t2) = launched(&mut r, "bbbb2222-two");
        r.on_event(&ScreenEvent::Opened(screen(1, &t1)));
        r.on_event(&ScreenEvent::Opened(screen(2, &t2)));
        let summary = r.reconcile(&[screen(1, &t1), screen(2, &t2)]);
        assert_eq!(
            summary,
            ReconcileSummary {
                correlated: 0,
                lost: 0,
                late_matched: 0
            }
        );
        assert_eq!(
            r.focus_decision_for("aaaa1111-one"),
            FocusDecision::FocusScreen(ScreenId(1))
        );
        let summary = r.reconcile(&[screen(2, &t2)]);
        assert_eq!(summary.lost, 1);
        assert_eq!(
            r.focus_decision_for("aaaa1111-one"),
            FocusDecision::Reattach
        );
        assert_eq!(
            r.focus_decision_for("bbbb2222-two"),
            FocusDecision::FocusScreen(ScreenId(2))
        );
    }

    #[test]
    fn unguessable_title_from_other_screen_is_ignored() {
        let mut r = Registry::default();
        launched(&mut r, "abcd1234-proj");
        let events = r.on_event(&ScreenEvent::Opened(screen(
            1,
            "den:00000000000000000000000000000000 fake",
        )));
        assert!(events.is_empty());
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::Reattach
        );
    }

    #[test]
    fn snapshot_event_reconciles_and_seeds_focus() {
        let mut r = Registry::default();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        let mut focused = screen(8, &title);
        focused.focused = true;
        let events = r.on_event(&ScreenEvent::Snapshot(vec![screen(2, "other"), focused]));
        assert_eq!(
            events,
            vec![CoreEvent::FocusChanged {
                id: Some(ScreenId(8))
            }]
        );
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(8))
        );
        r.on_event(&ScreenEvent::Snapshot(vec![]));
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::Reattach
        );
        assert_eq!(r.focused(), None);
    }

    #[test]
    fn focus_event_tracks_focus() {
        let mut r = Registry::default();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        r.on_event(&ScreenEvent::Opened(screen(5, &title)));
        r.on_event(&ScreenEvent::FocusChanged {
            id: Some(ScreenId(5)),
        });
        assert_eq!(r.focused(), Some(ScreenId(5)));
        r.on_event(&ScreenEvent::Closed(ScreenId(5)));
        assert_eq!(r.focused(), None);
    }

    #[test]
    fn opened_again_after_correlation_keeps_the_mapping() {
        let mut r = Registry::default();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        r.on_event(&ScreenEvent::Opened(screen(5, &title)));
        let new_title = format!("{title} [build]");
        r.on_event(&ScreenEvent::Opened(screen(5, &new_title)));
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(5))
        );
    }

    #[test]
    fn persistence_round_trip_keeps_entries_not_pending() {
        let mut r = Registry::default();
        let (_, title) = launched(&mut r, "abcd1234-proj");
        r.on_event(&ScreenEvent::Opened(screen(5, &title)));
        let json = serde_json::to_string(&r).unwrap();
        let back: Registry = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(5))
        );
    }

    fn bindings(r: &Registry) -> Vec<(String, Option<ScreenId>)> {
        let mut out: Vec<_> = r.entries().map(|e| (e.session.clone(), e.screen)).collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    #[test]
    fn replay_folds_bindings_and_drops_ended_sessions() {
        let token = Token::generate();
        let entries = vec![
            serde_json::json!({"type": "launch_registered", "session": "aaaa1111-one", "token": token.to_string()}),
            serde_json::json!({"type": "screen_bound", "session": "aaaa1111-one", "screen": 5, "token": token.to_string()}),
            serde_json::json!({"type": "launch_registered", "session": "bbbb2222-two", "token": token.to_string()}),
            serde_json::json!({"type": "screen_bound", "session": "bbbb2222-two", "screen": 6, "token": token.to_string()}),
            serde_json::json!({"type": "screen_unbound", "session": "bbbb2222-two"}),
            serde_json::json!({"type": "launch_registered", "session": "cccc3333-three", "token": token.to_string()}),
            serde_json::json!({"type": "session_ended", "session": "cccc3333-three"}),
            serde_json::json!({"type": "route_bound", "session": "aaaa1111-one", "route": "/run/x/one.sock"}),
        ];
        let r = Registry::replay(&entries);
        assert_eq!(
            bindings(&r),
            vec![
                ("aaaa1111-one".to_string(), Some(ScreenId(5))),
                ("bbbb2222-two".to_string(), None),
            ]
        );
        assert_eq!(
            r.focus_decision_for("aaaa1111-one"),
            FocusDecision::FocusScreen(ScreenId(5))
        );
        assert_eq!(
            r.focus_decision_for("cccc3333-three"),
            FocusDecision::Unknown
        );
    }

    #[test]
    fn replay_keeps_the_screen_a_relaunch_had() {
        let first = Token::generate();
        let second = Token::generate();
        let entries = vec![
            serde_json::json!({"type": "launch_registered", "session": "aaaa1111-one", "token": first.to_string()}),
            serde_json::json!({"type": "screen_bound", "session": "aaaa1111-one", "screen": 5, "token": first.to_string()}),
            serde_json::json!({"type": "launch_registered", "session": "aaaa1111-one", "token": second.to_string()}),
        ];
        let r = Registry::replay(&entries);
        assert_eq!(
            r.focus_decision_for("aaaa1111-one"),
            FocusDecision::FocusScreen(ScreenId(5))
        );
        assert_eq!(r.entry("aaaa1111-one").map(|e| e.token), Some(second));
    }

    #[test]
    fn a_snapshot_line_replaces_the_replayed_state() {
        let first = Token::generate();
        let second = Token::generate();
        let mut captured = Registry::default();
        captured.register_launch("aaaa1111-one", second, 1_000);
        captured.on_event(&ScreenEvent::Opened(screen(7, &title_for(&second, "den"))));
        let entries = vec![
            serde_json::json!({"type": "launch_registered", "session": "aaaa1111-one", "token": first.to_string()}),
            serde_json::json!({"type": "screen_bound", "session": "aaaa1111-one", "screen": 5, "token": first.to_string()}),
            serde_json::json!({
                "type": "snapshot",
                "entries": captured.snapshot_entries(),
            }),
            serde_json::json!({"type": "screen_bound", "session": "aaaa1111-one", "screen": 9, "token": second.to_string()}),
        ];
        let replayed = Registry::replay(&entries);
        assert_eq!(
            bindings(&replayed),
            vec![("aaaa1111-one".to_string(), Some(ScreenId(9)))],
            "the snapshot resets the state, later entries fold on top"
        );
        assert_eq!(
            replayed.entry("aaaa1111-one").map(|e| e.token),
            Some(second),
            "the snapshot replaces the entry wholesale, token included"
        );
    }

    #[test]
    fn snapshot_entries_round_trip_through_replay() {
        let mut r = Registry::default();
        let (token, title) = launched(&mut r, "abcd1234-proj");
        r.on_event(&ScreenEvent::Opened(screen(5, &title)));
        let snapshot = serde_json::json!({
            "type": "snapshot",
            "entries": r.snapshot_entries(),
        });
        let replayed = Registry::replay(&[snapshot]);
        assert_eq!(bindings(&replayed), bindings(&r));
        assert_eq!(
            replayed.entry("abcd1234-proj").map(|e| e.token),
            Some(token)
        );
    }
}
