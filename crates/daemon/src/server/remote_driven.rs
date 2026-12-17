//! Remote-driven mode: a host that runs den is used from this machine. The
//! host dend decides (projects, tools, config); this dend only draws the
//! windows and tabs (docs/protocol.md, Remote-driven mode).
//!
//! Local surfaces of remote tabs are never read from a remote session's
//! environment (that value is absent, or a stale id of another screen): the
//! tab wrapper `den remote-attach` registers its own.

use super::support::{check_host, local_dir, remote_error};
use super::*;
use crate::remote::{DenProbe, RouteForward, ssh_tab_argv};
use den_protocol::ClientRequest;

const PROBE_TTL: Duration = Duration::from_secs(30);
/// A relayed status is only recorded on the other screen, so an answer that
/// takes this long is stale anyway.
const RELAY_REPLY_WITHIN: Duration = Duration::from_secs(5);
const PENDING_TTL: Duration = Duration::from_secs(60);
/// More members than this in one request is not a project.
const MAX_MEMBERS: usize = 32;
/// Tabs and windows one host may open here per minute.
const CLIENT_BUDGET: usize = 60;
/// A client's ssh is the shell, sshd-session and sshd above the attach.
const ANCESTOR_DEPTH: usize = 4;

/// A client screen that shows one of this host's sessions: the connection it
/// attached through (its `den attach-session`, which became the `zmx attach`),
/// and its name for listings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Viewer {
    pub route: String,
    pub client: Option<String>,
    pub pid: Option<u32>,
    /// When it was recorded: until the attach-session process has exec'd
    /// into `zmx attach`, its command line says otherwise.
    pub since: std::time::Instant,
    /// Start time of that process (`/proc/<pid>/stat` field 22): a reused
    /// pid is a different process.
    pub start: Option<u64>,
}

impl Viewer {
    /// Whether the recorded process still is this session's `zmx attach`.
    fn is_live(&self, session: &str) -> bool {
        match (self.pid, self.start) {
            (Some(pid), Some(start)) => {
                proc_start(pid) == Some(start) && is_zmx_attach(pid, session)
            }
            _ => false,
        }
    }
}

/// The start time of `pid` in clock ticks since boot.
fn proc_start(pid: u32) -> Option<u64> {
    proc_start_in(std::path::Path::new("/proc"), pid)
}

fn proc_start_in(root: &std::path::Path, pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(root.join(pid.to_string()).join("stat")).ok()?;
    // The command name may hold spaces and parentheses: fields start after
    // the last ')'. Field 22 is the 20th after the state (field 3).
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

/// A client name is shown in listings: keep it to plain host-name characters.
pub(super) fn clean_client(client: Option<String>) -> Option<String> {
    client.map(|c| c.trim().to_string()).filter(|c| {
        !c.is_empty()
            && c.len() <= 64
            && c.chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    })
}

/// How long a wrapper this dend spawned counts as drawing its session: long
/// enough for a panel refresh, short enough that a tab that died comes back.
const SPAWNED_STILL_DRAWN: std::time::Duration = std::time::Duration::from_secs(120);

/// The local surface of one tab of a remote project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RemoteTab {
    pub project: String,
    pub surface: String,
    pub pid: Option<u32>,
}

/// What the next `attach-session` of a name starts: the host's own answer
/// to a routed `den tool` / `den open`, so only the name crosses the route.
pub(super) struct PendingSpec {
    dir: Option<PathBuf>,
    argv: Vec<String>,
    labels: Vec<String>,
    env: Vec<(String, String)>,
    at: std::time::Instant,
}

/// Why a routed action could not be drawn on the client screen.
#[derive(Debug)]
pub(super) enum RouteFail {
    /// Nobody listens on the route and nothing was sent: that screen's dend
    /// is gone (a restart, say), so one retry after a moment may find it.
    Unreachable(String),
    /// The request was sent and the screen closed without answering.
    Gone(String),
    /// No answer in time. The screen may only be asleep: a session it still
    /// views keeps its route and nothing is drawn here.
    Down(String),
    /// Not a routable request after all (a remote path, say).
    Local,
    Api(ApiError),
}

impl RouteFail {
    pub(super) fn reason(&self) -> &str {
        match self {
            RouteFail::Unreachable(why) | RouteFail::Gone(why) | RouteFail::Down(why) => why,
            RouteFail::Local => "not routable",
            RouteFail::Api(error) => &error.message,
        }
    }
}

impl From<ApiError> for RouteFail {
    fn from(error: ApiError) -> Self {
        RouteFail::Api(error)
    }
}

/// What a unix socket path is: served, free, or something we cannot tell
/// apart from served within the deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SocketState {
    /// Someone listens there.
    Live,
    /// Nothing listens: the file is stale, or was never there.
    Free,
    /// The probe did not finish. Treated as live: never take a socket from a
    /// daemon that may be serving it.
    Unknown,
}

impl SocketState {
    fn is_free(self) -> bool {
        self == SocketState::Free
    }
}

/// Probes `path` without blocking the daemon: a connect to a socket whose
/// backlog is full waits forever, and an upgrade must not look like a hang.
async fn socket_state(path: &Path) -> SocketState {
    let path = path.to_path_buf();
    let probe = tokio::task::spawn_blocking(move || match std::os::unix::net::UnixStream::connect(
        &path,
    ) {
        Ok(_) => SocketState::Live,
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            SocketState::Free
        }
        Err(_) => SocketState::Unknown,
    });
    match tokio::time::timeout(Duration::from_millis(500), probe).await {
        Ok(Ok(state)) => state,
        _ => SocketState::Unknown,
    }
}

/// Binds `path` for this user only. The file in the way is probed here, right
/// before it is replaced: a socket another daemon serves is an error, since
/// taking it would send routes to the wrong dend, and a probe from before
/// that daemon bound it would unlink a socket that is in use.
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

/// The socket files in `dir` that a tab's ssh or this dend left behind:
/// nothing serves them, `keep` does not name them, and this user owns them.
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

/// Whether `session` is the project session or one of its `project:tool`
/// sessions, judged by name alone (the only thing a route carries).
pub(super) fn member_name(session: &str, project: &str) -> bool {
    session == project
        || session
            .strip_prefix(project)
            .is_some_and(|rest| rest.starts_with(':') && rest.len() > 1)
}

/// One session name, nothing that could reach a path, option or terminal.
/// `ssh-newproject-<digits>`: the tab `den ssh` opens to pick a new project.
fn is_new_project_session(name: &str) -> bool {
    name.strip_prefix("ssh-newproject-")
        .is_some_and(|pid| !pid.is_empty() && pid.chars().all(|c| c.is_ascii_digit()))
}

pub(super) fn check_session_name(name: &str) -> Result<(), ApiError> {
    if den_protocol::zmx::session_socket(name).is_none()
        || name.starts_with('-')
        || name.len() > 200
        || name.chars().any(|c| c.is_control())
    {
        return Err(ApiError::new(
            ErrorCode::InvalidArgument,
            format!("invalid session name {name:?}"),
        ));
    }
    Ok(())
}

/// The project a session belongs to: its `project` label, the part before
/// the tool colon, or the session itself.
pub(super) fn project_of(session: &ZmxSession) -> String {
    session
        .labels
        .get("project")
        .cloned()
        .or_else(|| naming::project_of_tool(&session.name).map(str::to_string))
        .unwrap_or_else(|| session.name.clone())
}

