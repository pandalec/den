use crate::token::Token;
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
    pub pid: Option<i32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ScreenEvent {
    Opened(ScreenInfo),
    Closed(ScreenId),
    FocusChanged { id: Option<ScreenId> },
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
    pub lost: usize,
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

    /// A relaunch supersedes earlier tokens of the same session, so a late screen
    /// from an abandoned launch can never claim the session.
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
            ScreenEvent::Opened(_) => Vec::new(),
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
                    "reconciled against {} screens: {} lost",
                    windows.len(),
                    summary.lost
                );
                self.focused = windows.iter().find(|w| w.focused).map(|w| w.id);
                vec![CoreEvent::FocusChanged { id: self.focused }]
            }
        }
    }

    pub fn bind_launch(&mut self, token: Token, session: &str, id: ScreenId) -> Option<String> {
        if let Some(p) = self.pending.remove(&token)
            && p.session == session
            && let Some(e) = self.entries.get_mut(&p.session)
            && e.token == token
        {
            e.screen = Some(id);
            return Some(p.session);
        }
        if let Some(p) = self.expired.remove(&token)
            && p.session == session
            && let Some(e) = self.entries.get_mut(&p.session)
            && e.token == token
            && e.screen.is_none()
        {
            e.screen = Some(id);
            return Some(p.session);
        }
        if let Some(e) = self
            .entries
            .values_mut()
            .find(|e| e.token == token && e.session == session && e.screen.is_none())
        {
            e.screen = Some(id);
            return Some(e.session.clone());
        }
        None
    }

    pub fn unbound_launches(&self) -> Vec<(Token, String)> {
        let mut wanted: HashMap<Token, String> = HashMap::new();
        for (token, p) in &self.pending {
            wanted.insert(*token, p.session.clone());
        }
        for (token, p) in &self.expired {
            wanted.insert(*token, p.session.clone());
        }
        for e in self.entries.values() {
            if e.screen.is_none() {
                wanted.insert(e.token, e.session.clone());
            }
        }
        wanted.into_iter().collect()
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

    pub fn launch_pending(&self, session: &str, now: u64) -> bool {
        self.pending
            .values()
            .any(|p| p.session == session && p.expires_at_ms >= now)
    }

    pub fn reconcile(&mut self, windows: &[ScreenInfo]) -> ReconcileSummary {
        let mut summary = ReconcileSummary::default();
        for e in self.entries.values_mut() {
            if let Some(id) = e.screen
                && !windows.iter().any(|w| w.id == id)
            {
                e.screen = None;
                summary.lost += 1;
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

    const NOW: u64 = 1_000;

    fn launched(registry: &mut Registry, session: &str) -> Token {
        let token = Token::generate();
        registry.register_launch(session, token, NOW);
        token
    }

    fn screen(id: u64) -> ScreenInfo {
        ScreenInfo {
            id: ScreenId(id),
            title: "proj".to_string(),
            app_id: None,
            workspace: None,
            focused: false,
            pid: None,
        }
    }

    #[test]
    fn a_window_title_alone_never_binds() {
        let mut r = Registry::default();
        launched(&mut r, "abcd1234-proj");
        let events = r.on_event(&ScreenEvent::Opened(screen(7)));
        assert!(events.is_empty());
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::Reattach
        );
        let mut lookalike = screen(8);
        lookalike.title = "den:00000000000000000000000000000000 fake".to_string();
        assert!(r.on_event(&ScreenEvent::Opened(lookalike)).is_empty());
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::Reattach
        );
    }

    #[test]
    fn binding_happens_through_the_marker_token() {
        let mut r = Registry::default();
        let token = launched(&mut r, "abcd1234-proj");
        let bound = r.bind_launch(token, "abcd1234-proj", ScreenId(7));
        assert_eq!(bound.as_deref(), Some("abcd1234-proj"));
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(7))
        );
    }

    #[test]
    fn bind_rejects_a_token_whose_session_does_not_match() {
        let mut r = Registry::default();
        let token = launched(&mut r, "abcd1234-proj");
        assert_eq!(r.bind_launch(token, "bbbb2222-two", ScreenId(7)), None);
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::Reattach
        );
    }

    #[test]
    fn a_relaunch_keeps_the_screen_it_already_has() {
        let mut r = Registry::default();
        let first = launched(&mut r, "abcd1234-proj");
        r.bind_launch(first, "abcd1234-proj", ScreenId(5));
        let second = launched(&mut r, "abcd1234-proj");
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(5)),
            "a second launch must not forget the screen that is still open"
        );
        r.bind_launch(second, "abcd1234-proj", ScreenId(6));
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(6))
        );
    }

    #[test]
    fn binding_after_grace_via_identity_not_deadline() {
        let mut r = Registry::default();
        let token = launched(&mut r, "abcd1234-proj");
        r.sweep_expired(NOW + GRACE_SCREEN_MS + 1);
        assert_eq!(r.expired.len(), 1);
        let bound = r.bind_launch(token, "abcd1234-proj", ScreenId(3));
        assert_eq!(bound.as_deref(), Some("abcd1234-proj"));
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(3))
        );
        assert_eq!(r.expired.len(), 0, "a bound launch leaves the expired set");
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
        let stale = launched(&mut r, "abcd1234-proj");
        let fresh = launched(&mut r, "abcd1234-proj");
        assert_eq!(
            r.bind_launch(stale, "abcd1234-proj", ScreenId(4)),
            None,
            "abandoned launch must not bind"
        );
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::Reattach
        );
        r.bind_launch(fresh, "abcd1234-proj", ScreenId(5));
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
    fn launch_pending_holds_only_inside_the_grace() {
        let mut r = Registry::default();
        let token = launched(&mut r, "abcd1234-proj");
        assert!(r.launch_pending("abcd1234-proj", NOW));
        assert!(!r.launch_pending("bbbb2222-two", NOW));
        assert!(
            r.launch_pending("abcd1234-proj", NOW + GRACE_SCREEN_MS),
            "the grace boundary still holds, like the sweep"
        );
        assert!(!r.launch_pending("abcd1234-proj", NOW + GRACE_SCREEN_MS + 1));
        r.sweep_expired(NOW + GRACE_SCREEN_MS + 1);
        assert!(!r.launch_pending("abcd1234-proj", NOW));
        assert!(
            r.bind_launch(token, "abcd1234-proj", ScreenId(3)).is_some(),
            "an expired launch can still bind while its entry lives"
        );
        assert!(!r.launch_pending("abcd1234-proj", NOW));
    }

    #[test]
    fn unbound_launches_lists_pending_expired_and_unbound_entries() {
        let mut r = Registry::default();
        let expired = launched(&mut r, "bbbb2222-two");
        r.sweep_expired(NOW + GRACE_SCREEN_MS + 1);
        let pending = launched(&mut r, "aaaa1111-one");
        let bound = launched(&mut r, "cccc3333-three");
        r.bind_launch(bound, "cccc3333-three", ScreenId(9));
        let replayed = launched(&mut r, "dddd4444-four");
        r.entries.get_mut("dddd4444-four").unwrap().screen = None;
        r.pending.remove(&replayed);
        let wanted: std::collections::HashMap<Token, String> =
            r.unbound_launches().into_iter().collect();
        assert_eq!(
            wanted.get(&pending).map(String::as_str),
            Some("aaaa1111-one")
        );
        assert_eq!(
            wanted.get(&expired).map(String::as_str),
            Some("bbbb2222-two")
        );
        assert_eq!(
            wanted.get(&replayed).map(String::as_str),
            Some("dddd4444-four"),
            "an entry without a screen stays correlatable after a restart"
        );
        assert!(!wanted.contains_key(&bound));
    }

    #[test]
    fn closed_screen_means_reattach_not_loss() {
        let mut r = Registry::default();
        let token = launched(&mut r, "abcd1234-proj");
        r.bind_launch(token, "abcd1234-proj", ScreenId(5));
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
    fn stream_death_reconcile_keeps_live_bindings_and_marks_lost_ones() {
        let mut r = Registry::default();
        let t1 = launched(&mut r, "aaaa1111-one");
        let t2 = launched(&mut r, "bbbb2222-two");
        r.bind_launch(t1, "aaaa1111-one", ScreenId(1));
        r.bind_launch(t2, "bbbb2222-two", ScreenId(2));
        let summary = r.reconcile(&[screen(1), screen(2)]);
        assert_eq!(summary, ReconcileSummary { lost: 0 });
        assert_eq!(
            r.focus_decision_for("aaaa1111-one"),
            FocusDecision::FocusScreen(ScreenId(1))
        );
        let summary = r.reconcile(&[screen(2)]);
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
    fn snapshot_event_reconciles_and_seeds_focus() {
        let mut r = Registry::default();
        let token = launched(&mut r, "abcd1234-proj");
        r.bind_launch(token, "abcd1234-proj", ScreenId(8));
        let mut focused = screen(8);
        focused.focused = true;
        let events = r.on_event(&ScreenEvent::Snapshot(vec![screen(2), focused]));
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
        let token = launched(&mut r, "abcd1234-proj");
        r.bind_launch(token, "abcd1234-proj", ScreenId(5));
        r.on_event(&ScreenEvent::FocusChanged {
            id: Some(ScreenId(5)),
        });
        assert_eq!(r.focused(), Some(ScreenId(5)));
        r.on_event(&ScreenEvent::Closed(ScreenId(5)));
        assert_eq!(r.focused(), None);
    }

    #[test]
    fn title_changes_after_binding_are_not_state() {
        let mut r = Registry::default();
        let token = launched(&mut r, "abcd1234-proj");
        r.bind_launch(token, "abcd1234-proj", ScreenId(5));
        let mut changed = screen(5);
        changed.title = "fish".to_string();
        assert!(r.on_event(&ScreenEvent::Opened(changed)).is_empty());
        assert_eq!(
            r.focus_decision_for("abcd1234-proj"),
            FocusDecision::FocusScreen(ScreenId(5))
        );
    }

    #[test]
    fn persistence_round_trip_keeps_entries_not_pending() {
        let mut r = Registry::default();
        let token = launched(&mut r, "abcd1234-proj");
        r.bind_launch(token, "abcd1234-proj", ScreenId(5));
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
        captured.bind_launch(second, "aaaa1111-one", ScreenId(7));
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
        let token = launched(&mut r, "abcd1234-proj");
        r.bind_launch(token, "abcd1234-proj", ScreenId(5));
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
