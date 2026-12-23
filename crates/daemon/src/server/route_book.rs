use super::remote_driven::{
    CLIENT_BUDGET, CLIENT_OP_BUDGET, ClientAttach, ExistingTab, LocalTabScreen, MAX_VIEWERS,
    NextAttach, SPAWNED_STILL_DRAWN, member_name,
};
use super::*;
use crate::journal_entry::JournalEntry;
use std::collections::{HashMap, HashSet, VecDeque};

/// Lock order: `tab_viewers` before `session_routes`, never the other way round.
pub struct RouteBook {
    session_routes: tokio::sync::Mutex<HashMap<String, String>>,
    tab_viewers: tokio::sync::Mutex<HashMap<String, ClientAttach>>,
    claimed: std::sync::Mutex<HashSet<String>>,
    pending: std::sync::Mutex<HashMap<String, NextAttach>>,
    opened: std::sync::Mutex<HashSet<(String, String)>>,
    host_tab_screens: std::sync::Mutex<HashMap<(String, String), LocalTabScreen>>,
    client_sockets: std::sync::Mutex<HashMap<String, PathBuf>>,
    client_bind: tokio::sync::Mutex<()>,
    client_open: tokio::sync::Mutex<()>,
    client_spawning: std::sync::Mutex<HashMap<(String, String), std::time::Instant>>,
    client_budget: std::sync::Mutex<HashMap<String, VecDeque<std::time::Instant>>>,
    client_op_budget: std::sync::Mutex<HashMap<String, VecDeque<std::time::Instant>>>,
    journal: std::sync::Mutex<Option<crate::journal::Journal>>,
}

impl Default for RouteBook {
    fn default() -> Self {
        Self::new()
    }
}

impl RouteBook {
    pub fn new() -> Self {
        Self {
            session_routes: tokio::sync::Mutex::new(HashMap::new()),
            tab_viewers: tokio::sync::Mutex::new(HashMap::new()),
            claimed: std::sync::Mutex::new(HashSet::new()),
            pending: std::sync::Mutex::new(HashMap::new()),
            opened: std::sync::Mutex::new(HashSet::new()),
            host_tab_screens: std::sync::Mutex::new(HashMap::new()),
            client_sockets: std::sync::Mutex::new(HashMap::new()),
            client_bind: tokio::sync::Mutex::new(()),
            client_open: tokio::sync::Mutex::new(()),
            client_spawning: std::sync::Mutex::new(HashMap::new()),
            client_budget: std::sync::Mutex::new(HashMap::new()),
            client_op_budget: std::sync::Mutex::new(HashMap::new()),
            journal: std::sync::Mutex::new(None),
        }
    }

    pub fn set_journal(&self, journal: crate::journal::Journal) {
        if let Ok(read) = den_journal::read_journal(journal.path()) {
            let state = crate::journal_state::JournalState::replay(&read.entries);
            *self.claimed.lock_or_recover() = state.claims;
            let mut pending = state.pending;
            pending.retain(|_, spec| spec.expires_at > crate::journal::now_unix_ms());
            *self.pending.lock_or_recover() = pending;
            *self.opened.lock_or_recover() = state.opened;
        }
        *self.journal.lock_or_recover() = Some(journal);
    }

    fn shadow_entry(&self, entry: &JournalEntry) {
        if let Some(journal) = self.journal.lock_or_recover().as_ref() {
            journal.append_entry(entry);
        }
    }

    pub async fn route(&self, session: &str) -> Option<String> {
        self.session_routes.lock().await.get(session).cloned()
    }

    pub async fn route_paths(&self) -> Vec<String> {
        self.session_routes.lock().await.values().cloned().collect()
    }

    pub async fn bind_route(&self, session: &str, route: String) {
        let mut routes = self.session_routes.lock().await;
        routes.insert(session.to_string(), route.clone());
        drop(routes);
        self.shadow_entry(&JournalEntry::RouteBound {
            session: session.to_string(),
            route,
            origin: None,
        });
    }

    pub async fn drop_route(&self, route: &str) {
        let mut routes = self.session_routes.lock().await;
        let dropped: Vec<String> = routes
            .iter()
            .filter(|(_, r)| r.as_str() == route)
            .map(|(session, _)| session.clone())
            .collect();
        routes.retain(|_, r| r != route);
        drop(routes);
        for session in dropped {
            self.shadow_entry(&JournalEntry::RouteDropped {
                session,
                route: route.to_string(),
            });
        }
    }

    pub async fn restore_routes(&self, kept: &[(String, String)]) {
        let mut routes = self.session_routes.lock().await;
        for (session, route) in kept {
            routes.insert(session.clone(), route.clone());
        }
        drop(routes);
        for (session, route) in kept {
            self.shadow_entry(&JournalEntry::RouteBound {
                session: session.clone(),
                route: route.clone(),
                origin: None,
            });
        }
    }

    pub async fn journal_dropped_routes(&self, dropped: &[(String, String)]) {
        for (session, route) in dropped {
            self.shadow_entry(&JournalEntry::RouteDropped {
                session: session.clone(),
                route: route.clone(),
            });
        }
    }

    pub async fn routes_of(&self, workspace: &str) -> Vec<String> {
        let mut routes: Vec<String> = self
            .session_routes
            .lock()
            .await
            .iter()
            .filter(|(session, _)| member_name(session, workspace))
            .map(|(_, route)| route.clone())
            .collect();
        routes.sort();
        routes.dedup();
        routes
    }

    #[cfg(test)]
    pub async fn routes_empty(&self) -> bool {
        self.session_routes.lock().await.is_empty()
    }

    pub async fn viewer_count(&self) -> usize {
        self.tab_viewers.lock().await.len()
    }

