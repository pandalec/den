//! Remote-driven mode: a host that runs den is used from this machine. The
//! host dend decides (workspaces, tabs, config); this dend only draws the
//! screens and tabs (docs/protocol.md, Remote-driven mode).
//!
//! Local screens of remote tabs are never read from a remote session's
//! environment (that value is absent, or a stale id of another screen): the
//! tab wrapper `den remote-attach` registers its own.

use super::ops::Ownership;
use super::support::{check_host, local_dir};
use super::*;
use crate::ssh::{DenProbe, RouteForward, ssh_tab_argv};
use den_protocol::ClientRequest;

const PROBE_TTL: Duration = Duration::from_secs(30);
/// A relayed status is only recorded on the other screen, so an answer that
/// takes this long is stale anyway.
const RELAY_REPLY_WITHIN: Duration = Duration::from_secs(5);
pub(super) const PENDING_TTL: Duration = Duration::from_secs(60);
/// More members than this in one request is not a workspace.
const MAX_MEMBERS: usize = 32;
/// Tabs and screens one host may open here per minute.
pub(super) const CLIENT_BUDGET: usize = 60;
/// A client's ssh is the shell, sshd-session and sshd above the attach.
const ANCESTOR_DEPTH: usize = 4;

/// A client screen that shows one of this host's sessions: the connection it
/// attached through (its `den attach-session`, which became the `zmx attach`),
/// and its name for listings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClientAttach {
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

impl ClientAttach {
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

/// The local screen of one tab of a remote workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LocalTabScreen {
    pub project: String,
    pub screen: String,
    pub pid: Option<u32>,
}

/// What the next `attach-session` of a name starts: the host's own answer
/// to a routed `den tab` / `den open`, so only the name crosses the route.
/// `expires_at` is wall-clock ms, not an Instant: a pending attach must
/// outlive a restart of this dend for the rest of its TTL.
pub(crate) struct NextAttach {
    pub(crate) dir: Option<PathBuf>,
    pub(crate) argv: Vec<String>,
    pub(crate) labels: Vec<String>,
    pub(crate) env: Vec<(String, String)>,
    pub(crate) expires_at: u64,
}

impl NextAttach {
    pub(super) fn new(
        dir: Option<PathBuf>,
        argv: Vec<String>,
        labels: Vec<String>,
        env: Vec<(String, String)>,
    ) -> Self {
        Self {
            dir,
            argv,
            labels,
            env,
            expires_at: crate::journal::now_unix_ms() + PENDING_TTL.as_millis() as u64,
        }
    }

    pub(super) fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "dir": self.dir.as_ref().map(|d| d.display().to_string()),
            "argv": self.argv,
            "labels": self.labels,
            "env": self.env.iter().map(|(k, v)| [k, v]).collect::<Vec<_>>(),
            "expires_at": self.expires_at,
        })
    }

    pub(super) fn from_json(entry: &serde_json::Value) -> Option<Self> {
        let dir = match &entry["dir"] {
            serde_json::Value::String(dir) => Some(PathBuf::from(dir)),
            serde_json::Value::Null => None,
            _ => return None,
        };
        let strings = |key: &str| -> Option<Vec<String>> {
            entry[key]
                .as_array()?
                .iter()
                .map(|v| v.as_str().map(str::to_string))
                .collect()
        };
        let env = entry["env"]
            .as_array()?
            .iter()
            .map(|pair| {
                let pair = pair.as_array()?;
                Some((
                    pair.first()?.as_str()?.to_string(),
                    pair.get(1)?.as_str()?.to_string(),
                ))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            dir,
            argv: strings("argv")?,
            labels: strings("labels")?,
            env,
            expires_at: entry["expires_at"].as_u64()?,
        })
    }
}

/// Why a routed action could not be drawn on the client screen.
#[derive(Debug)]
pub(super) enum RouteFail {
    /// Nobody listens on the route and nothing was sent: that screen's dend
    /// is gone (a restart, say), so one retry after a moment may find it.
    ConnectFailed(String),
    /// The request was sent and the screen closed without answering.
    Dropped(String),
    /// No answer in time. The screen may only be asleep: a session it still
    /// views keeps its route and nothing is drawn here.
    NoReply(String),
    /// Not a routable request after all (a remote path, say).
    Local,
    Api(ApiError),
}

impl RouteFail {
    pub(super) fn reason(&self) -> &str {
        match self {
            RouteFail::ConnectFailed(why) | RouteFail::Dropped(why) | RouteFail::NoReply(why) => {
                why
            }
            RouteFail::Local => "not routable",
            RouteFail::Api(error) => &error.message,
        }
    }

    fn retryable(&self) -> bool {
        matches!(self, RouteFail::ConnectFailed(_) | RouteFail::Dropped(_))
    }

