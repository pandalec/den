use super::remote_driven::{
    CLIENT_BUDGET, ClientAttach, LocalTabSurface, MAX_VIEWERS, NextAttach, PENDING_TTL, member_name,
};
use super::*;
use std::collections::{HashMap, HashSet, VecDeque};

/// Everything den knows about the screens on both ends of a route: which
/// session is drawn where, who views it, which projects this dend opened,
/// and the sockets the two sides talk over.
///
/// Lock order: `tab_viewers` before `session_routes`, never the other way round.
pub struct RouteBook {
    session_routes: tokio::sync::Mutex<HashMap<String, String>>,
    tab_viewers: tokio::sync::Mutex<HashMap<String, ClientAttach>>,
    taken_back: tokio::sync::Mutex<HashSet<String>>,
    pending: std::sync::Mutex<HashMap<String, NextAttach>>,
    opened: std::sync::Mutex<HashSet<(String, String)>>,
    host_tab_surfaces: std::sync::Mutex<HashMap<(String, String), LocalTabSurface>>,
    client_sockets: std::sync::Mutex<HashMap<String, PathBuf>>,
    client_bind: tokio::sync::Mutex<()>,
    client_budget: std::sync::Mutex<HashMap<String, VecDeque<std::time::Instant>>>,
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
            taken_back: tokio::sync::Mutex::new(HashSet::new()),
            pending: std::sync::Mutex::new(HashMap::new()),
            opened: std::sync::Mutex::new(HashSet::new()),
            host_tab_surfaces: std::sync::Mutex::new(HashMap::new()),
            client_sockets: std::sync::Mutex::new(HashMap::new()),
            client_bind: tokio::sync::Mutex::new(()),
            client_budget: std::sync::Mutex::new(HashMap::new()),
        }
    }

    pub async fn route(&self, session: &str) -> Option<String> {
        self.session_routes.lock().await.get(session).cloned()
    }

    pub async fn route_paths(&self) -> Vec<String> {
        self.session_routes.lock().await.values().cloned().collect()
    }

    pub async fn bind_route(&self, session: &str, route: String, save: Option<&Path>) {
        let mut routes = self.session_routes.lock().await;
        routes.insert(session.to_string(), route);
        save_routes(save, &routes);
        drop(routes);
    }

    pub async fn drop_route(&self, route: &str, save: Option<&Path>) {
        let mut routes = self.session_routes.lock().await;
        routes.retain(|_, r| r != route);
        save_routes(save, &routes);
        drop(routes);
    }

    /// Puts back the routes of the tabs that are still attached, so a client
    /// keeps its clipboard and its routed opens across a restart of this
    /// dend.
    pub async fn restore_routes(&self, kept: &[(String, String)], save: Option<&Path>) {
        let mut routes = self.session_routes.lock().await;
        for (session, route) in kept {
            routes.insert(session.clone(), route.clone());
        }
        save_routes(save, &routes);
        drop(routes);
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

    /// Forgets viewers whose attach is gone, and their routes.
    pub async fn forget_gone(&self, gone: &[(String, String)], save: Option<&Path>) {
        let mut viewers = self.tab_viewers.lock().await;
        let mut routes = self.session_routes.lock().await;
        for (session, route) in gone {
            viewers.remove(session);
            if routes.get(session) == Some(route) {
                routes.remove(session);
            }
        }
        save_routes(save, &routes);
        drop(routes);
        drop(viewers);
    }

    /// Takes back the viewers and routes of the screens a restart of this
    /// dend forgot: their tabs are still attached and their wrappers never
    /// ask again.
    pub async fn adopt_viewers(&self, found: Vec<(String, ClientAttach)>, save: Option<&Path>) {
        let mut viewers = self.tab_viewers.lock().await;
        let mut routes = self.session_routes.lock().await;
        for (session, viewer) in found {
            if viewers.len() >= MAX_VIEWERS {
                return;
            }
            if viewers.contains_key(&session) {
                continue;
            }
            // A forward the client's ssh kept alive answers; one it took down
            // left nothing behind.
            if !viewer.route.is_empty() && Path::new(&viewer.route).exists() {
                routes.insert(session.clone(), viewer.route.clone());
            }
            viewers.insert(session, viewer);
        }
        save_routes(save, &routes);
        drop(routes);
        drop(viewers);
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

    /// The project was taken over on this machine: a tab of it that attaches
    /// again is refused.
    pub async fn mark_taken_back(&self, project: &str) {
        self.taken_back.lock().await.insert(project.to_string());
    }

    pub async fn is_taken_back(&self, project: &str) -> bool {
        self.taken_back.lock().await.contains(project)
    }

    /// Lifts the take-over mark; `false` when there was none.
    pub async fn lift_taken_back(&self, project: &str) -> bool {
        self.taken_back.lock().await.remove(project)
    }

    #[cfg(test)]
    pub async fn taken_back_empty(&self) -> bool {
        self.taken_back.lock().await.is_empty()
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

    pub fn add_tab(&self, host: &str, session: &str, tab: LocalTabSurface) {
        self.host_tab_surfaces
            .lock_or_recover()
            .insert((host.to_string(), session.to_string()), tab);
    }

    pub fn forget_tab(&self, host: &str, session: &str) {
        self.host_tab_surfaces
            .lock_or_recover()
            .remove(&(host.to_string(), session.to_string()));
    }

    pub fn has_tab(&self, host: &str, session: &str) -> bool {
        self.host_tab_surfaces
            .lock_or_recover()
            .contains_key(&(host.to_string(), session.to_string()))
    }

    pub fn drop_project_tabs(&self, host: &str, project: &str) {
        self.host_tab_surfaces
            .lock_or_recover()
            .retain(|(h, _), tab| !(h == host && tab.project == project));
    }

    /// Takes the pid of every tab of `project`, and forgets them.
    pub fn take_project_tabs(&self, host: &str, project: &str) -> Vec<(String, u32)> {
        let mut tabs = self.host_tab_surfaces.lock_or_recover();
        let mine: Vec<(String, u32)> = tabs
            .iter()
            .filter(|((h, _), tab)| h == host && tab.project == project)
            .filter_map(|((_, session), tab)| Some((session.clone(), tab.pid?)))
            .collect();
        tabs.retain(|(h, _), tab| !(h == host && tab.project == project));
        mine
    }

    pub fn project_surface(&self, host: &str, project: &str) -> Option<String> {
        self.host_tab_surfaces
            .lock_or_recover()
            .iter()
            .find(|((h, _), tab)| h == host && tab.project == project)
            .map(|(_, tab)| tab.surface.clone())
    }

    pub fn session_surface(&self, host: &str, session: &str) -> Option<String> {
        self.host_tab_surfaces
            .lock_or_recover()
            .get(&(host.to_string(), session.to_string()))
            .map(|tab| tab.surface.clone())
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

    /// At most `CLIENT_BUDGET` tabs or windows per host per minute: a
    /// compromised host cannot flood this screen.
    pub fn charge_host_window_budget(&self, host: &str, cost: usize) -> Result<(), ApiError> {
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
                format!("{host} asked for too many windows; try again in a minute"),
            ));
        }
        spent.extend(std::iter::repeat_n(now, cost));
        drop(budgets);
        Ok(())
    }
}

fn save_routes(path: Option<&Path>, routes: &HashMap<String, String>) {
    let Some(path) = path else {
        return;
    };
    let mut text = String::new();
    for (session, route) in routes {
        if session.contains('\t') || route.contains('\n') {
            continue;
        }
        text.push_str(session);
        text.push('\t');
        text.push_str(route);
        text.push('\n');
    }
    if let Err(e) = std::fs::write(path, text) {
        tracing::warn!("routes not written to {}: {e}", path.display());
    }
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
        book.bind_route("abcd1234-den:one", "/run/x/one.sock".to_string(), None)
            .await;

        let adopter = {
            let book = book.clone();
            tokio::spawn(async move {
                book.adopt_viewers(vec![], None).await;
            })
        };
        let sweeper = {
            let book = book.clone();
            tokio::spawn(async move {
                let gone = vec![(
                    "abcd1234-den:gone".to_string(),
                    "/run/x/two.sock".to_string(),
                )];
                book.forget_gone(&gone, None).await;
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
}