    pub async fn viewer(&self, session: &str) -> Option<ClientAttach> {
        self.tab_viewers.lock().await.get(session).cloned()
    }

    pub async fn viewers(&self) -> Vec<(String, ClientAttach)> {
        self.tab_viewers
            .lock()
            .await
            .iter()
            .map(|(session, viewer)| (session.clone(), viewer.clone()))
            .collect()
    }

    pub async fn viewers_of(&self, workspace: &str) -> Vec<(String, ClientAttach)> {
        let mut sessions: Vec<(String, ClientAttach)> = self
            .viewers()
            .await
            .into_iter()
            .filter(|(session, _)| member_name(session, workspace))
            .collect();
        sessions.sort_by(|a, b| a.0.cmp(&b.0));
        sessions
    }

    pub async fn has_viewer_of(&self, workspace: &str) -> bool {
        self.tab_viewers
            .lock()
            .await
            .keys()
            .any(|session| member_name(session, workspace))
    }

    pub async fn add_viewer(&self, session: &str, viewer: ClientAttach) {
        self.tab_viewers
            .lock()
            .await
            .insert(session.to_string(), viewer);
    }

    pub async fn forget_viewers(&self, sessions: &[String]) {
        let mut viewers = self.tab_viewers.lock().await;
        for session in sessions {
            viewers.remove(session);
        }
    }

    pub async fn take_end_state(&self, session: &str) -> (Option<String>, Option<ClientAttach>) {
        let mut viewers = self.tab_viewers.lock().await;
        let mut routes = self.session_routes.lock().await;
        let viewer = viewers.remove(session);
        let route = routes.remove(session);
        (route, viewer)
    }

    pub async fn forget_gone(&self, gone: &[(String, String)]) {
        let mut dropped: Vec<(String, String)> = Vec::new();
        {
            let mut viewers = self.tab_viewers.lock().await;
            let mut routes = self.session_routes.lock().await;
            for (session, route) in gone {
                viewers.remove(session);
                if routes.get(session) == Some(route) {
                    routes.remove(session);
                    dropped.push((session.clone(), route.clone()));
                }
            }
        }
        for (session, route) in dropped {
            self.shadow_entry(&JournalEntry::RouteDropped {
                session: session.clone(),
                route: route.clone(),
            });
        }
    }

    pub async fn detach_viewer(&self, session: &str, route: &str) -> bool {
        let mut removed = false;
        let mut dropped = false;
        {
            let mut viewers = self.tab_viewers.lock().await;
            let mut routes = self.session_routes.lock().await;
            if viewers
                .get(session)
                .is_some_and(|viewer| viewer.route == route)
            {
                viewers.remove(session);
                removed = true;
            }
            if routes.get(session).is_some_and(|bound| bound == route) {
                routes.remove(session);
                removed = true;
                dropped = true;
            }
        }
        if dropped {
            self.shadow_entry(&JournalEntry::RouteDropped {
                session: session.to_string(),
                route: route.to_string(),
            });
        }
        removed
    }

    pub async fn adopt_viewers(&self, found: Vec<(String, ClientAttach)>) {
        let mut bound: Vec<(String, String)> = Vec::new();
        {
            let mut viewers = self.tab_viewers.lock().await;
            let mut routes = self.session_routes.lock().await;
            for (session, viewer) in found {
                if viewers.len() >= MAX_VIEWERS {
                    break;
                }
                if viewers.contains_key(&session) {
                    continue;
                }
                if !viewer.route.is_empty() && Path::new(&viewer.route).exists() {
                    routes.insert(session.clone(), viewer.route.clone());
                    bound.push((session.clone(), viewer.route.clone()));
                }
                viewers.insert(session, viewer);
            }
        }
        for (session, route) in bound {
            self.shadow_entry(&JournalEntry::RouteBound {
                session,
                route,
                origin: None,
            });
        }
    }

    #[cfg(test)]
    pub async fn viewers_empty(&self) -> bool {
        self.tab_viewers.lock().await.is_empty()
    }

    #[cfg(test)]
    pub async fn set_viewer_start(&self, session: &str, at: Option<u64>) {
        if let Some(viewer) = self.tab_viewers.lock().await.get_mut(session) {
            viewer.start = at;
        }
    }

    pub async fn mark_claimed(&self, workspace: &str) {
        let inserted = self.claimed.lock_or_recover().insert(workspace.to_string());
        if inserted {
            self.shadow_entry(&JournalEntry::ClaimPlaced {
                workspace: workspace.to_string(),
            });
        }
    }

    pub async fn is_claimed(&self, workspace: &str) -> bool {
        self.claimed.lock_or_recover().contains(workspace)
    }

    pub async fn lift_claim(&self, workspace: &str) -> bool {
        let lifted = self.claimed.lock_or_recover().remove(workspace);
        if lifted {
            self.shadow_entry(&JournalEntry::ClaimLifted {
                workspace: workspace.to_string(),
            });
        }
        lifted
    }

    #[cfg(test)]
    pub async fn claimed_empty(&self) -> bool {
        self.claimed.lock_or_recover().is_empty()
    }

    pub fn add_pending(&self, session: &str, spec: NextAttach) {
        let entry = JournalEntry::NextAttachRecorded {
            session: session.to_string(),
            dir: spec.dir.as_ref().map(|d| d.display().to_string()),
            argv: spec.argv.clone(),
            labels: spec.labels.clone(),
            env: spec.env.clone(),
            expires_at: spec.expires_at,
        };
        self.pending
            .lock_or_recover()
            .insert(session.to_string(), spec);
        self.shadow_entry(&entry);
    }

