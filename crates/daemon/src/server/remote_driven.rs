//! Local screens of remote tabs are never read from a remote session's
//! environment (absent, or a stale id of another screen): the wrapper registers its own.

use super::ops::Ownership;
pub(super) use super::remote_driven_client::{CLIENT_BUDGET, CLIENT_OP_BUDGET};
use super::remote_driven_client::{SocketState, socket_state};
use super::remote_driven_procfs::{
    DIRECT_HOST_ENV, DIRECT_SESSION_ENV, is_zmx_attach, live_viewers_in, live_wrappers,
    owner_class_for_screen, proc_start, terminal_shell_of, wrapper_launch_token,
    wrapper_process_session,
};
pub(crate) use super::remote_driven_procfs::{env_value, ppid_in};
use super::support::{check_host, local_dir};
use super::*;
use crate::ssh::{DenProbe, RouteForward, ssh_tab_argv};
use den_protocol::ClientRequest;

const PROBE_TTL: Duration = Duration::from_secs(30);
const RELAY_REPLY_WITHIN: Duration = Duration::from_secs(5);
pub(super) const PENDING_TTL: Duration = Duration::from_secs(60);
const MAX_MEMBERS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClientAttach {
    pub route: String,
    pub client: Option<String>,
    pub pid: Option<u32>,
    pub since: std::time::Instant,
    /// Start time of that process (`/proc/<pid>/stat` field 22): a reused
    /// pid is a different process.
    pub start: Option<u64>,
}

impl ClientAttach {
    pub(super) fn is_live(&self, session: &str) -> bool {
        match (self.pid, self.start) {
            (Some(pid), Some(start)) => {
                proc_start(pid) == Some(start) && is_zmx_attach(pid, session)
            }
            _ => false,
        }
    }
}

pub(super) fn clean_client(client: Option<String>) -> Option<String> {
    client.map(|c| c.trim().to_string()).filter(|c| {
        !c.is_empty()
            && c.len() <= 64
            && c.chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    })
}

pub(super) const SPAWNED_STILL_DRAWN: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LocalTabScreen {
    pub workspace: String,
    pub screen: String,
    pub owner_class: Option<String>,
    pub pid: Option<u32>,
    pub start: Option<u64>,
}