impl<S: Sessions + 'static> Daemon<S> {
    pub(super) fn ping(&self) -> Reply {
        Reply::ok(serde_json::json!({
            "protocol_version": PROTOCOL_VERSION,
            "version": env!("CARGO_PKG_VERSION"),
            "backend": self.coupler.backend(),
            "compositor": self.coupler.backend() != "none",
            "runtime_dir": std::env::var("XDG_RUNTIME_DIR").ok(),
        }))
    }

    /// Whether `host` runs a compatible den, cached for a short while so a
    /// burst of requests does not become a burst of ssh connections.
    pub(super) async fn probe_host(&self, host: &str) -> Result<Option<DenProbe>, ApiError> {
        if let Some((at, probe)) = self.host_state.probes.lock().await.get(host)
            && at.elapsed() < PROBE_TTL
        {
            return Ok(probe.clone());
        }
        let probe = self
            .host_state
            .remotes
            .probe(host)
            .await
            .map_err(remote_error)?;
        self.host_state
            .probes
            .lock()
            .await
            .insert(host.to_string(), (std::time::Instant::now(), probe.clone()));
        Ok(probe)
    }

    /// A host this dend may drive: registered (its key was pinned by
    /// `den host add`), never an arbitrary name from a request.
    pub(super) async fn registered_host(&self, host: &str) -> Result<(), ApiError> {
        check_host(host)?;
        if !self.host_state.hosts.read().await.contains(host) {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                format!("host {host} is not registered - `den host add {host}` first"),
            ));
        }
        Ok(())
    }

    /// A host with no entry in the polled table has not been polled yet;
    /// without this the picker right after `den host add` sees no projects.
    pub(super) async fn host_table_or_fetch(&self, host: &str) {
        if self
            .table
            .with(|table| table.host_table(host).is_some())
            .await
        {
            return;
        }
        match self.host_state.remotes.list(host).await {
            Ok(sessions) => self.host_poll_ok(host, sessions).await,
            Err(e) => tracing::debug!("list {host}: {}", e.message()),
        }
    }

    /// The projects of `host` as seen in the polled table, oldest first:
    /// `(project, attached, sessions)`.
    pub(super) async fn host_projects(&self, host: &str) -> Vec<(String, bool, usize)> {
        self.table
            .with(|table| {
                let Some(sessions) = table.host_table(host) else {
                    return Vec::new();
                };
                let mut projects: BTreeMap<String, (u64, bool, usize)> = BTreeMap::new();
                for session in sessions {
                    match naming::classify(&session.name, &session.labels, &session.cmd) {
                        SessionKind::Project | SessionKind::Tool => {}
                        SessionKind::Ssh | SessionKind::Other => continue,
                    }
                    let entry = projects
                        .entry(project_of(session))
                        .or_insert((u64::MAX, false, 0));
                    entry.0 = entry.0.min(session.created);
                    entry.1 |= session.clients > 0;
                    entry.2 += 1;
                }
                let mut out: Vec<(String, (u64, bool, usize))> = projects.into_iter().collect();
                out.sort_by_key(|(name, (created, _, _))| (*created, name.clone()));
                out.into_iter()
                    .map(|(name, (_, attached, count))| (name, attached, count))
                    .collect()
            })
            .await
    }

    /// The members of `project` on `host`, master first (the project
    /// session itself, else the oldest), then the tools in creation order.
    pub(super) async fn host_members(&self, host: &str, project: &str) -> Vec<ZmxSession> {
        self.table
            .with(|table| {
                let mut members: Vec<ZmxSession> = table
                    .host_table(host)
                    .into_iter()
                    .flatten()
                    .filter(|s| naming::is_member(s, project))
                    .cloned()
                    .collect();
                members.sort_by_key(|s| (s.name != project, s.created));
                members
            })
            .await
    }

    /// `den ssh <host>` on a registered host that runs den: the projects to
    /// pick from. `None` means "use the plain session".
    pub(super) async fn den_mode_reply(&self, host: &str) -> Option<Reply> {
        let probe = match self.probe_host(host).await {
            Ok(Some(probe)) => probe,
            Ok(None) => return None,
            Err(e) => {
                tracing::debug!("probe {host}: {}", e.message);
                return None;
            }
        };
        if !probe.compositor || probe.protocol_version != PROTOCOL_VERSION {
            tracing::info!(
                "{host}: den without compositor or protocol {} (want {PROTOCOL_VERSION}); plain session",
                probe.protocol_version
            );
            return None;
        }
        self.host_table_or_fetch(host).await;
        let projects = self.host_projects(host).await;
        let projects: Vec<serde_json::Value> = projects
            .into_iter()
            .map(|(name, attached, sessions)| {
                serde_json::json!({
                    "name": name,
                    "display": naming::project_display(&name),
                    "attached": attached,
                    "sessions": sessions,
                })
            })
            .collect();
        // With no project to pick, the terminal becomes a shell on the host
        // that still has a route, so `n` there opens a project on this screen.
        Some(Reply::ok(serde_json::json!({
            "mode": "den",
            "host": host,
            "projects": projects,
            "shell": naming::ssh_name(host),
        })))
    }

    /// Create-or-attach by name, on this (the host) side. The command of a
    /// new tool session comes from this machine's own config; nothing but a
    /// name arrives from the client.
    pub(super) async fn attach_session(
        &self,
        session: &str,
        route: Option<String>,
        client: Option<String>,
        peer_pid: Option<u32>,
    ) -> Result<Reply, ApiError> {
        check_session_name(session)?;
        if let Some(route) = route {
            let root = session.split(':').next().unwrap_or(session);
            if self.taken_back.lock().await.contains(root) {
                // The tab of a screen that lost the project (it was opened
                // here, or the link came back after a take-over): its
                // wrapper ends instead of taking the session back.
                return Err(ApiError::new(
                    ErrorCode::TakenOver,
                    format!(
                        "{root} was opened on {}: open it again with den ssh",
                        self.host_label()
                    ),
                ));
            }
            self.sweep_dead_viewers().await;
            if self.viewers.lock().await.len() >= MAX_VIEWERS {
                return Err(ApiError::new(
                    ErrorCode::InvalidArgument,
                    "too many sessions are viewed from client screens",
                ));
            }
            self.bind_route(session, route.clone()).await;
            self.viewers.lock().await.insert(
                session.to_string(),
                Viewer {
                    route,
                    client: clean_client(client),
                    pid: peer_pid,
                    since: std::time::Instant::now(),
                    start: peer_pid.and_then(proc_start),
                },
            );
            self.publish_session_updated(session);
        }
        if !self.exists(session).await
            && let Err(err) = self.refresh_local().await
        {
            tracing::warn!("attach-session refresh failed: {err}");
        }
        let existing = self
            .table
            .with(|table| table.local.iter().find(|s| s.name == session).cloned())
            .await;
        if existing.is_none()
            && let Some(spec) = self.take_pending(session)
        {
            return Ok(Reply::ok(serde_json::json!({
                "session": session,
                "existing": false,
                "attach": {
                    "session": session,
                    "dir": spec.dir.as_ref().map(|d| d.display().to_string()),
                    "labels": spec.labels,
                    "argv": spec.argv,
                    "env": env_args(&spec.env),
                },
            })));
        }
        if let Some(found) = existing {
            let project = project_of(&found);
            let kind = naming::classify(&found.name, &found.labels, &found.cmd);
            let env = env_for(session, Some(&project), kind);
            return Ok(Reply::ok(serde_json::json!({
                "session": session,
                "existing": true,
                "attach": {
                    "session": session,
                    "labels": Vec::<String>::new(),
                    "argv": Vec::<String>::new(),
                    "env": env_args(&env),
                },
            })));
        }
        if session.starts_with("ssh-") {
            // A plain shell on this machine (the `den ssh` landing session
            // of a host with no project yet): a shell, nothing else.
            let shell = std::env::var("SHELL")
                .ok()
                .filter(|s| s.starts_with('/'))
                .unwrap_or_else(|| "/bin/sh".to_string());
            let env = env_for(session, None, SessionKind::Ssh);
            // The "new project" tab of `den ssh` (`ssh-newproject-<pid>`)
            // runs the folder picker instead of a shell; the name picks a
            // fixed built-in, never a command.
            let argv = if is_new_project_session(session) {
                vec!["den".to_string(), "pick-dir".to_string()]
            } else {
                vec![shell]
            };
            return Ok(Reply::ok(serde_json::json!({
                "session": session,
                "existing": false,
                "attach": {
                    "session": session,
                    "labels": ["kind=ssh"],
                    "argv": argv,
                    "env": env_args(&env),
                },
            })));
        }
        let Some((project, tool)) = session.rsplit_once(':') else {
            return Err(ApiError::new(
                ErrorCode::NoSession,
                format!("no session {session} here, and only tool sessions are created by name"),
            ));
        };
        let project = self.known_project(project).await?;
        let members = self
            .table
            .with(|table| self.project_members(table, &project))
            .await;
        let dir = members
            .iter()
            .find_map(crate::sessions::table_cwd_path)
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::NotFound,
                    format!("project {project} has no known directory"),
                )
            })?;
        let hash = project.split('-').next().unwrap_or_default().to_string();
        let config = self.config();
        let argv = match config.project.autostart.iter().find(|t| t.name == tool) {
            Some(autostart) => autostart.argv_for(&dir, &hash),
            None => Self::tool_command(tool),
        };
        ensure_socket_parents(&argv);
        let labels = vec![
            "kind=tool".to_string(),
            format!("tool={}", naming::slug(tool)),
            format!("project={}", naming::slug(&project)),
        ];
        let env = env_for(session, Some(&project), SessionKind::Tool);
        Ok(Reply::ok(serde_json::json!({
            "session": session,
            "existing": false,
            "attach": {
                "session": session,
                "dir": dir.display().to_string(),
                "labels": labels,
                "argv": argv,
                "env": env_args(&env),
            },
        })))
    }

    /// Records the local surface of a remote tab (from `den remote-attach`).
    pub(super) async fn register_remote_tab(
        &self,
        host: &str,
        session: &str,
        surface: &str,
        pid: Option<u32>,
    ) {
        let project = self
            .table
            .with(|table| {
                table
                    .host_table(host)
                    .and_then(|sessions| sessions.iter().find(|s| s.name == session))
                    .map(project_of)
            })
            .await
            .unwrap_or_else(|| {
                naming::project_of_tool(session)
                    .unwrap_or(session)
                    .to_string()
            });
        // A tab that registers belongs to a project this dend shows: it
        // stays addressable even after a dend restart lost the set.
        self.opened
            .lock_or_recover()
            .insert((host.to_string(), project.clone()));
        self.remote_tabs.lock_or_recover().insert(
            (host.to_string(), session.to_string()),
            RemoteTab {
                project,
                surface: surface.to_string(),
                pid,
            },
        );
    }

    pub(super) fn forget_remote_tab(&self, host: &str, session: &str) {
        self.remote_tabs
            .lock_or_recover()
            .remove(&(host.to_string(), session.to_string()));
    }

    /// A local surface of any tab of `project` on `host`: `+new-tab` on it
    /// reaches the window all of them share.
    pub(super) fn remote_project_surface(&self, host: &str, project: &str) -> Option<String> {
        self.remote_tabs
            .lock_or_recover()
            .iter()
            .find(|((h, _), tab)| h == host && tab.project == project)
            .map(|(_, tab)| tab.surface.clone())
    }

    pub(super) fn remote_session_surface(&self, host: &str, session: &str) -> Option<String> {
        self.remote_tabs
            .lock_or_recover()
            .get(&(host.to_string(), session.to_string()))
            .map(|tab| tab.surface.clone())
    }

    /// Takes the tabs of `host` back from the wrappers that run on this
    /// screen. A restarted dend (an upgrade restarts it) has an empty tab
    /// table and an empty set of opened projects while those tabs are still
    /// on screen, and their wrappers never ask again as long as their ssh
    /// holds: without this, the host could not add a tab to a project the
    /// user has open right here.
    pub(super) async fn recover_remote_tabs(&self, host: &str) {
        for (session, pid, surface) in live_wrappers(host) {
            let Some(surface) = surface else {
                continue;
            };
            if self.restores_remote_tab(host, &session) {
                continue;
            }
            self.register_remote_tab(host, &session, &surface, Some(pid))
                .await;
        }
    }

    fn restores_remote_tab(&self, host: &str, session: &str) -> bool {
        self.remote_tabs
            .lock_or_recover()
            .contains_key(&(host.to_string(), session.to_string()))
    }

    /// Records the client screens that draw this host's sessions when this
    /// dend has forgotten them: its tables are memory only, and an upgrade
    /// restarts it while those tabs keep their ssh.
    pub(super) async fn recover_viewers(&self) {
        self.recover_viewers_from(std::path::Path::new("/proc"))
            .await;
    }

    pub(super) async fn recover_viewers_from(&self, root: &std::path::Path) {
        let found = live_viewers_in(root);
        if found.is_empty() {
            return;
        }
        tracing::info!(
            "recovered {} client screens from live attaches",
            found.len()
        );
        let mut viewers = self.viewers.lock().await;
        let mut routes = self.routes.lock().await;
        for (session, viewer) in found {
            if viewers.len() >= MAX_VIEWERS {
                return;
            }
            if viewers.contains_key(&session) {
                continue;
            }
            // A forward the client's ssh kept alive answers; one it took down
            // left nothing behind.
            if !viewer.route.is_empty() && std::path::Path::new(&viewer.route).exists() {
                routes.insert(session.clone(), viewer.route.clone());
            }
            viewers.insert(session, viewer);
        }
    }

    /// The ssh argv for one tab wrapper run; registers the tab's surface.
    pub(super) async fn remote_argv(
        &self,
        host: &str,
        session: &str,
        surface: Option<&str>,
        pid: Option<u32>,
    ) -> Result<Reply, ApiError> {
        self.registered_host(host).await?;
        check_session_name(session)?;
        if let Some(surface) = surface {
            if !crate::terminal::is_surface_id(surface) {
                return Err(ApiError::new(
                    ErrorCode::InvalidArgument,
                    "invalid surface id",
                ));
            }
            self.register_remote_tab(host, session, surface, pid).await;
        }
        let route = self.route_forward(host).await;
        let clipboard = self.clipboard_forward(host).await;
        let argv = ssh_tab_argv(host, session, route.as_ref(), clipboard.as_ref());
        Ok(Reply::ok(serde_json::json!({ "argv": argv })))
    }

    /// The master of the project becomes the calling terminal; the other
    /// members open as tabs of its window (or as windows, without a
    /// surface to add tabs to).
    pub(super) async fn open_remote_project(
        &self,
        host: &str,
        project: &str,
        surface: Option<&str>,
    ) -> Result<Reply, ApiError> {
        self.registered_host(host).await?;
        let members = self.host_members(host, project).await;
        let Some(master) = members.first() else {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                format!("project {project} has no sessions on {host}"),
            ));
        };
        let master_name = master.name.clone();
        if let Some(surface) = surface {
            if !crate::terminal::is_surface_id(surface) {
                return Err(ApiError::new(
                    ErrorCode::InvalidArgument,
                    "invalid surface id",
                ));
            }
            self.register_remote_tab(host, &master_name, surface, None)
                .await;
        }
        self.opened
            .lock_or_recover()
            .insert((host.to_string(), project.to_string()));
        // The project now lives on this screen: the host closes its own
        // window of it (last opener owns). Best effort.
        let mut errors = Vec::new();
        if let Err(e) = self.host_state.remotes.claim(host, project).await {
            tracing::warn!("claim {project} on {host}: {}", e.message());
            // Without the claim the host keeps its take-over mark: tabs
            // here would be refused when they attach. Say so.
            errors.push(format!(
                "claim of {project} on {host} failed ({}): its tabs may be refused; run den claim {project} there",
                e.message()
            ));
        }
        for member in members.iter().skip(1) {
            if let Err(e) = self.open_remote_tab(host, project, &member.name).await {
                errors.push(format!("{}: {}", member.name, e.message));
            }
        }
        Ok(Reply::ok(serde_json::json!({
            "session": format!("{host}/{master_name}"),
            "attach": {
                "argv": ["den", "remote-attach", host, master_name],
            },
            "tabs": members.iter().skip(1).map(|m| m.name.clone()).collect::<Vec<_>>(),
            "errors": errors,
        })))
    }

    /// True when `host` can be driven remotely (den on it, with a
    /// compositor and the same protocol).
    pub(super) async fn is_remote_driven(&self, host: &str) -> bool {
        matches!(
            self.probe_host(host).await,
            Ok(Some(probe)) if probe.compositor && probe.protocol_version == PROTOCOL_VERSION
        )
    }

    /// A project of a remote-driven host, asked for without a terminal (a
    /// panel click, `den focus host/name`): shown here as a window with all
    /// its tabs, and taken from the host (last opener owns). Already shown
    /// here, it is brought forward.
    pub(super) async fn open_remote_from_panel(
        &self,
        host: &str,
        project: &str,
    ) -> Result<Reply, ApiError> {
        self.registered_host(host).await?;
        let shown = self
            .opened
            .lock_or_recover()
            .contains(&(host.to_string(), project.to_string()));
        if shown
            && let Some(surface) = self.remote_project_surface(host, project)
            && let Some(argv) = crate::terminal::current().present_argv(&surface)
        {
            if let Err(e) = self.host_state.remotes.claim(host, project).await {
                tracing::warn!("claim {project} on {host}: {}", e.message());
            }
            self.sessions
                .launch("", None, &[], &argv)
                .await
                .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))?;
            return Ok(Reply::ok(
                serde_json::json!({ "session": format!("{host}/{project}"), "host": host }),
            ));
        }
        let members = self.host_members(host, project).await;
        if members.is_empty() {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                format!("project {project} has no sessions on {host}"),
            ));
        }
        self.opened
            .lock_or_recover()
            .insert((host.to_string(), project.to_string()));
        let mut errors = Vec::new();
        if let Err(e) = self.host_state.remotes.claim(host, project).await {
            tracing::warn!("claim {project} on {host}: {}", e.message());
            errors.push(format!(
                "claim of {project} on {host} failed ({}): its tabs may be refused; run den claim {project} there",
                e.message()
            ));
        }
        let names: Vec<String> = members.iter().map(|m| m.name.clone()).collect();
        self.open_remote_project_window(host, project, &names, None)
            .await?;
        Ok(Reply::ok(serde_json::json!({
            "session": format!("{host}/{project}"),
            "host": host,
            "restored": names.iter().map(|n| format!("{host}/{n}")).collect::<Vec<_>>(),
            "errors": errors,
        })))
    }

    /// One more tab (or window) running the wrapper for `member`.
    pub(super) async fn open_remote_tab(
        &self,
        host: &str,
        project: &str,
        member: &str,
    ) -> Result<(), ApiError> {
        let surface = self.remote_project_surface(host, project);
        self.open_remote_tab_on(host, member, surface.as_deref())
            .await
    }

    pub(super) async fn open_remote_tab_on(
        &self,
        host: &str,
        member: &str,
        surface: Option<&str>,
    ) -> Result<(), ApiError> {
        let display = match member.rsplit_once(':') {
            Some((_, tool)) if !tool.is_empty() => tool.to_string(),
            _ => naming::project_display(member).to_string(),
        };
        // The host's poll lags: a tab opened now must not look detached.
        self.mark_spawned(&format!("{host}/{member}")).await;
        let wrapper = vec![
            "den".to_string(),
            "remote-attach".to_string(),
            host.to_string(),
            member.to_string(),
        ];
        let terminal = crate::terminal::current();
        let title = self
            .config()
            .tab_title
            .title_for(&display)
            .map(|t| crate::token::sanitize(&t));
        match surface {
            Some(surface) => {
                let argv = terminal.new_tab_argv(surface, title.as_deref(), &wrapper);
                // Two concurrent `+new-tab` calls race and one tab is lost.
                let _serialized = self.tab_launcher.slot().await;
                self.sessions
                    .launch("", None, &[], &argv)
                    .await
                    .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))
            }
            None => {
                let address = format!("{host}/{member}");
                let token = self.registry.launch(&address).await?;
                let tab = title.unwrap_or_else(|| display.clone());
                let window_title = crate::token::title_for(&token, &tab);
                let mut wrapper = wrapper.clone();
                wrapper.insert(
                    0,
                    format!("DEN_TITLE_CLEAN={}", crate::token::sanitize(&tab)),
                );
                wrapper.insert(0, "env".to_string());
                let argv = terminal.new_window_argv(Some(&window_title), None, &wrapper);
                self.sessions
                    .launch(&window_title, None, &[], &argv)
                    .await
                    .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))
            }
        }
    }

    /// The reverse forward for one connection to `host`: a fresh socket
    /// name on the host (a stale file would block a fixed one, and the
    /// sshd option that unlinks it is not ours to set) pointing at this
    /// machine's client socket for that host. `None` when the host's den
    /// did not say where its runtime directory is.
    pub(super) async fn route_forward(&self, host: &str) -> Option<RouteForward> {
        let probe = self.probe_host(host).await.ok().flatten()?;
        let runtime = probe.runtime_dir?;
        let local = self.client_socket(host).await?;
        let nonce = format!("{:016x}", rand::random::<u64>());
        Some(RouteForward {
            remote_sock: format!("{runtime}/den-client-{nonce}.sock"),
            local_sock: local.display().to_string(),
        })
    }

    /// This host's client socket, bound on first use. One socket per host:
    /// which host a request comes from is which socket it came in on, never
    /// what the request says.
    pub(super) async fn client_socket(&self, host: &str) -> Option<PathBuf> {
        if let Some(path) = self.client_sockets.lock_or_recover().get(host) {
            return Some(path.clone());
        }
        let _one_at_a_time = self.client_bind.lock().await;
        let path = self.client_socket_path(host)?;
        if let Some(path) = self.client_sockets.lock_or_recover().get(host) {
            return Some(path.clone());
        }
        let listener = match bind_private_socket(&path).await {
            Ok(listener) => listener,
            Err(e) => {
                tracing::warn!("client socket {}: {e}", path.display());
                return self.client_sockets.lock_or_recover().get(host).cloned();
            }
        };
        self.client_tx.send((host.to_string(), listener)).ok()?;
        self.client_sockets
            .lock_or_recover()
            .insert(host.to_string(), path.clone());
        Some(path)
    }

    /// Where `host`'s client socket goes: next to the socket this dend serves
    /// (`None` before that socket exists, as in tests).
    fn client_socket_path(&self, host: &str) -> Option<PathBuf> {
        let dir = self.socket_dir.get()?;
        let key = naming::argv_hash(&[host.to_string()]);
        Some(dir.join(format!("client-{key}.sock")))
    }

    /// Binds a client socket for every registered host, and removes the
    /// sockets a previous dend left behind. A route that outlives a dend
    /// restart (a tab still open) then finds a listener again.
    pub(super) async fn bind_client_sockets(&self) {
        let hosts = self.host_state.hosts.read().await.hosts.clone();
        for host in &hosts {
            self.client_socket(host).await;
        }
        self.drop_stale_client_sockets().await;
    }

    /// Forgets `host`'s socket and binds a fresh one (its acceptor stopped).
    pub(super) async fn rebind_client_socket(&self, host: &str) -> bool {
        self.client_sockets.lock_or_recover().remove(host);
        self.client_socket(host).await.is_some()
    }

    /// `host`'s client socket path, and whether a listener answers there.
    pub(super) async fn client_socket_state(&self, host: &str) -> (Option<PathBuf>, bool) {
        let path = match self.client_socket_path(host) {
            Some(path) => path,
            None => return (None, false),
        };
        let listening = self.client_sockets.lock_or_recover().contains_key(host)
            && socket_state(&path).await == SocketState::Live;
        (Some(path), listening)
    }

    /// Removes the `client-*.sock`, `den-client-*.sock` and `clip-*.sock`
    /// files in this dend's runtime dir that nothing serves: a stale one
    /// makes ssh report a refused connection instead of a missing one, which
    /// is harder to read, and one per tab piles up.
    async fn drop_stale_client_sockets(&self) {
        let Some(dir) = self.socket_dir.get().cloned() else {
            return;
        };
        let bound: Vec<PathBuf> = self
            .client_sockets
            .lock_or_recover()
            .values()
            .cloned()
            .collect();
        for path in sweep_stale_client_sockets(&dir, &bound).await {
            tracing::info!("removed stale client socket {}", path.display());
        }
    }

    /// Whether `project` is drawn on another screen: on the client side,
    /// one this dend opened from the host; on the host side, one a client
    /// screen views here. Automatic restores leave those alone.
    pub(super) async fn remote_owned(&self, host: Option<&str>, project: &str) -> bool {
        match host {
            Some(host) => self
                .opened
                .lock_or_recover()
                .contains(&(host.to_string(), project.to_string())),
            None => {
                self.viewers
                    .lock()
                    .await
                    .keys()
                    .any(|session| member_name(session, project))
                    || self
                        .routes
                        .lock()
                        .await
                        .keys()
                        .any(|session| member_name(session, project))
            }
        }
    }

    /// At most [`CLIENT_BUDGET`] tabs or windows per host per minute: a
    /// compromised host cannot flood this screen.
    fn spend_client_budget(&self, host: &str, cost: usize) -> Result<(), ApiError> {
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
        Ok(())
    }

    /// Binds the display route a session was attached through.
    /// Which client screen views each of the `attached` local sessions
    /// right now, and a sweep of the table: a viewer whose attach is gone
    /// (the client detached, closed the tab or lost the link) is forgotten
    /// with its route, and listeners hear of it. One pass over `/proc`, no
    /// lock held while reading it.
    pub(super) async fn viewed_from(
        &self,
        attached: &[String],
    ) -> std::collections::HashMap<String, String> {
        self.live_viewers(attached).await
    }

    /// The sweep alone, for a caller that has no listing to fill.
    pub(super) async fn sweep_dead_viewers(&self) {
        self.live_viewers(&[]).await;
    }

    async fn live_viewers(&self, attached: &[String]) -> std::collections::HashMap<String, String> {
        let snapshot: Vec<(String, Viewer)> = self
            .viewers
            .lock()
            .await
            .iter()
            .map(|(session, viewer)| (session.clone(), viewer.clone()))
            .collect();
        let mut viewed = std::collections::HashMap::new();
        let mut gone = Vec::new();
        for (session, viewer) in snapshot {
            if viewer.is_live(&session) {
                if attached.contains(&session) {
                    viewed.insert(
                        session,
                        viewer.client.unwrap_or_else(|| "remote".to_string()),
                    );
                }
            } else if viewer.since.elapsed() > VIEWER_GRACE {
                gone.push((session, viewer.route));
            }
        }
        if !gone.is_empty() {
            {
                let mut viewers = self.viewers.lock().await;
                let mut routes = self.routes.lock().await;
                for (session, route) in &gone {
                    viewers.remove(session);
                    if routes.get(session) == Some(route) {
                        routes.remove(session);
                    }
                }
                self.save_routes(&routes);
            }
            for (_, route) in &gone {
                let path = Path::new(route);
                if socket_state(path).await.is_free() {
                    let _ = std::fs::remove_file(path);
                }
            }
            for (session, _) in &gone {
                self.publish_session_updated(session);
            }
        }
        viewed
    }

    /// Whether `session` is shown on a client screen right now.
    async fn is_viewed(&self, session: &str) -> bool {
        let viewer = self.viewers.lock().await.get(session).cloned();
        viewer.is_some_and(|v| v.is_live(session))
    }

    /// Whether a client screen views any session of `project`.
    pub(super) async fn has_viewers(&self, project: &str) -> bool {
        self.viewers
            .lock()
            .await
            .keys()
            .any(|session| member_name(session, project))
    }

    /// Tells listeners that `session` changed (who views it, for one).
    fn publish_session_updated(&self, session: &str) {
        self.bus.publish(|seq| Event::SessionUpdated {
            seq,
            session: session.to_string(),
        });
    }

    fn host_label(&self) -> String {
        std::fs::read_to_string("/proc/sys/kernel/hostname")
            .map(|h| h.trim().to_string())
            .ok()
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "this host".to_string())
    }

    pub(super) async fn bind_route(&self, session: &str, route: String) {
        let mut routes = self.routes.lock().await;
        routes.insert(session.to_string(), route);
        self.save_routes(&routes);
    }

    async fn drop_route(&self, route: &str) {
        let mut routes = self.routes.lock().await;
        routes.retain(|_, r| r != route);
        self.save_routes(&routes);
    }

    fn routes_file(&self) -> Option<PathBuf> {
        self.socket_dir.get().map(|dir| dir.join("den-routes"))
    }

    /// The routes are in no process environment once `attach-session` handed
    /// the session to zmx, so a restarted dend writes them down instead of
    /// scanning for what it can no longer see.
    fn save_routes(&self, routes: &std::collections::HashMap<String, String>) {
        let Some(path) = self.routes_file() else {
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
        if let Err(e) = std::fs::write(&path, text) {
            tracing::warn!("routes not written to {}: {e}", path.display());
        }
    }

    /// Puts back the routes of the tabs that are still attached: a client
    /// keeps its clipboard and its routed opens across a restart of this
    /// dend. A route whose socket nobody listens on is dropped.
    pub(super) async fn recover_routes(&self) {
        let Some(path) = self.routes_file() else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let mut routes = self.routes.lock().await;
        let mut kept = 0;
        for line in text.lines() {
            let Some((session, route)) = line.split_once('\t') else {
                continue;
            };
            if session.is_empty() || route.is_empty() {
                continue;
            }
            if socket_state(Path::new(route)).await != SocketState::Live {
                continue;
            }
            routes.insert(session.to_string(), route.to_string());
            kept += 1;
        }
        if kept > 0 {
            tracing::info!("recovered {kept} routes of tabs still attached");
        }
        self.save_routes(&routes);
    }

    /// What a host's request means on this (the client) screen.
    pub(super) async fn handle_client(
        &self,
        host: &str,
        request: ClientRequest,
    ) -> Result<Reply, ApiError> {
        self.registered_host(host).await?;
        match request {
            ClientRequest::OpenProject {
                project,
                members,
                from,
            } => {
                check_session_name(&project)?;
                if project.contains(':')
                    || members.is_empty()
                    || members.len() > MAX_MEMBERS
                    || members.iter().any(|m| !member_name(m, &project))
                {
                    return Err(ApiError::new(
                        ErrorCode::InvalidArgument,
                        "a project and its members, by name",
                    ));
                }
                for member in &members {
                    check_session_name(member)?;
                }
                let mut first_surface = None;
                if let Some(from) = &from {
                    check_session_name(from)?;
                    first_surface = self.remote_session_surface(host, from);
                }
                self.spend_client_budget(host, members.len())?;
                self.opened
                    .lock_or_recover()
                    .insert((host.to_string(), project.clone()));
                self.remote_tabs
                    .lock_or_recover()
                    .retain(|(h, _), tab| !(h == host && tab.project == project));
                self.open_remote_project_window(host, &project, &members, first_surface)
                    .await?;
                Ok(Reply::ok(serde_json::json!({ "opened": members })))
            }
            ClientRequest::EnsureTab { project, session } => {
                self.require_opened(host, &project, &session).await?;
                self.spend_client_budget(host, 1)?;
                // A tab that already draws this session is brought forward, not
                // spawned again: a panel that re-ensures on every refresh would
                // otherwise add one tab per refresh.
                let address = format!("{host}/{session}");
                let mut known = self
                    .remote_tabs
                    .lock_or_recover()
                    .contains_key(&(host.to_string(), session.clone()));
                if !known {
                    // A wrapper this dend spawned never registers a surface
                    // (only the CLI asks for its argv), so the launch itself is
                    // the record that a tab draws the session.
                    known = self
                        .restores
                        .spawned_within(&address, SPAWNED_STILL_DRAWN)
                        .await;
                }
                if !known {
                    self.recover_remote_tabs(host).await;
                    known = self
                        .remote_tabs
                        .lock_or_recover()
                        .contains_key(&(host.to_string(), session.clone()));
                }
                if known {
                    if let Some(surface) = self.remote_session_surface(host, &session)
                        && let Some(argv) = crate::terminal::current().present_argv(&surface)
                    {
                        let _ = self.sessions.launch("", None, &[], &argv).await;
                    }
                    return Ok(Reply::ok(
                        serde_json::json!({ "tab": session, "existing": true }),
                    ));
                }
                self.open_remote_tab(host, &project, &session).await?;
                Ok(Reply::ok(serde_json::json!({ "tab": session })))
            }
            ClientRequest::FocusTab { session } => {
                check_session_name(&session)?;
                let mut surface = self.remote_session_surface(host, &session);
                if surface.is_none() {
                    self.recover_remote_tabs(host).await;
                    surface = self.remote_session_surface(host, &session);
                }
                let Some(surface) = surface else {
                    return Err(ApiError::new(
                        ErrorCode::NotFound,
                        format!("no tab of {session} here"),
                    ));
                };
                let Some(argv) = crate::terminal::current().present_argv(&surface) else {
                    return Err(ApiError::new(
                        ErrorCode::Unsupported,
                        "this terminal cannot bring a tab forward",
                    ));
                };
                self.sessions
                    .launch("", None, &[], &argv)
                    .await
                    .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))?;
                Ok(Reply::ok(serde_json::json!({ "focused": session })))
            }
            ClientRequest::Close { project } => {
                check_session_name(&project)?;
                if !self.is_opened(host, &project) {
                    self.recover_remote_tabs(host).await;
                }
                if !self.is_opened(host, &project) {
                    return Err(ApiError::new(
                        ErrorCode::NotFound,
                        format!("project {project} is not open here"),
                    ));
                }
                let tabs: Vec<(String, u32)> = {
                    let mut tabs = self.remote_tabs.lock_or_recover();
                    let mine: Vec<(String, u32)> = tabs
                        .iter()
                        .filter(|((h, _), tab)| h == host && tab.project == project)
                        .filter_map(|((_, session), tab)| Some((session.clone(), tab.pid?)))
                        .collect();
                    tabs.retain(|(h, _), tab| !(h == host && tab.project == project));
                    mine
                };
                self.opened
                    .lock_or_recover()
                    .remove(&(host.to_string(), project));
                for (session, pid) in &tabs {
                    close_wrapper(pid, host, session).await;
                }
                Ok(Reply::ok(serde_json::json!({ "closed": tabs.len() })))
            }
            ClientRequest::Clipboard { mime, data } => {
                let bytes = self.write_clipboard(&mime, &data).await?;
                Ok(Reply::ok(serde_json::json!({ "bytes": bytes })))
            }
            ClientRequest::Status { session, status } => {
                check_session_name(&session)?;
                let address = format!("{host}/{session}");
                self.status.relay(&address, &status);
                Ok(Reply::ok(
                    serde_json::json!({ "session": address, "status": self.status.get(&address) }),
                ))
            }
        }
    }

    /// A request may add a tab only to a project this dend opened from that
    /// host, and only for one of that project's own sessions.
    async fn require_opened(
        &self,
        host: &str,
        project: &str,
        session: &str,
    ) -> Result<(), ApiError> {
        check_session_name(project)?;
        check_session_name(session)?;
        if !member_name(session, project) {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                format!("{session} is not a session of {project}"),
            ));
        }
        if self.is_opened(host, project) {
            return Ok(());
        }
        self.recover_remote_tabs(host).await;
        if self.is_opened(host, project) {
            return Ok(());
        }
        Err(ApiError::new(
            ErrorCode::NotFound,
            format!(
                "project {project} is not open from {host} here (no tab of it on this screen; \
                 `den ssh {host}` opens it again)"
            ),
        ))
    }

    fn is_opened(&self, host: &str, project: &str) -> bool {
        self.opened
            .lock_or_recover()
            .contains(&(host.to_string(), project.to_string()))
    }

    async fn open_remote_project_window(
        &self,
        host: &str,
        project: &str,
        members: &[String],
        first_surface: Option<String>,
    ) -> Result<(), ApiError> {
        let Some((first, rest)) = members.split_first() else {
            return Ok(());
        };
        self.open_remote_tab_on(host, first, first_surface.as_deref())
            .await?;
        if rest.is_empty() {
            return Ok(());
        }
        for _ in 0..40 {
            if self.remote_project_surface(host, project).is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        for member in rest {
            if let Err(e) = self.open_remote_tab(host, project, member).await {
                tracing::warn!("{host}/{member}: {}", e.message);
            }
        }
        Ok(())
    }

    // ---- the host side: draw on the screen a session was attached from ----

    /// Forwards status changes of viewed sessions to the screen that shows
    /// them. That screen gets the session's output (and its OSC 9) through
    /// its own ssh, but not this host's status table: without the relay a
    /// tool that waits for the user shows there as nothing at all.
    pub(super) fn spawn_status_relay(daemon: Arc<Daemon<S>>) {
        let mut live = daemon.bus.live();
        tokio::spawn(async move {
            loop {
                let event = match live.recv().await {
                    Ok(event) => event,
                    // Statuses are cheap and only the newest matters per
                    // session: a lagging relay skips, it never stops.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                        tracing::debug!("status relay lagged, {missed} events skipped");
                        continue;
                    }
                    Err(_) => return,
                };
                let Event::StatusChanged {
                    session, status, ..
                } = event
                else {
                    continue;
                };
                let Some(route) = daemon.display_route(&session).await else {
                    continue;
                };
                // One at a time: two statuses of one session must reach the
                // screen in the order this table saw them.
                daemon.relay_status(&route, &session, status).await;
            }
        });
    }

    /// What a screen missed by attaching after the tool spoke: the status
    /// this table holds now. Best effort, off the request that attached it.
    pub(super) fn spawn_status_snapshot(daemon: Arc<Daemon<S>>, route: String, session: String) {
        tokio::spawn(async move {
            let Some(status) = daemon.status.get(&session) else {
                return;
            };
            daemon.relay_status(&route, &session, status).await;
        });
    }

    async fn relay_status(&self, route: &str, session: &str, status: String) {
        let request = ClientRequest::Status {
            session: session.to_string(),
            status,
        };
        if let Err(fail) = self
            .send_route_raw(route, &request, RELAY_REPLY_WITHIN)
            .await
        {
            tracing::debug!("status of {session} not relayed: {}", fail.reason());
        }
    }

    async fn display_route(&self, session: &str) -> Option<String> {
        self.routes.lock().await.get(session).cloned()
    }

    pub(super) async fn send_route(
        &self,
        route: &str,
        request: &ClientRequest,
    ) -> Result<Reply, RouteFail> {
        self.send_route_within(route, request, Duration::from_secs(20))
            .await
    }

    pub(super) async fn send_route_within(
        &self,
        route: &str,
        request: &ClientRequest,
        reply_within: Duration,
    ) -> Result<Reply, RouteFail> {
        // The host itself draws this project on a client screen (a new
        // project, a tool, a restored tab): that screen owns it again, so
        // its tabs may attach. Cleared before the send (the tabs it opens
        // attach while it runs), put back when it did not reach the client.
        let lifted = match request {
            ClientRequest::OpenProject { project, .. }
            | ClientRequest::EnsureTab { project, .. } => self
                .taken_back
                .lock()
                .await
                .remove(project)
                .then(|| project.clone()),
            _ => None,
        };
        let sent = self.send_route_raw(route, request, reply_within).await;
        if let (Some(project), Err(_)) = (lifted, &sent) {
            self.taken_back.lock().await.insert(project);
        }
        sent
    }

    pub(super) async fn send_route_raw(
        &self,
        route: &str,
        request: &ClientRequest,
        reply_within: Duration,
    ) -> Result<Reply, RouteFail> {
        let stream =
            match tokio::time::timeout(Duration::from_secs(3), UnixStream::connect(route)).await {
                Ok(Ok(stream)) => stream,
                Ok(Err(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    return Err(RouteFail::Unreachable(e.to_string()));
                }
                Ok(Err(e)) => return Err(RouteFail::Down(e.to_string())),
                Err(_) => return Err(RouteFail::Down("connect timed out".to_string())),
            };
        let (rd, mut wr) = stream.into_split();
        let mut line = serde_json::to_string(request).expect("client request serializes");
        line.push('\n');
        wr.write_all(line.as_bytes())
            .await
            .map_err(|e| RouteFail::Gone(e.to_string()))?;
        let mut lines = BufReader::new(rd).lines();
        let reply = match tokio::time::timeout(reply_within, lines.next_line()).await {
            Ok(Ok(Some(reply))) => reply,
            Ok(Ok(None)) => return Err(RouteFail::Gone("closed without a reply".to_string())),
            Ok(Err(e)) => return Err(RouteFail::Gone(e.to_string())),
            Err(_) => return Err(RouteFail::Down("no reply in time".to_string())),
        };
        match serde_json::from_str::<Reply>(&reply) {
            Ok(Reply::Err(error)) => Err(RouteFail::Api(error)),
            Ok(reply) => Ok(reply),
            Err(e) => Err(RouteFail::Gone(format!("bad reply: {e}"))),
        }
    }

    /// A request made inside session `from`: drawn on the screen that
    /// session was attached from, if there is a live route to it.
    pub(super) async fn handle_routed(
        &self,
        from: &str,
        request: Request,
    ) -> Result<Reply, ApiError> {
        // A session that a client screen shows right now is not a way to
        // take its project away from that screen: when the screen cannot be
        // reached, nothing is drawn here and nothing is taken back.
        let viewed = self.is_viewed(from).await;
        let Some(route) = self.display_route(from).await else {
            return Box::pin(self.try_handle_as(request, !viewed)).await;
        };
        let mut attempt = 0;
        let routed = loop {
            let outcome = match request.clone() {
                Request::Tool {
                    name,
                    dir,
                    project,
                    argv,
                    env,
                } => {
                    self.routed_tool(&route, name, dir, project, argv, env)
                        .await
                }
                Request::Focus { session } => self.routed_focus(&route, &session).await,
                Request::Open {
                    dir, cmd, attach, ..
                } => self.routed_open(&route, from, dir, cmd, attach).await,
                _ => Err(RouteFail::Local),
            };
            attempt += 1;
            // A screen whose dend restarted refuses the route or drops it
            // unanswered; it binds its socket a moment later, so one more
            // try usually finds it. Everything here is idempotent by name.
            match &outcome {
                Err(RouteFail::Unreachable(_) | RouteFail::Gone(_)) if attempt == 1 => {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    continue;
                }
                _ => break outcome,
            }
        };
        match routed {
            Ok(reply) => Ok(reply),
            // The screen has nothing of this project (its tabs are gone, or
            // its dend restarted before it took them back): while this
            // session is not viewed from there, draw on this screen instead
            // of failing the tool a user asked for.
            Err(RouteFail::Api(error)) if error.code == ErrorCode::NotFound && !viewed => {
                tracing::info!("route {route}: {} - drawing on this screen", error.message);
                Box::pin(self.try_handle_as(request, true)).await
            }
            Err(RouteFail::Api(error)) => Err(error),
            Err(RouteFail::Local) => Box::pin(self.try_handle_as(request, !viewed)).await,
            Err(fail) if viewed => {
                // The screen still shows this session, so the project stays
                // with it: a notebook that wakes up must not find its tabs
                // duplicated here. Only a retry can help, and that is done.
                tracing::warn!(
                    "route {route} did not answer ({}); nothing was changed",
                    fail.reason()
                );
                Err(ApiError::new(
                    ErrorCode::UnreachableHost,
                    "the screen that shows this session did not answer; nothing was changed",
                ))
            }
            Err(fail) => {
                tracing::warn!(
                    "route {route} is unusable ({}); drawing on this screen",
                    fail.reason()
                );
                self.drop_route(&route).await;
                Box::pin(self.try_handle_as(request, true)).await
            }
        }
    }

    fn add_pending(&self, session: &str, spec: PendingSpec) {
        let mut pending = self.pending.lock_or_recover();
        pending.retain(|_, p| p.at.elapsed() < PENDING_TTL);
        pending.insert(session.to_string(), spec);
    }

    fn take_pending(&self, session: &str) -> Option<PendingSpec> {
        let mut pending = self.pending.lock_or_recover();
        pending.retain(|_, p| p.at.elapsed() < PENDING_TTL);
        pending.remove(session)
    }

    async fn local_session(&self, name: &str) -> Option<ZmxSession> {
        if !self.exists(name).await
            && let Err(err) = self.refresh_local().await
        {
            tracing::warn!("routed refresh failed: {err}");
        }
        self.table
            .with(|table| table.local.iter().find(|s| s.name == name).cloned())
            .await
    }

    async fn routed_tool(
        &self,
        route: &str,
        name: String,
        dir: Option<String>,
        project: Option<String>,
        argv: Vec<String>,
        env: Vec<String>,
    ) -> Result<Reply, RouteFail> {
        let dir = dir.ok_or_else(|| ApiError::new(ErrorCode::Io, "tool requires a directory"))?;
        let path = local_dir(&dir)?;
        let project = match project {
            Some(project) => self.known_project(&project).await?,
            None => naming::project_name(&path),
        };
        let session = naming::tool_name(&project, &name);
        let found = self.local_session(&session).await;
        let attached = found.as_ref().is_some_and(|s| self.is_attached(s));
        if attached {
            self.send_route(
                route,
                &ClientRequest::FocusTab {
                    session: session.clone(),
                },
            )
            .await?;
        } else {
            if found.is_none() {
                let command = if argv.is_empty() {
                    Self::tool_command(&name)
                } else {
                    argv
                };
                ensure_socket_parents(&command);
                let mut vars = env_for(&session, Some(&project), SessionKind::Tool);
                vars.extend(
                    env.iter()
                        .filter_map(|e| e.split_once('='))
                        .map(|(k, v)| (k.to_string(), v.to_string())),
                );
                self.add_pending(
                    &session,
                    PendingSpec {
                        dir: Some(path),
                        argv: command,
                        labels: vec![
                            "kind=tool".to_string(),
                            format!("tool={}", naming::slug(&name)),
                            format!("project={}", naming::slug(&project)),
                        ],
                        env: vars,
                        at: std::time::Instant::now(),
                    },
                );
            }
            self.send_route(
                route,
                &ClientRequest::EnsureTab {
                    project: project.clone(),
                    session: session.clone(),
                },
            )
            .await?;
        }
        Ok(Reply::ok(
            serde_json::json!({ "session": session, "existing": found.is_some() }),
        ))
    }

    async fn routed_focus(&self, route: &str, wanted: &str) -> Result<Reply, RouteFail> {
        let target = self.resolve(wanted).await?;
        if target.host.is_some() {
            return Err(RouteFail::Local);
        }
        let Some(found) = self.local_session(&target.session).await else {
            return Err(RouteFail::Local);
        };
        let project = project_of(&found);
        if self.is_attached(&found) {
            self.send_route(
                route,
                &ClientRequest::FocusTab {
                    session: found.name.clone(),
                },
            )
            .await?;
        } else {
            self.send_route(
                route,
                &ClientRequest::EnsureTab {
                    project,
                    session: found.name.clone(),
                },
            )
            .await?;
        }
        Ok(Reply::ok(
            serde_json::json!({ "session": found.name, "host": serde_json::Value::Null }),
        ))
    }

    async fn routed_open(
        &self,
        route: &str,
        from: &str,
        dir: Option<String>,
        cmd: Vec<String>,
        attach: bool,
    ) -> Result<Reply, RouteFail> {
        let dir = dir.ok_or_else(|| ApiError::new(ErrorCode::Io, "open requires a directory"))?;
        if self.parse_remote_dir(&dir).await?.is_some() {
            return Err(RouteFail::Local);
        }
        let path = local_dir(&dir)?;
        let name = naming::project_name(&path);
        let existing: Vec<String> = self
            .table
            .with(|table| {
                let mut members = self.project_members(table, &name);
                members.sort_by_key(|s| (s.name != name, s.created));
                members.into_iter().map(|s| s.name).collect()
            })
            .await;
        let members = if existing.is_empty() {
            self.plan_new_project(&name, &path, &cmd)
        } else {
            existing.clone()
        };
        // The project moves to the client's screen: this one lets go.
        self.claim_local_window(&name).await;
        self.send_route(
            route,
            &ClientRequest::OpenProject {
                project: name.clone(),
                members,
                from: attach.then(|| from.to_string()),
            },
        )
        .await?;
        Ok(Reply::ok(
            serde_json::json!({ "session": name, "existing": !existing.is_empty() }),
        ))
    }

    /// The sessions a new project starts with and the specs `attach-session`
    /// will create them from: the autostart tools, or the launcher.
    fn plan_new_project(&self, project: &str, path: &Path, cmd: &[String]) -> Vec<String> {
        let config = self.config();
        let hash = naming::dir_hash(path);
        let mut plan: Vec<(String, Option<String>, Vec<String>)> = Vec::new();
        if !cmd.is_empty() {
            plan.push((project.to_string(), None, cmd.to_vec()));
        } else if config.project.autostart.is_empty() {
            plan.push((project.to_string(), None, config.launcher.command.words()));
        } else {
            for tool in &config.project.autostart {
                plan.push((
                    naming::tool_name(project, &tool.name),
                    Some(tool.name.clone()),
                    tool.argv_for(path, &hash),
                ));
            }
        }
        let mut names = Vec::new();
        for (session, tool, argv) in plan {
            ensure_socket_parents(&argv);
            let (kind, labels) = match &tool {
                Some(tool) => (
                    SessionKind::Tool,
                    vec![
                        "kind=tool".to_string(),
                        format!("tool={tool}"),
                        format!("project={project}"),
                    ],
                ),
                None => (SessionKind::Project, vec!["kind=project".to_string()]),
            };
            self.add_pending(
                &session,
                PendingSpec {
                    dir: Some(path.to_path_buf()),
                    argv,
                    labels,
                    env: env_for(&session, Some(project), kind),
                    at: std::time::Instant::now(),
                },
            );
            names.push(session);
        }
        names
    }

    /// Closes this machine's own window of `project` (a client screen
    /// takes it over). Best effort: no window is fine.
    pub(super) async fn claim_local_window(&self, project: &str) {
        if let Ok(FocusDecision::FocusWindow(id)) = self.registry.focus_query(project).await {
            match self.coupler.close(id).await {
                Ok(()) => tracing::info!("closed own window of {project} for a client screen"),
                Err(e) => tracing::warn!("cannot close own window of {project}: {e}"),
            }
        }
    }

    /// The project is being used on this machine again: the client screens
    /// that had it lose their tabs, and their routes go. Last opener owns.
    ///
    /// The client may be asleep or unreachable, so nothing here depends on
    /// it answering: this host ends the `zmx attach` processes that client
    /// screens hold (so the sessions really are free to draw here), and
    /// remembers the take-over so a tab that reconnects later is refused.
    /// The close request to the client is a courtesy, with a short limit.
    pub(super) async fn take_back(&self, project: &str) {
        let collect = || async {
            let mut sessions: Vec<(String, Viewer)> = self
                .viewers
                .lock()
                .await
                .iter()
                .filter(|(session, _)| member_name(session, project))
                .map(|(session, viewer)| (session.clone(), viewer.clone()))
                .collect();
            sessions.sort_by(|a, b| a.0.cmp(&b.0));
            let mut routes: Vec<String> = self
                .routes
                .lock()
                .await
                .iter()
                .filter(|(session, _)| member_name(session, project))
                .map(|(_, route)| route.clone())
                .collect();
            routes.sort();
            routes.dedup();
            (sessions, routes)
        };
        let (sessions, routes) = collect().await;
        if sessions.is_empty() && routes.is_empty() {
            return;
        }
        // Mark first, collect again: a tab that attaches in between is
        // either refused or caught by the second look.
        self.taken_back.lock().await.insert(project.to_string());
        let (sessions, routes) = collect().await;
        let mut ending = Vec::new();
        for (session, viewer) in &sessions {
            if let Some(pid) = viewer.pid
                && viewer.is_live(session)
                && hangup(pid).await
            {
                ending.push(pid);
            }
        }
        // One budget for all of them: a client that is gone still has its
        // forward listener on this host, so every close would wait in full.
        let closes = async {
            for route in &routes {
                let request = ClientRequest::Close {
                    project: project.to_string(),
                };
                if let Err(fail) = self
                    .send_route_within(route, &request, TAKE_BACK_REPLY)
                    .await
                {
                    tracing::debug!("take back {project}: route {route}: {}", fail.reason());
                }
            }
        };
        if tokio::time::timeout(TAKE_BACK_REPLY, closes).await.is_err() {
            tracing::debug!("take back {project}: the client did not answer in time");
        }
        for route in &routes {
            self.drop_route(route).await;
        }
        {
            let mut viewers = self.viewers.lock().await;
            for (session, _) in &sessions {
                viewers.remove(session);
            }
        }
        for (session, _) in &sessions {
            self.publish_session_updated(session);
        }
        wait_gone(&ending).await;
        self.wait_clients_gone(&sessions).await;
    }

    /// Restoring right after a take-over reads the session table. It must
    /// show the sessions free, or their tools look attached and are skipped
    /// (one tab, the rest missing). zmx needs a moment to see a closed
    /// client, so list again, bounded.
    async fn wait_clients_gone(&self, ended: &[(String, Viewer)]) {
        for _ in 0..GONE_POLLS {
            if self.refresh_local().await.is_err() {
                return;
            }
            let busy = self
                .table
                .with(|table| {
                    table
                        .local
                        .iter()
                        .any(|s| s.clients > 0 && ended.iter().any(|(name, _)| *name == s.name))
                })
                .await;
            if !busy {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tracing::warn!("take back: sessions still show clients; going on");
    }
}

/// A new viewer is not pruned before this: its process is about to exec.
#[cfg(not(test))]
const VIEWER_GRACE: Duration = Duration::from_secs(10);
#[cfg(test)]
const VIEWER_GRACE: Duration = Duration::ZERO;
/// Client-screen attaches a host tracks at once (a real use is a handful).
const MAX_VIEWERS: usize = 256;
/// How long the courtesy close to a client may take.
const TAKE_BACK_REPLY: Duration = Duration::from_secs(2);
const GONE_POLLS: usize = 20;

/// Whether `pid` is a `zmx attach` of `session` (pids are reused).
fn is_zmx_attach(pid: u32, session: &str) -> bool {
    is_zmx_attach_in(std::path::Path::new("/proc"), pid, session)
}

fn is_zmx_attach_in(root: &std::path::Path, pid: u32, session: &str) -> bool {
    let Ok(raw) = std::fs::read(root.join(pid.to_string()).join("cmdline")) else {
        return false;
    };
    use std::os::unix::ffi::OsStrExt;
    let args: Vec<&[u8]> = raw.split(|b| *b == 0).collect();
    let zmx_at = args.iter().position(|a| {
        std::path::Path::new(std::ffi::OsStr::from_bytes(a))
            .file_name()
            .is_some_and(|n| n == "zmx")
    });
    match zmx_at {
        Some(i) => {
            args.get(i + 1).copied() == Some(b"attach".as_slice())
                && args.iter().skip(i + 2).any(|a| *a == session.as_bytes())
        }
        None => false,
    }
}

/// Sends SIGHUP to `pid` (the caller has checked it is the attach).
async fn hangup(pid: u32) -> bool {
    tokio::process::Command::new("kill")
        .args(["-HUP", &pid.to_string()])
        .status()
        .await
        .is_ok_and(|s| s.success())
}

/// Waits (bounded) until every pid has exited or is a zombie.
async fn wait_gone(pids: &[u32]) {
    for _ in 0..GONE_POLLS {
        let alive = pids.iter().any(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .is_ok_and(|stat| !stat.contains(") Z "))
        });
        if !alive {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tracing::warn!("take back: a client attach did not end; going on");
}

/// The session of a `den remote-attach <host> <session>` argv, the process
/// every tab of a remote project runs.
fn wrapper_session<'a>(args: &[&'a [u8]], host: &str) -> Option<&'a str> {
    if args.len() < 4 {
        return None;
    }
    let tail = &args[args.len() - 4..args.len() - 1];
    if tail[0] != b"remote-attach" || tail[1] != host.as_bytes() {
        return None;
    }
    std::str::from_utf8(tail[2]).ok()
}