    pub fn take_pending(&self, session: &str) -> Option<NextAttach> {
        let spec = self.pending.lock_or_recover().remove(session)?;
        self.shadow_entry(&JournalEntry::NextAttachTaken {
            session: session.to_string(),
        });
        (spec.expires_at > crate::journal::now_unix_ms()).then_some(spec)
    }

    pub fn mark_opened(&self, host: &str, workspace: &str) {
        let inserted = self
            .opened
            .lock_or_recover()
            .insert((host.to_string(), workspace.to_string()));
        if inserted {
            self.shadow_entry(&JournalEntry::WorkspaceOpened {
                host: host.to_string(),
                workspace: workspace.to_string(),
            });
        }
    }

    pub fn is_opened(&self, host: &str, workspace: &str) -> bool {
        self.opened
            .lock_or_recover()
            .contains(&(host.to_string(), workspace.to_string()))
    }

    pub fn forget_opened(&self, host: &str, workspace: &str) {
        let removed = self
            .opened
            .lock_or_recover()
            .remove(&(host.to_string(), workspace.to_string()));
        if removed {
            self.shadow_entry(&JournalEntry::WorkspaceForgotten {
                host: host.to_string(),
                workspace: workspace.to_string(),
            });
        }
    }

    #[cfg(test)]
    pub fn add_tab(&self, host: &str, session: &str, tab: LocalTabScreen) {
        self.host_tab_screens
            .lock_or_recover()
            .insert((host.to_string(), session.to_string()), tab);
    }

    pub fn register_tab_cas(
        &self,
        host: &str,
        session: &str,
        tab: LocalTabScreen,
    ) -> Result<(), ExistingTab> {
        let key = (host.to_string(), session.to_string());
        let mut tabs = self.host_tab_screens.lock_or_recover();
        if tabs
            .get(&key)
            .is_some_and(|existing| existing.is_live() && existing.pid != tab.pid)
        {
            let existing = tabs.get_mut(&key).expect("the live tab remains locked");
            if existing.screen == tab.screen && existing.owner_class.is_none() {
                existing.owner_class = tab.owner_class.clone();
            }
            return Err(ExistingTab {
                screen: existing.screen.clone(),
                owner_class: existing.owner_class.clone(),
            });
        }
        let mark_spawning = tab.start.is_none();
        tabs.insert(key.clone(), tab);
        let mut spawning = self.client_spawning.lock_or_recover();
        if mark_spawning {
            spawning.insert(key, std::time::Instant::now());
        } else {
            spawning.remove(&key);
        }
        Ok(())
    }

    pub fn forget_tab_cas(&self, host: &str, session: &str, expected_start: Option<u64>) -> bool {
        let key = (host.to_string(), session.to_string());
        let mut tabs = self.host_tab_screens.lock_or_recover();
        if !tabs
            .get(&key)
            .is_some_and(|tab| tab.start == expected_start)
        {
            return false;
        }
        tabs.remove(&key);
        self.client_spawning.lock_or_recover().remove(&key);
        true
    }

    pub fn reserve_spawn(&self, host: &str, session: &str) -> bool {
        let key = (host.to_string(), session.to_string());
        let tabs = self.host_tab_screens.lock_or_recover();
        let mut spawning = self.client_spawning.lock_or_recover();
        if tabs.get(&key).is_some_and(LocalTabScreen::is_live) {
            return false;
        }
        if spawning
            .get(&key)
            .is_some_and(|at| at.elapsed() <= SPAWNED_STILL_DRAWN)
        {
            return false;
        }
        spawning.insert(key, std::time::Instant::now());
        true
    }

    pub fn clear_spawning(&self, host: &str, session: &str) {
        self.client_spawning
            .lock_or_recover()
            .remove(&(host.to_string(), session.to_string()));
    }

    pub fn spawning_within(&self, host: &str, session: &str, ttl: std::time::Duration) -> bool {
        let key = (host.to_string(), session.to_string());
        let mut spawning = self.client_spawning.lock_or_recover();
        let Some(at) = spawning.get(&key).copied() else {
            return false;
        };
        if at.elapsed() > ttl {
            spawning.remove(&key);
            return false;
        }
        true
    }

    pub fn has_tab(&self, host: &str, session: &str) -> bool {
        self.host_tab_screens
            .lock_or_recover()
            .contains_key(&(host.to_string(), session.to_string()))
    }

    pub fn tab_screen(&self, host: &str, session: &str) -> Option<LocalTabScreen> {
        self.host_tab_screens
            .lock_or_recover()
            .get(&(host.to_string(), session.to_string()))
            .cloned()
    }

    pub fn owner_class_for_screen(&self, screen: &str) -> Option<String> {
        let classes: HashSet<String> = self
            .host_tab_screens
            .lock_or_recover()
            .values()
            .filter(|tab| tab.screen == screen)
            .filter_map(|tab| tab.owner_class.clone())
            .collect();
        if classes.len() == 1 {
            classes.into_iter().next()
        } else {
            None
        }
    }

    pub fn tab_screens(&self, host: &str) -> Vec<(String, LocalTabScreen)> {
        self.host_tab_screens
            .lock_or_recover()
            .iter()
            .filter(|((h, _), _)| h == host)
            .map(|((_, session), tab)| (session.clone(), tab.clone()))
            .collect()
    }

    pub fn take_workspace_tabs(&self, host: &str, workspace: &str) -> Vec<(String, u32)> {
        let mut tabs = self.host_tab_screens.lock_or_recover();
        let mine: Vec<(String, u32)> = tabs
            .iter()
            .filter(|((h, _), tab)| h == host && tab.workspace == workspace)
            .filter_map(|((_, session), tab)| Some((session.clone(), tab.pid?)))
            .collect();
        let mut spawning = self.client_spawning.lock_or_recover();
        tabs.retain(|(h, _), tab| !(h == host && tab.workspace == workspace));
        spawning.retain(|(h, session), _| h != host || !member_name(session, workspace));
        mine
    }