impl LocalTabScreen {
    pub(super) fn is_live(&self) -> bool {
        match (self.pid, self.start) {
            (Some(pid), Some(start)) => proc_start(pid) == Some(start),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ExistingTab {
    pub screen: String,
    pub owner_class: Option<String>,
}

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

    pub(crate) fn from_json(entry: &serde_json::Value) -> Option<Self> {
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

#[derive(Debug)]
pub(super) enum RouteFail {
    ConnectFailed(String),
    Dropped(String),
    NoReply(String),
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

#[derive(Debug, thiserror::Error)]
pub(super) enum RouteImportError {
    #[error("the journal cannot be read for the den-routes import: {0}")]
    Read(#[from] den_journal::JournalReadError),
    #[error("the imported routes could not be flushed to the journal")]
    Flush,
}

/// The marker goes last and the file moves aside only after a fsynced flush,
/// so a failed import leaves the file for the next start.
pub(super) async fn import_legacy_routes(
    journal: &crate::journal::Journal,
    legacy: &Path,
) -> Result<bool, RouteImportError> {
    let read = match den_journal::read_journal(journal.path()) {
        Ok(read) => read,
        Err(den_journal::JournalReadError::NotFound(_)) => return Ok(false),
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
            .append_entry_wait(&crate::journal_entry::JournalEntry::RouteBound {
                session: session.to_string(),
                route: route.to_string(),
                origin: Some(crate::journal::ROUTES_IMPORT_ORIGIN.to_string()),
            })
            .await
            .map_err(|_| RouteImportError::Flush)?;
        imported += 1;
    }
    journal
        .append_entry_wait(&crate::journal_entry::JournalEntry::Migrated {
            origin: crate::journal::ROUTES_IMPORT_ORIGIN.to_string(),
            source: crate::journal::LEGACY_ROUTES_FILE.to_string(),
            imported: imported as u64,
        })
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

pub(super) fn member_name(session: &str, workspace: &str) -> bool {
    session == workspace
        || session
            .strip_prefix(workspace)
            .is_some_and(|rest| rest.starts_with(':') && rest.len() > 1)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SessionTarget {
    Ssh,
    NewWorkspace(u32),
    Tab { workspace: String, tab: String },
    Workspace,
}

impl SessionTarget {
    pub(super) fn parse(name: &str) -> Self {
        if let Some(pid) = new_workspace_pid(name) {
            return SessionTarget::NewWorkspace(pid);
        }
        if name.starts_with("ssh-") {
            return SessionTarget::Ssh;
        }
        match name.rsplit_once(':') {
            Some((workspace, tab)) => SessionTarget::Tab {
                workspace: workspace.to_string(),
                tab: tab.to_string(),
            },
            None => SessionTarget::Workspace,
        }
    }
}

fn new_workspace_pid(name: &str) -> Option<u32> {
    let pid = name.strip_prefix("ssh-newworkspace-")?;
    if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(pid.parse().unwrap_or(u32::MAX))
}

/// A new-workspace session runs `den pick-workspace` here, which needs fzf.
fn new_workspace_picker_error(target: &SessionTarget, fzf: bool) -> Option<ApiError> {
    if fzf || !matches!(target, SessionTarget::NewWorkspace(_)) {
        return None;
    }
    Some(ApiError::new(
        ErrorCode::NotProvisioned,
        "no fzf on this host: the new-workspace picker needs it; install fzf here, or open \
         a workspace with `den open <host>:<path>`",
    ))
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
    let workspace = workspace_of(found);
    let kind = naming::classify(&found.name, &found.labels, &found.cmd);
    let env = env_for(session, Some(&workspace), kind);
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
            "labels": spec.labels,
            "argv": spec.argv,
            "env": env_args(&spec.env),
        },
    }))
}

pub(super) fn check_session_name(name: &str) -> Result<(), ApiError> {
    if den_zmx::session_socket(name).is_none()
        || name.starts_with('-')
        || name.len() > 200
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-:".contains(&b))
    {
        return Err(ApiError::new(
            ErrorCode::InvalidArgument,
            format!("invalid session name {name:?}"),
        ));
    }
    Ok(())
}

pub(super) fn workspace_of(session: &ZmxSession) -> String {
    naming::workspace_of_tab(&session.name)
        .map(str::to_string)
        .or_else(|| naming::label_workspace(&session.labels).map(str::to_string))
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

    pub(super) async fn probe_host(&self, host: &str) -> Result<Option<DenProbe>, ApiError> {
        if let Some((at, probe)) = self.host_state.probes.lock().await.get(host)
            && at.elapsed() < PROBE_TTL
        {
            return Ok(probe.clone());
        }
        let probe = self.host_state.remotes.probe(host).await?;
        if probe.is_some() {
            self.host_state
                .probes
                .lock()
                .await
                .insert(host.to_string(), (std::time::Instant::now(), probe.clone()));
        }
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

    pub(super) async fn host_workspaces(&self, host: &str) -> Vec<(String, bool, usize)> {
        self.table
            .with(|table| {
                let Some(sessions) = table.host_table(host) else {
                    return Vec::new();
                };
                let mut workspaces: BTreeMap<String, (u64, bool, usize)> = BTreeMap::new();
                for session in sessions {
                    match naming::classify(&session.name, &session.labels, &session.cmd) {
                        SessionKind::Workspace | SessionKind::Tab => {}
                        SessionKind::Ssh | SessionKind::Other => continue,
                    }
                    let entry =
                        workspaces
                            .entry(workspace_of(session))
                            .or_insert((u64::MAX, false, 0));
                    entry.0 = entry.0.min(session.created);
                    entry.1 |= session.clients > 0;
                    entry.2 += 1;
                }
                let mut out: Vec<(String, (u64, bool, usize))> = workspaces.into_iter().collect();
                out.sort_by_key(|(name, (created, _, _))| (*created, name.clone()));
                out.into_iter()
                    .map(|(name, (_, attached, count))| (name, attached, count))
                    .collect()
            })
            .await
    }

    pub(super) async fn host_members(&self, host: &str, workspace: &str) -> Vec<ZmxSession> {
        self.table
            .with(|table| {
                let mut members: Vec<ZmxSession> = table
                    .host_table(host)
                    .into_iter()
                    .flatten()
                    .filter(|s| naming::is_member(s, workspace))
                    .cloned()
                    .collect();
                members.sort_by_key(|s| (s.name != workspace, s.created));
                members
            })
            .await
    }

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
        let workspaces = self.host_workspaces(host).await;
        let workspaces: Vec<den_protocol::reply::RemoteWorkspace> = workspaces
            .into_iter()
            .map(
                |(name, attached, sessions)| den_protocol::reply::RemoteWorkspace {
                    display: naming::workspace_display(&name).to_string(),
                    name,
                    attached,
                    sessions,
                },
            )
            .collect();
        Some(Reply::ok(den_protocol::reply::DenModeReply {
            host: host.to_string(),
            mode: "den".to_string(),
            workspaces,
            shell: naming::ssh_name(host),
        }))
    }

    pub(super) async fn attach_existing_session(
        &self,
        session: &str,
        created: u64,
        pid: u32,
        route: Option<String>,
        client: Option<String>,
        peer_pid: Option<u32>,
    ) -> Result<Reply, ApiError> {
        check_session_name(session)?;
        if pid == 0 {
            return Err(ApiError::new(
                ErrorCode::NoSession,
                format!("no existing session {session} with pid 0"),
            ));
        }
        let listed = self
            .sessions
            .list()
            .await
            .map_err(|error| ApiError::new(ErrorCode::Io, error.to_string()))?;
        let found = listed.into_iter().find(|candidate| {
            candidate.name == session && candidate.created == created && candidate.pid == Some(pid)
        });
        let Some(found) = found else {
            return Err(ApiError::new(
                ErrorCode::NoSession,
                format!("no existing session {session} with created {created} and pid {pid}"),
            ));
        };
        if let Some(route) = route {
            self.register_viewer(session, route, client, peer_pid)
                .await?;
        }
        Ok(existing_attach_reply(session, &found))
    }

    pub(super) async fn attach_session(
        &self,
        session: &str,
        route: Option<String>,
        client: Option<String>,
        peer_pid: Option<u32>,
    ) -> Result<Reply, ApiError> {
        check_session_name(session)?;
        let target = SessionTarget::parse(session);
        if let Some(error) = new_workspace_picker_error(&target, crate::caps::fzf_on_path()) {
            return Err(error);
        }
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
        if matches!(target, SessionTarget::Workspace)
            && let Some(found) = self.await_listed_session(session).await
        {
            return Ok(existing_attach_reply(session, &found));
        }
        match target {
            SessionTarget::Ssh => Ok(landing_attach_reply(session, vec![shell_program()])),
            SessionTarget::NewWorkspace(_) => Ok(landing_attach_reply(
                session,
                vec!["den".to_string(), "pick-workspace".to_string()],
            )),
            SessionTarget::Tab { workspace, tab } => {
                self.new_tab_attach_reply(session, &workspace, &tab).await
            }
            SessionTarget::Workspace => Err(ApiError::new(
                ErrorCode::NoSession,
                format!("no session {session} here, and only tab sessions are created by name"),
            )),
        }
    }

    async fn await_listed_session(&self, session: &str) -> Option<ZmxSession> {
        let _ = tokio::time::timeout(REQUEST_RELIST_WITHIN, self.refresh_local()).await;
        if let Some(found) = self.local_session(session).await {
            return Some(found);
        }
        if !self.journal_expects(session).await {
            return None;
        }
        let deadline = std::time::Instant::now() + self.timeouts.read_or_recover().attach_miss;
        let mut wait = Duration::from_millis(25);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return None;
            }
            tokio::time::sleep(left.min(wait)).await;
            wait = (wait * 2).min(Duration::from_millis(400));
            let _ = tokio::time::timeout(REQUEST_RELIST_WITHIN, self.refresh_local()).await;
            if let Some(found) = self.local_session(session).await {
                return Some(found);
            }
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

    pub(super) async fn detach_viewer(
        &self,
        session: &str,
        route: &str,
    ) -> Result<Reply, ApiError> {
        check_session_name(session)?;
        if route.is_empty() {
            return Err(ApiError::new(
                ErrorCode::InvalidArgument,
                "detach-viewer requires a route",
            ));
        }
        let removed = self.session_routes.detach_viewer(session, route).await;
        if removed {
            if socket_state(std::path::Path::new(route)).await.is_free() {
                let _ = std::fs::remove_file(route);
            }
            self.publish_session_updated(session);
        }
        Ok(Reply::ok(serde_json::json!({ "detached": removed })))
    }

    async fn new_tab_attach_reply(
        &self,
        session: &str,
        workspace: &str,
        tab: &str,
    ) -> Result<Reply, ApiError> {
        let workspace = self.known_workspace(workspace).await?;
        let members = self
            .table
            .with(|table| self.workspace_members(table, &workspace))
            .await;
        let dir = members
            .iter()
            .find_map(crate::sessions::table_cwd_path)
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::NotFound,
                    format!("workspace {workspace} has no known directory"),
                )
            })?;
        let hash = workspace.split('-').next().unwrap_or_default().to_string();
        let config = self.config();
        let argv = match self.tool_argv(tab, &dir, &workspace) {
            Some(argv) => argv,
            None => match config.workspace.autostart.iter().find(|t| t.name == tab) {
                Some(autostart) => autostart.argv_for(&dir, &hash, &crate::config::runtime_dir()),
                None => Self::tab_argv(tab),
            },
        };
        ensure_socket_parents(&argv);
        let labels = vec![
            "kind=tab".to_string(),
            format!("tab={}", naming::argv_hash(&argv)),
            format!("workspace={}", naming::slug(&workspace)),
        ];
        let env = env_for(session, Some(&workspace), SessionKind::Tab);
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

    pub(super) fn recorded_owner_class(
        &self,
        host: &str,
        session: &str,
        screen: &str,
    ) -> Option<String> {
        if let Some(tab) = self.session_routes.tab_screen(host, session)
            && tab.screen == screen
            && let Some(class) = tab.owner_class
        {
            return Some(class);
        }
        self.session_routes.owner_class_for_screen(screen)
    }

    fn remote_present_argv(&self, host: &str, session: &str, screen: &str) -> Option<Vec<String>> {
        let class = self.recorded_owner_class(host, session, screen)?;
        crate::terminal::current().present_argv(&class, screen)
    }

    pub(super) async fn discover_owner_class(
        &self,
        host: &str,
        session: &str,
        screen: &str,
    ) -> Option<String> {
        if let Some(class) = self.recorded_owner_class(host, session, screen) {
            return Some(class);
        }
        let names: Vec<String> = self
            .table
            .with(|table| {
                table
                    .local
                    .iter()
                    .filter(|session| session.clients > 0)
                    .map(|session| session.name.clone())
                    .collect()
            })
            .await;
        let screen_var = crate::terminal::current().screen_env_var();
        let mut candidates = Vec::new();
        for name in names {
            if let Ok(Some(found)) = self.sessions.env_var(&name, screen_var).await
                && found == screen
            {
                candidates.push(crate::naming::screen_class(&name));
            }
        }
        let wanted = screen.to_string();
        if let Some(class) = tokio::task::spawn_blocking(move || owner_class_for_screen(&wanted))
            .await
            .unwrap_or_default()
        {
            return Some(class);
        }
        for class in candidates {
            if self.screen_name_owned(&class).await == Some(true) {
                return Some(class);
            }
        }
        None
    }

    pub(super) async fn register_remote_tab(
        &self,
        host: &str,
        session: &str,
        screen: &str,
        pid: Option<u32>,
    ) -> Result<(), ExistingTab> {
        let workspace = self
            .table
            .with(|table| {
                table
                    .host_table(host)
                    .and_then(|sessions| sessions.iter().find(|s| s.name == session))
                    .map(workspace_of)
            })
            .await
            .unwrap_or_else(|| {
                naming::workspace_of_tab(session)
                    .unwrap_or(session)
                    .to_string()
            });
        let owner_class = if screen.is_empty() {
            None
        } else {
            self.discover_owner_class(host, session, screen).await
        };
        let start = pid.and_then(proc_start);
        self.session_routes.register_tab_cas(
            host,
            session,
            LocalTabScreen {
                workspace: workspace.clone(),
                screen: screen.to_string(),
                owner_class,
                pid,
                start,
            },
        )?;
        self.session_routes.mark_opened(host, &workspace);
        Ok(())
    }

    pub(super) fn forget_remote_tab(
        &self,
        host: &str,
        session: &str,
        pid: Option<u32>,
        start: Option<u64>,
    ) -> bool {
        let Some(tab) = self.session_routes.tab_screen(host, session) else {
            if pid.is_none() && start.is_none() {
                self.session_routes.clear_spawning(host, session);
                return true;
            }
            return false;
        };
        if (pid.is_some() || tab.pid.is_some()) && tab.pid != pid {
            return false;
        }
        if start.is_some() && tab.start != start {
            return false;
        }
        self.session_routes.forget_tab_cas(host, session, tab.start)
    }

    pub(super) fn remote_workspace_screen(&self, host: &str, workspace: &str) -> Option<String> {
        self.session_routes.workspace_screen(host, workspace)
    }

    pub(super) fn remote_session_screen(&self, host: &str, session: &str) -> Option<String> {
        self.session_routes.session_screen(host, session)
    }

    fn remote_tab_spawned(&self, host: &str, session: &str) -> bool {
        self.session_routes
            .spawning_within(host, session, SPAWNED_STILL_DRAWN)
    }

    fn remote_tab_known(&self, host: &str, session: &str, was_opened: bool) -> bool {
        self.session_routes.has_tab(host, session)
            || (was_opened && self.remote_tab_spawned(host, session))
    }

    async fn prune_remote_tabs(&self, host: &str) {
        let registered = self.session_routes.tab_screens(host);
        if registered.is_empty() {
            return;
        }
        let checked = tokio::task::spawn_blocking(move || {
            registered
                .into_iter()
                .map(|(session, tab)| {
                    let live = tab.is_live();
                    let pid_none = tab.pid.is_none();
                    let start = tab.start;
                    (session, live, pid_none, start)
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        let mut recover = false;
        for (session, live, pid_none, start) in checked {
            if live || self.remote_tab_spawned(host, &session) {
                continue;
            }
            if pid_none {
                recover = true;
            } else {
                self.session_routes.forget_tab_cas(host, &session, start);
            }
        }
        if !recover {
            return;
        }
        self.recover_remote_tabs(host).await;
        for (session, tab) in self.session_routes.tab_screens(host) {
            if tab.pid.is_none() && !self.remote_tab_spawned(host, &session) {
                self.session_routes
                    .forget_tab_cas(host, &session, tab.start);
            }
        }
    }

    pub(super) async fn recover_remote_tabs(&self, host: &str) {
        self.recover_remote_tabs_except(host, None, None).await;
    }

    async fn recover_remote_tabs_except(
        &self,
        host: &str,
        exclude: Option<u32>,
        only_session: Option<&str>,
    ) {
        let wanted = host.to_string();
        let found = tokio::task::spawn_blocking(move || live_wrappers(&wanted))
            .await
            .unwrap_or_default();
        for (session, pid, screen) in found {
            if Some(pid) == exclude || only_session.is_some_and(|wanted| wanted != session.as_str())
            {
                continue;
            }
            let screen = screen.unwrap_or_default();
            let _ = self
                .register_remote_tab(host, &session, &screen, Some(pid))
                .await;
        }
    }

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

    pub(super) async fn remote_argv(
        &self,
        host: &str,
        session: &str,
        screen: Option<&str>,
        pid: Option<u32>,
    ) -> Result<Reply, ApiError> {
        self.registered_host(host).await?;
        check_session_name(session)?;
        if let Some(screen) = screen
            && !crate::terminal::is_screen_id(screen)
        {
            return Err(ApiError::new(
                ErrorCode::InvalidArgument,
                "invalid screen id",
            ));
        }
        self.recover_remote_tabs_except(host, pid, Some(session))
            .await;
        if let Err(existing) = self
            .register_remote_tab(host, session, screen.unwrap_or(""), pid)
            .await
        {
            let address = format!("{host}/{session}");
            if screen.is_none() {
                return Err(ApiError::new(
                    ErrorCode::Unsupported,
                    format!(
                        "an existing attach of {address} cannot be presented to this request; use its current terminal or den ssh"
                    ),
                ));
            }
            let Some(class) = existing.owner_class else {
                return Err(ApiError::new(
                    ErrorCode::Unsupported,
                    format!(
                        "the terminal owner of {address} is unknown; not starting a duplicate attach"
                    ),
                ));
            };
            let Some(argv) = crate::terminal::current().present_argv(&class, &existing.screen)
            else {
                return Err(ApiError::new(
                    ErrorCode::Unsupported,
                    format!("the terminal owner of {address} cannot present its screen"),
                ));
            };
            if let Err(e) = self.sessions.launch("", None, &[], &argv).await {
                tracing::warn!("present existing tab {address}: launch failed: {e}");
            }
            return Ok(Reply::ok(den_protocol::reply::RemoteArgvReply {
                argv: Vec::new(),
                existing: true,
            }));
        }
        let route = self.route_forward(host).await;
        let clipboard = self.clipboard_forward(host).await;
        let argv = ssh_tab_argv(host, session, route.as_ref(), clipboard.as_ref());
        let mut marked = vec![
            "env".to_string(),
            format!("{DIRECT_HOST_ENV}={host}"),
            format!("{DIRECT_SESSION_ENV}={session}"),
        ];
        marked.extend(argv);
        Ok(Reply::ok(den_protocol::reply::RemoteArgvReply {
            argv: marked,
            existing: false,
        }))
    }

    pub(super) async fn open_remote_workspace(
        &self,
        host: &str,
        workspace: &str,
        screen: Option<&str>,
    ) -> Result<Reply, ApiError> {
        self.registered_host(host).await?;
        if let Some(screen) = screen
            && !crate::terminal::is_screen_id(screen)
        {
            return Err(ApiError::new(
                ErrorCode::InvalidArgument,
                "invalid screen id",
            ));
        }
        let members = self.host_members(host, workspace).await;
        let Some(master) = members.first() else {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                format!("workspace {workspace} has no sessions on {host}"),
            ));
        };
        let master_name = master.name.clone();
        let mut errors = Vec::new();
        if let Err(e) = self.host_state.remotes.claim(host, workspace).await {
            tracing::warn!("claim {workspace} on {host}: {}", e.message());
            errors.push(format!(
                "claim of {workspace} on {host} failed ({}): its tabs may be refused; run den claim {workspace} there",
                e.message()
            ));
        }
        let _opening = self.session_routes.open_workspace_slot().await;
        let was_opened = self.is_opened(host, workspace);
        self.prune_remote_tabs(host).await;
        self.recover_remote_tabs(host).await;
        let master_known = self.remote_tab_known(host, &master_name, was_opened);
        if let Some(screen) = screen
            && !master_known
        {
            let _ = self
                .register_remote_tab(host, &master_name, screen, None)
                .await;
        }
        self.session_routes.mark_opened(host, workspace);
        let mut tabs = Vec::new();
        for member in members.iter().skip(1) {
            if self.remote_tab_known(host, &member.name, was_opened) {
                continue;
            }
            match self.open_remote_tab(host, workspace, &member.name).await {
                Ok(true) => tabs.push(member.name.clone()),
                Ok(false) => {}
                Err(e) => errors.push(format!("{}: {}", member.name, e.message)),
            }
        }
        Ok(Reply::ok(den_protocol::reply::OpenRemoteWorkspaceReply {
            session: format!("{host}/{master_name}"),
            attach: den_protocol::reply::AttachArgv {
                argv: vec![
                    "den".to_string(),
                    "host".to_string(),
                    "attach".to_string(),
                    host.to_string(),
                    master_name.clone(),
                ],
            },
            tabs,
            errors,
        }))
    }

    pub(super) async fn is_remote_driven(&self, host: &str) -> bool {
        matches!(
            self.probe_host(host).await,
            Ok(Some(probe)) if probe.speaks_our_protocol()
        )
    }

    pub(super) async fn open_remote_from_panel(
        &self,
        host: &str,
        workspace: &str,
    ) -> Result<Reply, ApiError> {
        self.registered_host(host).await?;
        let shown = self.session_routes.is_opened(host, workspace);
        if shown
            && let Some(screen) = self.remote_workspace_screen(host, workspace)
            && let Some(class) = self.recorded_owner_class(host, workspace, &screen)
            && let Some(argv) = crate::terminal::current().present_argv(&class, &screen)
        {
            if let Err(e) = self.host_state.remotes.claim(host, workspace).await {
                tracing::warn!("claim {workspace} on {host}: {}", e.message());
            }
            self.sessions
                .launch("", None, &[], &argv)
                .await
                .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))?;
            return Ok(Reply::ok(den_protocol::reply::RemotePanelReply {
                session: format!("{host}/{workspace}"),
                host: host.to_string(),
                restored: None,
                errors: None,
            }));
        }
        let members = self.host_members(host, workspace).await;
        if members.is_empty() {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                format!("workspace {workspace} has no sessions on {host}"),
            ));
        }
        self.session_routes.mark_opened(host, workspace);
        let mut errors = Vec::new();
        if let Err(e) = self.host_state.remotes.claim(host, workspace).await {
            tracing::warn!("claim {workspace} on {host}: {}", e.message());
            errors.push(format!(
                "claim of {workspace} on {host} failed ({}): its tabs may be refused; run den claim {workspace} there",
                e.message()
            ));
        }
        let names: Vec<String> = members.iter().map(|m| m.name.clone()).collect();
        self.open_remote_workspace_screen(host, workspace, &names, None)
            .await?;
        Ok(Reply::ok(den_protocol::reply::RemotePanelReply {
            session: format!("{host}/{workspace}"),
            host: host.to_string(),
            restored: Some(names.iter().map(|n| format!("{host}/{n}")).collect()),
            errors: Some(errors),
        }))
    }