/// The tabs of `host` that are on this screen right now, read from the
/// wrappers themselves: `(session, pid, surface)`. The tab table is memory
/// only, a wrapper is not.
fn live_wrappers(host: &str) -> Vec<(String, u32, Option<String>)> {
    let mut wrappers = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return wrappers;
    };
    let surface_var = crate::terminal::current().surface_env_var();
    for entry in dir.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let args: Vec<&[u8]> = raw.split(|b| *b == 0).collect();
        let Some(session) = wrapper_session(&args, host) else {
            continue;
        };
        let surface = std::fs::read(entry.path().join("environ"))
            .ok()
            .and_then(|raw| env_value(&raw, surface_var))
            .filter(|value| crate::terminal::is_surface_id(value));
        wrappers.push((session.to_string(), pid, surface));
    }
    wrappers
}

/// One `KEY=VALUE` out of a NUL separated `/proc/<pid>/environ`.
fn env_value(raw: &[u8], key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    raw.split(|b| *b == 0)
        .filter_map(|entry| std::str::from_utf8(entry).ok())
        .find_map(|entry| entry.strip_prefix(prefix.as_str()).map(str::to_string))
}

/// Client screens showing this host's sessions that no attach of this dend
/// recorded: a tab that outlived a restart still has its `zmx attach`, and
/// the ssh command that started it still runs above it. Their `DEN_ROUTE`
/// only lives there - den removes it from the attach so that no session
/// carries the route of the connection it arrived on.
fn live_viewers_in(root: &std::path::Path) -> Vec<(String, Viewer)> {
    let mut viewers = Vec::new();
    let Ok(dir) = std::fs::read_dir(root) else {
        return viewers;
    };
    for entry in dir.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(environ) = std::fs::read(entry.path().join("environ")) else {
            continue;
        };
        let Some(session) = env_value(&environ, "DEN_SESSION") else {
            continue;
        };
        let Some(route) = route_of(root, pid) else {
            continue;
        };
        if !is_zmx_attach_in(root, pid, &session) {
            continue;
        }
        viewers.push((
            session,
            Viewer {
                route,
                client: clean_client(env_value(&environ, "DEN_CLIENT")),
                pid: Some(pid),
                since: std::time::Instant::now(),
                start: proc_start_in(root, pid),
            },
        ));
    }
    viewers
}