    pub fn workspace_screen(&self, host: &str, workspace: &str) -> Option<String> {
        self.host_tab_screens
            .lock_or_recover()
            .iter()
            .find(|((h, _), tab)| h == host && tab.workspace == workspace && !tab.screen.is_empty())
            .map(|(_, tab)| tab.screen.clone())
    }

    pub fn session_screen(&self, host: &str, session: &str) -> Option<String> {
        self.host_tab_screens
            .lock_or_recover()
            .get(&(host.to_string(), session.to_string()))
            .and_then(|tab| (!tab.screen.is_empty()).then(|| tab.screen.clone()))
    }

    pub fn client_socket(&self, host: &str) -> Option<PathBuf> {
        self.client_sockets.lock_or_recover().get(host).cloned()
    }

    pub fn remember_client_socket(&self, host: &str, path: PathBuf) {
        self.client_sockets
            .lock_or_recover()
            .insert(host.to_string(), path);
    }

    pub fn forget_client_socket(&self, host: &str) {
        self.client_sockets.lock_or_recover().remove(host);
    }

    pub fn has_client_socket(&self, host: &str) -> bool {
        self.client_sockets.lock_or_recover().contains_key(host)
    }

    pub fn bound_client_sockets(&self) -> Vec<PathBuf> {
        self.client_sockets
            .lock_or_recover()
            .values()
            .cloned()
            .collect()
    }

    #[cfg(test)]
    pub fn client_socket_count(&self) -> usize {
        self.client_sockets.lock_or_recover().len()
    }

    /// Serializes binding a client socket, which is probed and replaced
    /// without holding a lock across the probe.
    pub async fn binding(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.client_bind.lock().await
    }

    pub async fn open_workspace_slot(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.client_open.lock().await
    }

    pub fn charge_host_screen_budget(&self, host: &str, cost: usize) -> Result<(), ApiError> {
        let mut budgets = self.client_budget.lock_or_recover();
        charge_screen(&mut budgets, host, cost, CLIENT_BUDGET, "screens")
    }

    pub fn charge_host_op_budget(&self, host: &str, cost: usize) -> Result<(), ApiError> {
        let mut budgets = self.client_op_budget.lock_or_recover();
        charge_screen(&mut budgets, host, cost, CLIENT_OP_BUDGET, "requests")
    }
}

fn charge_screen(
    budgets: &mut HashMap<String, VecDeque<std::time::Instant>>,
    host: &str,
    cost: usize,
    limit: usize,
    what: &str,
) -> Result<(), ApiError> {
    let spent = budgets.entry(host.to_string()).or_default();
    let now = std::time::Instant::now();
    while spent
        .front()
        .is_some_and(|at| now.duration_since(*at) > Duration::from_secs(60))
    {
        spent.pop_front();
    }
    if spent.len() + cost > limit {
        return Err(ApiError::new(
            ErrorCode::Io,
            format!("{host} asked for too many {what}; try again in a minute"),
        ));
    }
    spent.extend(std::iter::repeat_n(now, cost));
    Ok(())
}

pub fn folds_route_entry(entry: &serde_json::Value) -> bool {
    matches!(
        entry["type"].as_str(),
        Some("route_bound" | "route_dropped")
    )
}

pub fn replay_routes(entries: &[serde_json::Value]) -> HashMap<String, String> {
    crate::journal_state::JournalState::replay(entries).routes
}

pub fn snapshot_routes(routes: &HashMap<String, String>) -> serde_json::Value {
    let mut sorted: Vec<(&String, &String)> = routes.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    let mut carried = serde_json::Map::new();
    for (session, route) in sorted {
        carried.insert(session.clone(), serde_json::Value::String(route.clone()));
    }
    serde_json::Value::Object(carried)
}

pub fn folds_claim_entry(entry: &serde_json::Value) -> bool {
    matches!(
        entry["type"].as_str(),
        Some("claim_placed" | "claim_lifted")
    )
}

#[cfg(test)]
pub fn replay_claims(entries: &[serde_json::Value]) -> HashSet<String> {
    crate::journal_state::JournalState::replay(entries).claims
}

pub fn snapshot_claims(claims: &HashSet<String>) -> serde_json::Value {
    let mut sorted: Vec<&String> = claims.iter().collect();
    sorted.sort();
    serde_json::Value::Array(
        sorted
            .into_iter()
            .map(|w| serde_json::Value::String(w.clone()))
            .collect(),
    )
}

pub fn folds_pending_entry(entry: &serde_json::Value) -> bool {
    matches!(
        entry["type"].as_str(),
        Some("next_attach_recorded" | "next_attach_taken")
    )
}

/// Not past `expires_at` at `now` (wall-clock ms, not an Instant): expiry is a
/// journal-time query, so a restart keeps the rest of the TTL.
#[cfg(test)]
pub fn replay_pending(entries: &[serde_json::Value], now: u64) -> HashMap<String, NextAttach> {
    let mut pending = crate::journal_state::JournalState::replay(entries).pending;
    pending.retain(|_, spec| spec.expires_at > now);
    pending
}

pub fn snapshot_pending(pending: &HashMap<String, NextAttach>) -> serde_json::Value {
    let mut sorted: Vec<(&String, &NextAttach)> = pending.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    let mut carried = serde_json::Map::new();
    for (session, spec) in sorted {
        carried.insert(session.clone(), spec.to_json());
    }
    serde_json::Value::Object(carried)
}

pub fn folds_opened_entry(entry: &serde_json::Value) -> bool {
    matches!(
        entry["type"].as_str(),
        Some("workspace_opened" | "workspace_forgotten")
    )
}