    pub(super) async fn open_remote_tab(
        &self,
        host: &str,
        workspace: &str,
        member: &str,
    ) -> Result<bool, ApiError> {
        let screen = self.remote_workspace_screen(host, workspace);
        self.open_remote_tab_on(host, member, screen.as_deref())
            .await
    }

    pub(super) async fn open_remote_tab_on(
        &self,
        host: &str,
        member: &str,
        screen: Option<&str>,
    ) -> Result<bool, ApiError> {
        let display = match member.rsplit_once(':') {
            Some((_, tab)) if !tab.is_empty() => tab.to_string(),
            _ => naming::workspace_display(member).to_string(),
        };
        let address = format!("{host}/{member}");
        if !self.session_routes.reserve_spawn(host, member) {
            return Ok(false);
        }
        let target = match screen {
            Some(screen) => {
                let Some(class) = self.recorded_owner_class(host, member, screen) else {
                    self.session_routes.clear_spawning(host, member);
                    return Err(ApiError::new(
                        ErrorCode::Unsupported,
                        format!(
                            "the terminal owner of workspace {host}/{member} is unknown; open it on a new screen first"
                        ),
                    ));
                };
                Some((screen.to_string(), class))
            }
            None => None,
        };
        let terminal = crate::terminal::current();
        let session_name = member.rsplit_once(':').map(|(ws, _)| ws).unwrap_or(member);
        let session_display = crate::naming::workspace_display(session_name);
        let title = self
            .config()
            .tab_title
            .render_title(&display, &display, session_display)
            .map(|t| crate::token::sanitize(&t));
        let mut attempt = 0;
        loop {
            attempt += 1;
            let serialized = if target.is_some() {
                Some(self.tab_launcher.slot().await)
            } else {
                None
            };
            let token = crate::token::Token::generate();
            let token_text = token.to_string();
            let wrapper = vec![
                "env".to_string(),
                format!("DEN_LAUNCH={token_text}"),
                "den".to_string(),
                "host".to_string(),
                "attach".to_string(),
                host.to_string(),
                member.to_string(),
            ];
            let launched = match target.clone() {
                Some((screen, class)) => {
                    let argv = terminal.new_tab_argv(&class, &screen, title.as_deref(), &wrapper);
                    self.sessions
                        .launch("", None, &[], &argv)
                        .await
                        .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))
                }
                None => {
                    let tab = title.clone().unwrap_or_else(|| display.clone());
                    let screen_title = crate::token::sanitize(&tab);
                    let class = crate::naming::screen_class(&address);
                    let argv =
                        terminal.new_screen_argv(&class, Some(&screen_title), None, &wrapper);
                    self.launch_owned_screen(&class, &screen_title, None, &[], &argv)
                        .await
                }
            };
            if let Err(error) = launched {
                self.session_routes.clear_spawning(host, member);
                return Err(error);
            }
            self.registry.register_launch(&address, token).await;
            self.mark_spawned(&address).await;
            let started = self.remote_wrapper_started(host, member, &token_text).await;
            drop(serialized);
            let started = match started {
                Ok(started) => started,
                Err(error) => {
                    self.session_routes.clear_spawning(host, member);
                    return Err(error);
                }
            };
            if started {
                return Ok(true);
            }
            let late = self
                .remote_wrapper_token_present(host, member, &token_text)
                .await;
            match late {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                Err(error) => {
                    self.session_routes.clear_spawning(host, member);
                    return Err(error);
                }
            }
            self.session_routes.clear_spawning(host, member);
            if attempt == 2 {
                return Err(ApiError::new(
                    ErrorCode::SpawnFailed,
                    format!("the terminal did not start {address} after two launches"),
                ));
            }
            if !self.session_routes.reserve_spawn(host, member) {
                if self
                    .session_routes
                    .tab_screen(host, member)
                    .is_some_and(|tab| tab.is_live())
                {
                    return Ok(false);
                }
                return Err(ApiError::new(
                    ErrorCode::SpawnFailed,
                    format!("another launch of {address} is already in flight"),
                ));
            }
            if let Err(error) = self.session_routes.charge_host_screen_budget(host, 1) {
                self.session_routes.clear_spawning(host, member);
                return Err(error);
            }
        }
    }

    async fn remote_wrapper_started(
        &self,
        host: &str,
        member: &str,
        token: &str,
    ) -> Result<bool, ApiError> {
        let timeout = self.timeouts.read_or_recover().wrapper_start;
        if timeout.is_zero() {
            return Ok(true);
        }
        let deadline = std::time::Instant::now() + timeout;
        let mut wait = Duration::from_millis(25);
        loop {
            if self
                .remote_wrapper_token_present(host, member, token)
                .await?
            {
                return Ok(true);
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            tokio::time::sleep(left.min(wait)).await;
            wait = (wait * 2).min(Duration::from_millis(100));
        }
    }

    async fn remote_wrapper_token_present(
        &self,
        host: &str,
        member: &str,
        token: &str,
    ) -> Result<bool, ApiError> {
        let host = host.to_string();
        let member = member.to_string();
        let token = token.to_string();
        tokio::task::spawn_blocking(move || {
            live_wrappers(&host).iter().any(|(session, pid, _)| {
                session == &member && wrapper_launch_token(*pid).as_deref() == Some(token.as_str())
            })
        })
        .await
        .map_err(|error| {
            ApiError::new(
                ErrorCode::Io,
                format!("could not inspect terminal wrappers: {error}"),
            )
        })
    }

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

    pub(super) async fn remote_owned(&self, host: Option<&str>, workspace: &str) -> bool {
        match host {
            Some(host) => self.session_routes.is_opened(host, workspace),
            None => {
                self.session_routes.has_viewer_of(workspace).await
                    || !self.session_routes.routes_of(workspace).await.is_empty()
            }
        }
    }

    pub(super) async fn viewed_from(
        &self,
        attached: &[String],
    ) -> std::collections::HashMap<String, String> {
        self.live_viewers(attached).await
    }

    pub(super) async fn sweep_dead_viewers(&self) {
        self.live_viewers(&[]).await;
    }

    async fn live_viewers(&self, attached: &[String]) -> std::collections::HashMap<String, String> {
        let snapshot: Vec<(String, ClientAttach)> = self.session_routes.viewers().await;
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

    async fn is_viewed(&self, session: &str) -> bool {
        self.session_routes
            .viewer(session)
            .await
            .is_some_and(|v| v.is_live(session))
    }

    pub(super) async fn has_viewers(&self, workspace: &str) -> bool {
        self.session_routes.has_viewer_of(workspace).await
    }

    pub(super) async fn unreachable_viewer_client(&self, workspace: &str) -> Option<String> {
        let viewers = self.session_routes.viewers_of(workspace).await;
        let mut client = None;
        for (_, viewer) in &viewers {
            if client.is_none() {
                client = viewer.client.clone();
            }
            if socket_state(Path::new(&viewer.route)).await == SocketState::Live {
                return None;
            }
        }
        client.or_else(|| (!viewers.is_empty()).then(|| "a client screen".to_string()))
    }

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

    pub(super) async fn recover_routes(&self) {
        let Some(dir) = self.client_sockets.dir().map(PathBuf::from) else {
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
        let candidates = match den_journal::read_journal(journal.path()) {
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

    pub(super) async fn handle_client(
        &self,
        host: &str,
        request: ClientRequest,
    ) -> Result<Reply, ApiError> {
        self.registered_host(host).await?;
        self.session_routes.charge_host_op_budget(host, 1)?;
        match request {
            ClientRequest::OpenWorkspace {
                workspace,
                members,
                from,
            } => {
                check_session_name(&workspace)?;
                if workspace.contains(':')
                    || members.is_empty()
                    || members.len() > MAX_MEMBERS
                    || members.iter().any(|m| !member_name(m, &workspace))
                {
                    return Err(ApiError::new(
                        ErrorCode::InvalidArgument,
                        "a workspace and its members, by name",
                    ));
                }
                for member in &members {
                    check_session_name(member)?;
                }
                if let Some(from) = &from {
                    check_session_name(from)?;
                }
                self.session_routes
                    .charge_host_screen_budget(host, members.len())?;
                let _opening = self.session_routes.open_workspace_slot().await;
                let was_opened = self.is_opened(host, &workspace);
                self.prune_remote_tabs(host).await;
                self.session_routes.mark_opened(host, &workspace);
                let mut pending = Vec::new();
                for member in &members {
                    if !self.remote_tab_known(host, member, was_opened) {
                        pending.push(member.clone());
                    }
                }
                if !pending.is_empty() {
                    self.recover_remote_tabs(host).await;
                    let mut missing = Vec::new();
                    for member in pending {
                        if !self.remote_tab_known(host, &member, true) {
                            missing.push(member);
                        }
                    }
                    pending = missing;
                }
                if pending.is_empty() {
                    return Ok(Reply::ok(serde_json::json!({ "opened": members })));
                }
                let mut first_screen = self.remote_workspace_screen(host, &workspace);
                if first_screen.is_none()
                    && let Some(from) = &from
                {
                    first_screen = self.remote_session_screen(host, from);
                }
                self.open_remote_workspace_screen(host, &workspace, &pending, first_screen)
                    .await?;
                Ok(Reply::ok(serde_json::json!({ "opened": members })))
            }
            ClientRequest::EnsureTab { workspace, session } => {
                self.require_opened(host, &workspace, &session).await?;
                self.session_routes.charge_host_screen_budget(host, 1)?;
                let _opening = self.session_routes.open_workspace_slot().await;
                // A tab that already draws this session is brought forward, not spawned
                // again: a re-ensuring panel would otherwise add one tab per refresh.
                self.prune_remote_tabs(host).await;
                let mut known = self.remote_tab_known(host, &session, true);
                if !known {
                    self.recover_remote_tabs(host).await;
                    known = self.remote_tab_known(host, &session, true);
                }
                if known {
                    if let Some(screen) = self.remote_session_screen(host, &session)
                        && let Some(argv) = self.remote_present_argv(host, &session, &screen)
                        && let Err(e) = self.sessions.launch("", None, &[], &argv).await
                    {
                        tracing::warn!("present existing tab {host}/{session}: launch failed: {e}");
                    }
                    return Ok(Reply::ok(
                        serde_json::json!({ "tab": session, "existing": true }),
                    ));
                }
                if self.open_remote_tab(host, &workspace, &session).await? {
                    Ok(Reply::ok(serde_json::json!({ "tab": session })))
                } else {
                    Ok(Reply::ok(
                        serde_json::json!({ "tab": session, "existing": true }),
                    ))
                }
            }
            ClientRequest::FocusTab { session } => {
                check_session_name(&session)?;
                if let Some(screen) = self.screen_after_recovery(host, &session).await {
                    let Some(argv) = self.remote_present_argv(host, &session, &screen) else {
                        return Err(ApiError::new(
                            ErrorCode::Unsupported,
                            "this terminal cannot bring a tab forward",
                        ));
                    };
                    self.sessions
                        .launch("", None, &[], &argv)
                        .await
                        .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))?;
                    return Ok(Reply::ok(serde_json::json!({ "focused": session })));
                }
                self.correlate_launches().await;
                let address = format!("{host}/{session}");
                if let Ok(FocusDecision::FocusScreen(id)) =
                    self.registry.focus_query(&address).await
                    && self.screen.focus(id).await.is_ok()
                    && self.wait_focus_verified(id).await
                {
                    return Ok(Reply::ok(serde_json::json!({ "focused": session })));
                }
                if self
                    .session_routes
                    .tab_screen(host, &session)
                    .is_some_and(|tab| tab.screen.is_empty())
                {
                    return Err(ApiError::new(
                        ErrorCode::Unsupported,
                        format!("the tab of {session} exists but has no presentable screen"),
                    ));
                }
                let workspace = session.split(':').next().unwrap_or(&session).to_string();
                if workspace != session
                    && self.is_opened(host, &workspace)
                    && self
                        .open_remote_tab(host, &workspace, &session)
                        .await
                        .is_ok()
                {
                    let mut wait = Duration::from_millis(100);
                    for _ in 0..20 {
                        if let Some(screen) = self.remote_session_screen(host, &session) {
                            let Some(argv) = self.remote_present_argv(host, &session, &screen)
                            else {
                                return Err(ApiError::new(
                                    ErrorCode::Unsupported,
                                    "this terminal cannot bring a tab forward",
                                ));
                            };
                            self.sessions
                                .launch("", None, &[], &argv)
                                .await
                                .map_err(|e| {
                                    ApiError::new(ErrorCode::SpawnFailed, e.to_string())
                                })?;
                            return Ok(Reply::ok(serde_json::json!({ "focused": session })));
                        }
                        tokio::time::sleep(wait).await;
                        wait = (wait * 2).min(Duration::from_millis(400));
                    }
                }
                Err(ApiError::new(
                    ErrorCode::NotFound,
                    format!("no tab of {session} here"),
                ))
            }
            ClientRequest::Close { workspace } => {
                check_session_name(&workspace)?;
                let _opening = self.session_routes.open_workspace_slot().await;
                self.prune_remote_tabs(host).await;
                self.recover_remote_tabs(host).await;
                if !self.is_opened(host, &workspace) {
                    return Err(ApiError::new(
                        ErrorCode::NotFound,
                        format!("workspace {workspace} is not open here"),
                    ));
                }
                let tabs = self.session_routes.take_workspace_tabs(host, &workspace);
                self.session_routes.forget_opened(host, &workspace);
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
            ClientRequest::OpenUrl { url } => {
                den_protocol::validate_url(&url)
                    .map_err(|why| ApiError::new(ErrorCode::InvalidArgument, why))?;
                self.show_url(&url);
                Ok(Reply::ok(serde_json::json!({ "op": "open-url" })))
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

    /// A request may add a tab only to a workspace this dend opened from that
    /// host, and only for one of that workspace's own sessions.
    async fn require_opened(
        &self,
        host: &str,
        workspace: &str,
        session: &str,
    ) -> Result<(), ApiError> {
        check_session_name(workspace)?;
        check_session_name(session)?;
        if !member_name(session, workspace) {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                format!("{session} is not a session of workspace {workspace}"),
            ));
        }
        if self.is_opened(host, workspace) {
            return Ok(());
        }
        self.recover_remote_tabs(host).await;
        if self.is_opened(host, workspace) {
            return Ok(());
        }
        Err(ApiError::new(
            ErrorCode::NotFound,
            format!(
                "workspace {workspace} is not open from {host} here (no tab of it on this screen; \
                 `den ssh {host}` opens it again)"
            ),
        ))
    }

    fn is_opened(&self, host: &str, workspace: &str) -> bool {
        self.session_routes.is_opened(host, workspace)
    }

    async fn open_remote_workspace_screen(
        &self,
        host: &str,
        workspace: &str,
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
        let mut wait = Duration::from_millis(100);
        for _ in 0..10 {
            if self.remote_workspace_screen(host, workspace).is_some() {
                break;
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(Duration::from_millis(400));
        }
        for member in rest {
            if let Err(e) = self.open_remote_tab(host, workspace, member).await {
                tracing::warn!("{host}/{member}: {}", e.message);
            }
        }
        Ok(())
    }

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
                    _ => {}
                }
            }
        });
    }

    fn show_notification(&self, body: &str) {
        let notifier = Arc::clone(&self.notifier);
        let body = body.to_string();
        // `notify-send` is a process spawn: not on the runtime.
        tokio::spawn(async move {
            let _ = tokio::task::spawn_blocking(move || notifier.notify(&body)).await;
        });
    }

    fn show_url(&self, url: &str) {
        let opener = Arc::clone(&self.opener);
        let url = url.to_string();
        // `xdg-open` is a process spawn: not on the runtime.
        tokio::spawn(async move {
            let _ = tokio::task::spawn_blocking(move || opener.open(&url)).await;
        });
    }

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
        // The claim is cleared before the send (the tabs it opens attach while it
        // runs) and put back when it did not reach the client.
        let lifted = match request {
            ClientRequest::OpenWorkspace { workspace, .. }
            | ClientRequest::EnsureTab { workspace, .. } => self
                .session_routes
                .lift_claim(workspace)
                .await
                .then(|| workspace.clone()),
            _ => None,
        };
        let sent = self.send_route_raw(route, request, reply_within).await;
        if let (Some(workspace), Err(_)) = (lifted, &sent) {
            self.session_routes.mark_claimed(&workspace).await;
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
        let mut lines = BufReader::new(rd);
        let reply =
            match tokio::time::timeout(reply_within, super::socket::next_line(&mut lines)).await {
                Ok(Some(reply)) => reply,
                Ok(None) => return Err(RouteFail::Dropped("closed without a reply".to_string())),
                Err(_) => return Err(RouteFail::NoReply("no reply in time".to_string())),
            };
        match serde_json::from_str::<Reply>(&reply) {
            Ok(Reply::Err(error)) => Err(RouteFail::Api(error)),
            Ok(reply) => Ok(reply),
            Err(e) => Err(RouteFail::Dropped(format!("bad reply: {e}"))),
        }
    }

    pub(super) async fn handle_routed(
        &self,
        from: &str,
        request: Request,
    ) -> Result<Reply, ApiError> {
        // A session a client screen shows must not have its workspace taken away:
        // when the screen is unreachable, nothing is drawn here and nothing is claimed back.
        let viewed = self.is_viewed(from).await;
        if viewed && matches!(&request, Request::Restore { .. }) {
            return Err(no_screen());
        }
        let Some(route) = self.display_route(from).await else {
            return Box::pin(self.dispatch(request, ownership_for(viewed))).await;
        };
        let mut attempt = 0;
        let routed = loop {
            let outcome = match request.clone() {
                Request::Tab {
                    name,
                    dir,
                    workspace,
                    argv,
                    env,
                } => {
                    self.routed_tab(&route, name, dir, workspace, argv, env)
                        .await
                }
                Request::Focus { session } => self.routed_focus(&route, &session).await,
                Request::Open {
                    dir, cmd, attach, ..
                } => self.routed_open(&route, from, dir, cmd, attach).await,
                _ => Err(RouteFail::Local),
            };
            attempt += 1;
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
                    Disposition::DrawHere => {
                        tracing::info!("route {route}: {reason} - drawing on this screen");
                        Box::pin(self.dispatch(request, Ownership::Own)).await
                    }
                    // The screen still shows this session, so the workspace stays with it: a
                    // notebook that wakes up must not find its tabs duplicated here.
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

    async fn routed_tab(
        &self,
        route: &str,
        name: String,
        dir: Option<String>,
        workspace: Option<String>,
        argv: Vec<String>,
        env: Vec<String>,
    ) -> Result<Reply, RouteFail> {
        let dir = dir.ok_or_else(|| ApiError::new(ErrorCode::Io, "tab requires a directory"))?;
        let path = local_dir(&dir)?;
        let workspace = match workspace {
            Some(workspace) => self.known_workspace(&workspace).await?,
            None => naming::workspace_name(&path),
        };
        let session = naming::tab_name(&workspace, &name);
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
                    self.tool_argv(&name, &path, &workspace)
                        .unwrap_or_else(|| Self::tab_argv(&name))
                } else {
                    argv
                };
                ensure_socket_parents(&command);
                let tab_hash = naming::argv_hash(&command);
                let mut vars = env_for(&session, Some(&workspace), SessionKind::Tab);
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
                            "kind=tab".to_string(),
                            format!("tab={tab_hash}"),
                            format!("workspace={}", naming::slug(&workspace)),
                        ],
                        vars,
                    ),
                );
            }
            self.send_route(
                route,
                &ClientRequest::EnsureTab {
                    workspace: workspace.clone(),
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
        let workspace = workspace_of(&found);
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
                    workspace,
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
        let name = naming::workspace_name(&path);
        let existing: Vec<String> = self
            .table
            .with(|table| {
                let mut members = self.workspace_members(table, &name);
                members.sort_by_key(|s| (s.name != name, s.created));
                members.into_iter().map(|s| s.name).collect()
            })
            .await;
        let members = if existing.is_empty() {
            self.plan_new_workspace(&name, &path, &cmd)
        } else {
            existing.clone()
        };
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

    pub(super) fn plan_new_workspace(
        &self,
        workspace: &str,
        path: &Path,
        cmd: &[String],
    ) -> Vec<String> {
        let config = self.config();
        let hash = naming::dir_hash(path);
        let mut plan: Vec<(String, Option<String>, Vec<String>)> = Vec::new();
        if !cmd.is_empty() {
            plan.push((workspace.to_string(), None, cmd.to_vec()));
        } else if config.workspace.autostart.is_empty() {
            plan.push((workspace.to_string(), None, config.launcher.command.argv()));
        } else {
            for tab in &config.workspace.autostart {
                plan.push((
                    naming::tab_name(workspace, &tab.name),
                    Some(tab.name.clone()),
                    tab.argv_for(path, &hash, &crate::config::runtime_dir()),
                ));
            }
        }
        let mut names = Vec::new();
        for (session, tab, argv) in plan {
            ensure_socket_parents(&argv);
            let (kind, labels) = match &tab {
                Some(_tab) => (
                    SessionKind::Tab,
                    vec![
                        "kind=tab".to_string(),
                        format!("tab={}", naming::argv_hash(&argv)),
                        format!("workspace={}", naming::slug(workspace)),
                    ],
                ),
                None => (SessionKind::Workspace, vec!["kind=workspace".to_string()]),
            };
            self.add_pending(
                &session,
                NextAttach::new(
                    Some(path.to_path_buf()),
                    argv,
                    labels,
                    env_for(&session, Some(workspace), kind),
                ),
            );
            names.push(session);
        }
        names
    }

    pub(super) async fn claim_local_screen(&self, workspace: &str) {
        if let Ok(FocusDecision::FocusScreen(id)) = self.registry.focus_query(workspace).await {
            match self.screen.close(id).await {
                Ok(()) => tracing::info!("closed own screen of {workspace} for a client screen"),
                Err(e) => tracing::warn!("cannot close own screen of {workspace}: {e}"),
            }
        }
    }

    pub(super) async fn claim_back(&self, workspace: &str) {
        let collect = || async {
            (
                self.session_routes.viewers_of(workspace).await,
                self.session_routes.routes_of(workspace).await,
            )
        };
        let (sessions, routes) = collect().await;
        if sessions.is_empty() && routes.is_empty() {
            return;
        }
        // Mark first, collect again: a tab that attaches in between is
        // either refused or caught by the second look.
        self.session_routes.mark_claimed(workspace).await;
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
        let closes = async {
            for route in &routes {
                let request = ClientRequest::Close {
                    workspace: workspace.to_string(),
                };
                if let Err(fail) = self
                    .send_route_within(route, &request, CLAIM_BACK_REPLY)
                    .await
                {
                    tracing::debug!("claim back {workspace}: route {route}: {}", fail.reason());
                }
            }
        };
        if tokio::time::timeout(CLAIM_BACK_REPLY, closes)
            .await
            .is_err()
        {
            tracing::debug!("claim back {workspace}: the client did not answer in time");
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

    /// Restoring right after a claim must see the sessions free, or their tabs
    /// look attached and are skipped; zmx needs a moment, so list again, bounded.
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

#[cfg(not(test))]
const VIEWER_GRACE: Duration = Duration::from_secs(10);
#[cfg(test)]
const VIEWER_GRACE: Duration = Duration::ZERO;
pub(super) const MAX_VIEWERS: usize = 256;
const CLAIM_BACK_REPLY: Duration = Duration::from_secs(2);
const GONE_POLLS: usize = 20;

async fn hangup(pid: u32) -> bool {
    tokio::process::Command::new("kill")
        .args(["-HUP", &pid.to_string()])
        .status()
        .await
        .is_ok_and(|s| s.success())
}

async fn wait_pids_reaped(pids: &[u32]) {
    for _ in 0..GONE_POLLS {
        let batch = pids.to_vec();
        let alive = tokio::task::spawn_blocking(move || {
            batch.iter().any(|pid| {
                std::fs::read_to_string(format!("/proc/{pid}/stat"))
                    .is_ok_and(|stat| !stat.contains(") Z "))
            })
        })
        .await
        .unwrap_or(false);
        if !alive {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tracing::warn!("claim back: a client attach did not end; going on");
}

async fn close_wrapper(pid: &u32, host: &str, session: &str) {
    let wrapper = *pid;
    let wanted = host.to_string();
    let identity = tokio::task::spawn_blocking(move || wrapper_process_session(wrapper, &wanted))
        .await
        .unwrap_or(None);
    if identity.as_deref() != Some(session) {
        return;
    }
    // Read the parent before the wrapper is gone: the first tab's wrapper is a
    // child of the login shell, which would stay behind as an empty prompt.
    let shell = tokio::task::spawn_blocking(move || terminal_shell_of(wrapper))
        .await
        .unwrap_or_default();
    let _ = hangup(*pid).await;
    if let Some(shell) = shell {
        let _ = hangup(shell).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_workspace_without_fzf_is_refused_and_nothing_else_is() {
        let new = SessionTarget::NewWorkspace(4242);
        let refused = new_workspace_picker_error(&new, false).expect("refused without fzf");
        assert_eq!(refused.code, ErrorCode::NotProvisioned);
        assert!(refused.message.contains("fzf"));
        assert!(new_workspace_picker_error(&new, true).is_none());
        assert!(new_workspace_picker_error(&SessionTarget::Ssh, false).is_none());
        assert!(new_workspace_picker_error(&SessionTarget::Workspace, false).is_none());
        let tab = SessionTarget::Tab {
            workspace: "w".to_string(),
            tab: "t".to_string(),
        };
        assert!(new_workspace_picker_error(&tab, false).is_none());
    }

    #[test]
    fn session_names_are_one_plain_token() {
        assert!(check_session_name("abcd1234-den:lazygit").is_ok());
        assert!(check_session_name("c80ab9ae-routed-20261217T221952").is_ok());
        for bad in [
            "",
            "..",
            "a/b",
            "-rf",
            "a\nb",
            "a\u{1b}[31m",
            "a b",
            "a;b",
            "a$b",
            "a\"b",
            "a'b",
        ] {
            assert!(check_session_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_the_exact_new_workspace_name_runs_the_picker() {
        assert_eq!(
            SessionTarget::parse("ssh-newworkspace-4242"),
            SessionTarget::NewWorkspace(4242)
        );
        assert_eq!(
            SessionTarget::parse("ssh-newproject-4242"),
            SessionTarget::Ssh
        );
        for other in [
            "ssh-newworkspace-",
            "ssh-newworkspace-12x",
            "ssh-newworkspace",
            "ssh-newproject-",
            "ssh-newproject-12x",
            "ssh-newproject",
            "ssh-desktop",
            "ssh-newworkspace-1:tool",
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
    fn a_new_workspace_name_is_the_picker_tab_of_that_pid() {
        assert_eq!(
            SessionTarget::parse("ssh-newworkspace-1:tool"),
            SessionTarget::Ssh
        );
        assert_eq!(
            SessionTarget::parse("ssh-newworkspace-4242"),
            SessionTarget::NewWorkspace(4242)
        );
    }

    #[test]
    fn a_name_with_a_colon_is_a_tab_of_that_workspace() {
        assert_eq!(
            SessionTarget::parse("abcd1234-den:lazygit"),
            SessionTarget::Tab {
                workspace: "abcd1234-den".to_string(),
                tab: "lazygit".to_string(),
            }
        );
        assert_eq!(
            SessionTarget::parse("a:b:c"),
            SessionTarget::Tab {
                workspace: "a:b".to_string(),
                tab: "c".to_string(),
            }
        );
    }

    #[test]
    fn a_bare_name_is_a_workspace_session() {
        assert_eq!(
            SessionTarget::parse("abcd1234-den"),
            SessionTarget::Workspace
        );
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
}