/// `DEN_ROUTE` of `pid`: its own environment, or the command line of the
/// shell a client's ssh started it with, a few levels up.
fn route_of(root: &std::path::Path, pid: u32) -> Option<String> {
    let mut current = Some(pid);
    for _ in 0..ANCESTOR_DEPTH {
        let pid = current?;
        let dir = root.join(pid.to_string());
        if let Ok(environ) = std::fs::read(dir.join("environ"))
            && let Some(route) = env_value(&environ, "DEN_ROUTE")
        {
            return Some(route);
        }
        if let Ok(raw) = std::fs::read(dir.join("cmdline"))
            && let Some(route) = route_in_args(&raw)
        {
            return Some(route);
        }
        current = ppid_in(root, pid);
    }
    None
}

/// `DEN_ROUTE=<path>` in a command line: the command a client's ssh runs is
/// one argv word holding every assignment.
fn route_in_args(raw: &[u8]) -> Option<String> {
    raw.split(|b| *b == 0).find_map(|arg| {
        let text = std::str::from_utf8(arg).ok()?;
        text.split_whitespace().find_map(|word| {
            word.strip_prefix("DEN_ROUTE=")
                .filter(|route| !route.is_empty())
                .map(str::to_string)
        })
    })
}

fn ppid_in(root: &std::path::Path, pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(root.join(pid.to_string()).join("stat")).ok()?;
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// Ends a tab wrapper so its tab closes, after checking the pid still is
/// that wrapper (pids are reused). `kill` is a command, not an FFI call.
async fn close_wrapper(pid: &u32, host: &str, session: &str) {
    let Ok(raw) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
        return;
    };
    let args: Vec<&[u8]> = raw.split(|b| *b == 0).collect();
    if wrapper_session(&args, host) != Some(session) {
        return;
    }
    // The first tab is the terminal where the user typed `den ssh`: its
    // wrapper is a child of the login shell, which would stay behind as an
    // empty prompt. Read the parent before the wrapper is gone.
    let shell = terminal_shell_of(*pid);
    let _ = hangup(*pid).await;
    if let Some(shell) = shell {
        let _ = hangup(shell).await;
    }
}