#[cfg(test)]
pub fn replay_opened(entries: &[serde_json::Value]) -> HashSet<(String, String)> {
    crate::journal_state::JournalState::replay(entries).opened
}

pub fn snapshot_opened(opened: &HashSet<(String, String)>) -> serde_json::Value {
    let mut sorted: Vec<&(String, String)> = opened.iter().collect();
    sorted.sort();
    serde_json::Value::Array(
        sorted
            .into_iter()
            .map(|(host, workspace)| serde_json::json!({ "host": host, "workspace": workspace }))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewer(route: &str) -> ClientAttach {
        ClientAttach {
            route: route.to_string(),
            client: Some("laptop".to_string()),
            pid: None,
            since: std::time::Instant::now(),
            start: None,
        }
    }

    #[tokio::test]
    async fn detach_viewer_requires_the_exact_route_and_is_idempotent() {
        let book = RouteBook::new();
        let session = "abcd1234-den:one";
        book.add_viewer(session, viewer("/run/x/new.sock")).await;
        book.bind_route(session, "/run/x/new.sock".to_string())
            .await;

        assert!(!book.detach_viewer(session, "/run/x/old.sock").await);
        assert_eq!(
            book.viewer(session).await.map(|viewer| viewer.route),
            Some("/run/x/new.sock".to_string())
        );
        assert_eq!(
            book.route(session).await,
            Some("/run/x/new.sock".to_string())
        );

        assert!(book.detach_viewer(session, "/run/x/new.sock").await);
        assert!(book.viewer(session).await.is_none());
        assert_eq!(book.route(session).await, None);
        assert!(!book.detach_viewer(session, "/run/x/new.sock").await);
    }

    /// `adopt_viewers` and `forget_gone` take `viewers` and `routes` in the
    /// same order, so two of them at once must finish instead of deadlocking.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_two_locks_are_taken_in_one_order() {
        let book = std::sync::Arc::new(RouteBook::new());
        book.add_viewer("abcd1234-den", viewer("/run/x/one.sock"))
            .await;
        book.bind_route("abcd1234-den:one", "/run/x/one.sock".to_string())
            .await;

        let adopter = {
            let book = book.clone();
            tokio::spawn(async move {
                book.adopt_viewers(vec![]).await;
            })
        };
        let sweeper = {
            let book = book.clone();
            tokio::spawn(async move {
                let gone = vec![(
                    "abcd1234-den:gone".to_string(),
                    "/run/x/two.sock".to_string(),
                )];
                book.forget_gone(&gone).await;
            })
        };
        let both = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            adopter.await.unwrap();
            sweeper.await.unwrap();
        })
        .await;
        assert!(
            both.is_ok(),
            "the two lock takers must not wait on each other"
        );
    }

    #[tokio::test]
    async fn route_changes_are_shadowed_to_the_journal() {
        let dir = crate::testutil::unique_dir("route-book-journal");
        let path = dir.join("journal.log");
        let journal = crate::journal::Journal::start(path.clone()).await.unwrap();
        let book = RouteBook::new();
        book.set_journal(journal.clone());
        book.bind_route("abcd1234-den:one", "/run/x/one.sock".to_string())
            .await;
        book.drop_route("/run/x/one.sock").await;
        book.restore_routes(&[(
            "abcd1234-den:two".to_string(),
            "/run/x/two.sock".to_string(),
        )])
        .await;
        journal.flush().await.unwrap();

        let read = den_journal::read_journal(&path).unwrap();
        let kinds: Vec<&str> = read
            .entries
            .iter()
            .map(|e| e["type"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(kinds, vec!["route_bound", "route_dropped", "route_bound"]);
        assert_eq!(
            read.entries[0]["session"].as_str(),
            Some("abcd1234-den:one")
        );
        assert_eq!(read.entries[0]["route"].as_str(), Some("/run/x/one.sock"));
        assert_eq!(
            read.entries[1]["session"].as_str(),
            Some("abcd1234-den:one")
        );
        assert_eq!(read.entries[1]["route"].as_str(), Some("/run/x/one.sock"));
        assert_eq!(
            read.entries[2]["session"].as_str(),
            Some("abcd1234-den:two")
        );
        assert_eq!(read.entries[2]["route"].as_str(), Some("/run/x/two.sock"));
    }

    #[tokio::test]
    async fn forget_gone_and_adopt_viewers_are_shadowed() {
        let dir = crate::testutil::unique_dir("route-book-journal-gone");
        let path = dir.join("journal.log");
        let journal = crate::journal::Journal::start(path.clone()).await.unwrap();
        let book = RouteBook::new();
        book.set_journal(journal.clone());
        let route_dir = crate::testutil::unique_dir("route-book-adopt");
        let route = route_dir.join("one.sock");
        std::fs::write(&route, b"").unwrap();
        let route = route.display().to_string();

        book.adopt_viewers(vec![("abcd1234-den:one".to_string(), viewer(&route))])
            .await;
        book.forget_gone(&[(
            "abcd1234-den:one".to_string(),
            "/run/x/other.sock".to_string(),
        )])
        .await;
        book.forget_gone(&[("abcd1234-den:one".to_string(), route.clone())])
            .await;
        journal.flush().await.unwrap();

        let read = den_journal::read_journal(&path).unwrap();
        let kinds: Vec<&str> = read
            .entries
            .iter()
            .map(|e| e["type"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(
            kinds,
            vec!["route_bound", "route_dropped"],
            "a forget_gone whose route does not match emits nothing"
        );
        assert_eq!(
            read.entries[0]["session"].as_str(),
            Some("abcd1234-den:one")
        );
        assert_eq!(read.entries[0]["route"].as_str(), Some(route.as_str()));
        assert_eq!(
            read.entries[1]["session"].as_str(),
            Some("abcd1234-den:one")
        );
        assert_eq!(read.entries[1]["route"].as_str(), Some(route.as_str()));
        assert!(book.routes_empty().await);
    }

    #[test]
    fn conflicting_owner_classes_for_one_screen_are_not_guessed() {
        let book = RouteBook::new();
        for (host, session, class) in [
            ("one", "abcd1234-den", "den.sone"),
            ("two", "bbbb2222-other", "den.stwo"),
        ] {
            book.add_tab(
                host,
                session,
                LocalTabScreen {
                    workspace: session.to_string(),
                    screen: "0x111".to_string(),
                    owner_class: Some(class.to_string()),
                    pid: None,
                    start: None,
                },
            );
        }
        assert_eq!(book.owner_class_for_screen("0x111"), None);
    }

    #[test]
    fn one_shared_owner_class_remains_available_across_hosts() {
        let book = RouteBook::new();
        for (host, session) in [("one", "abcd1234-den"), ("two", "bbbb2222-other")] {
            book.add_tab(
                host,
                session,
                LocalTabScreen {
                    workspace: session.to_string(),
                    screen: "0x111".to_string(),
                    owner_class: Some("den.sshared".to_string()),
                    pid: None,
                    start: None,
                },
            );
        }
        assert_eq!(
            book.owner_class_for_screen("0x111").as_deref(),
            Some("den.sshared")
        );
    }

    #[test]
    fn replay_folds_bindings_drops_and_snapshots() {
        let entries = vec![
            serde_json::json!({"type": "route_bound", "session": "a", "route": "/x/one"}),
            serde_json::json!({"type": "route_bound", "session": "b", "route": "/x/two"}),
            serde_json::json!({"type": "route_dropped", "session": "a", "route": "/x/one"}),
            serde_json::json!({"type": "route_bound", "session": "a", "route": "/x/three"}),
            serde_json::json!({"type": "route_dropped", "session": "b", "route": "/x/other"}),
        ];
        let routes = replay_routes(&entries);
        assert_eq!(routes.len(), 2);
        assert_eq!(routes.get("a").map(String::as_str), Some("/x/three"));
        assert_eq!(
            routes.get("b").map(String::as_str),
            Some("/x/two"),
            "a drop whose route does not match removes nothing"
        );

        let snapshot = serde_json::json!({
            "type": "snapshot",
            "entries": [],
            "routes": { "c": "/x/four" }
        });
        let mut with_snapshot = vec![snapshot];
        with_snapshot.extend(entries.iter().cloned());
        let routes = replay_routes(&with_snapshot);
        assert_eq!(routes.len(), 3);
        assert_eq!(routes.get("c").map(String::as_str), Some("/x/four"));
        assert_eq!(routes.get("a").map(String::as_str), Some("/x/three"));
        assert_eq!(routes.get("b").map(String::as_str), Some("/x/two"));

        let slice2_snapshot = serde_json::json!({"type": "snapshot", "entries": []});
        let routes = replay_routes(&[slice2_snapshot, entries[0].clone()]);
        assert_eq!(routes.len(), 1);
        assert_eq!(routes.get("a").map(String::as_str), Some("/x/one"));
    }
    #[test]
    fn the_snapshot_round_trips_the_route_set() {
        let mut routes = HashMap::new();
        routes.insert("b".to_string(), "/x/two".to_string());
        routes.insert("a".to_string(), "/x/one".to_string());
        let carried = snapshot_routes(&routes);
        assert_eq!(carried, serde_json::json!({ "a": "/x/one", "b": "/x/two" }));
        let entries = vec![serde_json::json!({
            "type": "snapshot",
            "entries": [],
            "routes": carried
        })];
        assert_eq!(replay_routes(&entries), routes);
        assert!(!folds_route_entry(&entries[0]));
        assert!(folds_route_entry(
            &serde_json::json!({"type": "route_bound"})
        ));
        assert!(folds_route_entry(
            &serde_json::json!({"type": "route_dropped"})
        ));
        assert!(!folds_route_entry(
            &serde_json::json!({"type": "observation"})
        ));
    }

    #[test]
    fn claims_fold_and_round_trip() {
        let entries = vec![
            serde_json::json!({"type": "claim_placed", "workspace": "aaaa1111-den"}),
            serde_json::json!({"type": "claim_placed", "workspace": "bbbb2222-den"}),
            serde_json::json!({"type": "claim_lifted", "workspace": "aaaa1111-den"}),
            serde_json::json!({"type": "claim_lifted", "workspace": "cccc3333-den"}),
        ];
        let claims = replay_claims(&entries);
        assert_eq!(claims, HashSet::from(["bbbb2222-den".to_string()]));

        let carried = snapshot_claims(&claims);
        assert_eq!(carried, serde_json::json!(["bbbb2222-den"]));
        let snapshot = serde_json::json!({
            "type": "snapshot",
            "entries": [],
            "claims": carried
        });
        let mut compacted = vec![snapshot];
        compacted.push(serde_json::json!({"type": "claim_placed", "workspace": "dddd4444-den"}));
        compacted.push(serde_json::json!({"type": "claim_lifted", "workspace": "bbbb2222-den"}));
        assert_eq!(
            replay_claims(&compacted),
            HashSet::from(["dddd4444-den".to_string()]),
            "the snapshot carries the folded claims and later entries apply on top"
        );

        let slice2_snapshot = serde_json::json!({"type": "snapshot", "entries": []});
        assert_eq!(
            replay_claims(&[slice2_snapshot, entries[0].clone()]),
            HashSet::from(["aaaa1111-den".to_string()]),
            "a snapshot without claims leaves the fold to the entries after it"
        );
        assert!(folds_claim_entry(&entries[0]));
        assert!(folds_claim_entry(&entries[2]));
        assert!(!folds_claim_entry(
            &serde_json::json!({"type": "observation"})
        ));
        assert!(!folds_claim_entry(&serde_json::json!({"type": "snapshot"})));
    }

    fn recorded(session: &str, expires_at: u64) -> serde_json::Value {
        serde_json::json!({
            "type": "next_attach_recorded",
            "session": session,
            "dir": "/home/p/x",
            "argv": ["lazygit"],
            "labels": ["kind=tab", "tab=lazygit"],
            "env": [["DEN_WORKSPACE", "abcd1234-den"]],
            "expires_at": expires_at,
        })
    }

    #[test]
    fn pending_attaches_fold_take_and_expire() {
        let now = 1_000u64;
        let entries = vec![
            recorded("aaaa1111-den:vibe", now + 100),
            recorded("bbbb2222-den:vibe", now + 100),
            serde_json::json!({"type": "next_attach_taken", "session": "aaaa1111-den:vibe"}),
            recorded("cccc3333-den:vibe", now - 1),
            recorded("bbbb2222-den:vibe", now + 200),
        ];
        let pending = replay_pending(&entries, now);
        assert_eq!(pending.len(), 1, "taken and expired attaches drop out");
        let spec = pending.get("bbbb2222-den:vibe").expect("the live one");
        assert_eq!(spec.argv, vec!["lazygit".to_string()]);
        assert_eq!(spec.dir, Some(PathBuf::from("/home/p/x")));
        assert_eq!(
            spec.labels,
            vec!["kind=tab".to_string(), "tab=lazygit".to_string()]
        );
        assert_eq!(
            spec.env,
            vec![("DEN_WORKSPACE".to_string(), "abcd1234-den".to_string())]
        );
        assert_eq!(spec.expires_at, now + 200, "the latest recording wins");

        let carried = snapshot_pending(&pending);
        let snapshot = serde_json::json!({
            "type": "snapshot",
            "entries": [],
            "pending": carried
        });
        let mut compacted = vec![snapshot];
        compacted.push(recorded("dddd4444-den:vibe", now + 300));
        let after = replay_pending(&compacted, now);
        assert_eq!(after.len(), 2);
        assert_eq!(
            after.get("bbbb2222-den:vibe").map(|s| s.expires_at),
            Some(now + 200),
            "the snapshot carries the folded pending attaches"
        );
        assert_eq!(
            replay_pending(&compacted, now + 250).len(),
            1,
            "expiry is answered against journal time at the replay"
        );

        let slice2_snapshot = serde_json::json!({"type": "snapshot", "entries": []});
        assert_eq!(
            replay_pending(&[slice2_snapshot, entries[0].clone()], now).len(),
            1,
            "a snapshot without pending leaves the fold to the entries after it"
        );
        assert!(folds_pending_entry(&entries[0]));
        assert!(folds_pending_entry(&entries[2]));
        assert!(!folds_pending_entry(
            &serde_json::json!({"type": "observation"})
        ));
    }

    #[tokio::test]
    async fn claims_and_pending_attaches_are_shadowed_and_survive_a_restart() {
        let dir = crate::testutil::unique_dir("route-book-claim-restart");
        let path = dir.join("journal.log");
        let journal = crate::journal::Journal::start(path.clone()).await.unwrap();
        let book = RouteBook::new();
        book.set_journal(journal.clone());
        book.mark_claimed("aaaa1111-den").await;
        book.mark_claimed("bbbb2222-den").await;
        assert!(book.lift_claim("aaaa1111-den").await);
        assert!(!book.lift_claim("cccc3333-den").await);
        book.add_pending(
            "bbbb2222-den:vibe",
            NextAttach::new(
                Some(PathBuf::from("/home/p/x")),
                vec!["lazygit".to_string()],
                vec!["kind=tab".to_string()],
                vec![("DEN_WORKSPACE".to_string(), "bbbb2222-den".to_string())],
            ),
        );
        assert!(book.take_pending("bbbb2222-den:vibe").is_some());
        book.add_pending(
            "bbbb2222-den:vibe",
            NextAttach::new(
                Some(PathBuf::from("/home/p/x")),
                vec!["lazygit".to_string()],
                vec!["kind=tab".to_string()],
                Vec::new(),
            ),
        );
        journal.flush().await.unwrap();

        let read = den_journal::read_journal(&path).unwrap();
        let kinds: Vec<&str> = read
            .entries
            .iter()
            .map(|e| e["type"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(
            kinds,
            vec![
                "claim_placed",
                "claim_placed",
                "claim_lifted",
                "next_attach_recorded",
                "next_attach_taken",
                "next_attach_recorded"
            ],
            "a lift of nothing and a duplicate mark emit nothing"
        );
        assert_eq!(read.entries[0]["workspace"].as_str(), Some("aaaa1111-den"));
        let recorded = &read.entries[3];
        assert_eq!(recorded["session"].as_str(), Some("bbbb2222-den:vibe"));
        assert!(recorded["expires_at"].as_u64().is_some());
        assert_eq!(recorded["argv"], serde_json::json!(["lazygit"]));
        drop(book);
        drop(journal);

        let journal = crate::journal::Journal::start(path.clone()).await.unwrap();
        let book = RouteBook::new();
        book.set_journal(journal.clone());
        assert!(
            !book.is_claimed("aaaa1111-den").await,
            "the lifted claim stays lifted"
        );
        assert!(
            book.is_claimed("bbbb2222-den").await,
            "the claim survives the restart"
        );
        let spec = book
            .take_pending("bbbb2222-den:vibe")
            .expect("the pending attach was rebuilt from the journal");
        assert_eq!(spec.argv, vec!["lazygit".to_string()]);
        assert_eq!(spec.dir, Some(PathBuf::from("/home/p/x")));
        assert!(book.take_pending("bbbb2222-den:vibe").is_none());
    }

    #[tokio::test]
    async fn opened_workspaces_are_shadowed_and_survive_a_restart() {
        let dir = crate::testutil::unique_dir("route-book-opened-restart");
        let path = dir.join("journal.log");
        let journal = crate::journal::Journal::start(path.clone()).await.unwrap();
        let book = RouteBook::new();
        book.set_journal(journal.clone());
        book.mark_opened("testhost", "aaaa1111-den");
        book.mark_opened("testhost", "aaaa1111-den");
        book.mark_opened("testhost", "bbbb2222-den");
        book.forget_opened("testhost", "bbbb2222-den");
        book.forget_opened("testhost", "bbbb2222-den");
        journal.flush().await.unwrap();

        let read = den_journal::read_journal(&path).unwrap();
        let kinds: Vec<&str> = read
            .entries
            .iter()
            .map(|e| e["type"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(
            kinds,
            vec![
                "workspace_opened",
                "workspace_opened",
                "workspace_forgotten"
            ],
            "a duplicate mark and a forget of nothing emit nothing"
        );
        assert_eq!(read.entries[0]["host"].as_str(), Some("testhost"));
        assert_eq!(read.entries[0]["workspace"].as_str(), Some("aaaa1111-den"));
        assert_eq!(read.entries[2]["workspace"].as_str(), Some("bbbb2222-den"));
        drop(book);
        drop(journal);

        let journal = crate::journal::Journal::start(path.clone()).await.unwrap();
        let book = RouteBook::new();
        book.set_journal(journal.clone());
        assert!(
            book.is_opened("testhost", "aaaa1111-den"),
            "the opened workspace survives the restart"
        );
        assert!(
            !book.is_opened("testhost", "bbbb2222-den"),
            "the forgotten workspace stays forgotten"
        );
        assert!(!book.is_opened("otherhost", "aaaa1111-den"));
    }

    #[test]
    fn opened_fold_and_snapshot_round_trip() {
        let entries = vec![
            serde_json::json!({"type": "workspace_opened", "host": "h", "workspace": "aaaa1111-den"}),
            serde_json::json!({"type": "workspace_opened", "host": "h", "workspace": "bbbb2222-den"}),
            serde_json::json!({"type": "workspace_opened", "host": "g", "workspace": "aaaa1111-den"}),
            serde_json::json!({"type": "workspace_forgotten", "host": "h", "workspace": "bbbb2222-den"}),
            serde_json::json!({"type": "workspace_forgotten", "host": "h", "workspace": "cccc3333-den"}),
        ];
        let opened = replay_opened(&entries);
        assert_eq!(
            opened,
            HashSet::from([
                ("h".to_string(), "aaaa1111-den".to_string()),
                ("g".to_string(), "aaaa1111-den".to_string()),
            ])
        );

        let carried = snapshot_opened(&opened);
        let snapshot = serde_json::json!({
            "type": "snapshot",
            "entries": [],
            "opened": carried
        });
        let mut compacted = vec![snapshot];
        compacted.push(serde_json::json!({"type": "workspace_opened", "host": "h", "workspace": "dddd4444-den"}));
        compacted.push(serde_json::json!({"type": "workspace_forgotten", "host": "g", "workspace": "aaaa1111-den"}));
        assert_eq!(
            replay_opened(&compacted),
            HashSet::from([
                ("h".to_string(), "aaaa1111-den".to_string()),
                ("h".to_string(), "dddd4444-den".to_string()),
            ]),
            "the snapshot carries the folded set and later entries apply on top"
        );

        let slice2_snapshot = serde_json::json!({"type": "snapshot", "entries": []});
        assert_eq!(
            replay_opened(&[slice2_snapshot, entries[0].clone()]),
            HashSet::from([("h".to_string(), "aaaa1111-den".to_string())]),
            "a snapshot without opened leaves the fold to the entries after it"
        );
        assert!(folds_opened_entry(&entries[0]));
        assert!(folds_opened_entry(&entries[3]));
        assert!(!folds_opened_entry(
            &serde_json::json!({"type": "observation"})
        ));
        assert!(!folds_opened_entry(
            &serde_json::json!({"type": "snapshot"})
        ));
    }

    #[test]
    fn an_expired_pending_attach_is_not_taken() {
        let book = RouteBook::new();
        let mut spec = NextAttach::new(
            Some(PathBuf::from("/home/p/x")),
            vec!["lazygit".to_string()],
            Vec::new(),
            Vec::new(),
        );
        spec.expires_at = 1;
        book.add_pending("abcd1234-den:vibe", spec);
        assert!(
            book.take_pending("abcd1234-den:vibe").is_none(),
            "an attach past its expires_at is answered as absent"
        );
    }

    #[test]
    fn the_op_budget_is_separate_from_the_screen_budget() {
        let book = RouteBook::new();
        for _ in 0..CLIENT_BUDGET {
            book.charge_host_screen_budget("panda@host", 1).unwrap();
        }
        assert!(
            book.charge_host_screen_budget("panda@host", 1).is_err(),
            "the screen budget is exhausted"
        );
        for _ in 0..CLIENT_OP_BUDGET {
            book.charge_host_op_budget("panda@host", 1).unwrap();
        }
        assert!(
            book.charge_host_op_budget("panda@host", 1).is_err(),
            "the op budget is exhausted"
        );
        assert!(
            book.charge_host_op_budget("panda@other", 1).is_ok(),
            "budgets are per host"
        );
    }
}
