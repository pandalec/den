use super::remote_driven::{
    CLIENT_BUDGET, ClientAttach, LocalTabScreen, MAX_VIEWERS, NextAttach, PENDING_TTL, member_name,
};
use super::*;
use std::collections::{HashMap, HashSet, VecDeque};

/// Everything den knows about the screens on both ends of a route: which
/// session is drawn where, who views it, which workspaces this dend opened,
/// and the sockets the two sides talk over.
///
/// Lock order: `tab_viewers` before `session_routes`, never the other way round.
pub struct RouteBook {
    session_routes: tokio::sync::Mutex<HashMap<String, String>>,
    tab_viewers: tokio::sync::Mutex<HashMap<String, ClientAttach>>,
    claimed: tokio::sync::Mutex<HashSet<String>>,
    pending: std::sync::Mutex<HashMap<String, NextAttach>>,
    opened: std::sync::Mutex<HashSet<(String, String)>>,
    host_tab_screens: std::sync::Mutex<HashMap<(String, String), LocalTabScreen>>,
    client_sockets: std::sync::Mutex<HashMap<String, PathBuf>>,
    client_bind: tokio::sync::Mutex<()>,
    client_budget: std::sync::Mutex<HashMap<String, VecDeque<std::time::Instant>>>,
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
            claimed: tokio::sync::Mutex::new(HashSet::new()),
            pending: std::sync::Mutex::new(HashMap::new()),
            opened: std::sync::Mutex::new(HashSet::new()),
            host_tab_screens: std::sync::Mutex::new(HashMap::new()),
            client_sockets: std::sync::Mutex::new(HashMap::new()),
            client_bind: tokio::sync::Mutex::new(()),
            client_budget: std::sync::Mutex::new(HashMap::new()),
            journal: std::sync::Mutex::new(None),
        }
    }

    pub fn set_journal(&self, journal: crate::journal::Journal) {
        *self.journal.lock_or_recover() = Some(journal);
    }

    fn shadow(&self, kind: &str, payload: serde_json::Value) {
        if let Some(journal) = self.journal.lock_or_recover().as_ref() {
            journal.append(kind, payload);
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
        self.shadow(
            "route_bound",
            serde_json::json!({ "session": session, "route": route }),
        );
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
            self.shadow(
                "route_dropped",
                serde_json::json!({ "session": session, "route": route }),
            );
        }
    }

    /// Puts back the routes of the tabs that are still attached, so a client
    /// keeps its clipboard and its routed opens across a restart of this
    /// dend.
    pub async fn restore_routes(&self, kept: &[(String, String)]) {
        let mut routes = self.session_routes.lock().await;
        for (session, route) in kept {
            routes.insert(session.clone(), route.clone());
        }
        drop(routes);
        for (session, route) in kept {
            self.shadow(
                "route_bound",
                serde_json::json!({ "session": session, "route": route }),
            );
        }
    }

    /// Appends `route_dropped` for routes recovery found dead, even when
    /// this boot's memory never held them: they came out of the journal.
    pub async fn journal_dropped_routes(&self, dropped: &[(String, String)]) {
        for (session, route) in dropped {
            self.shadow(
                "route_dropped",
                serde_json::json!({ "session": session, "route": route }),
            );
        }
    }

    /// The routes of the sessions of `project`, once each.
    pub async fn routes_of(&self, project: &str) -> Vec<String> {
        let mut routes: Vec<String> = self
            .session_routes
            .lock()
            .await
            .iter()
            .filter(|(session, _)| member_name(session, project))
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

    pub async fn viewers_of(&self, project: &str) -> Vec<(String, ClientAttach)> {
        let mut sessions: Vec<(String, ClientAttach)> = self
            .viewers()
            .await
            .into_iter()
            .filter(|(session, _)| member_name(session, project))
            .collect();
        sessions.sort_by(|a, b| a.0.cmp(&b.0));
        sessions
    }

    pub async fn has_viewer_of(&self, project: &str) -> bool {
        self.tab_viewers
            .lock()
            .await
            .keys()
            .any(|session| member_name(session, project))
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

    /// Takes the route and the viewer of an ending session out of the book; the
    /// cascade appends their journal entries itself, so this shadows nothing.
    pub async fn take_end_state(&self, session: &str) -> (Option<String>, Option<ClientAttach>) {
        let mut viewers = self.tab_viewers.lock().await;
        let mut routes = self.session_routes.lock().await;
        let viewer = viewers.remove(session);
        let route = routes.remove(session);
        (route, viewer)
    }

    /// Forgets viewers whose attach is gone, and their routes.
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
            self.shadow(
                "route_dropped",
                serde_json::json!({ "session": session, "route": route }),
            );
        }
    }

    /// Recovers the viewers and routes of the screens a restart of this
    /// dend forgot: their tabs are still attached and their wrappers never
    /// ask again.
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
                // A forward the client's ssh kept alive answers; one it took down
                // left nothing behind.
                if !viewer.route.is_empty() && Path::new(&viewer.route).exists() {
                    routes.insert(session.clone(), viewer.route.clone());
                    bound.push((session.clone(), viewer.route.clone()));
                }
                viewers.insert(session, viewer);
            }
        }
        for (session, route) in bound {
            self.shadow(
                "route_bound",
                serde_json::json!({ "session": session, "route": route }),
            );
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

    /// The workspace is claimed on this machine: a tab of it that attaches
    /// from a client screen is refused.
    pub async fn mark_claimed(&self, project: &str) {
        self.claimed.lock().await.insert(project.to_string());
    }

    pub async fn is_claimed(&self, project: &str) -> bool {
        self.claimed.lock().await.contains(project)
    }

    /// Lifts the claim mark; `false` when there was none.
    pub async fn lift_claim(&self, project: &str) -> bool {
        self.claimed.lock().await.remove(project)
    }

    #[cfg(test)]
    pub async fn claimed_empty(&self) -> bool {
        self.claimed.lock().await.is_empty()
    }

    pub fn add_pending(&self, session: &str, spec: NextAttach) {
        let mut pending = self.pending.lock_or_recover();
        pending.retain(|_, p| p.at.elapsed() < PENDING_TTL);
        pending.insert(session.to_string(), spec);
    }

    pub fn take_pending(&self, session: &str) -> Option<NextAttach> {
        let mut pending = self.pending.lock_or_recover();
        pending.retain(|_, p| p.at.elapsed() < PENDING_TTL);
        pending.remove(session)
    }

    pub fn mark_opened(&self, host: &str, project: &str) {
        self.opened
            .lock_or_recover()
            .insert((host.to_string(), project.to_string()));
    }

    pub fn is_opened(&self, host: &str, project: &str) -> bool {
        self.opened
            .lock_or_recover()
            .contains(&(host.to_string(), project.to_string()))
    }

    pub fn forget_opened(&self, host: &str, project: &str) {
        self.opened
            .lock_or_recover()
            .remove(&(host.to_string(), project.to_string()));
    }

    pub fn add_tab(&self, host: &str, session: &str, tab: LocalTabScreen) {
        self.host_tab_screens
            .lock_or_recover()
            .insert((host.to_string(), session.to_string()), tab);
    }

    pub fn forget_tab(&self, host: &str, session: &str) {
        self.host_tab_screens
            .lock_or_recover()
            .remove(&(host.to_string(), session.to_string()));
    }

    pub fn has_tab(&self, host: &str, session: &str) -> bool {
        self.host_tab_screens
            .lock_or_recover()
            .contains_key(&(host.to_string(), session.to_string()))
    }

    pub fn drop_project_tabs(&self, host: &str, project: &str) {
        self.host_tab_screens
            .lock_or_recover()
            .retain(|(h, _), tab| !(h == host && tab.project == project));
    }

    /// Takes the pid of every tab of `project`, and forgets them.
    pub fn take_project_tabs(&self, host: &str, project: &str) -> Vec<(String, u32)> {
        let mut tabs = self.host_tab_screens.lock_or_recover();
        let mine: Vec<(String, u32)> = tabs
            .iter()
            .filter(|((h, _), tab)| h == host && tab.project == project)
            .filter_map(|((_, session), tab)| Some((session.clone(), tab.pid?)))
            .collect();
        tabs.retain(|(h, _), tab| !(h == host && tab.project == project));
        mine
    }

    pub fn project_screen(&self, host: &str, project: &str) -> Option<String> {
        self.host_tab_screens
            .lock_or_recover()
            .iter()
            .find(|((h, _), tab)| h == host && tab.project == project)
            .map(|(_, tab)| tab.screen.clone())
    }

    pub fn session_screen(&self, host: &str, session: &str) -> Option<String> {
        self.host_tab_screens
            .lock_or_recover()
            .get(&(host.to_string(), session.to_string()))
            .map(|tab| tab.screen.clone())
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

    /// At most `CLIENT_BUDGET` tabs or screens per host per minute: a
    /// compromised host cannot flood this screen.
    pub fn charge_host_screen_budget(&self, host: &str, cost: usize) -> Result<(), ApiError> {
        let mut budgets = self.client_budget.lock_or_recover();
        let spent = budgets.entry(host.to_string()).or_default();
        let now = std::time::Instant::now();
        while spent
            .front()
            .is_some_and(|at| now.duration_since(*at) > Duration::from_secs(60))
        {
            spent.pop_front();
        }
        if spent.len() + cost > CLIENT_BUDGET {
            return Err(ApiError::new(
                ErrorCode::Io,
                format!("{host} asked for too many screens; try again in a minute"),
            ));
        }
        spent.extend(std::iter::repeat_n(now, cost));
        drop(budgets);
        Ok(())
    }
}

pub fn folds_route_entry(entry: &serde_json::Value) -> bool {
    matches!(
        entry["type"].as_str(),
        Some("route_bound" | "route_dropped")
    )
}

/// A snapshot line carries the whole set in `routes`; one without that
/// field (a slice-2 snapshot) leaves the set alone.
pub fn replay_routes(entries: &[serde_json::Value]) -> HashMap<String, String> {
    let mut routes: HashMap<String, String> = HashMap::new();
    for entry in entries {
        match entry["type"].as_str() {
            Some("route_bound") => {
                let (Some(session), Some(route)) =
                    (entry["session"].as_str(), entry["route"].as_str())
                else {
                    continue;
                };
                routes.insert(session.to_string(), route.to_string());
            }
            Some("route_dropped") => {
                let Some(session) = entry["session"].as_str() else {
                    continue;
                };
                match entry["route"].as_str() {
                    Some(route) => {
                        if routes.get(session).map(String::as_str) == Some(route) {
                            routes.remove(session);
                        }
                    }
                    None => {
                        routes.remove(session);
                    }
                }
            }
            Some("snapshot") => {
                if let Some(carried) = entry["routes"].as_object() {
                    routes = carried
                        .iter()
                        .filter_map(|(session, route)| {
                            route
                                .as_str()
                                .map(|route| (session.clone(), route.to_string()))
                        })
                        .collect();
                }
            }
            _ => {}
        }
    }
    routes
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

        let read = den_protocol::journal::read_journal(&path).unwrap();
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

        let read = den_protocol::journal::read_journal(&path).unwrap();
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
}