    fn disposition(self, viewed: bool, can_draw: bool) -> Disposition {
        let disposition = match self {
            RouteFail::Local => Disposition::AsLocal,
            RouteFail::Api(error) if error.code == ErrorCode::NotFound && !viewed => {
                Disposition::DrawHere
            }
            RouteFail::Api(error) => Disposition::Answer(error),
            _ if viewed => Disposition::Refuse,
            _ => Disposition::DrawHereAfterDropping,
        };
        match disposition {
            Disposition::DrawHere | Disposition::DrawHereAfterDropping if !can_draw => {
                Disposition::Refuse
            }
            other => other,
        }
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum Disposition {
    AsLocal,
    DrawHere,
    DrawHereAfterDropping,
    Refuse,
    Answer(ApiError),
}

fn ownership_for(viewed: bool) -> Ownership {
    if viewed {
        Ownership::Deferred
    } else {
        Ownership::Own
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

#[derive(Debug, thiserror::Error)]
pub(super) enum RouteImportError {
    #[error("the journal cannot be read for the den-routes import: {0}")]
    Read(#[from] den_protocol::journal::JournalReadError),
    #[error("the imported routes could not be flushed to the journal")]
    Flush,
}

/// One-time import of the legacy den-routes file. The marker goes last and
/// the file moves aside only after a fsynced flush, so a failed import
/// leaves the file for the next start; a line whose socket does not answer
/// Live is not imported, the filter recovery applies too.
pub(super) async fn import_legacy_routes(
    journal: &crate::journal::Journal,
    legacy: &Path,
) -> Result<bool, RouteImportError> {
    let read = match den_protocol::journal::read_journal(journal.path()) {
        Ok(read) => read,
        Err(den_protocol::journal::JournalReadError::NotFound(_)) => return Ok(false),
        Err(e) => return Err(RouteImportError::Read(e)),
    };
    if read.entries.iter().any(|e| {
        e["type"].as_str() == Some(crate::journal::MIGRATED_TYPE)
            && e["origin"].as_str() == Some(crate::journal::ROUTES_IMPORT_ORIGIN)
    }) {
        return Ok(false);
    }
    if !legacy.exists() {
        return Ok(false);
    }
    let text = match std::fs::read_to_string(legacy) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => {
            tracing::warn!(
                "den-routes {} is unreadable ({e}); left in place for the next start",
                legacy.display()
            );
            return Ok(false);
        }
    };
    let mut imported = 0usize;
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
        journal
            .append_wait(
                "route_bound",
                serde_json::json!({
                    "session": session,
                    "route": route,
                    "origin": crate::journal::ROUTES_IMPORT_ORIGIN,
                }),
            )
            .await
            .map_err(|_| RouteImportError::Flush)?;
        imported += 1;
    }
    journal
        .append_wait(
            crate::journal::MIGRATED_TYPE,
            serde_json::json!({
                "origin": crate::journal::ROUTES_IMPORT_ORIGIN,
                "source": crate::journal::LEGACY_ROUTES_FILE,
                "imported": imported,
            }),
        )
        .await
        .map_err(|_| RouteImportError::Flush)?;
    journal.flush().await.map_err(|_| RouteImportError::Flush)?;
    match crate::fsutil::quarantine(legacy) {
        Ok(moved) => tracing::info!(
            "imported {imported} routes from {} into the journal; moved it to {}",
            legacy.display(),
            moved.display()
        ),
        Err(e) => tracing::warn!(
            "imported {imported} routes from {} but could not move it aside: {e}",
            legacy.display()
        ),
    }
    Ok(true)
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

/// Whether `session` is the workspace session or one of its `workspace:tab`
/// sessions, judged by name alone (the only thing a route carries).
pub(super) fn member_name(session: &str, project: &str) -> bool {
    session == project
        || session
            .strip_prefix(project)
            .is_some_and(|rest| rest.starts_with(':') && rest.len() > 1)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SessionTarget {
    Ssh,
    NewProject(u32),
    Tool { project: String, tool: String },
    Project,
}

impl SessionTarget {
    pub(super) fn parse(name: &str) -> Self {
        if let Some(pid) = new_project_pid(name) {
            return SessionTarget::NewProject(pid);
        }
        if name.starts_with("ssh-") {
            return SessionTarget::Ssh;
        }
        match name.rsplit_once(':') {
            Some((project, tool)) => SessionTarget::Tool {
                project: project.to_string(),
                tool: tool.to_string(),
            },
            None => SessionTarget::Project,
        }
    }
}

fn new_project_pid(name: &str) -> Option<u32> {
    let pid = name.strip_prefix("ssh-newproject-")?;
    if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(pid.parse().unwrap_or(u32::MAX))
}

fn shell_program() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| s.starts_with('/'))
        .unwrap_or_else(|| "/bin/sh".to_string())
}

fn landing_attach_reply(session: &str, argv: Vec<String>) -> Reply {
    let env = env_for(session, None, SessionKind::Ssh);
    Reply::ok(serde_json::json!({
        "session": session,
        "existing": false,
        "attach": {
            "session": session,
            "labels": ["kind=ssh"],
            "argv": argv,
            "env": env_args(&env),
        },
    }))
}

fn existing_attach_reply(session: &str, found: &ZmxSession) -> Reply {
    let project = project_of(found);
    let kind = naming::classify(&found.name, &found.labels, &found.cmd);
    let env = env_for(session, Some(&project), kind);
    Reply::ok(serde_json::json!({
        "session": session,
        "existing": true,
        "attach": {
            "session": session,
            "labels": Vec::<String>::new(),
            "argv": Vec::<String>::new(),
            "env": env_args(&env),
        },
    }))
}

fn pending_attach_reply(session: &str, spec: NextAttach) -> Reply {
    Reply::ok(serde_json::json!({
        "session": session,
        "existing": false,
        "attach": {
            "session": session,
            "dir": spec.dir.as_ref().map(|d| d.display().to_string()),
            "labels": naming::both_label_spellings_str(&spec.labels),
            "argv": spec.argv,
            "env": env_args(&spec.env),
        },
    }))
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

/// The workspace a session belongs to: its workspace label, the part before
/// the tab colon, or the session itself.
pub(super) fn project_of(session: &ZmxSession) -> String {
    naming::label_workspace(&session.labels)
        .map(str::to_string)
        .or_else(|| naming::project_of_tool(&session.name).map(str::to_string))
        .unwrap_or_else(|| session.name.clone())
}

impl<S: Sessions + 'static> Daemon<S> {
    pub(super) fn ping(&self) -> Reply {
        Reply::ok(den_protocol::reply::PingReply {
            protocol_version: PROTOCOL_VERSION,
            protocol_min: den_protocol::PROTOCOL_MIN,
            version: env!("CARGO_PKG_VERSION").to_string(),
            backend: self.screen.backend().to_string(),
            compositor: self.screen.backend() != "none",
            runtime_dir: std::env::var("XDG_RUNTIME_DIR").ok(),
            capabilities: Some(self.capabilities()),
            arch: Some(std::env::consts::ARCH.to_string()),
        })
    }

    pub(super) fn capabilities(&self) -> den_protocol::Capabilities {
        crate::caps::of_this_host(self.screen.backend() != "none")
    }

    /// Whether `host` runs a compatible den, cached for a short while so a
    /// burst of requests does not become a burst of ssh connections.
    pub(super) async fn probe_host(&self, host: &str) -> Result<Option<DenProbe>, ApiError> {
        if let Some((at, probe)) = self.host_state.probes.lock().await.get(host)
            && at.elapsed() < PROBE_TTL
        {
            return Ok(probe.clone());
        }
        let probe = self.host_state.remotes.probe(host).await?;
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
    /// without this the picker right after `den host add` sees no workspaces.
    pub(super) async fn host_table_or_fetch(&self, host: &str) {
        if self
            .table
            .with(|table| table.host_table(host).is_some())
            .await
        {
            return;
        }
        let listed_at = std::time::Instant::now();
        match self.host_state.remotes.list(host).await {
            Ok(sessions) => self.host_poll_ok(host, sessions, listed_at).await,
            Err(e) => tracing::debug!("list {host}: {}", e.message()),
        }
    }

    /// The workspaces of `host` as seen in the polled table, oldest first:
    /// `(workspace, attached, sessions)`.
    pub(super) async fn host_projects(&self, host: &str) -> Vec<(String, bool, usize)> {
        self.table
            .with(|table| {
                let Some(sessions) = table.host_table(host) else {
                    return Vec::new();
                };
                let mut projects: BTreeMap<String, (u64, bool, usize)> = BTreeMap::new();
                for session in sessions {
                    match naming::classify(&session.name, &session.labels, &session.cmd) {
                        SessionKind::Workspace | SessionKind::Tab => {}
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

    /// The members of `project` on `host`, master first (the workspace
    /// session itself, else the oldest), then the tabs in creation order.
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

    /// `den ssh <host>` on a registered host that runs den: the workspaces to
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
        if !probe.speaks_our_protocol() {
            tracing::info!(
                "{host}: den speaks protocol {} (want {PROTOCOL_VERSION}); plain session",
                probe.protocol_range()
            );
            return None;
        }
        self.host_table_or_fetch(host).await;
        let projects = self.host_projects(host).await;
        let projects: Vec<den_protocol::reply::RemoteWorkspace> = projects
            .into_iter()
            .map(
                |(name, attached, sessions)| den_protocol::reply::RemoteWorkspace {
                    display: naming::project_display(&name).to_string(),
                    name,
                    attached,
                    sessions,
                },
            )
            .collect();
        // With no workspace to pick, the terminal becomes a shell on the host
        // that still has a route, so `n` there opens a workspace on this screen.
        Some(Reply::ok(den_protocol::reply::DenModeReply {
            host: host.to_string(),
            mode: "den".to_string(),
            workspaces: projects,
            shell: naming::ssh_name(host),
        }))
    }

    /// Create-or-attach by name, on this (the host) side. The command of a
    /// new tab session comes from this machine's own config; nothing but a
    /// name arrives from the client.
    pub(super) async fn attach_session(
        &self,
        session: &str,
        route: Option<String>,
        client: Option<String>,
        peer_pid: Option<u32>,
    ) -> Result<Reply, ApiError> {
        check_session_name(session)?;
        let target = SessionTarget::parse(session);
        if let Some(route) = route {
            self.register_viewer(session, route, client, peer_pid)
                .await?;
        }
        let existing = self
            .table
            .with(|table| table.local.iter().find(|s| s.name == session).cloned())
            .await;
        if let Some(found) = existing {
            return Ok(existing_attach_reply(session, &found));
        }
        if let Some(spec) = self.take_pending(session) {
            return Ok(pending_attach_reply(session, spec));
        }
        match target {
            SessionTarget::Ssh => Ok(landing_attach_reply(session, vec![shell_program()])),
            SessionTarget::NewProject(_) => Ok(landing_attach_reply(
                session,
                vec!["den".to_string(), "pick-dir".to_string()],
            )),
            SessionTarget::Tool { project, tool } => {
                self.new_tool_attach_reply(session, &project, &tool).await
            }
            SessionTarget::Project => Err(ApiError::new(
                ErrorCode::NoSession,
                format!("no session {session} here, and only tab sessions are created by name"),
            )),
        }
    }

    async fn register_viewer(
        &self,
        session: &str,
        route: String,
        client: Option<String>,
        peer_pid: Option<u32>,
    ) -> Result<(), ApiError> {
        let root = session.split(':').next().unwrap_or(session);
        if self.session_routes.is_claimed(root).await {
            // The tab of a screen that lost the workspace (it was opened
            // here, or the link came back after the workspace was claimed
            // here): its wrapper ends instead of attaching again.
            return Err(ApiError::new(
                ErrorCode::ClaimedByOther,
                format!(
                    "{root} was opened on {}: open it again with den ssh",
                    self.host_label()
                ),
            ));
        }
        self.sweep_dead_viewers().await;
        if self.session_routes.viewer_count().await >= MAX_VIEWERS {
            return Err(ApiError::new(
                ErrorCode::InvalidArgument,
                "too many sessions are viewed from client screens",
            ));
        }
        self.bind_route(session, route.clone()).await;
        self.session_routes
            .add_viewer(
                session,
                ClientAttach {
                    route,
                    client: clean_client(client),
                    pid: peer_pid,
                    since: std::time::Instant::now(),
                    start: peer_pid.and_then(proc_start),
                },
            )
            .await;
        self.publish_session_updated(session);
        Ok(())
    }

    async fn new_tool_attach_reply(
        &self,
        session: &str,
        project: &str,
        tool: &str,
    ) -> Result<Reply, ApiError> {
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
                    format!("workspace {project} has no known directory"),
                )
            })?;
        let hash = project.split('-').next().unwrap_or_default().to_string();
        let config = self.config();
        let argv = match config.workspace.autostart.iter().find(|t| t.name == tool) {
            Some(autostart) => autostart.argv_for(&dir, &hash, &crate::config::runtime_dir()),
            None => Self::tool_argv(tool),
        };
        ensure_socket_parents(&argv);
        let labels = naming::both_label_spellings_str(&[
            "kind=tool".to_string(),
            format!("tool={}", naming::slug(tool)),
            format!("project={}", naming::slug(&project)),
        ]);
        let env = env_for(session, Some(&project), SessionKind::Tab);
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

    /// Records the local screen of a remote tab (from `den remote-attach`).
    pub(super) async fn register_remote_tab(
        &self,
        host: &str,
        session: &str,
        screen: &str,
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
        // A tab that registers belongs to a workspace this dend shows: it
        // stays addressable even after a dend restart lost the set.
        self.session_routes.mark_opened(host, &project);
        self.session_routes.add_tab(
            host,
            session,
            LocalTabScreen {
                project,
                screen: screen.to_string(),
                pid,
            },
        );
    }

    pub(super) fn forget_remote_tab(&self, host: &str, session: &str) {
        self.session_routes.forget_tab(host, session);
    }

    /// A local screen of any tab of `project` on `host`: `+new-tab` on it
    /// reaches the screen all of them share.
    pub(super) fn remote_project_screen(&self, host: &str, project: &str) -> Option<String> {
        self.session_routes.project_screen(host, project)
    }

    pub(super) fn remote_session_screen(&self, host: &str, session: &str) -> Option<String> {
        self.session_routes.session_screen(host, session)
    }

    /// Recovers the tabs of `host` from the wrappers that run on this
    /// screen. A restarted dend (an upgrade restarts it) has an empty tab
    /// table and an empty set of opened workspaces while those tabs are still
    /// on screen, and their wrappers never ask again as long as their ssh
    /// holds: without this, the host could not add a tab to a workspace the
    /// user has open right here.
    pub(super) async fn recover_remote_tabs(&self, host: &str) {
        // Walking `/proc` is a syscall storm: off the runtime, and off the
        // request that asked.
        let wanted = host.to_string();
        let found = tokio::task::spawn_blocking(move || live_wrappers(&wanted))
            .await
            .unwrap_or_default();
        for (session, pid, screen) in found {
            let Some(screen) = screen else {
                continue;
            };
            if self.restores_remote_tab(host, &session) {
                continue;
            }
            self.register_remote_tab(host, &session, &screen, Some(pid))
                .await;
        }
    }

    fn restores_remote_tab(&self, host: &str, session: &str) -> bool {
        self.session_routes.has_tab(host, session)
    }

    /// Records the client screens that draw this host's sessions when this
    /// dend has forgotten them: its tables are memory only, and an upgrade
    /// restarts it while those tabs keep their ssh.
    pub(super) async fn recover_viewers(&self) {
        self.recover_viewers_from(std::path::Path::new("/proc"))
            .await;
    }

    pub(super) async fn recover_viewers_from(&self, root: &std::path::Path) {
        let root = root.to_path_buf();
        let found = tokio::task::spawn_blocking(move || live_viewers_in(&root))
            .await
            .unwrap_or_default();
        if found.is_empty() {
            return;
        }
        tracing::info!(
            "recovered {} client screens from live attaches",
            found.len()
        );
        self.session_routes.adopt_viewers(found).await;
    }

    /// The ssh argv for one tab wrapper run; registers the tab's screen.
    pub(super) async fn remote_argv(
        &self,
        host: &str,
        session: &str,
        screen: Option<&str>,
        pid: Option<u32>,
    ) -> Result<Reply, ApiError> {
        self.registered_host(host).await?;
        check_session_name(session)?;
        if let Some(screen) = screen {
            if !crate::terminal::is_screen_id(screen) {
                return Err(ApiError::new(
                    ErrorCode::InvalidArgument,
                    "invalid screen id",
                ));
            }
            self.register_remote_tab(host, session, screen, pid).await;
        }
        let route = self.route_forward(host).await;
        let clipboard = self.clipboard_forward(host).await;
        let argv = ssh_tab_argv(host, session, route.as_ref(), clipboard.as_ref());
        Ok(Reply::ok(den_protocol::reply::RemoteArgvReply { argv }))
    }

    /// The master of the workspace becomes the calling terminal; the other
    /// members open as tabs of its screen (or as screens, without a
    /// screen to add tabs to).
    pub(super) async fn open_remote_project(
        &self,
        host: &str,
        project: &str,
        screen: Option<&str>,
    ) -> Result<Reply, ApiError> {
        self.registered_host(host).await?;
        let members = self.host_members(host, project).await;
        let Some(master) = members.first() else {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                format!("workspace {project} has no sessions on {host}"),
            ));
        };
        let master_name = master.name.clone();
        if let Some(screen) = screen {
            if !crate::terminal::is_screen_id(screen) {
                return Err(ApiError::new(
                    ErrorCode::InvalidArgument,
                    "invalid screen id",
                ));
            }
            self.register_remote_tab(host, &master_name, screen, None)
                .await;
        }
        self.session_routes.mark_opened(host, project);
        // The workspace now lives on this screen: the host closes its own
        // screen of it (last opener owns). Best effort.
        let mut errors = Vec::new();
        if let Err(e) = self.host_state.remotes.claim(host, project).await {
            tracing::warn!("claim {project} on {host}: {}", e.message());
            // Without the claim the host keeps its claim mark: tabs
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
        Ok(Reply::ok(den_protocol::reply::OpenRemoteWorkspaceReply {
            session: format!("{host}/{master_name}"),
            attach: den_protocol::reply::AttachArgv {
                argv: vec![
                    "den".to_string(),
                    "remote-attach".to_string(),
                    host.to_string(),
                    master_name.clone(),
                ],
            },
            tabs: members
                .iter()
                .skip(1)
                .map(|m| m.name.clone())
                .collect::<Vec<_>>(),
            errors,
        }))
    }

    /// True when `host` runs a den that speaks this protocol. Whether that
    /// host has a compositor says nothing about where screens are drawn.
    pub(super) async fn is_remote_driven(&self, host: &str) -> bool {
        matches!(
            self.probe_host(host).await,
            Ok(Some(probe)) if probe.speaks_our_protocol()
        )
    }

    /// A workspace of a remote-driven host, asked for without a terminal (a
    /// panel click, `den focus host/name`): shown here as a screen with all
    /// its tabs, and claimed from the host (last opener owns). Already shown
    /// here, it is brought forward.
    pub(super) async fn open_remote_from_panel(
        &self,
        host: &str,
        project: &str,
    ) -> Result<Reply, ApiError> {
        self.registered_host(host).await?;
        let shown = self.session_routes.is_opened(host, project);
        if shown
            && let Some(screen) = self.remote_project_screen(host, project)
            && let Some(argv) = crate::terminal::current().present_argv(&screen)
        {
            if let Err(e) = self.host_state.remotes.claim(host, project).await {
                tracing::warn!("claim {project} on {host}: {}", e.message());
            }
            self.sessions
                .launch("", None, &[], &argv)
                .await
                .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))?;
            return Ok(Reply::ok(den_protocol::reply::RemotePanelReply {
                session: format!("{host}/{project}"),
                host: host.to_string(),
                restored: None,
                errors: None,
            }));
        }
        let members = self.host_members(host, project).await;
        if members.is_empty() {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                format!("workspace {project} has no sessions on {host}"),
            ));
        }
        self.session_routes.mark_opened(host, project);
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
        Ok(Reply::ok(den_protocol::reply::RemotePanelReply {
            session: format!("{host}/{project}"),
            host: host.to_string(),
            restored: Some(names.iter().map(|n| format!("{host}/{n}")).collect()),
            errors: Some(errors),
        }))
    }

    /// One more tab (or screen) running the wrapper for `member`.
    pub(super) async fn open_remote_tab(
        &self,
        host: &str,
        project: &str,
        member: &str,
    ) -> Result<(), ApiError> {
        let screen = self.remote_project_screen(host, project);
        self.open_remote_tab_on(host, member, screen.as_deref())
            .await
    }

    pub(super) async fn open_remote_tab_on(
        &self,
        host: &str,
        member: &str,
        screen: Option<&str>,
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
        match screen {
            Some(screen) => {
                let argv = terminal.new_tab_argv(screen, title.as_deref(), &wrapper);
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
                let argv = terminal.new_screen_argv(Some(&window_title), None, &wrapper);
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
        if let Some(path) = self.session_routes.client_socket(host) {
            return Some(path);
        }
        let _one_at_a_time = self.session_routes.binding().await;
        let path = self.client_socket_path(host)?;
        if let Some(path) = self.session_routes.client_socket(host) {
            return Some(path);
        }
        let listener = match bind_private_socket(&path).await {
            Ok(listener) => listener,
            Err(e) => {
                tracing::warn!("client socket {}: {e}", path.display());
                return self.session_routes.client_socket(host);
            }
        };
        self.client_tx.send((host.to_string(), listener)).ok()?;
        self.session_routes
            .remember_client_socket(host, path.clone());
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
        self.session_routes.forget_client_socket(host);
        self.client_socket(host).await.is_some()
    }

    /// Stops `host`'s client socket from being reachable: the host is no
    /// longer registered, so a tab that still looks for it must find nothing
    /// instead of a listener that can only say "not registered".
    pub(super) async fn unbind_client_socket(&self, host: &str) {
        let path = self
            .session_routes
            .client_socket(host)
            .or_else(|| self.client_socket_path(host));
        self.session_routes.forget_client_socket(host);
        if let Some(path) = path {
            let _ = std::fs::remove_file(path);
        }
    }

    /// `host`'s client socket path, and whether a listener answers there.
    pub(super) async fn client_socket_state(&self, host: &str) -> (Option<PathBuf>, bool) {
        let path = match self.client_socket_path(host) {
            Some(path) => path,
            None => return (None, false),
        };
        let listening = self.session_routes.has_client_socket(host)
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
        let bound: Vec<PathBuf> = self.session_routes.bound_client_sockets();
        for path in sweep_stale_client_sockets(&dir, &bound).await {
            tracing::info!("removed stale client socket {}", path.display());
        }
    }

    /// Whether `project` is drawn on another screen: on the client side,
    /// one this dend opened from the host; on the host side, one a client
    /// screen views here. Automatic restores leave those alone.
    pub(super) async fn remote_owned(&self, host: Option<&str>, project: &str) -> bool {
        match host {
            Some(host) => self.session_routes.is_opened(host, project),
            None => {
                self.session_routes.has_viewer_of(project).await
                    || !self.session_routes.routes_of(project).await.is_empty()
            }
        }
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
        let snapshot: Vec<(String, ClientAttach)> = self.session_routes.viewers().await;
        // Every one of these is a `/proc` read per viewer.
        let attached = attached.to_vec();
        let (viewed, gone) = tokio::task::spawn_blocking(move || {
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
            (viewed, gone)
        })
        .await
        .unwrap_or_default();
        if !gone.is_empty() {
            self.session_routes.forget_gone(&gone).await;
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
        self.session_routes
            .viewer(session)
            .await
            .is_some_and(|v| v.is_live(session))
    }

    /// Whether a client screen views any session of `project`.
    pub(super) async fn has_viewers(&self, project: &str) -> bool {
        self.session_routes.has_viewer_of(project).await
    }

    /// Tells listeners that `session` changed (who views it, for one).
    fn publish_session_updated(&self, session: &str) {
        self.bus.publish(|seq| Event::SessionUpdated {
            seq,
            session: session.to_string(),
        });
    }

    fn host_label(&self) -> String {
        match crate::env::hostname() {
            "" => "this host".to_string(),
            hostname => hostname.to_string(),
        }
    }

    pub(super) async fn bind_route(&self, session: &str, route: String) {
        self.session_routes.bind_route(session, route).await;
    }

    async fn drop_route(&self, route: &str) {
        self.session_routes.drop_route(route).await;
    }

    /// Puts back the routes the journal carries for tabs still attached; a
    /// route whose socket does not answer Live is dropped, like the
    /// den-routes file recovery did.
    pub(super) async fn recover_routes(&self) {
        let Some(dir) = self.socket_dir.get().cloned() else {
            return;
        };
        let Some(journal) = self.journal.clone() else {
            return;
        };
        if let Err(e) = journal.flush().await {
            tracing::warn!("the journal could not be flushed before route recovery: {e}");
        }
        let legacy = dir.join(crate::journal::LEGACY_ROUTES_FILE);
        if let Err(e) = import_legacy_routes(&journal, &legacy).await {
            tracing::warn!("the den-routes file could not be imported: {e}");
        }
        let candidates = match den_protocol::journal::read_journal(journal.path()) {
            Ok(read) => super::replay_routes(&read.entries),
            Err(e) => {
                tracing::warn!("the journal could not be replayed for route recovery: {e}");
                return;
            }
        };
        let mut kept: Vec<(String, String)> = Vec::new();
        let mut dead: Vec<(String, String)> = Vec::new();
        for (session, route) in candidates {
            if socket_state(Path::new(&route)).await == SocketState::Live {
                kept.push((session, route));
            } else {
                dead.push((session, route));
            }
        }
        if !kept.is_empty() {
            tracing::info!("recovered {} routes of tabs still attached", kept.len());
        }
        self.session_routes.restore_routes(&kept).await;
        self.session_routes.journal_dropped_routes(&dead).await;
    }

    /// What a host's request means on this (the client) screen.
    pub(super) async fn handle_client(
        &self,
        host: &str,
        request: ClientRequest,
    ) -> Result<Reply, ApiError> {
        self.registered_host(host).await?;
        match request {
            ClientRequest::OpenWorkspace {
                workspace: project,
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
                        "a workspace and its members, by name",
                    ));
                }
                for member in &members {
                    check_session_name(member)?;
                }
                let mut first_screen = None;
                if let Some(from) = &from {
                    check_session_name(from)?;
                    first_screen = self.remote_session_screen(host, from);
                }
                self.session_routes
                    .charge_host_screen_budget(host, members.len())?;
                self.session_routes.mark_opened(host, &project);
                self.session_routes.drop_project_tabs(host, &project);
                self.open_remote_project_window(host, &project, &members, first_screen)
                    .await?;
                Ok(Reply::ok(serde_json::json!({ "opened": members })))
            }
            ClientRequest::EnsureTab {
                workspace: project,
                session,
            } => {
                self.require_opened(host, &project, &session).await?;
                self.session_routes.charge_host_screen_budget(host, 1)?;
                // A tab that already draws this session is brought forward, not
                // spawned again: a panel that re-ensures on every refresh would
                // otherwise add one tab per refresh.
                let address = format!("{host}/{session}");
                let mut known = self.session_routes.has_tab(host, &session);
                if !known {
                    // A wrapper this dend spawned never registers a screen
                    // (only the CLI asks for its argv), so the launch itself is
                    // the record that a tab draws the session.
                    known = self.spawned_within(&address, SPAWNED_STILL_DRAWN).await;
                }
                if !known {
                    self.recover_remote_tabs(host).await;
                    known = self.session_routes.has_tab(host, &session);
                }
                if known {
                    if let Some(screen) = self.remote_session_screen(host, &session)
                        && let Some(argv) = crate::terminal::current().present_argv(&screen)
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
                let Some(screen) = self.screen_after_recovery(host, &session).await else {
                    return Err(ApiError::new(
                        ErrorCode::NotFound,
                        format!("no tab of {session} here"),
                    ));
                };
                let Some(argv) = crate::terminal::current().present_argv(&screen) else {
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
            ClientRequest::Close { workspace: project } => {
                check_session_name(&project)?;
                if !self.opened_after_recovery(host, &project).await {
                    return Err(ApiError::new(
                        ErrorCode::NotFound,
                        format!("workspace {project} is not open here"),
                    ));
                }
                let tabs = self.session_routes.take_project_tabs(host, &project);
                self.session_routes.forget_opened(host, &project);
                for (session, pid) in &tabs {
                    close_wrapper(pid, host, session).await;
                }
                Ok(Reply::ok(serde_json::json!({ "closed": tabs.len() })))
            }
            ClientRequest::Clipboard { mime, data } => {
                let bytes = self.write_clipboard(&mime, &data).await?;
                Ok(Reply::ok(serde_json::json!({ "bytes": bytes })))
            }
            ClientRequest::Notify { session, body } => {
                check_session_name(&session)?;
                let body = crate::status::clean_notification(&body);
                if body.is_empty() {
                    return Err(ApiError::new(
                        ErrorCode::InvalidArgument,
                        "a notification needs a body",
                    ));
                }
                self.show_notification(&body);
                Ok(Reply::ok(serde_json::json!({ "notified": body.len() })))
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

    async fn screen_after_recovery(&self, host: &str, session: &str) -> Option<String> {
        if let Some(screen) = self.remote_session_screen(host, session) {
            return Some(screen);
        }
        self.recover_remote_tabs(host).await;
        self.remote_session_screen(host, session)
    }

    async fn opened_after_recovery(&self, host: &str, project: &str) -> bool {
        if self.is_opened(host, project) {
            return true;
        }
        self.recover_remote_tabs(host).await;
        self.is_opened(host, project)
    }

    /// A request may add a tab only to a workspace this dend opened from that
    /// host, and only for one of that workspace's own sessions.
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
                format!("{session} is not a session of workspace {project}"),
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
                "workspace {project} is not open from {host} here (no tab of it on this screen; \
                 `den ssh {host}` opens it again)"
            ),
        ))
    }

    fn is_opened(&self, host: &str, project: &str) -> bool {
        self.session_routes.is_opened(host, project)
    }

    async fn open_remote_project_window(
        &self,
        host: &str,
        project: &str,
        members: &[String],
        first_screen: Option<String>,
    ) -> Result<(), ApiError> {
        let Some((first, rest)) = members.split_first() else {
            return Ok(());
        };
        self.open_remote_tab_on(host, first, first_screen.as_deref())
            .await?;
        if rest.is_empty() {
            return Ok(());
        }
        // The wrapper of the first tab registers its screen once it runs;
        // a second from the same screen follows it. A second is plenty, and
        // the rest open either way.
        let mut wait = Duration::from_millis(100);
        for _ in 0..10 {
            if self.remote_project_screen(host, project).is_some() {
                break;
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(Duration::from_millis(400));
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
    /// tab that waits for the user shows there as nothing at all.
    pub(super) fn spawn_status_relay(daemon: Arc<Daemon<S>>) {
        let mut live = daemon.bus.live();
        let mut stopping = daemon.shutdown.stopping();
        let pending: Arc<std::sync::Mutex<std::collections::HashMap<String, String>>> =
            Arc::default();
        let relaying: Arc<std::sync::Mutex<std::collections::HashSet<String>>> = Arc::default();
        tokio::spawn(async move {
            loop {
                let event = tokio::select! {
                    event = live.recv() => event,
                    _ = stopping.wait() => return,
                };
                let event = match event {
                    Ok(event) => event,
                    // Statuses are cheap and only the newest matters per
                    // session: a lagging relay skips, it never stops.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                        tracing::debug!("status relay lagged, {missed} events skipped");
                        continue;
                    }
                    Err(_) => return,
                };
                match event {
                    // A screen that does not answer holds its own relay for
                    // the deadline and nobody else's: the newest status per
                    // session waits in `pending`, one flusher per session
                    // keeps their order.
                    Event::StatusChanged {
                        session, status, ..
                    } => {
                        pending.lock_or_recover().insert(session.clone(), status);
                        if !relaying.lock_or_recover().insert(session.clone()) {
                            continue;
                        }
                        let daemon = Arc::clone(&daemon);
                        let pending = Arc::clone(&pending);
                        let relaying = Arc::clone(&relaying);
                        tokio::spawn(async move {
                            loop {
                                let status = pending.lock_or_recover().remove(&session);
                                let Some(status) = status else {
                                    break;
                                };
                                let Some(route) = daemon.display_route(&session).await else {
                                    continue;
                                };
                                daemon.relay_status(&route, &session, status).await;
                            }
                            relaying.lock_or_recover().remove(&session);
                        });
                    }
                    // A tab asking for attention: the screen that draws the
                    // session shows it, wherever the tab runs.
                    Event::Notification { session, body, .. } => {
                        let Some(route) = daemon.display_route(&session).await else {
                            continue;
                        };
                        let request = ClientRequest::Notify {
                            session: session.clone(),
                            body,
                        };
                        if let Err(fail) = daemon
                            .send_route_raw(&route, &request, RELAY_REPLY_WITHIN)
                            .await
                        {
                            tracing::debug!(
                                "notification of {session} not relayed: {}",
                                fail.reason()
                            );
                        }
                    }
                    // Every other event belongs to the screens, not to this
                    // relay.
                    _ => {}
                }
            }
        });
    }

    /// Shows a notification the host relayed: this machine's screen is where
    /// the user is looking, the host's is not.
    fn show_notification(&self, body: &str) {
        let notifier = Arc::clone(&self.notifier);
        let body = body.to_string();
        // `notify-send` is a process spawn: not on the runtime.
        tokio::spawn(async move {
            let _ = tokio::task::spawn_blocking(move || notifier.notify(&body)).await;
        });
    }

    /// What a screen missed by attaching after the tab spoke: the status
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
        self.session_routes.route(session).await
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
        // The host itself draws this workspace on a client screen (a new
        // workspace, a tab, a restored tab): that screen owns it again, so
        // its tabs may attach. Cleared before the send (the tabs it opens
        // attach while it runs), put back when it did not reach the client.
        let lifted = match request {
            ClientRequest::OpenWorkspace {
                workspace: project, ..
            }
            | ClientRequest::EnsureTab {
                workspace: project, ..
            } => self
                .session_routes
                .lift_claim(project)
                .await
                .then(|| project.clone()),
            _ => None,
        };
        let sent = self.send_route_raw(route, request, reply_within).await;
        if let (Some(project), Err(_)) = (lifted, &sent) {
            self.session_routes.mark_claimed(&project).await;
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
                    return Err(RouteFail::ConnectFailed(e.to_string()));
                }
                Ok(Err(e)) => return Err(RouteFail::NoReply(e.to_string())),
                Err(_) => return Err(RouteFail::NoReply("connect timed out".to_string())),
            };
        let (rd, mut wr) = stream.into_split();
        let mut line = serde_json::to_string(request).expect("client request serializes");
        line.push('\n');
        wr.write_all(line.as_bytes())
            .await
            .map_err(|e| RouteFail::Dropped(e.to_string()))?;
        let mut lines = BufReader::new(rd).lines();
        let reply = match tokio::time::timeout(reply_within, lines.next_line()).await {
            Ok(Ok(Some(reply))) => reply,
            Ok(Ok(None)) => return Err(RouteFail::Dropped("closed without a reply".to_string())),
            Ok(Err(e)) => return Err(RouteFail::Dropped(e.to_string())),
            Err(_) => return Err(RouteFail::NoReply("no reply in time".to_string())),
        };
        match serde_json::from_str::<Reply>(&reply) {
            Ok(Reply::Err(error)) => Err(RouteFail::Api(error)),
            Ok(reply) => Ok(reply),
            Err(e) => Err(RouteFail::Dropped(format!("bad reply: {e}"))),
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
        // take its workspace away from that screen: when the screen cannot be
        // reached, nothing is drawn here and nothing is claimed back.
        let viewed = self.is_viewed(from).await;
        let Some(route) = self.display_route(from).await else {
            return Box::pin(self.dispatch(request, ownership_for(viewed))).await;
        };
        let mut attempt = 0;
        let routed = loop {
            let outcome = match request.clone() {
                Request::Tab {
                    name,
                    dir,
                    workspace: project,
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
                Err(fail) if fail.retryable() && attempt == 1 => {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    continue;
                }
                _ => break outcome,
            }
        };
        match routed {
            Ok(reply) => Ok(reply),
            Err(fail) => {
                let reason = fail.reason().to_string();
                match fail.disposition(viewed, self.can_draw()) {
                    Disposition::Answer(error) => Err(error),
                    Disposition::AsLocal => {
                        Box::pin(self.dispatch(request, ownership_for(viewed))).await
                    }
                    // The screen has nothing of this workspace (its tabs are
                    // gone, or its dend restarted before it claimed them back):
                    // while this session is not viewed from there, draw on
                    // this screen instead of failing the tab a user asked
                    // for.
                    Disposition::DrawHere => {
                        tracing::info!("route {route}: {reason} - drawing on this screen");
                        Box::pin(self.dispatch(request, Ownership::Own)).await
                    }
                    // The screen still shows this session, so the workspace
                    // stays with it: a notebook that wakes up must not find
                    // its tabs duplicated here. Only a retry can help, and
                    // that is done.
                    Disposition::Refuse => {
                        tracing::warn!(
                            "route {route} did not answer ({reason}); nothing was changed"
                        );
                        Err(no_screen())
                    }
                    Disposition::DrawHereAfterDropping => {
                        tracing::warn!(
                            "route {route} is unusable ({reason}); drawing on this screen"
                        );
                        self.drop_route(&route).await;
                        Box::pin(self.dispatch(request, Ownership::Own)).await
                    }
                }
            }
        }
    }

    fn add_pending(&self, session: &str, spec: NextAttach) {
        self.session_routes.add_pending(session, spec);
    }

    fn take_pending(&self, session: &str) -> Option<NextAttach> {
        self.session_routes.take_pending(session)
    }

    async fn local_session(&self, name: &str) -> Option<ZmxSession> {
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
        let dir = dir.ok_or_else(|| ApiError::new(ErrorCode::Io, "tab requires a directory"))?;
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
                    Self::tool_argv(&name)
                } else {
                    argv
                };
                ensure_socket_parents(&command);
                let mut vars = env_for(&session, Some(&project), SessionKind::Tab);
                vars.extend(
                    env.iter()
                        .filter_map(|e| e.split_once('='))
                        .map(|(k, v)| (k.to_string(), v.to_string())),
                );
                self.add_pending(
                    &session,
                    NextAttach::new(
                        Some(path),
                        command,
                        vec![
                            "kind=tool".to_string(),
                            format!("tool={}", naming::slug(&name)),
                            format!("project={}", naming::slug(&project)),
                        ],
                        vars,
                    ),
                );
            }
            self.send_route(
                route,
                &ClientRequest::EnsureTab {
                    workspace: project.clone(),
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
                    workspace: project,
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
        // The workspace moves to the client's screen: this one lets go.
        self.claim_local_screen(&name).await;
        self.send_route(
            route,
            &ClientRequest::OpenWorkspace {
                workspace: name.clone(),
                members,
                from: attach.then(|| from.to_string()),
            },
        )
        .await?;
        Ok(Reply::ok(
            serde_json::json!({ "session": name, "existing": !existing.is_empty() }),
        ))
    }

    /// The sessions a new workspace starts with and the specs `attach-session`
    /// will create them from: the autostart tabs, or the launcher.
    fn plan_new_project(&self, project: &str, path: &Path, cmd: &[String]) -> Vec<String> {
        let config = self.config();
        let hash = naming::dir_hash(path);
        let mut plan: Vec<(String, Option<String>, Vec<String>)> = Vec::new();
        if !cmd.is_empty() {
            plan.push((project.to_string(), None, cmd.to_vec()));
        } else if config.workspace.autostart.is_empty() {
            plan.push((project.to_string(), None, config.launcher.command.argv()));
        } else {
            for tool in &config.workspace.autostart {
                plan.push((
                    naming::tool_name(project, &tool.name),
                    Some(tool.name.clone()),
                    tool.argv_for(path, &hash, &crate::config::runtime_dir()),
                ));
            }
        }
        let mut names = Vec::new();
        for (session, tool, argv) in plan {
            ensure_socket_parents(&argv);
            let (kind, labels) = match &tool {
                Some(tool) => (
                    SessionKind::Tab,
                    vec![
                        "kind=tool".to_string(),
                        format!("tool={tool}"),
                        format!("project={project}"),
                    ],
                ),
                None => (SessionKind::Workspace, vec!["kind=project".to_string()]),
            };
            self.add_pending(
                &session,
                NextAttach::new(
                    Some(path.to_path_buf()),
                    argv,
                    labels,
                    env_for(&session, Some(project), kind),
                ),
            );
            names.push(session);
        }
        names
    }

    /// Closes this machine's own screen of `project` (a client screen
    /// claimed it). Best effort: no screen is fine.
    pub(super) async fn claim_local_screen(&self, project: &str) {
        if let Ok(FocusDecision::FocusScreen(id)) = self.registry.focus_query(project).await {
            match self.screen.close(id).await {
                Ok(()) => tracing::info!("closed own screen of {project} for a client screen"),
                Err(e) => tracing::warn!("cannot close own screen of {project}: {e}"),
            }
        }
    }

    /// The workspace is being used on this machine again: the client screens
    /// that had it lose their tabs, and their routes go. Last opener owns.
    ///
    /// The client may be asleep or unreachable, so nothing here depends on
    /// it answering: this host ends the `zmx attach` processes that client
    /// screens hold (so the sessions really are free to draw here), and
    /// remembers the claim so a tab that reconnects later is refused.
    /// The close request to the client is a courtesy, with a short limit.
    pub(super) async fn claim_back(&self, project: &str) {
        let collect = || async {
            (
                self.session_routes.viewers_of(project).await,
                self.session_routes.routes_of(project).await,
            )
        };
        let (sessions, routes) = collect().await;
        if sessions.is_empty() && routes.is_empty() {
            return;
        }
        // Mark first, collect again: a tab that attaches in between is
        // either refused or caught by the second look.
        self.session_routes.mark_claimed(project).await;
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
                    workspace: project.to_string(),
                };
                if let Err(fail) = self
                    .send_route_within(route, &request, CLAIM_BACK_REPLY)
                    .await
                {
                    tracing::debug!("claim back {project}: route {route}: {}", fail.reason());
                }
            }
        };
        if tokio::time::timeout(CLAIM_BACK_REPLY, closes)
            .await
            .is_err()
        {
            tracing::debug!("claim back {project}: the client did not answer in time");
        }
        for route in &routes {
            self.drop_route(route).await;
        }
        let names: Vec<String> = sessions
            .iter()
            .map(|(session, _)| session.clone())
            .collect();
        self.session_routes.forget_viewers(&names).await;
        for session in &names {
            self.publish_session_updated(session);
        }
        wait_pids_reaped(&ending).await;
        self.wait_zmx_clients_gone(&sessions).await;
    }

    /// Restoring right after a claim reads the session table. It must
    /// show the sessions free, or their tabs look attached and are skipped
    /// (one tab, the rest missing). zmx needs a moment to see a closed
    /// client, so list again, bounded.
    async fn wait_zmx_clients_gone(&self, ended: &[(String, ClientAttach)]) {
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
        tracing::warn!("claim back: sessions still show clients; going on");
    }
}

/// A new viewer is not pruned before this: its process is about to exec.
#[cfg(not(test))]
const VIEWER_GRACE: Duration = Duration::from_secs(10);
#[cfg(test)]
const VIEWER_GRACE: Duration = Duration::ZERO;
/// Client-screen attaches a host tracks at once (a real use is a handful).
pub(super) const MAX_VIEWERS: usize = 256;
/// How long the courtesy close to a client may take.
const CLAIM_BACK_REPLY: Duration = Duration::from_secs(2);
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
async fn wait_pids_reaped(pids: &[u32]) {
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
    tracing::warn!("claim back: a client attach did not end; going on");
}

/// The session of a `den remote-attach <host> <session>` argv, the process
/// every tab of a remote workspace runs.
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
/// wrappers themselves: `(session, pid, screen)`. The tab table is memory
/// only, a wrapper is not.
fn live_wrappers(host: &str) -> Vec<(String, u32, Option<String>)> {
    let mut wrappers = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return wrappers;
    };
    let screen_var = crate::terminal::current().screen_env_var();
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
        let screen = std::fs::read(entry.path().join("environ"))
            .ok()
            .and_then(|raw| env_value(&raw, screen_var))
            .filter(|value| crate::terminal::is_screen_id(value));
        wrappers.push((session.to_string(), pid, screen));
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
fn live_viewers_in(root: &std::path::Path) -> Vec<(String, ClientAttach)> {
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
            ClientAttach {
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
    let serving = Arc::new(tokio::sync::Semaphore::new(socket::MAX_CONNECTIONS));
    let mut stopping = daemon.shutdown.stopping();
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            _ = stopping.wait() => return,
        };
        let stream = match accepted {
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
        let Ok(permit) = Arc::clone(&serving).try_acquire_owned() else {
            tracing::warn!(
                "refused a connection on {host}: {} are being served",
                socket::MAX_CONNECTIONS
            );
            continue;
        };
        let (daemon, host) = (daemon.clone(), host.clone());
        tokio::spawn(async move {
            let _serving = permit;
            let (rd, mut wr) = stream.into_split();
            let mut lines = BufReader::new(rd);
            while let Some(line) = socket::next_line(&mut lines).await {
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
    fn the_screen_comes_out_of_the_wrapper_environment() {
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
        // The probe gives up after 500 ms and calls that Unknown, which is
        // what a loaded machine can produce; the state settles on its own.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while socket_state(&path).await != SocketState::Free {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the stale socket never stopped looking live"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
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
        // A probe that runs out its deadline reports Unknown, which the sweep
        // rightly keeps: give the machine time to answer before judging it.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let removed = loop {
            let removed = sweep_stale_client_sockets(&dir, std::slice::from_ref(&bound)).await;
            if !removed.is_empty() || tokio::time::Instant::now() >= deadline {
                break removed;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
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
        assert_eq!(
            SessionTarget::parse("ssh-newproject-4242"),
            SessionTarget::NewProject(4242)
        );
        for other in [
            "ssh-newproject-",
            "ssh-newproject-12x",
            "ssh-newproject",
            "ssh-desktop",
            "ssh-newproject-1:tool",
        ] {
            assert_eq!(SessionTarget::parse(other), SessionTarget::Ssh, "{other:?}");
        }
    }

    #[test]
    fn an_ssh_name_is_the_landing_shell_of_a_host() {
        assert_eq!(SessionTarget::parse("ssh-desktop"), SessionTarget::Ssh);
    }

    #[test]
    fn a_new_project_name_is_the_picker_tab_of_that_pid() {
        assert_eq!(
            SessionTarget::parse("ssh-newproject-1:tool"),
            SessionTarget::Ssh
        );
        assert_eq!(
            SessionTarget::parse("ssh-newproject-4242"),
            SessionTarget::NewProject(4242)
        );
    }

    #[test]
    fn a_name_with_a_colon_is_a_tab_of_that_workspace() {
        assert_eq!(
            SessionTarget::parse("abcd1234-den:lazygit"),
            SessionTarget::Tool {
                project: "abcd1234-den".to_string(),
                tool: "lazygit".to_string(),
            }
        );
        assert_eq!(
            SessionTarget::parse("a:b:c"),
            SessionTarget::Tool {
                project: "a:b".to_string(),
                tool: "c".to_string(),
            }
        );
    }

    #[test]
    fn a_bare_name_is_a_workspace_session() {
        assert_eq!(SessionTarget::parse("abcd1234-den"), SessionTarget::Project);
    }

    #[test]
    fn every_failed_route_has_one_disposition() {
        fn not_found() -> RouteFail {
            RouteFail::Api(ApiError::new(ErrorCode::NotFound, "no such session"))
        }
        let table: Vec<(RouteFail, bool, bool, Disposition)> = vec![
            (RouteFail::Local, true, true, Disposition::AsLocal),
            (RouteFail::Local, false, true, Disposition::AsLocal),
            (RouteFail::Local, false, false, Disposition::AsLocal),
            (not_found(), false, true, Disposition::DrawHere),
            (
                not_found(),
                true,
                true,
                Disposition::Answer(ApiError::new(ErrorCode::NotFound, "no such session")),
            ),
            (
                RouteFail::Api(ApiError::new(ErrorCode::Io, "boom")),
                false,
                true,
                Disposition::Answer(ApiError::new(ErrorCode::Io, "boom")),
            ),
            (
                RouteFail::Api(ApiError::new(ErrorCode::Io, "boom")),
                true,
                true,
                Disposition::Answer(ApiError::new(ErrorCode::Io, "boom")),
            ),
            (
                RouteFail::ConnectFailed("gone".to_string()),
                true,
                true,
                Disposition::Refuse,
            ),
            (
                RouteFail::Dropped("closed".to_string()),
                true,
                true,
                Disposition::Refuse,
            ),
            (
                RouteFail::NoReply("timeout".to_string()),
                true,
                true,
                Disposition::Refuse,
            ),
            (
                RouteFail::ConnectFailed("gone".to_string()),
                false,
                true,
                Disposition::DrawHereAfterDropping,
            ),
            (
                RouteFail::Dropped("closed".to_string()),
                false,
                true,
                Disposition::DrawHereAfterDropping,
            ),
            (
                RouteFail::NoReply("timeout".to_string()),
                false,
                true,
                Disposition::DrawHereAfterDropping,
            ),
            (not_found(), false, false, Disposition::Refuse),
            (
                RouteFail::ConnectFailed("gone".to_string()),
                false,
                false,
                Disposition::Refuse,
            ),
            (
                RouteFail::Dropped("closed".to_string()),
                false,
                false,
                Disposition::Refuse,
            ),
            (
                RouteFail::NoReply("timeout".to_string()),
                false,
                false,
                Disposition::Refuse,
            ),
        ];
        for (fail, viewed, can_draw, want) in table {
            let reason = fail.reason().to_string();
            assert_eq!(
                fail.disposition(viewed, can_draw),
                want,
                "viewed={viewed} can_draw={can_draw} reason={reason}"
            );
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