/// The parent of `pid` when it is the top-level shell of a terminal: a
/// known shell that leads its own session. Anything else (a terminal that
/// started the wrapper itself, a script) is left alone.
fn terminal_shell_of(pid: u32) -> Option<u32> {
    let (_, ppid, _) = proc_stat(pid)?;
    let (comm, _, session) = proc_stat(ppid)?;
    (session == ppid && matches!(comm.as_str(), "fish" | "bash" | "zsh" | "sh" | "nu"))
        .then_some(ppid)
}

/// `(comm, ppid, session)` from /proc/<pid>/stat.
fn proc_stat(pid: u32) -> Option<(String, u32, u32)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (head, tail) = stat.rsplit_once(')')?;
    let comm = head.split_once('(')?.1.to_string();
    let mut fields = tail.split_whitespace();
    let ppid = fields.nth(1)?.parse().ok()?;
    let session = fields.nth(1)?.parse().ok()?;
    Some((comm, ppid, session))
}

/// Serves one host's client socket. Only [`ClientRequest`] is spoken here;
/// the host is the socket, not a field.
pub(super) async fn serve_client_socket<S: Sessions + 'static>(
    daemon: Arc<Daemon<S>>,
    host: String,
    listener: UnixListener,
) {
    let Ok(uid) = den_protocol::socket::current_uid() else {
        return;
    };
    loop {
        let stream = match listener.accept().await {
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
        let (daemon, host) = (daemon.clone(), host.clone());
        tokio::spawn(async move {
            let (rd, mut wr) = stream.into_split();
            let mut lines = BufReader::new(rd).lines();
            while let Ok(Some(line)) = lines.next_line().await {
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

    #[test]
    fn a_client_screen_is_found_from_the_shell_that_started_its_attach() {
        let root = crate::testutil::unique_dir("fake-proc");
        // A tab of a client screen: the attach it became, and the ssh command
        // that started it, which is where the route still is.
        crate::testutil::proc_tree_entry(
            &root,
            4242,
            4241,
            &["zmx", "attach", "abcd1234-den:neovim"],
            &[
                "DEN_SESSION=abcd1234-den:neovim",
                "DEN_CLIENT=pndwrk",
                "PATH=/usr/bin",
            ],
        );
        crate::testutil::proc_tree_entry(
            &root,
            4241,
            4200,
            &[
                "fish",
                "-c",
                "DEN_ROUTE=/run/user/1000/den/client-ab12.sock                  DEN_CLIENT=pndwrk den attach-session abcd1234-den:neovim",
            ],
            &["SHELL=/usr/bin/fish"],
        );
        // A tab of this machine: same attach, but nothing gave it a route.
        crate::testutil::proc_tree_entry(
            &root,
            4343,
            4200,
            &["zmx", "attach", "abcd1234-den:shell"],
            &["DEN_SESSION=abcd1234-den:shell", "PATH=/usr/bin"],
        );
        let found = live_viewers_in(&root);
        assert_eq!(found.len(), 1, "{found:?}");
        let (session, viewer) = &found[0];
        assert_eq!(session, "abcd1234-den:neovim");
        assert_eq!(viewer.route, "/run/user/1000/den/client-ab12.sock");
        assert_eq!(viewer.client.as_deref(), Some("pndwrk"));
        assert_eq!(viewer.pid, Some(4242));
        assert_eq!(viewer.start, Some(987654));
    }

    #[test]
    fn a_route_in_a_command_line_is_read_out_of_its_word() {
        let raw = b"fish\0-c\0DEN_ROUTE=/run/x.sock DEN_CLIENT=box den attach-session s\0";
        assert_eq!(route_in_args(raw).as_deref(), Some("/run/x.sock"));
        assert_eq!(route_in_args(b"zmx\0attach\0s\0"), None);
        assert_eq!(route_in_args(b"sh\0-c\0DEN_ROUTE= env\0"), None);
    }

    #[test]
    fn a_wrapper_is_recognised_by_the_tail_of_its_argv() {
        let argv: [&[u8]; 5] = [
            b"den",
            b"remote-attach",
            b"panda@box",
            b"abcd1234-den:neovim",
            b"",
        ];
        assert_eq!(
            wrapper_session(&argv, "panda@box"),
            Some("abcd1234-den:neovim")
        );
        assert_eq!(wrapper_session(&argv, "other"), None);
        assert_eq!(wrapper_session(&argv[..2], "panda@box"), None);
        let shell: [&[u8]; 5] = [b"den", b"ssh", b"panda@box", b"x", b""];
        assert_eq!(wrapper_session(&shell, "panda@box"), None);
    }

    #[test]
    fn the_surface_comes_out_of_the_wrapper_environment() {
        let environ = b"PATH=/usr/bin\0GHOSTTY_SURFACE_ID=0x5581a3f0\0SHELL=/bin/fish\0";
        assert_eq!(
            env_value(environ, "GHOSTTY_SURFACE_ID").as_deref(),
            Some("0x5581a3f0")
        );
        assert_eq!(env_value(environ, "GHOSTTY_SURFACE"), None);
    }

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
        // Another dend takes the path after that probe.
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
        assert_eq!(socket_state(&path).await, SocketState::Free);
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
        let removed = sweep_stale_client_sockets(&dir, std::slice::from_ref(&bound)).await;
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

    #[test]
    fn session_names_are_one_plain_token() {
        assert!(check_session_name("abcd1234-den:lazygit").is_ok());
        for bad in ["", "..", "a/b", "-rf", "a\nb", "a\u{1b}[31m"] {
            assert!(check_session_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_the_exact_new_project_name_runs_the_picker() {
        assert!(is_new_project_session("ssh-newproject-4242"));
        for other in [
            "ssh-newproject-",
            "ssh-newproject-12x",
            "ssh-newproject",
            "ssh-desktop",
            "ssh-newproject-1:tool",
        ] {
            assert!(!is_new_project_session(other), "{other:?}");
        }
    }

    #[test]
    fn proc_stat_reads_parent_and_session() {
        let (comm, ppid, session) = proc_stat(std::process::id()).expect("own stat");
        assert!(!comm.is_empty());
        assert_eq!(ppid, std::os::unix::process::parent_id());
        assert!(session > 0);
    }
}
