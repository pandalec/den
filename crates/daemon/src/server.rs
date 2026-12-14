use crate::actor::RegistryActor;
use crate::bus::EventBus;
use crate::config::Config;
use crate::coupler::Coupler;
use crate::env::env_for;
use crate::hosts::Hosts;
use crate::naming;
use crate::registry::{FocusDecision, WindowId};
use crate::remote::{RemoteError, SshRemotes, ssh_attach_argv, ssh_open_argv};
use crate::sessions::{
    Sessions, ZmxSession, ensure_socket_parents, ghostty_argv, ghostty_tab_argv, zmx_attach_argv,
};
use crate::status::{StatusTracker, ZmxIpcTailSpawner};
use den_protocol::{
    ApiError, DaemonStatusInfo, ErrorCode, Event, PROTOCOL_VERSION, Reply, Request, SessionInfo,
    SessionKind,
};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{RwLock, watch};

const FOCUS_VERIFY_TIMEOUT: Duration = Duration::from_millis(2000);
const SUFFIX_MIN: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub host: Option<String>,
    pub session: String,
}

impl Target {
    pub fn address(&self) -> String {
        match &self.host {
            Some(host) => format!("{host}/{}", self.session),
            None => self.session.clone(),
        }
    }

    fn local(session: String) -> Self {
        Self {
            host: None,
            session,
        }
    }
}

#[derive(Debug, Default)]
pub struct Tables {
    pub local: Vec<ZmxSession>,
    pub hosts: BTreeMap<String, Vec<ZmxSession>>,
}

impl Tables {
    pub fn snapshot(&self) -> Vec<(Option<String>, ZmxSession)> {
        let mut out: Vec<(Option<String>, ZmxSession)> =
            self.local.iter().map(|s| (None, s.clone())).collect();
        for (host, sessions) in &self.hosts {
            for session in sessions {
                out.push((Some(host.clone()), session.clone()));
            }
        }
        out
    }

    fn host_table(&self, host: &str) -> Option<&Vec<ZmxSession>> {
        self.hosts.get(host)
    }
}

pub struct HostState {
    pub remotes: SshRemotes,
    pub hosts: RwLock<Hosts>,
    pub hosts_file: PathBuf,
    pub host_watch: watch::Sender<Vec<String>>,
}

pub struct Daemon<S: Sessions> {
    coupler: Arc<dyn Coupler>,
    sessions: Arc<S>,
    registry: RegistryActor,
    /// Swapped whole on `config-reload`; readers keep the snapshot they took.
    config: std::sync::RwLock<Arc<Config>>,
    config_path: PathBuf,
    started: std::time::Instant,
    table: RwLock<Tables>,
    pub bus: EventBus,
    pub host_state: HostState,
    pub status: StatusTracker,
    /// Poll results per registered host.
    host_health: std::sync::Mutex<BTreeMap<String, den_protocol::HostHealth>>,
    /// Serializes `ghostty +new-tab` launches (see `create_tab`).
    tab_launch: tokio::sync::Mutex<()>,
    /// Held across `zmx list` and the table swap, so an older listing can
    /// never overwrite a newer one.
    refreshing: tokio::sync::Mutex<()>,
    tool_creating: tokio::sync::Mutex<std::collections::HashSet<String>>,
    /// When a window or tab was last created, by session address. The
    /// session table lags by up to a poll interval, so a just-created tab
    /// still looks detached; restores skip anything spawned this recently.
    spawned_at: tokio::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    /// Project addresses with a member restore in flight.
    restoring: tokio::sync::Mutex<std::collections::HashSet<String>>,
    /// Automatic restores (project attached, window opened) run on one
    /// background worker, off the poll loop and never two at a time.
    restore_tx: tokio::sync::mpsc::UnboundedSender<Target>,
    restore_rx: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<Target>>>,
}

const RECENT_SPAWN: Duration = Duration::from_secs(5);

#[derive(Default)]
struct TabExtras {
    env: Vec<(String, String)>,
    labels: Vec<(String, String)>,
}

struct ProjectSpawn<'a> {
    session: &'a str,
    tool_name: Option<&'a str>,
    icon: Option<&'a str>,
    dir: Option<&'a Path>,
    argv: &'a [String],
    extra: &'a TabExtras,
}

impl<S: Sessions + 'static> Daemon<S> {
    pub fn new(
        coupler: Arc<dyn Coupler>,
        sessions: Arc<S>,
        registry: RegistryActor,
        config: Config,
        table: Vec<ZmxSession>,
        bus: EventBus,
        host_state: HostState,
    ) -> Self {
        let (restore_tx, restore_rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            coupler,
            sessions,
            registry,
            config: std::sync::RwLock::new(Arc::new(config)),
            config_path: Config::path(),
            started: std::time::Instant::now(),
            table: RwLock::new(Tables {
                local: table,
                hosts: BTreeMap::new(),
            }),
            bus: bus.clone(),
            host_state,
            status: StatusTracker::new(bus, Arc::new(ZmxIpcTailSpawner)),
            host_health: std::sync::Mutex::new(BTreeMap::new()),
            tab_launch: tokio::sync::Mutex::new(()),
            refreshing: tokio::sync::Mutex::new(()),
            tool_creating: tokio::sync::Mutex::new(std::collections::HashSet::new()),
            spawned_at: tokio::sync::Mutex::new(std::collections::HashMap::new()),
            restoring: tokio::sync::Mutex::new(std::collections::HashSet::new()),
            restore_tx,
            restore_rx: std::sync::Mutex::new(Some(restore_rx)),
        }
    }

    /// Starts the background restore worker (once; later calls are no-ops).
    pub fn start_background(self: &Arc<Self>) {
        let Some(mut rx) = self.restore_rx.lock().expect("restore rx lock").take() else {
            return;
        };
        let daemon = Arc::clone(self);
        tokio::spawn(async move {
            while let Some(first) = rx.recv().await {
                let mut batch = vec![first];
                while let Ok(more) = rx.try_recv() {
                    if !batch.contains(&more) {
                        batch.push(more);
                    }
                }
                for target in batch {
                    let address = target.address();
                    tracing::info!("auto-restoring members of {address}");
                    let (_, errors) = daemon
                        .restore_members(target.host.as_deref(), &target.session)
                        .await;
                    for error in errors {
                        tracing::warn!("auto-restore {address}: {error}");
                    }
                }
            }
        });
    }

    fn queue_restore(&self, target: Target) {
        let _ = self.restore_tx.send(target);
    }

    async fn mark_spawned(&self, address: &str) {
        self.spawned_at
            .lock()
            .await
            .insert(address.to_string(), std::time::Instant::now());
    }

    /// Where `config-reload` reads from (default: Config::path()).
    #[cfg(test)]
    pub fn with_config_path(mut self, path: PathBuf) -> Self {
        self.config_path = path;
        self
    }

    fn config(&self) -> Arc<Config> {
        Arc::clone(&self.config.read().expect("config lock"))
    }

    /// Re-reads the config file and swaps it in. Running sessions keep what
    /// they were started with; settings read at startup only are named.
    fn reload_config(&self) -> Result<Vec<String>, ApiError> {
        let fresh = Config::load(&self.config_path).map_err(|e| {
            ApiError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "{}: {e}; keeping the current config",
                    self.config_path.display()
                ),
            )
        })?;
        let mut notes = Vec::new();
        let mut current = self.config.write().expect("config lock");
        if fresh.wm.backend != current.wm.backend {
            notes.push(format!(
                "wm.backend changed to {:?}: takes effect after a daemon restart",
                fresh.wm.backend.as_str()
            ));
        }
        *current = Arc::new(fresh);
        tracing::info!("config reloaded from {}", self.config_path.display());
        Ok(notes)
    }

    #[cfg(test)]
    pub fn with_status_tracker(mut self, status: StatusTracker) -> Self {
        self.status = status;
        self
    }

    pub async fn shutdown(&self) {
        self.status.update_table(Vec::new()).await;
        self.registry.flush().await;
    }

    /// Re-lists local zmx sessions and swaps the table in. Every refresh
    /// (poll loop, request handlers) goes through here.
    pub async fn refresh_local(&self) -> Result<(), crate::sessions::SessionError> {
        let _serialized = self.refreshing.lock().await;
        let listed_at = std::time::Instant::now();
        let table = self.sessions.list().await?;
        self.set_listed_table(table, listed_at).await;
        Ok(())
    }

    /// Swaps in a local table listed just now.
    #[cfg(test)]
    pub async fn set_table(&self, table: Vec<ZmxSession>) {
        self.set_listed_table(table, std::time::Instant::now())
            .await;
    }

    /// Swaps in a local table whose `zmx list` started at `listed_at`. den's
    /// status tails are zmx clients too; each is taken out of the client
    /// count when the listing could have seen it, so `clients` counts real
    /// viewers. Subtracting a tail that connected after the listing started
    /// would make an attached session look detached (and get a second tab).
    async fn set_listed_table(&self, mut table: Vec<ZmxSession>, listed_at: std::time::Instant) {
        for session in &mut table {
            if self.status.counted_in_listing(&session.name, listed_at) {
                session.clients = session.clients.saturating_sub(1);
            }
        }
        let old = {
            let mut current = self.table.write().await;
            std::mem::replace(&mut current.local, table.clone())
        };
        for session in old.iter() {
            if !table.iter().any(|s| s.name == session.name) {
                self.bus.publish(|seq| Event::SessionEnded {
                    seq,
                    session: session.name.clone(),
                });
            }
        }
        for session in table.iter() {
            let changed = old
                .iter()
                .find(|s| s.name == session.name)
                .is_none_or(|s| s != session);
            if changed {
                self.bus.publish(|seq| Event::SessionUpdated {
                    seq,
                    session: session.name.clone(),
                });
            }
        }
        let tools: Vec<String> = table
            .iter()
            .filter(|s| naming::classify(&s.name, &s.labels, &s.cmd) == SessionKind::Tool)
            .map(|s| s.name.clone())
            .collect();
        self.status.update_table(tools).await;
        self.auto_restore_attached(None, &old, &table);
    }

    /// A successful poll of `host`.
    pub async fn host_poll_ok(&self, host: &str, sessions: Vec<ZmxSession>) {
        let recovered = {
            let mut health = self.host_health.lock().expect("host health lock");
            let entry = health_entry(&mut health, host);
            let recovered = !entry.reachable && entry.error.is_some();
            entry.reachable = true;
            entry.last_ok_unix = Some(unix_now());
            entry.error = None;
            recovered
        };
        if recovered {
            tracing::info!("host {host} is reachable again");
        }
        self.set_host_table(host, sessions).await;
    }

    /// A failed poll of `host`. The last known table stays: a network
    /// blip must not make the host's sessions vanish (and reappear as
    /// "new" a poll later); `daemon status` reports the host unreachable.
    pub fn host_poll_failed(&self, host: &str, error: &str) {
        let first = {
            let mut health = self.host_health.lock().expect("host health lock");
            let entry = health_entry(&mut health, host);
            let first = entry.error.is_none();
            entry.reachable = false;
            entry.error = Some(error.to_string());
            first
        };
        if first {
            tracing::warn!("host {host} poll failed: {error}; keeping its last session list");
        } else {
            tracing::debug!("host {host} still unreachable: {error}");
        }
    }

    pub async fn set_host_table(&self, host: &str, sessions: Vec<ZmxSession>) {
        let old = {
            let mut current = self.table.write().await;
            std::mem::replace(
                current.hosts.entry(host.to_string()).or_default(),
                sessions.clone(),
            )
        };
        for session in old.iter() {
            if !sessions.iter().any(|s| s.name == session.name) {
                self.bus.publish(|seq| Event::SessionEnded {
                    seq,
                    session: format!("{host}/{}", session.name),
                });
            }
        }
        for session in sessions.iter() {
            let changed = old
                .iter()
                .find(|s| s.name == session.name)
                .is_none_or(|s| s != session);
            if changed {
                self.bus.publish(|seq| Event::SessionUpdated {
                    seq,
                    session: format!("{host}/{}", session.name),
                });
            }
        }
        self.auto_restore_attached(Some(host), &old, &sessions);
    }

    async fn resolve(&self, wanted: &str) -> Result<Target, ApiError> {
        match self.resolve_from_table(wanted).await {
            Err(e) if e.code == ErrorCode::NotFound => {
                if let Err(err) = self.refresh_local().await {
                    tracing::warn!("resolve refresh failed: {err}");
                }
                self.resolve_from_table(wanted).await
            }
            other => other,
        }
    }

    async fn resolve_from_table(&self, wanted: &str) -> Result<Target, ApiError> {
        let table = self.table.read().await;
        if let Some((host, name)) = wanted.split_once('/') {
            if !self.host_state.hosts.read().await.contains(host) {
                return Err(ApiError::new(
                    ErrorCode::NotFound,
                    format!("no registered host {host} — `den host add {host}` first"),
                ));
            }
            let host_sessions = table.host_table(host).ok_or_else(|| {
                ApiError::new(
                    ErrorCode::NotFound,
                    format!("host {host} has no sessions yet"),
                )
            })?;
            if host_sessions.iter().any(|s| s.name == name) {
                return Ok(Target {
                    host: Some(host.to_string()),
                    session: name.to_string(),
                });
            }
            if name.len() < SUFFIX_MIN {
                return Err(ApiError::new(
                    ErrorCode::NotFound,
                    format!("session address too short (min {SUFFIX_MIN} chars): {wanted}"),
                ));
            }
            let mut matches: Vec<String> = host_sessions
                .iter()
                .filter(|s| s.name.ends_with(name))
                .map(|s| format!("{host}/{}", s.name))
                .collect();
            return match matches.len() {
                0 => Err(ApiError::new(
                    ErrorCode::NotFound,
                    format!("no session matches {wanted}"),
                )),
                1 => {
                    let address = matches.remove(0);
                    let session = address
                        .split_once('/')
                        .map_or(address.as_str(), |(_, name)| name);
                    Ok(Target {
                        host: Some(host.to_string()),
                        session: session.to_string(),
                    })
                }
                _ => Err(ApiError::ambiguous(matches)),
            };
        }
        if table.local.iter().any(|s| s.name == wanted) {
            return Ok(Target::local(wanted.to_string()));
        }
        let matches: Vec<(Option<String>, String)> = table
            .snapshot()
            .into_iter()
            .filter(|(_, s)| {
                s.name == wanted || { wanted.len() >= SUFFIX_MIN && s.name.ends_with(wanted) }
            })
            .map(|(host, s)| (host, s.name))
            .collect();
        let mut local: Vec<String> = matches
            .iter()
            .filter(|(h, _)| h.is_none())
            .map(|(_, n)| n.clone())
            .collect();
        if local.len() == 1 {
            return Ok(Target::local(local.remove(0)));
        }
        if local.len() > 1 {
            return Err(ApiError::ambiguous(local));
        }
        let prefix = format!("{wanted}:");
        if table.local.iter().any(|s| {
            s.labels
                .get("project")
                .map(|p| p == wanted)
                .unwrap_or(false)
        }) || table.local.iter().any(|s| s.name.starts_with(&prefix))
        {
            return Ok(Target::local(wanted.to_string()));
        }
        let mut remote: Vec<Target> = matches
            .iter()
            .filter_map(|(h, n)| {
                h.as_ref().map(|host| Target {
                    host: Some(host.clone()),
                    session: n.clone(),
                })
            })
            .collect();
        match remote.len() {
            0 => Err(ApiError::new(
                ErrorCode::NotFound,
                format!("no session matches {wanted}"),
            )),
            1 => Ok(remote.remove(0)),
            _ => Err(ApiError::ambiguous(
                remote.iter().map(Target::address).collect(),
            )),
        }
    }

    async fn expand_projects(&self, targets: &[Target]) -> Vec<Target> {
        let table = self.table.read().await;
        let mut expanded: Vec<Target> = Vec::new();
        for target in targets {
            let root = &target.session;
            let candidates: Vec<ZmxSession> = match &target.host {
                None => table.local.clone(),
                Some(host) => table.host_table(host).cloned().unwrap_or_default(),
            };
            for session in candidates {
                let in_project =
                    session.name == *root || session.name.starts_with(&format!("{root}:"));
                if in_project {
                    let expanded_target = Target {
                        host: target.host.clone(),
                        session: session.name.clone(),
                    };
                    if !expanded.contains(&expanded_target) {
                        expanded.push(expanded_target);
                    }
                }
            }
        }
        expanded
    }

    async fn host_has_session(&self, host: &str, name: &str) -> bool {
        self.table
            .read()
            .await
            .host_table(host)
            .is_some_and(|sessions| sessions.iter().any(|s| s.name == name))
    }

    async fn exists(&self, name: &str) -> bool {
        self.table.read().await.local.iter().any(|s| s.name == name)
    }

    async fn parse_remote_dir(&self, dir: &str) -> Result<Option<(String, String)>, ApiError> {
        let Some((host, path)) = den_protocol::split_remote_dir(dir) else {
            return Ok(None);
        };
        if !self.host_state.hosts.read().await.contains(host) {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                format!("host {host} is not registered — `den host add {host}` first"),
            ));
        }
        let remote_path = self
            .host_state
            .remotes
            .remote_path(host, path)
            .await
            .map_err(remote_error)?;
        Ok(Some((host.to_string(), remote_path)))
    }

    async fn find_remote_project(&self, name: &str) -> Result<Option<String>, ApiError> {
        let table = self.table.read().await;
        let mut matches: Vec<String> = table
            .hosts
            .keys()
            .filter(|host| {
                table
                    .host_table(host)
                    .is_some_and(|sessions| sessions.iter().any(|s| s.name == name))
            })
            .cloned()
            .collect();
        match matches.len() {
            0 => Ok(None),
            1 => Ok(Some(matches.remove(0))),
            _ => Err(ApiError::ambiguous(
                matches.iter().map(|h| format!("{h}/{name}")).collect(),
            )),
        }
    }

    async fn attach_window(&self, target: &Target) -> Result<(), ApiError> {
        let session = &target.session;
        let display = session
            .split_once('-')
            .map(|(_, d)| d.to_string())
            .unwrap_or_else(|| session.to_string());
        let address = target.address();
        let token = self.registry.launch(&address).await?;
        let title = crate::token::title_for(&token, &display);
        let attach = match &target.host {
            None => zmx_attach_argv(session, &[], &[], false),
            Some(host) => ssh_attach_argv(host, session, &[], &[]),
        };
        let argv = ghostty_argv(Some(&title), None, &attach);
        self.sessions
            .launch(&title, None, &[], &argv)
            .await
            .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))?;
        Ok(())
    }

    async fn launch_remote_window(
        &self,
        host: &str,
        session: &str,
        display: &str,
        dir: Option<&str>,
        labels: &[(String, String)],
        cmd: &[String],
    ) -> Result<(), ApiError> {
        let address = format!("{host}/{session}");
        let token = self.registry.launch(&address).await?;
        let title = crate::token::title_for(&token, display);
        let attach = match dir {
            None => ssh_attach_argv(host, session, labels, cmd),
            Some(dir) => ssh_open_argv(host, dir, session, labels, cmd),
        };
        let argv = ghostty_argv(Some(&title), None, &attach);
        self.sessions
            .launch(&title, None, &[], &argv)
            .await
            .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))?;
        Ok(())
    }

    async fn present_tool_tab(&self, session: &str) -> bool {
        let Ok(Some(surface)) = self.sessions.env_var(session, "GHOSTTY_SURFACE_ID").await else {
            return false;
        };
        let class = "com.mitchellh.ghostty";
        let argv = vec![
            "gdbus".to_string(),
            "call".to_string(),
            "--session".to_string(),
            "--dest".to_string(),
            class.to_string(),
            "--object-path".to_string(),
            format!("/{}", class.replace('.', "/")),
            "--method".to_string(),
            "org.gtk.Actions.Activate".to_string(),
            "present-surface".to_string(),
            format!("[<uint64 {surface}>]"),
            "{}".to_string(),
        ];
        self.sessions.launch("", None, &[], &argv).await.is_ok()
    }

    /// Whether anyone views the session. Local tables already exclude den's
    /// status tails from `clients`; remote sessions are never tailed.
    fn is_attached(&self, session: &ZmxSession) -> bool {
        session.clients > 0
    }

    fn tool_command(display: &str) -> Vec<String> {
        if display == "shell" {
            vec![std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string())]
        } else {
            vec![display.to_string()]
        }
    }

    async fn project_surface(&self, project: &str) -> Option<String> {
        let prefix = format!("{project}:");
        let candidates: Vec<String> = {
            let table = self.table.read().await;
            let mut names: Vec<String> = table
                .local
                .iter()
                .filter(|s| {
                    s.name == project
                        || s.name.starts_with(&prefix)
                        || s.labels.get("project") == Some(&project.to_string())
                })
                .map(|s| s.name.clone())
                .collect();
            names.dedup();
            names
        };
        for name in candidates {
            if let Ok(Some(surface)) = self.sessions.env_var(&name, "GHOSTTY_SURFACE_ID").await {
                return Some(surface);
            }
        }
        None
    }

    async fn spawn_project_window(
        &self,
        project: &str,
        spawn: &ProjectSpawn<'_>,
    ) -> Result<(), ApiError> {
        let ProjectSpawn {
            session,
            tool_name,
            icon,
            dir,
            argv,
            extra,
        } = *spawn;
        ensure_socket_parents(argv);
        let display = project
            .split_once('-')
            .map(|(_, d)| d.to_string())
            .unwrap_or_else(|| project.to_string());
        let token = self.registry.launch(project).await?;
        let tab = match icon {
            Some(icon) => self
                .config()
                .tab_title
                .title_with_icon(icon, &display)
                .unwrap_or_else(|| display.clone()),
            None => display.clone(),
        };
        let title = crate::token::title_for(&token, &tab);
        let mut labels = Vec::new();
        if let Some(tool) = tool_name {
            labels.push(("kind".to_string(), "tool".to_string()));
            labels.push(("tool".to_string(), tool.to_string()));
            labels.push(("project".to_string(), project.to_string()));
        }
        labels.extend(extra.labels.iter().cloned());
        let attach = zmx_attach_argv(session, &labels, argv, true);
        let exists = {
            let table = self.table.read().await;
            table.local.iter().any(|s| s.name == session)
        };
        let mut wrapped = vec!["env".to_string(), format!("DEN_TITLE={title}")];
        if exists {
            wrapped.extend(["den".to_string(), "gate".to_string(), "--".to_string()]);
        }
        wrapped.extend(attach);
        let argv = ghostty_argv(None, dir, &wrapped);
        let env = env_for(session, Some(project), SessionKind::Tool);
        self.sessions
            .launch(&title, dir, &env, &argv)
            .await
            .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))?;
        Ok(())
    }

    fn project_members(&self, table: &Tables, project: &str) -> Vec<ZmxSession> {
        let prefix = format!("{project}:");
        let mut members: Vec<ZmxSession> = table
            .local
            .iter()
            .filter(|s| {
                s.name == project
                    || s.name.starts_with(&prefix)
                    || s.labels.get("project") == Some(&project.to_string())
            })
            .cloned()
            .collect();
        members.sort_by_key(|s| s.created);
        members
    }

    pub async fn recently_spawned(&self, address: &str) -> bool {
        let map = self.spawned_at.lock().await;
        map.get(address)
            .is_some_and(|at| at.elapsed() < RECENT_SPAWN)
    }

    async fn restore_project(
        &self,
        project: &str,
        dir: Option<&Path>,
    ) -> Result<(Vec<String>, Vec<String>), ApiError> {
        self.mark_spawned(project).await;
        let members = {
            let table = self.table.read().await;
            self.project_members(&table, project)
        };
        if let Some(member) = members.iter().find(|m| self.is_attached(m))
            && self.present_tool_tab(&member.name).await
        {
            return Ok((members.iter().map(|m| m.name.clone()).collect(), Vec::new()));
        }
        let mut errors = Vec::new();
        match members.first() {
            Some(first) => {
                let first_name = first.name.clone();
                let tool = first.labels.get("tool").cloned();
                let icon = tool.clone().or_else(|| naming::program_of(&first.cmd));
                let argv = match &tool {
                    Some(t) => Self::tool_command(t),
                    None => Vec::new(),
                };
                let cwd_buf = dir
                    .map(|d| d.to_path_buf())
                    .or_else(|| crate::sessions::table_cwd_path(first));
                let cwd = cwd_buf.as_deref().map(Path::new);
                if let Err(e) = self
                    .spawn_project_window(
                        project,
                        &ProjectSpawn {
                            session: &first_name,
                            tool_name: tool.as_deref(),
                            icon: icon.as_deref(),
                            dir: cwd,
                            argv: &argv,
                            extra: &TabExtras::default(),
                        },
                    )
                    .await
                {
                    errors.push(format!("{first_name}: {}", e.message));
                }
                for member in members.iter().skip(1) {
                    if self.is_attached(member) {
                        continue;
                    }
                    let display = member
                        .labels
                        .get("tool")
                        .cloned()
                        .unwrap_or_else(|| member.name.clone());
                    let command = Self::tool_command(&display);
                    if let Err(e) = self
                        .create_tab(
                            &Target::local(project.to_string()),
                            &member.name,
                            &display,
                            None,
                            &command,
                            &TabExtras::default(),
                        )
                        .await
                    {
                        errors.push(format!("{}: {}", member.name, e.message));
                    }
                }
            }
            None => {
                let hash = naming::dir_hash(dir.unwrap_or_else(|| Path::new(project)));
                let config = self.config();
                let autostart = &config.project.autostart;
                match autostart.first() {
                    Some(first) => {
                        let session = naming::tool_name(project, &first.name);
                        let argv = first.argv_for(dir.unwrap_or_else(|| Path::new(project)), &hash);
                        self.spawn_project_window(
                            project,
                            &ProjectSpawn {
                                session: &session,
                                tool_name: Some(&first.name),
                                icon: Some(&first.name),
                                dir,
                                argv: &argv,
                                extra: &TabExtras::default(),
                            },
                        )
                        .await?;
                        for tool in autostart.iter().skip(1) {
                            let session = naming::tool_name(project, &tool.name);
                            let argv =
                                tool.argv_for(dir.unwrap_or_else(|| Path::new(project)), &hash);
                            if let Err(e) = self
                                .create_tab(
                                    &Target::local(project.to_string()),
                                    &session,
                                    &tool.name,
                                    dir,
                                    &argv,
                                    &TabExtras::default(),
                                )
                                .await
                            {
                                errors.push(format!("{}: {}", session, e.message));
                            }
                        }
                    }
                    None => {
                        let display = project
                            .split_once('-')
                            .map(|(_, d)| d.to_string())
                            .unwrap_or_else(|| project.to_string());
                        let command = vec![self.config().launcher.command.clone()];
                        let env = env_for(project, Some(project), SessionKind::Project);
                        self.launch_session(
                            project,
                            &display,
                            dir,
                            &[("kind".to_string(), "project".to_string())],
                            env,
                            &command,
                        )
                        .await?;
                    }
                }
            }
        }
        Ok((members.iter().map(|m| m.name.clone()).collect(), errors))
    }

    async fn create_tab(
        &self,
        project: &Target,
        tool_session: &str,
        display: &str,
        dir: Option<&Path>,
        command: &[String],
        extra: &TabExtras,
    ) -> Result<(), ApiError> {
        let (extra_env, extra_labels) = (&extra.env, &extra.labels);
        if project.host.is_none() {
            ensure_socket_parents(command);
        }
        let project_name = &project.session;
        let mut surface = None;
        let mut last_err = None;
        for _ in 0..10 {
            let attempt = match &project.host {
                None => Ok(self.project_surface(project_name).await),
                Some(host) => self
                    .host_state
                    .remotes
                    .env_var(host, project_name, "GHOSTTY_SURFACE_ID")
                    .await
                    .map_err(|e| e.message().to_string()),
            };
            match attempt {
                Ok(value) => surface = value,
                Err(e) => last_err = Some(e),
            }
            if surface.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let surface = match surface {
            Some(surface) => surface,
            None => {
                if let Some(e) = last_err {
                    return Err(ApiError::new(ErrorCode::SpawnFailed, e));
                }
                return Err(ApiError::new(
                    ErrorCode::SpawnFailed,
                    format!(
                        "project session {} has no window — den open first",
                        project.address()
                    ),
                ));
            }
        };
        tracing::info!(
            "tab target: project {} surface {surface}",
            project.address()
        );
        let mut labels = vec![
            ("kind".to_string(), "tool".to_string()),
            ("tool".to_string(), display.to_string()),
            ("project".to_string(), project_name.to_string()),
        ];
        labels.extend(extra_labels.iter().cloned());
        let mut wrapped = Vec::new();
        if dir.is_some() || !extra_env.is_empty() {
            wrapped.push("env".to_string());
            if let Some(dir) = dir {
                wrapped.push("-C".to_string());
                wrapped.push(dir.display().to_string());
            }
            for (key, value) in extra_env {
                wrapped.push(format!("{key}={value}"));
            }
        }
        wrapped.extend(match &project.host {
            None => zmx_attach_argv(tool_session, &labels, command, true),
            Some(host) => ssh_attach_argv(host, tool_session, &labels, command),
        });
        let attach = wrapped;
        let title = self
            .config()
            .tab_title
            .title_for(display)
            .map(|t| crate::token::sanitize(&t));
        let argv = ghostty_tab_argv(&surface, title.as_deref(), &attach);
        let env = env_for(tool_session, Some(project_name), SessionKind::Tool);
        {
            // Only the launch itself is serialized: two concurrent
            // `ghostty +new-tab` calls race and one tab is lost. The surface
            // lookup above (retries, ssh) runs outside, so one slow host no
            // longer stalls every other tab.
            let _serialized = self.tab_launch.lock().await;
            self.sessions
                .launch("", dir, &env, &argv)
                .await
                .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))?;
        }
        self.mark_spawned(
            &Target {
                host: project.host.clone(),
                session: tool_session.to_string(),
            }
            .address(),
        )
        .await;
        Ok(())
    }

    /// Opens a tab for every detached member of project `root`. Restores of
    /// the same project never overlap: a second call while one runs returns
    /// without doing anything.
    async fn restore_members(&self, host: Option<&str>, root: &str) -> (Vec<String>, Vec<String>) {
        let project = Target {
            host: host.map(str::to_string),
            session: root.to_string(),
        }
        .address();
        if !self.restoring.lock().await.insert(project.clone()) {
            tracing::debug!("restore of {project} already in flight");
            return (Vec::new(), Vec::new());
        }
        let result = self.restore_members_now(host, root).await;
        self.restoring.lock().await.remove(&project);
        result
    }

    async fn restore_members_now(
        &self,
        host: Option<&str>,
        root: &str,
    ) -> (Vec<String>, Vec<String>) {
        let members: Vec<String> = {
            let table = self.table.read().await;
            let sessions = match host {
                Some(host) => table.host_table(host).map(|s| s.as_slice()).unwrap_or(&[]),
                None => table.local.as_slice(),
            };
            sessions
                .iter()
                .filter(|s| s.name == root || s.name.starts_with(&format!("{root}:")))
                .map(|s| s.name.clone())
                .collect()
        };
        let mut errors: Vec<String> = Vec::new();
        for member in members.iter().filter(|m| *m != root) {
            let member_attached = {
                let table = self.table.read().await;
                let found = match host {
                    Some(host) => table
                        .host_table(host)
                        .and_then(|sessions| sessions.iter().find(|s| s.name == *member)),
                    None => table.local.iter().find(|s| s.name == *member),
                };
                found.is_some_and(|s| self.is_attached(s))
            };
            let address = Target {
                host: host.map(str::to_string),
                session: member.clone(),
            }
            .address();
            if member_attached || self.recently_spawned(&address).await {
                continue;
            }
            let display = member.split(':').next_back().unwrap_or(member);
            if let Err(e) = self
                .create_tab(
                    &Target {
                        host: host.map(|h| h.to_string()),
                        session: root.to_string(),
                    },
                    member,
                    display,
                    None,
                    &Self::tool_command(display),
                    &TabExtras::default(),
                )
                .await
            {
                errors.push(format!("{member}: {}", e.message));
            }
        }
        (members, errors)
    }

    /// Queues a member restore for every project that just became attached.
    fn auto_restore_attached(&self, host: Option<&str>, old: &[ZmxSession], new: &[ZmxSession]) {
        for session in new {
            if naming::classify(&session.name, &session.labels, &session.cmd)
                != SessionKind::Project
            {
                continue;
            }
            if !self.is_attached(session) {
                continue;
            }
            let was_attached = old
                .iter()
                .find(|s| s.name == session.name)
                .is_some_and(|s| self.is_attached(s));
            if was_attached {
                continue;
            }
            self.queue_restore(Target {
                host: host.map(str::to_string),
                session: session.name.clone(),
            });
        }
    }

    async fn focus_or_reopen(&self, target: &Target) -> Result<(), ApiError> {
        if let Some((root, tool)) = target.session.split_once(':') {
            let root_target = Target {
                host: target.host.clone(),
                session: root.to_string(),
            };
            let (attached, cwd) = {
                let table = self.table.read().await;
                let sessions: &[ZmxSession] = match &target.host {
                    None => &table.local,
                    Some(host) => table.host_table(host).map(|v| v.as_slice()).unwrap_or(&[]),
                };
                let attached = sessions
                    .iter()
                    .find(|s| s.name == target.session)
                    .is_some_and(|s| self.is_attached(s));
                let cwd = sessions
                    .iter()
                    .find(|s| s.name == root)
                    .and_then(crate::sessions::table_cwd_path);
                (attached, cwd)
            };
            if attached {
                Box::pin(self.focus_or_reopen(&root_target)).await?;
                if target.host.is_none() {
                    self.present_tool_tab(&target.session).await;
                }
                return Ok(());
            }
            let command = Self::tool_command(tool);
            return self
                .create_tab(
                    &root_target,
                    &target.session,
                    tool,
                    cwd.as_deref().map(Path::new),
                    &command,
                    &TabExtras::default(),
                )
                .await;
        }
        let address = target.address();
        match self.registry.focus_query(&address).await? {
            FocusDecision::FocusWindow(id) => {
                let focused = self.coupler.focus(id).await;
                tracing::debug!("focus {address}: window {id:?} live, action {focused:?}");
                if focused.is_ok() {
                    let verified = self.wait_focus_verified(id).await;
                    tracing::debug!("focus {address}: verified={verified}");
                    if verified {
                        return Ok(());
                    }
                }
                Err(ApiError::new(
                    ErrorCode::FocusUnverified,
                    format!(
                        "compositor accepted the focus action for window {} but no focus event followed — the window is alive; another surface may be holding keyboard focus",
                        id.0
                    ),
                ))
            }
            FocusDecision::Reattach | FocusDecision::Unknown => {
                let is_ssh = if target.host.is_none() {
                    let table = self.table.read().await;
                    table
                        .local
                        .iter()
                        .find(|s| s.name == target.session)
                        .map(|s| naming::classify(&s.name, &s.labels, &s.cmd) == SessionKind::Ssh)
                        .unwrap_or_else(|| target.session.starts_with("ssh-"))
                } else {
                    true
                };
                if !is_ssh {
                    tracing::debug!("focus {address}: no live window, restoring project");
                    self.restore_project(&target.session, None).await?;
                    return Ok(());
                }
                let attached = {
                    let table = self.table.read().await;
                    let sessions: &[ZmxSession] = match &target.host {
                        None => &table.local,
                        Some(host) => table.host_table(host).map(|v| v.as_slice()).unwrap_or(&[]),
                    };
                    sessions
                        .iter()
                        .find(|s| s.name == target.session)
                        .is_some_and(|s| self.is_attached(s))
                };
                if attached && target.host.is_none() && self.present_tool_tab(&target.session).await
                {
                    tracing::debug!("focus {address}: untracked window, presented live surface");
                    return Ok(());
                }
                tracing::debug!("focus {address}: no live window, reattaching");
                self.attach_window(target).await
            }
        }
    }

    async fn snapshot_focus(&self, id: WindowId) -> bool {
        self.coupler
            .snapshot()
            .await
            .map(|windows| windows.iter().any(|w| w.id == id && w.focused))
            .unwrap_or(false)
    }

    async fn wait_focus_verified(&self, id: WindowId) -> bool {
        // niri emits no focus event when the action is a no-op (the window is
        // already focused, e.g. switching a tool tab inside it), so the
        // compositor snapshot is checked first instead of waiting it out.
        if self.snapshot_focus(id).await {
            return true;
        }
        let mut watch = self.registry.focus_watch();
        if *watch.borrow() == Some(id) {
            return true;
        }
        let verified = tokio::time::timeout(FOCUS_VERIFY_TIMEOUT, async {
            loop {
                if watch.changed().await.is_err() {
                    return false;
                }
                if *watch.borrow() == Some(id) {
                    return true;
                }
            }
        })
        .await
        .unwrap_or(false);
        if verified {
            return true;
        }
        self.snapshot_focus(id).await
    }

    async fn launch_session(
        &self,
        session: &str,
        display: &str,
        dir: Option<&Path>,
        labels: &[(String, String)],
        env: Vec<(String, String)>,
        argv: &[String],
    ) -> Result<(), ApiError> {
        let token = self.registry.launch(session).await?;
        let program = argv
            .first()
            .map(|a| {
                std::path::Path::new(a)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| a.clone())
            })
            .unwrap_or_default();
        let tab = self
            .config()
            .tab_title
            .title_with_icon(&program, display)
            .unwrap_or_else(|| display.to_string());
        let title = crate::token::title_for(&token, &tab);
        let attach = zmx_attach_argv(session, labels, argv, true);
        let mut wrapped = vec!["env".to_string(), format!("DEN_TITLE={title}")];
        wrapped.extend(attach);
        let ghostty = ghostty_argv(None, dir, &wrapped);
        self.sessions
            .launch(&title, dir, &env, &ghostty)
            .await
            .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))?;
        Ok(())
    }

    pub async fn handle(&self, request: Request) -> Reply {
        match self.try_handle(request).await {
            Ok(reply) => reply,
            Err(error) => Reply::Err(error),
        }
    }

    async fn try_handle(&self, request: Request) -> Result<Reply, ApiError> {
        match request {
            Request::List { kind, host } => {
                let want_kind = kind.as_deref().and_then(|k| match k {
                    "project" => Some(SessionKind::Project),
                    "tool" => Some(SessionKind::Tool),
                    "ssh" => Some(SessionKind::Ssh),
                    "other" => Some(SessionKind::Other),
                    _ => None,
                });
                let snapshot = self.table.read().await.snapshot();
                let windows = self.registry.alive_all().await;
                let mut infos = Vec::new();
                for (host_key, session) in snapshot.iter() {
                    let address = Target {
                        host: host_key.clone(),
                        session: session.name.clone(),
                    }
                    .address();
                    let alive = windows.get(&address).copied();
                    infos.push(naming::session_info(session, alive, host_key.clone()));
                }
                let mut seen_projects: std::collections::HashSet<String> = infos
                    .iter()
                    .filter(|i| i.kind == SessionKind::Project && i.host.is_none())
                    .map(|i| i.name.clone())
                    .collect();
                let tool_projects: std::collections::HashSet<String> = snapshot
                    .iter()
                    .filter(|(h, s)| {
                        h.is_none()
                            && naming::classify(&s.name, &s.labels, &s.cmd) == SessionKind::Tool
                    })
                    .filter_map(|(_, s)| s.labels.get("project").cloned())
                    .collect();
                for project in tool_projects {
                    if !seen_projects.insert(project.clone()) {
                        continue;
                    }
                    let alive = windows.get(&project).copied();
                    let created = snapshot
                        .iter()
                        .filter(|(_, s)| {
                            s.name == project
                                || s.name.starts_with(&format!("{project}:"))
                                || s.labels.get("project") == Some(&project)
                        })
                        .map(|(_, s)| s.created)
                        .min()
                        .unwrap_or(0);
                    infos.push(SessionInfo {
                        name: project.clone(),
                        kind: SessionKind::Project,
                        attached: alive == Some(true),
                        created,
                        cwd: None,
                        host: None,
                        display: project
                            .split_once('-')
                            .map(|(_, d)| d.to_string())
                            .unwrap_or_else(|| project.clone()),
                        project: None,
                        window_alive: alive,
                        labels: BTreeMap::new(),
                    });
                }
                let filtered: Vec<SessionInfo> = infos
                    .into_iter()
                    .filter(|info| {
                        want_kind.is_none_or(|k| k == info.kind)
                            && host
                                .as_deref()
                                .is_none_or(|h| info.host.as_deref() == Some(h))
                    })
                    .collect();
                Ok(Reply::Ok(
                    serde_json::to_value(&filtered).expect("sessions serialize"),
                ))
            }
            Request::Focus { session } => {
                let target = self.resolve(&session).await?;
                self.focus_or_reopen(&target).await?;
                Ok(Reply::ok(
                    serde_json::json!({ "session": target.address(), "host": target.host }),
                ))
            }
            Request::Attach { session } => {
                let target = self.resolve(&session).await?;
                self.attach_window(&target).await?;
                Ok(Reply::ok(
                    serde_json::json!({ "session": target.address(), "host": target.host }),
                ))
            }
            Request::Open { dir, cmd, attach } => {
                let Some(dir) = dir else {
                    return Err(ApiError::new(ErrorCode::Io, "open requires a directory"));
                };
                let argv: Vec<String> = if cmd.is_empty() {
                    vec![self.config().launcher.command.clone()]
                } else {
                    cmd.clone()
                };
                let explicit_cmd = !cmd.is_empty();
                if let Some(target) = self.parse_remote_dir(&dir).await? {
                    let host = target.0;
                    let remote_path = target.1;
                    let path = PathBuf::from(&remote_path);
                    let name = naming::project_name(&path);
                    let target = Target {
                        host: Some(host.clone()),
                        session: name.clone(),
                    };
                    if self.host_has_session(&host, &name).await {
                        self.focus_or_reopen(&target).await?;
                        return Ok(Reply::ok(serde_json::json!({
                            "session": target.address(),
                            "existing": true
                        })));
                    }
                    let display = path
                        .file_name()
                        .map(|d| d.to_string_lossy().to_string())
                        .unwrap_or_else(|| name.clone());
                    self.launch_remote_window(
                        &host,
                        &name,
                        &display,
                        Some(&remote_path),
                        &[("kind".to_string(), "project".to_string())],
                        &argv,
                    )
                    .await?;
                    return Ok(Reply::ok(serde_json::json!({
                        "session": target.address(),
                        "existing": false
                    })));
                }
                let path = local_dir(&dir)?;
                let name = naming::project_name(&path);
                let roaming = self.find_remote_project(&name).await?;
                if let Some(host) = roaming {
                    let target = Target {
                        host: Some(host.clone()),
                        session: name.clone(),
                    };
                    self.focus_or_reopen(&target).await?;
                    return Ok(Reply::ok(serde_json::json!({
                        "session": target.address(),
                        "host": host,
                        "existing": true
                    })));
                }
                let alive = self.registry.alive_query(&name).await;
                if alive == Some(true) {
                    self.focus_or_reopen(&Target::local(name.clone())).await?;
                    return Ok(Reply::ok(
                        serde_json::json!({ "session": name, "existing": true }),
                    ));
                }
                let members = {
                    let table = self.table.read().await;
                    self.project_members(&table, &name)
                };
                if let Some(member) = members.iter().find(|m| self.is_attached(m))
                    && self.present_tool_tab(&member.name).await
                {
                    return Ok(Reply::ok(
                        serde_json::json!({ "session": name, "existing": true }),
                    ));
                }
                if attach {
                    let display = path
                        .file_name()
                        .map(|d| d.to_string_lossy().to_string())
                        .unwrap_or_else(|| name.clone());
                    let hash = naming::dir_hash(&path);
                    let (session, labels, argv) = match members.first() {
                        Some(first) => {
                            let argv = first
                                .labels
                                .get("tool")
                                .map(|t| Self::tool_command(t))
                                .unwrap_or_default();
                            let mut labels = vec!["kind=project".to_string()];
                            if let Some(tool) = first.labels.get("tool") {
                                labels = vec![
                                    "kind=tool".to_string(),
                                    format!("tool={tool}"),
                                    format!("project={name}"),
                                ];
                            }
                            (first.name.clone(), labels, argv)
                        }
                        None => match self.config().project.autostart.first() {
                            Some(tool) => (
                                naming::tool_name(&name, &tool.name),
                                vec![
                                    "kind=tool".to_string(),
                                    format!("tool={}", tool.name),
                                    format!("project={name}"),
                                ],
                                tool.argv_for(&path, &hash),
                            ),
                            None => (name.clone(), vec!["kind=project".to_string()], argv),
                        },
                    };
                    let token = self.registry.launch(&name).await?;
                    let icon = match members.first() {
                        Some(first) => first
                            .labels
                            .get("tool")
                            .cloned()
                            .or_else(|| naming::program_of(&first.cmd)),
                        None => self
                            .config()
                            .project
                            .autostart
                            .first()
                            .map(|t| t.name.clone()),
                    };
                    let tab = match icon {
                        Some(icon) => self
                            .config()
                            .tab_title
                            .title_with_icon(&icon, &display)
                            .unwrap_or_else(|| display.clone()),
                        None => display.clone(),
                    };
                    let title = crate::token::title_for(&token, &tab);
                    return Ok(Reply::ok(serde_json::json!({
                        "session": session,
                        "existing": !members.is_empty(),
                        "attach": {
                            "session": session,
                            "dir": dir,
                            "labels": labels,
                            "argv": argv,
                            "title": title,
                        },
                    })));
                }
                let existing = !members.is_empty();
                if !existing && explicit_cmd {
                    let display = path
                        .file_name()
                        .map(|d| d.to_string_lossy().to_string())
                        .unwrap_or_else(|| name.clone());
                    let env = env_for(&name, Some(&name), SessionKind::Project);
                    self.launch_session(
                        &name,
                        &display,
                        Some(&path),
                        &[("kind".to_string(), "project".to_string())],
                        env,
                        &argv,
                    )
                    .await?;
                    return Ok(Reply::ok(
                        serde_json::json!({ "session": name, "existing": false }),
                    ));
                }
                let dir_arg = Some(path.as_path());
                let (_, errors) = self.restore_project(&name, dir_arg).await?;
                for error in &errors {
                    tracing::warn!("open {name}: {error}");
                }
                Ok(Reply::ok(
                    serde_json::json!({ "session": name, "existing": existing }),
                ))
            }
            Request::Ssh { host, args } => {
                check_host(&host)?;
                let name = naming::ssh_name(&host);
                if self.host_state.hosts.read().await.contains(&host) {
                    let target = Target {
                        host: Some(host.clone()),
                        session: name.clone(),
                    };
                    if self.host_has_session(&host, &name).await {
                        self.focus_or_reopen(&target).await?;
                        return Ok(Reply::ok(serde_json::json!({
                            "session": target.address(),
                            "existing": true
                        })));
                    }
                    let host_label = naming::slug(&host);
                    let labels = vec![
                        ("kind".to_string(), "ssh".to_string()),
                        ("host".to_string(), host_label.clone()),
                    ];
                    self.launch_remote_window(&host, &name, &host_label, None, &labels, &args)
                        .await?;
                    return Ok(Reply::ok(serde_json::json!({
                        "session": target.address(),
                        "existing": false
                    })));
                }
                if self.exists(&name).await {
                    self.focus_or_reopen(&Target::local(name.clone())).await?;
                    return Ok(Reply::ok(
                        serde_json::json!({ "session": name, "existing": true }),
                    ));
                }
                let mut argv = vec!["ssh".to_string(), host.clone()];
                argv.extend(args);
                let env = env_for(&name, None, SessionKind::Ssh);
                let host_label = naming::slug(&host);
                let labels = vec![
                    ("kind".to_string(), "ssh".to_string()),
                    ("host".to_string(), host_label.clone()),
                ];
                self.launch_session(&name, &host_label, None, &labels, env, &argv)
                    .await?;
                Ok(Reply::ok(
                    serde_json::json!({ "session": name, "existing": false }),
                ))
            }
            Request::Kill {
                sessions, project, ..
            } => {
                let mut targets = Vec::new();
                for session in &sessions {
                    targets.push(self.resolve(session).await?);
                }
                if project {
                    targets = self.expand_projects(&targets).await;
                }
                let mut local: Vec<String> = Vec::new();
                let mut remote: BTreeMap<String, Vec<String>> = BTreeMap::new();
                for target in &targets {
                    match &target.host {
                        None => local.push(target.session.clone()),
                        Some(host) => remote
                            .entry(host.clone())
                            .or_default()
                            .push(target.session.clone()),
                    }
                }
                if !local.is_empty() {
                    self.sessions
                        .kill(&local)
                        .await
                        .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?;
                }
                for (host, names) in &remote {
                    self.host_state
                        .remotes
                        .kill(host, names)
                        .await
                        .map_err(remote_error)?;
                }
                for target in &targets {
                    self.registry.drop_session(&target.address()).await;
                }
                let killed: Vec<String> = targets.iter().map(Target::address).collect();
                Ok(Reply::ok(serde_json::json!({ "killed": killed })))
            }
            Request::Send { session, text } => {
                let target = self.resolve(&session).await?;
                let text = text.unwrap_or_default();
                match &target.host {
                    None => {
                        self.sessions
                            .send(&target.session, &text)
                            .await
                            .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?;
                    }
                    Some(host) => {
                        self.host_state
                            .remotes
                            .send(host, &target.session, &text)
                            .await
                            .map_err(remote_error)?;
                    }
                }
                Ok(Reply::ok(serde_json::json!({ "sent": true })))
            }
            Request::Capture {
                session,
                screen,
                format,
            } => {
                let target = self.resolve(&session).await?;
                let output = match &target.host {
                    None => self
                        .sessions
                        .capture(&target.session, screen, format)
                        .await
                        .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?,
                    Some(host) => self
                        .host_state
                        .remotes
                        .capture(host, &target.session, screen, format)
                        .await
                        .map_err(remote_error)?,
                };
                Ok(Reply::ok(serde_json::json!({ "capture": output })))
            }
            Request::DaemonStatus => {
                let sessions = self.table.read().await.snapshot().len();
                let stats = self.registry.stats().await?;
                let info = DaemonStatusInfo {
                    protocol_version: PROTOCOL_VERSION,
                    uptime_secs: self.started.elapsed().as_secs(),
                    backend: self.coupler.backend().to_string(),
                    registry_size: stats.entries,
                    sessions,
                    last_reconcile_unix: stats.last_reconcile_unix,
                    version: env!("CARGO_PKG_VERSION").to_string(),
                    hosts: self
                        .host_health
                        .lock()
                        .expect("host health lock")
                        .values()
                        .cloned()
                        .collect(),
                };
                Ok(Reply::ok(info))
            }
            Request::HostAdd {
                user_at_host,
                fingerprint,
            } => {
                check_host(&user_at_host)?;
                std::fs::create_dir_all(crate::remote::ssh_cache_dir())
                    .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?;
                let info = self
                    .host_state
                    .remotes
                    .provision(&user_at_host, fingerprint.as_deref())
                    .await
                    .map_err(remote_error)?;
                let mut hosts = self.host_state.hosts.write().await;
                let file = &self.host_state.hosts_file;
                // The file is the source of truth: re-read it so edits made
                // since startup survive, and refuse to touch a broken one.
                let mut updated = match Hosts::read(file) {
                    Ok(on_disk) => on_disk,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => hosts.clone(),
                    Err(e) => {
                        return Err(ApiError::new(
                            ErrorCode::Io,
                            format!("{}: {e} (fix the file or move it away)", file.display()),
                        ));
                    }
                };
                if updated.add(&user_at_host) {
                    updated
                        .save(file)
                        .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?;
                }
                if *hosts != updated {
                    *hosts = updated;
                    let list = hosts.hosts.clone();
                    drop(hosts);
                    let _ = self.host_state.host_watch.send(list);
                }
                Ok(Reply::ok(serde_json::json!({
                    "host": user_at_host,
                    "linger": info.linger,
                    "zmx_pushed": info.zmx_pushed,
                    "terminfo_pushed": info.terminfo_pushed,
                    "warnings": info.warnings,
                    "registered": true,
                })))
            }
            Request::ConfigReload => {
                let notes = self.reload_config()?;
                Ok(Reply::ok(serde_json::json!({
                    "path": self.config_path.display().to_string(),
                    "notes": notes,
                })))
            }
            Request::Status { session } => match session {
                None => Ok(Reply::ok(
                    serde_json::to_value(self.status.all()).expect("statuses serialize"),
                )),
                Some(name) => {
                    let target = self.resolve(&name).await?;
                    if target.host.is_some() {
                        return Err(ApiError::new(
                            ErrorCode::Unsupported,
                            "remote status tailing is post-v1 — the panel reads remote state from the poll table",
                        ));
                    }
                    Ok(Reply::ok(serde_json::json!({
                        "session": target.session,
                        "status": self.status.get(&target.session),
                    })))
                }
            },
            Request::Events { .. } => Err(ApiError::new(
                ErrorCode::Unsupported,
                "events requires a dedicated connection (serve handles it)",
            )),
            Request::Env { session, key } => {
                let target = self.resolve(&session).await?;
                if target.host.is_some() {
                    return Err(ApiError::new(
                        ErrorCode::Unsupported,
                        "remote env reads are post-v1 — use the poll table",
                    ));
                }
                let value = self
                    .sessions
                    .env_var(&target.session, &key)
                    .await
                    .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?;
                Ok(Reply::ok(serde_json::json!({ "value": value })))
            }
            Request::Tool {
                name,
                dir,
                argv,
                env,
            } => {
                let dir =
                    dir.ok_or_else(|| ApiError::new(ErrorCode::Io, "tool requires a directory"))?;
                let path = local_dir(&dir)?;
                let project = naming::project_name(&path);
                let tool_session = naming::tool_name(&project, &name);
                let command = if argv.is_empty() {
                    Self::tool_command(&name)
                } else {
                    argv.clone()
                };
                let args_label = (!argv.is_empty()).then(|| naming::argv_hash(&argv));
                let mut session_exists = self.exists(&tool_session).await;
                if !session_exists {
                    if let Err(err) = self.refresh_local().await {
                        tracing::warn!("tool existence refresh failed: {err}");
                    }
                    session_exists = self.exists(&tool_session).await;
                }
                if let (true, Some(want)) = (session_exists, &args_label) {
                    let stale = {
                        let table = self.table.read().await;
                        table
                            .local
                            .iter()
                            .find(|s| s.name == tool_session)
                            .is_some_and(|s| s.args != *want)
                    };
                    if stale {
                        self.sessions
                            .kill(std::slice::from_ref(&tool_session))
                            .await
                            .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?;
                        session_exists = false;
                    }
                }
                if self.tool_creating.lock().await.contains(&tool_session) {
                    return Ok(Reply::ok(
                        serde_json::json!({ "session": tool_session, "existing": true }),
                    ));
                }
                if session_exists {
                    let attached = self
                        .table
                        .read()
                        .await
                        .local
                        .iter()
                        .find(|s| s.name == tool_session)
                        .is_some_and(|s| self.is_attached(s));
                    if attached {
                        self.focus_or_reopen(&Target::local(tool_session.clone()))
                            .await?;
                    } else {
                        self.create_tab(
                            &Target::local(project.clone()),
                            &tool_session,
                            &name,
                            Some(&path),
                            &command,
                            &TabExtras::default(),
                        )
                        .await?;
                    }
                    return Ok(Reply::ok(
                        serde_json::json!({ "session": tool_session, "existing": true }),
                    ));
                }
                {
                    let mut creating = self.tool_creating.lock().await;
                    if creating.contains(&tool_session) {
                        return Ok(Reply::ok(
                            serde_json::json!({ "session": tool_session, "existing": true }),
                        ));
                    }
                    creating.insert(tool_session.clone());
                }
                let mut extra_labels = Vec::new();
                if let Some(hash) = &args_label {
                    extra_labels.push(("args".to_string(), hash.clone()));
                }
                let extra_env = env
                    .iter()
                    .filter_map(|kv| {
                        kv.split_once('=')
                            .map(|(k, v)| (k.to_string(), v.to_string()))
                    })
                    .collect::<Vec<(String, String)>>();
                let created = self
                    .create_tab(
                        &Target::local(project),
                        &tool_session,
                        &name,
                        Some(&path),
                        &command,
                        &TabExtras {
                            env: extra_env,
                            labels: extra_labels,
                        },
                    )
                    .await;
                self.tool_creating.lock().await.remove(&tool_session);
                created?;
                Ok(Reply::ok(
                    serde_json::json!({ "session": tool_session, "existing": false }),
                ))
            }
            Request::Restore { project } => {
                let Some(project) = project else {
                    return Err(ApiError::new(ErrorCode::Io, "restore requires a project"));
                };
                let target = self.resolve(&project).await?;
                let root = target
                    .session
                    .split(':')
                    .next()
                    .unwrap_or(&target.session)
                    .to_string();
                let root_target = Target {
                    host: target.host.clone(),
                    session: root.clone(),
                };
                let alive = self.registry.alive_query(&root).await;
                let (restored, errors) = match (&target.host, alive) {
                    (None, Some(true)) => {
                        self.focus_or_reopen(&root_target).await?;
                        self.restore_members(None, &root).await
                    }
                    (None, _) => {
                        let (members, errors) = self.restore_project(&root, None).await?;
                        (members, errors)
                    }
                    (Some(host), _) => {
                        self.focus_or_reopen(&root_target).await?;
                        let (mut members, errors) = self.restore_members(Some(host), &root).await;
                        for m in members.iter_mut() {
                            *m = format!("{host}/{m}");
                        }
                        (members, errors)
                    }
                };
                Ok(Reply::ok(
                    serde_json::json!({ "restored": restored, "errors": errors }),
                ))
            }
            Request::Dirs => {
                let dirs = scan_dirs().await;
                Ok(Reply::ok(serde_json::json!({ "dirs": dirs })))
            }
        }
    }
}

fn check_host(host: &str) -> Result<(), ApiError> {
    den_protocol::validate_host(host).map_err(|e| ApiError::new(ErrorCode::InvalidArgument, e))
}

/// The local project directory of an `open`/`tool` request, in the
/// normalized form project names are hashed from.
fn local_dir(dir: &str) -> Result<PathBuf, ApiError> {
    den_protocol::normalize_dir(Path::new(dir)).ok_or_else(|| {
        ApiError::new(
            ErrorCode::NotFound,
            format!("directory must be an absolute path: {dir:?}"),
        )
    })
}

fn health_entry<'a>(
    health: &'a mut BTreeMap<String, den_protocol::HostHealth>,
    host: &str,
) -> &'a mut den_protocol::HostHealth {
    health
        .entry(host.to_string())
        .or_insert_with(|| den_protocol::HostHealth {
            host: host.to_string(),
            reachable: false,
            last_ok_unix: None,
            error: None,
        })
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl From<crate::actor::RegistryStopped> for ApiError {
    fn from(error: crate::actor::RegistryStopped) -> Self {
        ApiError::new(ErrorCode::Io, error.to_string())
    }
}

fn remote_error(error: RemoteError) -> ApiError {
    match error {
        RemoteError::Unreachable(message) => ApiError::new(ErrorCode::UnreachableHost, message),
        RemoteError::FingerprintMismatch(message) => {
            ApiError::new(ErrorCode::NotProvisioned, message)
        }
        RemoteError::Unconfirmed {
            message,
            fingerprints,
        } => ApiError {
            code: ErrorCode::Unconfirmed,
            message,
            matches: fingerprints,
        },
        RemoteError::Failed(message) => ApiError::new(ErrorCode::Io, message),
    }
}

async fn scan_dirs() -> Vec<String> {
    let home = std::env::var_os("HOME").unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        let excludes = [
            ".cache",
            ".cargo",
            ".local",
            ".gnupg",
            ".gradle",
            ".android",
            "node_modules",
            "target",
            "__pycache__",
            ".git",
            ".venv",
        ];
        jwalk::WalkDir::new(&home)
            .max_depth(3)
            .skip_hidden(false)
            .process_read_dir(move |_depth, _path, _state, entries| {
                entries.retain(|entry| {
                    entry
                        .as_ref()
                        .map(|e| {
                            e.file_name
                                .to_str()
                                .is_none_or(|name| !excludes.contains(&name))
                        })
                        .unwrap_or(false)
                });
            })
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type.is_dir())
            .map(|e| e.path().display().to_string())
            .collect()
    })
    .await
    .unwrap_or_default()
}

pub async fn serve<S: Sessions + 'static>(
    socket_path: PathBuf,
    daemon: Arc<Daemon<S>>,
) -> Result<(), String> {
    let socket_path = &socket_path;
    if socket_path.exists() {
        match UnixStream::connect(socket_path).await {
            Ok(_) => {
                return Err(format!(
                    "socket {} answers — another dend is running; refusing takeover",
                    socket_path.display()
                ));
            }
            Err(_) => {
                let _ = std::fs::remove_file(socket_path);
            }
        }
    }
    let listener = UnixListener::bind(socket_path).map_err(|e| e.to_string())?;
    let perms = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(socket_path, perms).map_err(|e| e.to_string())?;
    let uid = den_protocol::socket::current_uid().map_err(|e| e.to_string())?;
    daemon.bus.publish(|seq| Event::DaemonStarted { seq });
    daemon.start_background();
    spawn_window_open_restore(daemon.clone());
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            // Transient (EMFILE, ECONNABORTED, ...): one failed accept must
            // not take the daemon down.
            Err(e) => {
                tracing::warn!("accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        // Requests can open windows and run commands: only this user may
        // talk to the daemon, whatever the socket's file mode says.
        match stream.peer_cred() {
            Ok(cred) if cred.uid() == uid => {}
            Ok(cred) => {
                tracing::warn!("refused a connection from uid {}", cred.uid());
                continue;
            }
            Err(e) => {
                tracing::warn!("refused a connection without peer credentials: {e}");
                continue;
            }
        }
        let daemon = daemon.clone();
        tokio::spawn(async move {
            let (rd, mut wr) = stream.into_split();
            let mut lines = BufReader::new(rd).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let reply = match serde_json::from_str::<Request>(&line) {
                    Ok(Request::Events { since }) => {
                        stream_events(daemon.bus.clone(), since, wr).await;
                        return;
                    }
                    Ok(request) => daemon.handle(request).await,
                    Err(e) => Reply::Err(ApiError::new(
                        ErrorCode::Io,
                        format!("malformed request: {e}"),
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

/// Restores a project's detached tool tabs whenever its window opens. A
/// lagging subscription only skips events; it must never end the task,
/// or auto-restore would stop silently for the rest of the daemon's life.
fn spawn_window_open_restore<S: Sessions + 'static>(
    daemon: Arc<Daemon<S>>,
) -> tokio::task::JoinHandle<()> {
    let mut live = daemon.bus.live();
    tokio::spawn(async move {
        loop {
            let event = match live.recv().await {
                Ok(event) => event,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                    tracing::warn!("auto-restore lagged, {missed} events skipped");
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            };
            let Event::WindowOpened { session, .. } = event else {
                continue;
            };
            if session.contains('/') || session.contains(':') {
                continue;
            }
            if daemon.recently_spawned(&session).await {
                continue;
            }
            daemon.queue_restore(Target::local(session));
        }
    })
}

async fn write_event(wr: &mut tokio::net::unix::OwnedWriteHalf, event: &Event) -> bool {
    let mut out = serde_json::to_string(event).expect("event serializes");
    out.push('\n');
    wr.write_all(out.as_bytes()).await.is_ok()
}

async fn stream_events(
    bus: EventBus,
    since: Option<u64>,
    mut wr: tokio::net::unix::OwnedWriteHalf,
) {
    let mut sub = bus.subscribe(since);
    let mut position = match sub.gap.as_ref() {
        Some(Event::Gap {
            last_contiguous, ..
        }) => *last_contiguous,
        _ => since.unwrap_or(0),
    };
    if let Some(gap) = sub.gap
        && !write_event(&mut wr, &gap).await
    {
        return;
    }
    for event in sub.replay.iter() {
        if !write_event(&mut wr, event).await {
            return;
        }
        position = event.seq();
    }
    loop {
        match sub.live.recv().await {
            Ok(event) => {
                if !write_event(&mut wr, &event).await {
                    return;
                }
                position = event.seq();
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                sub = bus.subscribe(Some(position));
                if let Some(gap) = sub.gap {
                    if !write_event(&mut wr, &gap).await {
                        return;
                    }
                    if let Event::Gap {
                        last_contiguous, ..
                    } = gap
                    {
                        position = last_contiguous;
                    }
                }
                for event in sub.replay.iter() {
                    if !write_event(&mut wr, event).await {
                        return;
                    }
                    position = event.seq();
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::WmEvent;
    use crate::remote::Runner;
    use async_trait::async_trait;
    use den_protocol::{CaptureFormat, Request};
    use std::os::unix::process::ExitStatusExt;
    use std::pin::Pin;
    use std::sync::Mutex;
    use std::task::{Context, Poll};
    use tokio::io::AsyncRead;

    fn ok_output(stdout: &str) -> std::process::Output {
        std::process::Output {
            status: std::process::ExitStatus::from_raw(0),
            stdout: stdout.as_bytes().to_vec(),
            stderr: Vec::new(),
        }
    }

    fn fail_output(stderr: &str) -> std::process::Output {
        std::process::Output {
            status: std::process::ExitStatus::from_raw(1),
            stdout: Vec::new(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    #[derive(Default)]
    struct FakeRunner;

    #[async_trait]
    impl Runner for FakeRunner {
        async fn run(
            &self,
            _argv: &[String],
            _stdin: Option<Vec<u8>>,
        ) -> Result<std::process::Output, String> {
            Ok(ok_output(""))
        }
    }

    struct FakeCoupler {
        focused: Mutex<Vec<WindowId>>,
        snap: Mutex<Vec<crate::registry::Window>>,
        on_focus: Box<dyn Fn(WindowId) + Send + Sync>,
    }

    #[async_trait]
    impl Coupler for FakeCoupler {
        fn backend(&self) -> &'static str {
            "fake"
        }
        async fn snapshot(
            &self,
        ) -> Result<Vec<crate::registry::Window>, crate::coupler::CouplerError> {
            Ok(self.snap.lock().unwrap().clone())
        }
        async fn focus(&self, id: WindowId) -> Result<(), crate::coupler::CouplerError> {
            self.focused.lock().unwrap().push(id);
            (self.on_focus)(id);
            Ok(())
        }
        async fn event_loop(
            &self,
            _tx: tokio::sync::mpsc::Sender<WmEvent>,
        ) -> Result<(), crate::coupler::CouplerError> {
            Err(crate::coupler::CouplerError::Unavailable(
                "fake coupler has no event loop".into(),
            ))
        }
    }

    struct FakeSessions {
        table: Vec<ZmxSession>,
        launches: Mutex<Vec<Vec<String>>>,
        launch_envs: Mutex<Vec<Vec<(String, String)>>>,
        kills: Mutex<Vec<String>>,
        surface: Mutex<std::collections::HashMap<String, String>>,
        env_var_errors: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl Sessions for FakeSessions {
        async fn list(&self) -> Result<Vec<ZmxSession>, crate::sessions::SessionError> {
            Ok(self.table.clone())
        }

        async fn env_var(
            &self,
            session: &str,
            key: &str,
        ) -> Result<Option<String>, crate::sessions::SessionError> {
            if let Some(err) = self.env_var_errors.lock().unwrap().pop() {
                return Err(crate::sessions::SessionError::Run(err));
            }
            if key == "GHOSTTY_SURFACE_ID" {
                Ok(self.surface.lock().unwrap().get(session).cloned())
            } else {
                Ok(None)
            }
        }
        async fn kill(&self, names: &[String]) -> Result<(), crate::sessions::SessionError> {
            self.kills.lock().unwrap().extend(names.iter().cloned());
            Ok(())
        }
        async fn send(
            &self,
            _session: &str,
            _text: &str,
        ) -> Result<(), crate::sessions::SessionError> {
            Ok(())
        }
        async fn capture(
            &self,
            _session: &str,
            _screen: bool,
            _format: CaptureFormat,
        ) -> Result<String, crate::sessions::SessionError> {
            Ok("screen dump".to_string())
        }
        async fn launch(
            &self,
            _title: &str,
            _dir: Option<&Path>,
            env: &[(String, String)],
            argv: &[String],
        ) -> Result<(), crate::sessions::SessionError> {
            self.launches.lock().unwrap().push(argv.to_vec());
            self.launch_envs.lock().unwrap().push(env.to_vec());
            Ok(())
        }
    }

    fn session(name: &str, clients: u32) -> ZmxSession {
        ZmxSession {
            name: name.to_string(),
            clients,
            created: 1700000000,
            cwd: None,
            cmd: "fish".to_string(),
            args: String::new(),
            labels: BTreeMap::new(),
        }
    }

    async fn test_daemon(
        table: Vec<ZmxSession>,
        on_focus: Box<dyn Fn(WindowId) + Send + Sync>,
    ) -> Arc<Daemon<FakeSessions>> {
        let dir = crate::testutil::unique_dir("server");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("registry.json");
        std::fs::remove_file(&state).ok();
        let registry = RegistryActor::spawn(state, EventBus::default()).await;
        let coupler = Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus,
        });
        let (host_tx, _) = watch::channel(vec!["testhost".to_string()]);
        Arc::new(Daemon::new(
            coupler,
            Arc::new(FakeSessions {
                table: table.clone(),
                launches: Mutex::new(vec![]),
                launch_envs: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                surface: Mutex::new(std::collections::HashMap::new()),
                env_var_errors: Mutex::new(vec![]),
            }),
            registry,
            Config::default(),
            table,
            EventBus::default(),
            HostState {
                remotes: SshRemotes::with_runner(Arc::new(FakeRunner)),
                hosts: RwLock::new(Hosts {
                    hosts: vec!["testhost".to_string()],
                }),
                hosts_file: dir.join("hosts.toml"),
                host_watch: host_tx,
            },
        ))
    }

    async fn ask(daemon: &Daemon<FakeSessions>, request: Request) -> Reply {
        daemon.handle(request).await
    }

    struct CannedRunner {
        responses: Vec<(&'static str, std::process::Output)>,
        calls: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl Runner for CannedRunner {
        async fn run(
            &self,
            argv: &[String],
            _stdin: Option<Vec<u8>>,
        ) -> Result<std::process::Output, String> {
            let joined = argv.join(" ");
            self.calls.lock().unwrap().push(joined.clone());
            for (key, output) in &self.responses {
                if joined.contains(key) {
                    return Ok(output.clone());
                }
            }
            Ok(ok_output(""))
        }
    }

    async fn remote_daemon(
        responses: Vec<(&'static str, std::process::Output)>,
    ) -> Arc<Daemon<FakeSessions>> {
        let dir = crate::testutil::unique_dir("remote");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("registry.json");
        std::fs::remove_file(&state).ok();
        let registry = RegistryActor::spawn(state, EventBus::default()).await;
        let runner = Arc::new(CannedRunner {
            responses,
            calls: Mutex::new(vec![]),
        });
        let (host_tx, _) = watch::channel(vec!["testhost".to_string()]);
        Arc::new(Daemon::new(
            Arc::new(FakeCoupler {
                focused: Mutex::new(vec![]),
                snap: Mutex::new(vec![]),
                on_focus: Box::new(|_| {}),
            }),
            Arc::new(FakeSessions {
                table: vec![],
                launches: Mutex::new(vec![]),
                launch_envs: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                surface: Mutex::new(std::collections::HashMap::new()),
                env_var_errors: Mutex::new(vec![]),
            }),
            registry,
            Config::default(),
            vec![],
            EventBus::default(),
            HostState {
                remotes: SshRemotes::with_runner(runner),
                hosts: RwLock::new(Hosts {
                    hosts: vec!["testhost".to_string()],
                }),
                hosts_file: dir.join("hosts.toml"),
                host_watch: host_tx,
            },
        ))
    }

    const TEST_FP: &str = "SHA256:testkey";

    /// Canned ssh -G / ssh-keyscan / ssh-keygen answers for host-add.
    /// `known_hosts`: None = ssh already knows the host (nothing is pinned).
    fn host_key_responses(known_hosts: Option<&Path>) -> Vec<(&'static str, std::process::Output)> {
        let file = known_hosts.map_or_else(
            || "/nonexistent/den-test/known_hosts".to_string(),
            |p| p.display().to_string(),
        );
        vec![
            (
                "ssh -G",
                ok_output(&format!(
                    "hostname newhost.de\nport 22\nuserknownhostsfile {file}\n"
                )),
            ),
            ("ssh-keyscan", ok_output("newhost.de ssh-ed25519 AAAAkey\n")),
            (
                "ssh-keygen -lf",
                ok_output("256 SHA256:testkey newhost.de (ED25519)\n"),
            ),
            (
                "ssh-keygen -F",
                if known_hosts.is_none() {
                    ok_output("# Host newhost.de found: line 1\n")
                } else {
                    fail_output("")
                },
            ),
        ]
    }

    struct ScriptedSpawner {
        calls: Mutex<Vec<String>>,
        script: Vec<u8>,
    }

    #[async_trait::async_trait]
    impl crate::status::TailSpawner for ScriptedSpawner {
        async fn spawn(&self, session: &str) -> Option<Pin<Box<dyn AsyncRead + Send>>> {
            self.calls.lock().unwrap().push(session.to_string());
            struct OneShot {
                data: Vec<u8>,
                sent: bool,
            }
            impl AsyncRead for OneShot {
                fn poll_read(
                    mut self: Pin<&mut Self>,
                    _cx: &mut Context<'_>,
                    buf: &mut tokio::io::ReadBuf<'_>,
                ) -> Poll<std::io::Result<()>> {
                    if self.sent {
                        return Poll::Ready(Ok(()));
                    }
                    self.sent = true;
                    buf.put_slice(&self.data);
                    Poll::Ready(Ok(()))
                }
            }
            Some(Box::pin(OneShot {
                data: self.script.clone(),
                sent: false,
            }))
        }
    }

    fn tool_session(name: &str) -> ZmxSession {
        let mut labels = BTreeMap::new();
        labels.insert("kind".to_string(), "tool".to_string());
        ZmxSession {
            name: name.to_string(),
            clients: 1,
            created: 1700000000,
            cwd: None,
            cmd: "zmx".to_string(),
            args: String::new(),
            labels,
        }
    }

    #[tokio::test]
    async fn status_tail_is_discounted_only_from_listings_that_saw_it() {
        let daemon =
            Arc::try_unwrap(tool_daemon(vec![session("abcd1234-den", 1)], "abcd1234-den").await)
                .ok()
                .expect("sole owner")
                .with_status_tracker(StatusTracker::new(
                    EventBus::default(),
                    Arc::new(crate::testutil::SilentSpawner),
                ));
        let listed_before_tail = std::time::Instant::now();
        // The tool's viewer is attached; den's tail joins it now.
        let mut tool = tool_session("abcd1234-den:vibe");
        tool.clients = 1;
        daemon.set_table(vec![tool.clone()]).await;
        assert_eq!(daemon.status.tail_count(), 1);
        assert_eq!(
            daemon.table.read().await.local[0].clients,
            1,
            "listing ran before the tail"
        );
        // A listing started before the tail connected cannot contain it.
        daemon
            .set_listed_table(vec![tool.clone()], listed_before_tail)
            .await;
        assert_eq!(daemon.table.read().await.local[0].clients, 1);
        // A later listing counts viewer + tail = 2; the tail is discounted.
        tool.clients = 2;
        daemon.set_table(vec![tool]).await;
        assert_eq!(daemon.table.read().await.local[0].clients, 1);
        let reply = ask(
            &daemon,
            Request::List {
                kind: None,
                host: None,
            },
        )
        .await;
        let Reply::Ok(value) = reply else {
            panic!("{reply:?}");
        };
        assert!(
            value
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["name"] == "abcd1234-den:vibe" && s["attached"] == true)
        );
    }

    #[tokio::test]
    async fn set_table_tails_tool_sessions_and_status_op_reports() {
        let spawner = Arc::new(ScriptedSpawner {
            calls: Mutex::new(vec![]),
            script: b"\x1b]7501;working\x07".to_vec(),
        });
        let tracker = StatusTracker::new(EventBus::default(), spawner.clone());
        let daemon = Daemon::new(
            Arc::new(FakeCoupler {
                focused: Mutex::new(vec![]),
                snap: Mutex::new(vec![]),
                on_focus: Box::new(|_| {}),
            }),
            Arc::new(FakeSessions {
                table: vec![],
                launches: Mutex::new(vec![]),
                launch_envs: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                surface: Mutex::new(std::collections::HashMap::new()),
                env_var_errors: Mutex::new(vec![]),
            }),
            RegistryActor::spawn(
                {
                    let dir = crate::testutil::unique_dir("status");
                    std::fs::create_dir_all(&dir).unwrap();
                    let state = dir.join("registry.json");
                    std::fs::remove_file(&state).ok();
                    state
                },
                EventBus::default(),
            )
            .await,
            Config::default(),
            vec![],
            EventBus::default(),
            HostState {
                remotes: SshRemotes::with_runner(Arc::new(FakeRunner)),
                hosts: RwLock::new(Hosts::default()),
                hosts_file: crate::testutil::unique_dir("status-hosts").join("hosts.toml"),
                host_watch: watch::channel(Vec::<String>::new()).0,
            },
        )
        .with_status_tracker(tracker);

        daemon
            .set_table(vec![
                session("abcd1234-den", 1),
                tool_session("abcd1234-den:vibe"),
            ])
            .await;
        assert_eq!(
            spawner.calls.lock().unwrap().clone(),
            vec!["abcd1234-den:vibe".to_string()],
            "only tool sessions get tails"
        );
        crate::testutil::eventually("tail reports working", || {
            daemon.status.get("abcd1234-den:vibe").as_deref() == Some("working")
        })
        .await;

        let reply = ask(&daemon, Request::Status { session: None }).await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok, got {reply:?}");
        };
        let statuses = value.as_object().expect("map of statuses");
        assert_eq!(
            statuses.get("abcd1234-den:vibe").and_then(|s| s.as_str()),
            Some("working")
        );

        let reply = ask(
            &daemon,
            Request::Status {
                session: Some("abcd1234-den:vibe".to_string()),
            },
        )
        .await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok, got {reply:?}");
        };
        assert_eq!(value["status"], "working");

        daemon.set_table(vec![session("abcd1234-den", 1)]).await;
        assert!(
            daemon.status.get("abcd1234-den:vibe").is_none(),
            "status cleared when the tool session leaves the table"
        );

        daemon
            .set_table(vec![
                session("abcd1234-den", 1),
                tool_session("abcd1234-den:vibe"),
            ])
            .await;
        assert!(!spawner.calls.lock().unwrap().is_empty());
        daemon.shutdown().await;
        assert!(
            daemon.status.tail_count() == 0,
            "shutdown tears down status tails"
        );
    }

    #[tokio::test]
    async fn failed_host_poll_keeps_the_table_and_reports_the_host() {
        let daemon = remote_daemon(vec![]).await;
        daemon
            .host_poll_ok("testhost", vec![session("abcd1234-den", 1)])
            .await;
        daemon.host_poll_failed("testhost", "connection timed out");
        daemon.host_poll_failed("testhost", "connection timed out");
        assert_eq!(
            daemon
                .table
                .read()
                .await
                .host_table("testhost")
                .map(Vec::len),
            Some(1),
            "sessions survive a failed poll"
        );
        let Reply::Ok(value) = ask(&daemon, Request::DaemonStatus).await else {
            panic!("expected ok");
        };
        let status: DaemonStatusInfo = serde_json::from_value(value).unwrap();
        assert_eq!(status.hosts.len(), 1);
        assert!(!status.hosts[0].reachable);
        assert!(status.hosts[0].last_ok_unix.is_some());
        assert_eq!(
            status.hosts[0].error.as_deref(),
            Some("connection timed out")
        );
        daemon.host_poll_ok("testhost", vec![]).await;
        let Reply::Ok(value) = ask(&daemon, Request::DaemonStatus).await else {
            panic!("expected ok");
        };
        let status: DaemonStatusInfo = serde_json::from_value(value).unwrap();
        assert!(status.hosts[0].reachable);
        assert_eq!(status.hosts[0].error, None);
    }

    #[tokio::test]
    async fn set_host_table_publishes_remote_address_events() {
        let daemon = test_daemon(vec![], Box::new(|_| {})).await;
        daemon
            .set_host_table("testhost", vec![session("abcd1234-den", 1)])
            .await;
        daemon
            .set_host_table("testhost", vec![session("abcd1234-den", 2)])
            .await;
        daemon.set_host_table("testhost", vec![]).await;
        let events = daemon.bus.subscribe(Some(0));
        let sessions: Vec<String> = events
            .replay
            .iter()
            .map(|e| match e {
                Event::SessionUpdated { session, .. } | Event::SessionEnded { session, .. } => {
                    session.clone()
                }
                _ => "-".to_string(),
            })
            .collect();
        assert_eq!(
            sessions,
            vec![
                "testhost/abcd1234-den".to_string(),
                "testhost/abcd1234-den".to_string(),
                "testhost/abcd1234-den".to_string()
            ]
        );
        assert!(matches!(events.replay[2], Event::SessionEnded { .. }));
    }

    #[tokio::test]
    async fn list_merges_remote_sessions_with_host_tag() {
        let daemon = test_daemon(vec![session("aaaa1111-local", 1)], Box::new(|_| {})).await;
        daemon
            .set_host_table("testhost", vec![session("abcd1234-den", 1)])
            .await;
        let reply = ask(
            &daemon,
            Request::List {
                kind: None,
                host: None,
            },
        )
        .await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok");
        };
        let infos: Vec<SessionInfo> = serde_json::from_value(value).unwrap();
        assert_eq!(infos.len(), 2);
        let remote = infos.iter().find(|i| i.host.is_some()).unwrap();
        assert_eq!(remote.name, "abcd1234-den");
        assert_eq!(remote.host.as_deref(), Some("testhost"));
        let reply = ask(
            &daemon,
            Request::List {
                kind: None,
                host: Some("testhost".to_string()),
            },
        )
        .await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok");
        };
        let only_remote: Vec<SessionInfo> = serde_json::from_value(value).unwrap();
        assert_eq!(only_remote.len(), 1);
    }

    #[tokio::test]
    async fn resolution_local_wins_then_remote_suffix() {
        let daemon = test_daemon(vec![session("aaaa1111-lazygit", 0)], Box::new(|_| {})).await;
        daemon
            .set_host_table("testhost", vec![session("bbbb2222-lazygit", 0)])
            .await;
        let reply = daemon
            .handle(Request::Focus {
                session: "lazygit".to_string(),
            })
            .await;
        let Reply::Ok(value) = reply else {
            panic!("expected local win, got {reply:?}");
        };
        assert_eq!(value["session"], "aaaa1111-lazygit");

        let daemon = test_daemon(vec![], Box::new(|_| {})).await;
        daemon
            .set_host_table("testhost", vec![session("bbbb2222-lazygit", 0)])
            .await;
        let reply = daemon
            .handle(Request::Focus {
                session: "lazygit".to_string(),
            })
            .await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok, got {reply:?}");
        };
        assert_eq!(value["session"], "testhost/bbbb2222-lazygit");
    }

    #[tokio::test]
    async fn focus_remote_session_reattaches_here_over_ssh() {
        let daemon = test_daemon(vec![], Box::new(|_| {})).await;
        daemon
            .set_host_table("testhost", vec![session("abcd1234-den", 0)])
            .await;
        let reply = ask(
            &daemon,
            Request::Focus {
                session: "testhost/abcd1234-den".to_string(),
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1);
        let argv = &launches[0];
        assert_eq!(argv[0], "ghostty");
        let ssh_idx = argv.iter().position(|a| a == "ssh").unwrap();
        assert!(argv[ssh_idx + 1].starts_with("-o"));
        assert!(argv.contains(&"testhost".to_string()));
        let command = argv.last().unwrap();
        assert_eq!(
            command,
            "\"$(command -v zmx || echo $HOME/.local/bin/zmx)\" attach abcd1234-den"
        );
    }

    #[tokio::test]
    async fn kill_remote_sends_ssh_kill_and_registry_drop() {
        let daemon = remote_daemon(vec![]).await;
        daemon
            .set_host_table("testhost", vec![session("abcd1234-den", 1)])
            .await;
        let reply = ask(
            &daemon,
            Request::Kill {
                sessions: vec!["testhost/abcd1234-den".to_string()],
                project: false,
                force: true,
            },
        )
        .await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok, got {reply:?}");
        };
        assert_eq!(value["killed"][0], "testhost/abcd1234-den");
        assert!(daemon.sessions.kills.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn ssh_to_registered_host_creates_remote_session_not_local_wrap() {
        let daemon = remote_daemon(vec![]).await;
        let reply = ask(
            &daemon,
            Request::Ssh {
                host: "testhost".to_string(),
                args: vec![],
            },
        )
        .await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok, got {reply:?}");
        };
        assert_eq!(value["session"], "testhost/ssh-testhost");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1);
        let argv = &launches[0];
        assert!(argv.contains(&"ssh".to_string()));
        assert!(
            argv.last().unwrap().contains("attach --labels 'kind=ssh"),
            "remote attach command, got {:?}",
            argv.last().unwrap()
        );
        assert!(!argv.iter().any(|a| a == "zmx"), "no local zmx wrap");
    }

    #[tokio::test]
    async fn open_spawns_the_autostart_tool_as_the_windows_first_tab() {
        let dir = "/home/p/x";
        let project = naming::project_name(Path::new(dir));
        let mut config = Config::default();
        config.project.autostart = vec![crate::config::AutostartTool {
            name: "neovim".to_string(),
            cmd: "nvim --listen {runtime}/nvim/{hash}.sock".to_string(),
        }];
        let daemon = tool_daemon_with_config(vec![], &project, config).await;
        let reply = ask(
            &daemon,
            Request::Open {
                dir: Some(dir.to_string()),
                cmd: vec![],
                attach: false,
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1, "one window spawn");
        let argv = &launches[0];
        assert_eq!(argv[0], "ghostty");
        assert_eq!(argv[1], "+new-window");
        let session = format!("{project}:neovim");
        let idx = argv.iter().position(|a| *a == session).unwrap();
        assert!(argv[idx + 1..idx + 4].contains(&"den".to_string()));
        assert!(argv.contains(&"nvim".to_string()), "autostart argv exec");
        assert!(
            argv.iter()
                .any(|a| !a.contains("{runtime}") && a.ends_with(".sock")),
            "hash and runtime substituted: {argv:?}"
        );
        let labels_idx = argv.iter().position(|a| *a == "--labels").unwrap();
        assert!(argv[labels_idx + 1].contains("tool=neovim"));
        assert!(argv[labels_idx + 1].contains(&format!("project={project}")));
    }

    #[tokio::test]
    async fn open_attaches_the_first_member_in_the_callers_terminal() {
        let dir = "/home/p/x";
        let project = naming::project_name(Path::new(dir));
        let tool = format!("{project}:neovim");
        let mut existing = session(&tool, 0);
        existing
            .labels
            .insert("tool".to_string(), "neovim".to_string());
        existing
            .labels
            .insert("project".to_string(), project.clone());
        let daemon = tool_daemon(vec![existing], &project).await;
        let reply = ask(
            &daemon,
            Request::Open {
                dir: Some(dir.to_string()),
                cmd: vec![],
                attach: true,
            },
        )
        .await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok, got {reply:?}");
        };
        assert_eq!(value["session"].as_str().unwrap(), tool);
        assert_eq!(value["existing"], true);
        let attach = &value["attach"];
        assert_eq!(attach["session"].as_str().unwrap(), tool);
        assert!(attach["title"].as_str().unwrap().starts_with("den:"));
        let labels = attach["labels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l.as_str().unwrap_or_default())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(labels.contains("kind=tool"));
        let launches = daemon.sessions.launches.lock().unwrap();
        assert!(
            launches.is_empty(),
            "no window spawn for an in-terminal attach: {launches:?}"
        );
    }

    #[tokio::test]
    async fn open_roams_to_remote_project_when_local_is_absent() {
        let daemon = remote_daemon(vec![]).await;
        daemon
            .set_host_table(
                "testhost",
                vec![session(
                    &naming::project_name(Path::new("/home/panda/git/den")),
                    1,
                )],
            )
            .await;
        let reply = ask(
            &daemon,
            Request::Open {
                dir: Some("/home/panda/git/den".to_string()),
                cmd: vec![],
                attach: false,
            },
        )
        .await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok, got {reply:?}");
        };
        assert_eq!(value["existing"], true);
        assert_eq!(value["host"], "testhost");
        assert!(value["session"].as_str().unwrap().starts_with("testhost/"));
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1, "reattach window launched");
        assert_eq!(launches[0][0], "ghostty");
    }

    #[tokio::test]
    async fn open_rejects_relative_dirs_and_normalizes_absolute_ones() {
        let daemon = test_daemon(vec![], Box::new(|_| {})).await;
        let reply = ask(
            &daemon,
            Request::Open {
                dir: Some(".".to_string()),
                cmd: vec![],
                attach: true,
            },
        )
        .await;
        let Reply::Err(error) = reply else {
            panic!("relative dir must be refused, got {reply:?}");
        };
        assert_eq!(error.code, ErrorCode::NotFound);

        let session_of = |reply: Reply| match reply {
            Reply::Ok(value) => value["session"].as_str().unwrap().to_string(),
            Reply::Err(e) => panic!("expected ok, got {e:?}"),
        };
        let open = |dir: &str| Request::Open {
            dir: Some(dir.to_string()),
            cmd: vec![],
            attach: true,
        };
        let plain = session_of(ask(&daemon, open("/home/p/den")).await);
        assert_eq!(plain, naming::project_name(Path::new("/home/p/den")));
        assert_eq!(session_of(ask(&daemon, open("/home/p/den/")).await), plain);
        assert_eq!(session_of(ask(&daemon, open("/home/p/./den")).await), plain);
    }

    #[tokio::test]
    async fn open_with_host_path_creates_remote_project() {
        let daemon = remote_daemon(vec![(
            "cd ~/Git/den && pwd",
            ok_output("/home/panda/Git/den"),
        )])
        .await;
        let reply = ask(
            &daemon,
            Request::Open {
                dir: Some("testhost:~/Git/den".to_string()),
                cmd: vec![],
                attach: false,
            },
        )
        .await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok, got {reply:?}");
        };
        assert_eq!(value["existing"], false);
        let expected = naming::project_name(Path::new("/home/panda/Git/den"));
        assert_eq!(value["session"], format!("testhost/{expected}"));
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1);
        let command = launches[0].last().unwrap();
        assert_eq!(
            command,
            &format!(
                "cd /home/panda/Git/den && exec \"$(command -v zmx || echo $HOME/.local/bin/zmx)\" attach --labels kind=project {expected} nvim"
            )
        );
    }

    #[tokio::test]
    async fn open_with_unregistered_host_is_a_typed_error() {
        let daemon = remote_daemon(vec![]).await;
        let reply = ask(
            &daemon,
            Request::Open {
                dir: Some("other.host:~/Git/den".to_string()),
                cmd: vec![],
                attach: false,
            },
        )
        .await;
        let Reply::Err(error) = reply else {
            panic!("expected error");
        };
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(error.message.contains("host add"));
    }

    #[tokio::test]
    async fn host_add_provisions_and_registers() {
        let mut responses = host_key_responses(None);
        responses.extend([
            ("loginctl", ok_output("Linger=yes")),
            ("command -v zmx", ok_output("/usr/bin/zmx")),
        ]);
        let daemon = remote_daemon(responses).await;
        let reply = ask(
            &daemon,
            Request::HostAdd {
                user_at_host: "panda@newhost.de".to_string(),
                fingerprint: Some(TEST_FP.to_string()),
            },
        )
        .await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok, got {reply:?}");
        };
        assert_eq!(value["linger"], true);
        assert_eq!(value["zmx_pushed"], false);
        assert_eq!(value["registered"], true);
        assert!(
            daemon
                .host_state
                .hosts
                .read()
                .await
                .contains("panda@newhost.de")
        );
        let saved = crate::hosts::Hosts::load(&daemon.host_state.hosts_file).unwrap();
        assert!(saved.contains("panda@newhost.de"));
    }

    #[tokio::test]
    async fn host_add_refuses_to_overwrite_an_unparsable_hosts_file() {
        let mut responses = host_key_responses(None);
        responses.extend([
            ("loginctl", ok_output("Linger=yes")),
            ("command -v zmx", ok_output("/usr/bin/zmx")),
        ]);
        let daemon = remote_daemon(responses).await;
        std::fs::write(&daemon.host_state.hosts_file, "hosts = [\"keep.me\"").unwrap();
        let reply = ask(
            &daemon,
            Request::HostAdd {
                user_at_host: "newhost.de".to_string(),
                fingerprint: Some(TEST_FP.to_string()),
            },
        )
        .await;
        let Reply::Err(error) = reply else {
            panic!("expected error, got {reply:?}");
        };
        assert_eq!(error.code, ErrorCode::Io);
        assert!(error.message.contains("hosts.toml"), "{}", error.message);
        assert_eq!(
            std::fs::read_to_string(&daemon.host_state.hosts_file).unwrap(),
            "hosts = [\"keep.me\""
        );
    }

    #[tokio::test]
    async fn host_add_keeps_hosts_added_to_the_file_since_startup() {
        let mut responses = host_key_responses(None);
        responses.extend([
            ("loginctl", ok_output("Linger=yes")),
            ("command -v zmx", ok_output("/usr/bin/zmx")),
        ]);
        let daemon = remote_daemon(responses).await;
        std::fs::write(&daemon.host_state.hosts_file, "hosts = [\"edited.in\"]").unwrap();
        let reply = ask(
            &daemon,
            Request::HostAdd {
                user_at_host: "newhost.de".to_string(),
                fingerprint: Some(TEST_FP.to_string()),
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
        let saved = crate::hosts::Hosts::load(&daemon.host_state.hosts_file).unwrap();
        assert_eq!(saved.hosts, vec!["edited.in", "newhost.de"]);
    }

    #[tokio::test]
    async fn option_shaped_hosts_never_reach_ssh() {
        let daemon = remote_daemon(vec![]).await;
        for request in [
            Request::Ssh {
                host: "-oProxyCommand=touch /tmp/pwned".to_string(),
                args: vec![],
            },
            Request::HostAdd {
                user_at_host: "-oProxyCommand=touch /tmp/pwned".to_string(),
                fingerprint: None,
            },
        ] {
            let Reply::Err(error) = ask(&daemon, request).await else {
                panic!("hostile host accepted");
            };
            assert_eq!(error.code, ErrorCode::InvalidArgument);
        }
        assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn host_add_pushes_zmx_when_absent_and_verifies() {
        let mut responses = host_key_responses(None);
        responses.extend([
            ("newhost.de command -v zmx", ok_output("")),
            ("sh -c command -v zmx", ok_output("/usr/bin/zmx")),
            ("uname -m", ok_output("x86_64")),
        ]);
        let daemon = remote_daemon(responses).await;
        let reply = ask(
            &daemon,
            Request::HostAdd {
                user_at_host: "newhost.de".to_string(),
                fingerprint: Some(TEST_FP.to_string()),
            },
        )
        .await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok, got {reply:?}");
        };
        assert_eq!(value["zmx_pushed"], true);
    }

    #[tokio::test]
    async fn host_add_without_confirmation_returns_scanned_keys_only() {
        let daemon = remote_daemon(host_key_responses(None)).await;
        let reply = ask(
            &daemon,
            Request::HostAdd {
                user_at_host: "panda@newhost.de".to_string(),
                fingerprint: None,
            },
        )
        .await;
        let Reply::Err(error) = reply else {
            panic!("unconfirmed host key must not provision, got {reply:?}");
        };
        assert_eq!(error.code, ErrorCode::Unconfirmed);
        assert_eq!(
            error.matches,
            vec!["256 SHA256:testkey newhost.de (ED25519)".to_string()]
        );
        assert!(
            !daemon
                .host_state
                .hosts
                .read()
                .await
                .contains("panda@newhost.de")
        );
    }

    #[tokio::test]
    async fn host_add_pins_the_confirmed_key_of_an_unknown_host() {
        let known_hosts = crate::testutil::unique_dir("known-hosts").join("known_hosts");
        let mut responses = host_key_responses(Some(&known_hosts));
        responses.extend([
            ("loginctl", ok_output("Linger=yes")),
            ("command -v zmx", ok_output("/usr/bin/zmx")),
        ]);
        let daemon = remote_daemon(responses).await;
        let reply = ask(
            &daemon,
            Request::HostAdd {
                user_at_host: "panda@newhost.de".to_string(),
                fingerprint: Some(TEST_FP.to_string()),
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
        assert_eq!(
            std::fs::read_to_string(&known_hosts).unwrap(),
            "newhost.de ssh-ed25519 AAAAkey\n"
        );
    }

    #[tokio::test]
    async fn host_add_refuses_fingerprint_mismatch() {
        let daemon = remote_daemon(host_key_responses(None)).await;
        let reply = ask(
            &daemon,
            Request::HostAdd {
                user_at_host: "newhost.de".to_string(),
                fingerprint: Some("SHA256:totallydifferent".to_string()),
            },
        )
        .await;
        let Reply::Err(error) = reply else {
            panic!("expected error");
        };
        assert_eq!(error.code, ErrorCode::NotProvisioned);
        assert!(error.message.contains("do not match"));
        assert!(!daemon.host_state.hosts.read().await.contains("newhost.de"));
    }

    #[tokio::test]
    async fn host_add_unreachable_host_is_exit_two() {
        struct UnreachableRunner;
        #[async_trait]
        impl Runner for UnreachableRunner {
            async fn run(
                &self,
                _argv: &[String],
                _stdin: Option<Vec<u8>>,
            ) -> Result<std::process::Output, String> {
                Ok(fail_output("ssh: connect to host: No route to host"))
            }
        }
        let dir = crate::testutil::unique_dir("remote");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("registry2.json");
        std::fs::remove_file(&state).ok();
        let registry = RegistryActor::spawn(state, EventBus::default()).await;
        let (host_tx, _) = watch::channel(Vec::<String>::new());
        let daemon: Arc<Daemon<FakeSessions>> = Arc::new(Daemon::new(
            Arc::new(FakeCoupler {
                focused: Mutex::new(vec![]),
                snap: Mutex::new(vec![]),
                on_focus: Box::new(|_| {}),
            }),
            Arc::new(FakeSessions {
                table: vec![],
                launches: Mutex::new(vec![]),
                launch_envs: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                surface: Mutex::new(std::collections::HashMap::new()),
                env_var_errors: Mutex::new(vec![]),
            }),
            registry,
            Config::default(),
            vec![],
            EventBus::default(),
            HostState {
                remotes: SshRemotes::with_runner(Arc::new(UnreachableRunner)),
                hosts: RwLock::new(Hosts::default()),
                hosts_file: dir.join("hosts2.toml"),
                host_watch: host_tx,
            },
        ));
        let reply = ask(
            &daemon,
            Request::HostAdd {
                user_at_host: "dead.host".to_string(),
                fingerprint: None,
            },
        )
        .await;
        let Reply::Err(error) = reply else {
            panic!("expected error");
        };
        assert_eq!(error.code, ErrorCode::UnreachableHost);
        assert_eq!(error.exit_code(), 2);
    }

    #[tokio::test]
    async fn send_and_capture_dispatch_to_remote() {
        let daemon = remote_daemon(vec![("--vt --screen", ok_output("remote screen dump"))]).await;
        daemon
            .set_host_table("testhost", vec![session("abcd1234-den", 1)])
            .await;
        let reply = ask(
            &daemon,
            Request::Send {
                session: "testhost/abcd1234-den".to_string(),
                text: Some("run the tests".to_string()),
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let reply = ask(
            &daemon,
            Request::Capture {
                session: "testhost/abcd1234-den".to_string(),
                screen: true,
                format: CaptureFormat::Vt,
            },
        )
        .await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok");
        };
        assert_eq!(value["capture"], "remote screen dump");
    }

    #[tokio::test]
    async fn list_returns_merged_table() {
        let daemon = test_daemon(vec![session("abcd1234-den", 2)], Box::new(|_| {})).await;
        let reply = ask(
            &daemon,
            Request::List {
                kind: None,
                host: None,
            },
        )
        .await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok");
        };
        let infos: Vec<SessionInfo> = serde_json::from_value(value).unwrap();
        assert_eq!(infos.len(), 1);
        assert_eq!(infos[0].name, "abcd1234-den");
        assert!(infos[0].attached);
    }

    #[tokio::test]
    async fn focus_on_live_window_focuses_via_coupler_and_verifies() {
        let dir = crate::testutil::unique_dir("focus");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("registry.json");
        std::fs::remove_file(&state).ok();
        let registry = RegistryActor::spawn(state, EventBus::default()).await;
        let reg_for_cb = registry.clone();
        let coupler = Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(move |id| {
                let reg = reg_for_cb.clone();
                tokio::spawn(async move {
                    reg.wm_event(WmEvent::FocusChanged { id: Some(id) }).await;
                });
            }),
        });
        let (host_tx, _) = watch::channel(Vec::<String>::new());
        let daemon = Arc::new(Daemon::new(
            coupler.clone(),
            Arc::new(FakeSessions {
                table: vec![session("abcd1234-den", 1)],
                launches: Mutex::new(vec![]),
                launch_envs: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                surface: Mutex::new(std::collections::HashMap::new()),
                env_var_errors: Mutex::new(vec![]),
            }),
            registry,
            Config::default(),
            vec![session("abcd1234-den", 1)],
            EventBus::default(),
            HostState {
                remotes: SshRemotes::with_runner(Arc::new(FakeRunner)),
                hosts: RwLock::new(Hosts::default()),
                hosts_file: crate::testutil::unique_dir("focus-hosts").join("hosts.toml"),
                host_watch: host_tx,
            },
        ));

        let token = daemon.registry.launch("abcd1234-den").await.unwrap();
        let title = crate::token::title_for(&token, "den");
        daemon
            .registry
            .wm_event(WmEvent::Opened(crate::registry::Window {
                id: WindowId(42),
                title,
                app_id: None,
                workspace: None,
                focused: false,
            }))
            .await;

        let reply = ask(
            &daemon,
            Request::Focus {
                session: "abcd1234-den".to_string(),
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)));
        let focused = coupler.focused.lock().unwrap();
        assert_eq!(*focused, vec![WindowId(42)]);
        let launches = daemon.sessions.launches.lock().unwrap();
        assert!(launches.is_empty(), "live window must not spawn a new one");
    }

    #[tokio::test]
    async fn silent_noop_focus_action_is_a_typed_error_not_a_respawn() {
        let daemon = test_daemon(vec![session("abcd1234-den", 1)], Box::new(|_| {})).await;
        let token = daemon.registry.launch("abcd1234-den").await.unwrap();
        let title = crate::token::title_for(&token, "den");
        daemon
            .registry
            .wm_event(WmEvent::Opened(crate::registry::Window {
                id: WindowId(7),
                title,
                app_id: None,
                workspace: None,
                focused: false,
            }))
            .await;

        let reply = ask(
            &daemon,
            Request::Focus {
                session: "abcd1234-den".to_string(),
            },
        )
        .await;
        let Reply::Err(error) = reply else {
            panic!("expected error");
        };
        assert_eq!(error.code, ErrorCode::FocusUnverified);
        let launches = daemon.sessions.launches.lock().unwrap();
        assert!(launches.is_empty(), "live window must not be duplicated");
    }

    #[tokio::test]
    async fn focus_verification_falls_back_to_compositor_snapshot() {
        let dir = crate::testutil::unique_dir("snap");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("registry.json");
        std::fs::remove_file(&state).ok();
        let registry = RegistryActor::spawn(state, EventBus::default()).await;
        let coupler = Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![crate::registry::Window {
                id: WindowId(7),
                title: String::new(),
                app_id: None,
                workspace: None,
                focused: true,
            }]),
            on_focus: Box::new(|_| {}),
        });
        let (host_tx, _) = watch::channel(Vec::<String>::new());
        let daemon = Arc::new(Daemon::new(
            coupler.clone(),
            Arc::new(FakeSessions {
                table: vec![session("abcd1234-den", 1)],
                launches: Mutex::new(vec![]),
                launch_envs: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                surface: Mutex::new(std::collections::HashMap::new()),
                env_var_errors: Mutex::new(vec![]),
            }),
            registry,
            Config::default(),
            vec![session("abcd1234-den", 1)],
            EventBus::default(),
            HostState {
                remotes: SshRemotes::with_runner(Arc::new(FakeRunner)),
                hosts: RwLock::new(Hosts::default()),
                hosts_file: crate::testutil::unique_dir("snap-hosts").join("hosts.toml"),
                host_watch: host_tx,
            },
        ));
        let token = daemon.registry.launch("abcd1234-den").await.unwrap();
        let title = crate::token::title_for(&token, "den");
        daemon
            .registry
            .wm_event(WmEvent::Opened(crate::registry::Window {
                id: WindowId(7),
                title,
                app_id: None,
                workspace: None,
                focused: false,
            }))
            .await;

        let reply = ask(
            &daemon,
            Request::Focus {
                session: "abcd1234-den".to_string(),
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        assert_eq!(*coupler.focused.lock().unwrap(), vec![WindowId(7)]);
    }

    #[tokio::test]
    async fn focus_with_no_window_reopens_via_ghostty() {
        let daemon = test_daemon(vec![session("abcd1234-den", 0)], Box::new(|_| {})).await;
        let reply = ask(
            &daemon,
            Request::Focus {
                session: "abcd1234-den".to_string(),
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)));
        let sessions = daemon.sessions.clone();
        let launches = sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1);
        assert_eq!(launches[0][0], "ghostty");
        assert_eq!(launches[0][1], "+new-window");
        assert!(!launches[0].iter().any(|a| a.starts_with("--title")));
        assert_eq!(launches[0][2], "-e");
        assert_eq!(launches[0][3], "env");
        assert!(launches[0][4].starts_with("DEN_TITLE=den:"));
        assert_eq!(launches[0][5], "den");
        assert_eq!(launches[0][6], "gate");
        assert_eq!(launches[0][8], "zmx");
        assert_eq!(launches[0][10], "abcd1234-den");
    }

    #[tokio::test]
    async fn ambiguous_suffix_is_exit_three_error_with_matches() {
        let daemon = test_daemon(
            vec![
                session("aaaa1111-lazygit", 0),
                session("bbbb2222-lazygit", 0),
            ],
            Box::new(|_| {}),
        )
        .await;
        let reply = ask(
            &daemon,
            Request::Focus {
                session: "lazygit".to_string(),
            },
        )
        .await;
        let Reply::Err(error) = reply else {
            panic!("expected error");
        };
        assert_eq!(error.code, ErrorCode::Ambiguous);
        assert_eq!(error.matches.len(), 2);
        assert!(error.message.contains("aaaa1111-lazygit"));
        assert!(error.message.contains("bbbb2222-lazygit"));
    }

    #[tokio::test]
    async fn ssh_creates_session_with_labels_and_env() {
        let daemon = test_daemon(vec![], Box::new(|_| {})).await;
        let reply = ask(
            &daemon,
            Request::Ssh {
                host: "pandale.de".to_string(),
                args: vec![],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)));
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1);
        let argv = &launches[0];
        assert!(argv.contains(&"zmx".to_string()));
        assert!(argv.contains(&"attach".to_string()));
        assert!(argv.contains(&"--labels".to_string()));
        let labels_idx = argv.iter().position(|a| a == "--labels").unwrap();
        assert!(argv[labels_idx + 1].starts_with("kind=ssh"));
        assert!(argv.contains(&"ssh-pandale.de".to_string()));
    }

    #[tokio::test]
    async fn kill_resolves_and_kills() {
        let daemon = test_daemon(vec![session("abcd1234-den", 1)], Box::new(|_| {})).await;
        let reply = ask(
            &daemon,
            Request::Kill {
                sessions: vec!["abcd1234-den".to_string()],
                project: false,
                force: true,
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)));
        let killed = daemon.sessions.kills.lock().unwrap();
        assert_eq!(*killed, vec!["abcd1234-den".to_string()]);
    }

    #[tokio::test]
    async fn kill_project_expands_to_tools() {
        let daemon = test_daemon(
            vec![
                session("abcd1234-den", 1),
                session("abcd1234-den:vibe", 1),
                session("ffff9999-other", 0),
            ],
            Box::new(|_| {}),
        )
        .await;
        let reply = ask(
            &daemon,
            Request::Kill {
                sessions: vec!["abcd1234-den".to_string()],
                project: true,
                force: true,
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)));
        let killed = daemon.sessions.kills.lock().unwrap();
        assert_eq!(
            *killed,
            vec!["abcd1234-den".to_string(), "abcd1234-den:vibe".to_string()]
        );
    }

    async fn tool_daemon(table: Vec<ZmxSession>, surface_of: &str) -> Arc<Daemon<FakeSessions>> {
        tool_daemon_with_config(table, surface_of, Config::default()).await
    }

    async fn tool_daemon_with_config(
        table: Vec<ZmxSession>,
        surface_of: &str,
        config: Config,
    ) -> Arc<Daemon<FakeSessions>> {
        let dir = crate::testutil::unique_dir("tool");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("registry.json");
        std::fs::remove_file(&state).ok();
        let registry = RegistryActor::spawn(state, EventBus::default()).await;
        let registry_cb = registry.clone();
        let coupler = Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(move |id| {
                let reg = registry_cb.clone();
                tokio::spawn(async move {
                    reg.wm_event(WmEvent::FocusChanged { id: Some(id) }).await;
                });
            }),
        });
        let sessions = Arc::new(FakeSessions {
            table: table.clone(),
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            surface: Mutex::new(
                [(surface_of.to_string(), "0x1234".to_string())]
                    .into_iter()
                    .collect(),
            ),
            env_var_errors: Mutex::new(vec![]),
        });
        let (host_tx, _) = watch::channel(Vec::<String>::new());
        let dir2 = crate::testutil::unique_dir("tool-hosts");
        std::fs::create_dir_all(&dir2).unwrap();
        Arc::new(Daemon::new(
            coupler,
            sessions,
            registry,
            config,
            table,
            EventBus::default(),
            HostState {
                remotes: SshRemotes::with_runner(Arc::new(FakeRunner)),
                hosts: RwLock::new(Hosts::default()),
                hosts_file: dir2.join("hosts.toml"),
                host_watch: host_tx,
            },
        ))
    }

    #[tokio::test]
    async fn tool_shell_execs_the_users_shell_not_the_literal_name() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
        let reply = ask(
            &daemon,
            Request::Tool {
                name: "shell".to_string(),
                dir: Some(dir.to_string()),
                argv: vec![],
                env: vec![],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        let argv = &launches[0];
        let attach_idx = argv.iter().position(|a| a == "attach").unwrap();
        let expected = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        let name_idx = argv
            .iter()
            .position(|a| *a == format!("{project}:shell"))
            .unwrap();
        assert_eq!(
            &argv[name_idx + 1..name_idx + 4],
            &["den".to_string(), "gate".to_string(), "--".to_string()],
            "the gate wraps session commands"
        );
        assert_eq!(
            argv[name_idx + 4],
            expected,
            "shell tool must exec $SHELL, not the literal name"
        );
        assert!(attach_idx < name_idx);
    }

    struct HeldSpawner {
        calls: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl crate::status::TailSpawner for HeldSpawner {
        async fn spawn(&self, session: &str) -> Option<Pin<Box<dyn AsyncRead + Send>>> {
            self.calls.lock().unwrap().push(session.to_string());
            struct Held;
            impl AsyncRead for Held {
                fn poll_read(
                    self: Pin<&mut Self>,
                    _cx: &mut Context<'_>,
                    _buf: &mut tokio::io::ReadBuf<'_>,
                ) -> Poll<std::io::Result<()>> {
                    Poll::Pending
                }
            }
            Some(Box::pin(Held))
        }
    }

    async fn tailed_daemon(
        table: Vec<ZmxSession>,
        surface_of: &str,
    ) -> (Arc<Daemon<FakeSessions>>, Arc<HeldSpawner>) {
        let sdir = crate::testutil::unique_dir("tail");
        std::fs::create_dir_all(&sdir).unwrap();
        let state = sdir.join("registry.json");
        std::fs::remove_file(&state).ok();
        let registry = RegistryActor::spawn(state, EventBus::default()).await;
        let spawner = Arc::new(HeldSpawner {
            calls: Mutex::new(vec![]),
        });
        let tracker = StatusTracker::new(EventBus::default(), spawner.clone());
        let (host_tx, _) = watch::channel(Vec::<String>::new());
        let daemon = Arc::new(
            Daemon::new(
                Arc::new(FakeCoupler {
                    focused: Mutex::new(vec![]),
                    snap: Mutex::new(vec![]),
                    on_focus: Box::new(|_| {}),
                }),
                Arc::new(FakeSessions {
                    table: table.clone(),
                    launches: Mutex::new(vec![]),
                    launch_envs: Mutex::new(vec![]),
                    kills: Mutex::new(vec![]),
                    surface: Mutex::new(
                        [(surface_of.to_string(), "0x1234".to_string())]
                            .into_iter()
                            .collect(),
                    ),
                    env_var_errors: Mutex::new(vec![]),
                }),
                registry,
                Config::default(),
                table.clone(),
                EventBus::default(),
                HostState {
                    remotes: SshRemotes::with_runner(Arc::new(FakeRunner)),
                    hosts: RwLock::new(Hosts::default()),
                    hosts_file: sdir.join("hosts.toml"),
                    host_watch: host_tx,
                },
            )
            .with_status_tracker(tracker),
        );
        (daemon, spawner)
    }

    #[tokio::test]
    async fn resolve_refreshes_the_table_when_the_session_is_unknown() {
        let sdir = crate::testutil::unique_dir("resolve");
        std::fs::create_dir_all(&sdir).unwrap();
        let state = sdir.join("registry.json");
        std::fs::remove_file(&state).ok();
        let registry = RegistryActor::spawn(state, EventBus::default()).await;
        let (host_tx, _) = watch::channel(Vec::<String>::new());
        let daemon = Arc::new(Daemon::new(
            Arc::new(FakeCoupler {
                focused: Mutex::new(vec![]),
                snap: Mutex::new(vec![]),
                on_focus: Box::new(|_| {}),
            }),
            Arc::new(FakeSessions {
                table: vec![session("abcd1234-den", 0)],
                launches: Mutex::new(vec![]),
                launch_envs: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                surface: Mutex::new(std::collections::HashMap::new()),
                env_var_errors: Mutex::new(vec![]),
            }),
            registry,
            Config::default(),
            vec![],
            EventBus::default(),
            HostState {
                remotes: SshRemotes::with_runner(Arc::new(FakeRunner)),
                hosts: RwLock::new(Hosts::default()),
                hosts_file: sdir.join("hosts.toml"),
                host_watch: host_tx,
            },
        ));
        let reply = ask(
            &daemon,
            Request::Focus {
                session: "abcd1234-den".to_string(),
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1, "reattach after the refresh");
        assert_eq!(launches[0][0], "ghostty");
    }

    #[tokio::test]
    async fn focus_tailed_but_detached_tool_reattaches_as_a_tab() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let tool = format!("{project}:shell");
        let table = vec![session(&project, 1), session(&tool, 1)];
        let (daemon, spawner) = tailed_daemon(table, &project).await;
        // The first listing spawns the tail; the next one sees it as the
        // tool's only client.
        for _ in 0..2 {
            daemon
                .set_table(vec![session(&project, 1), session(&tool, 1)])
                .await;
        }
        assert!(
            spawner.calls.lock().unwrap().contains(&tool),
            "tail spawned for the tool"
        );
        let reply = ask(
            &daemon,
            Request::Focus {
                session: tool.clone(),
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1, "reattach launch");
        assert_eq!(
            launches[0][1], "+new-tab",
            "a tail-only client is not a live tab — must reattach"
        );
    }

    #[tokio::test]
    async fn list_marks_tail_only_tool_sessions_detached() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let tool = format!("{project}:shell");
        let table = vec![session(&project, 1), session(&tool, 1)];
        let (daemon, _) = tailed_daemon(table, &project).await;
        for _ in 0..2 {
            daemon
                .set_table(vec![session(&project, 1), session(&tool, 1)])
                .await;
        }
        let reply = ask(
            &daemon,
            Request::List {
                kind: None,
                host: None,
            },
        )
        .await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok, got {reply:?}");
        };
        let infos: Vec<SessionInfo> = serde_json::from_value(value).unwrap();
        let tool_info = infos.iter().find(|i| i.name == tool).unwrap();
        assert!(
            !tool_info.attached,
            "clients=1 with dend's own tail must read as detached"
        );
    }

    #[tokio::test]
    async fn focus_attached_tool_focuses_the_project_window_not_a_new_window() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let tool = format!("{project}:shell");
        let table = vec![session(&project, 1), session(&tool, 2)];
        let sdir = crate::testutil::unique_dir("tool-focus");
        std::fs::create_dir_all(&sdir).unwrap();
        let state = sdir.join("registry.json");
        std::fs::remove_file(&state).ok();
        let registry = RegistryActor::spawn(state, EventBus::default()).await;
        let reg_for_cb = registry.clone();
        let coupler = Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(move |id| {
                let reg = reg_for_cb.clone();
                tokio::spawn(async move {
                    reg.wm_event(WmEvent::FocusChanged { id: Some(id) }).await;
                });
            }),
        });
        let (host_tx, _) = watch::channel(Vec::<String>::new());
        let daemon = Arc::new(Daemon::new(
            coupler.clone(),
            Arc::new(FakeSessions {
                table: table.clone(),
                launches: Mutex::new(vec![]),
                launch_envs: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                surface: Mutex::new(std::collections::HashMap::new()),
                env_var_errors: Mutex::new(vec![]),
            }),
            registry.clone(),
            Config::default(),
            table,
            EventBus::default(),
            HostState {
                remotes: SshRemotes::with_runner(Arc::new(FakeRunner)),
                hosts: RwLock::new(Hosts::default()),
                hosts_file: sdir.join("hosts.toml"),
                host_watch: host_tx,
            },
        ));
        let token = daemon.registry.launch(&project).await.unwrap();
        let title = crate::token::title_for(&token, "proj");
        daemon
            .registry
            .wm_event(WmEvent::Opened(crate::registry::Window {
                id: WindowId(42),
                title,
                app_id: None,
                workspace: None,
                focused: false,
            }))
            .await;

        let reply = ask(
            &daemon,
            Request::Focus {
                session: tool.clone(),
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let focused = coupler.focused.lock().unwrap();
        assert_eq!(*focused, vec![WindowId(42)], "project window focused");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert!(
            launches.is_empty(),
            "attached tool must not spawn a new window"
        );
    }

    #[tokio::test]
    async fn focus_detached_tool_reattaches_as_a_tab_not_a_window() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let tool = format!("{project}:shell");
        let daemon = tool_daemon(vec![session(&project, 1), session(&tool, 0)], &project).await;

        let reply = ask(
            &daemon,
            Request::Focus {
                session: tool.clone(),
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1, "one reattach launch");
        let argv = &launches[0];
        assert_eq!(argv[0], "ghostty");
        assert_eq!(argv[1], "+new-tab", "reattach lands as a tab");
        assert!(argv.contains(&tool), "attach target");
    }

    #[tokio::test]
    async fn tool_retries_through_transient_surface_env_not_found() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
        daemon
            .sessions
            .env_var_errors
            .lock()
            .unwrap()
            .push("error: environment variable not found\n".to_string());
        let reply = ask(
            &daemon,
            Request::Tool {
                name: "lazygit".to_string(),
                dir: Some(dir.to_string()),
                argv: vec![],
                env: vec![],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1, "tab launch happens after the retry");
    }

    #[tokio::test]
    async fn tool_restarts_when_the_argv_hash_changes() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let tool = format!("{project}:jitui-local");
        let mut stale = session(&tool, 1);
        stale.args = "00000000".to_string();
        let daemon = tool_daemon(vec![session(&project, 1), stale], &project).await;
        let reply = ask(
            &daemon,
            Request::Tool {
                name: "jitui-local".to_string(),
                dir: Some(dir.to_string()),
                argv: vec!["/home/p/dev/jitui".to_string()],
                env: vec![],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let kills = daemon.sessions.kills.lock().unwrap();
        assert_eq!(*kills, vec![tool.clone()], "stale-args session restarted");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1);
        let argv = &launches[0];
        let labels_idx = argv.iter().position(|a| a == "--labels").unwrap();
        assert!(
            argv[labels_idx + 1].contains(&format!(
                "args={}",
                naming::argv_hash(&["/home/p/dev/jitui".to_string()])
            )),
            "creation pins the args hash: {}",
            argv[labels_idx + 1]
        );
    }

    #[tokio::test]
    async fn tool_with_matching_argv_hash_is_presented_not_restarted() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let tool = format!("{project}:jitui");
        let mut existing = session(&tool, 1);
        existing.args = naming::argv_hash(&["jitui".to_string()]);
        let daemon = tool_daemon(vec![session(&project, 1), existing], &project).await;
        let reply = ask(
            &daemon,
            Request::Tool {
                name: "jitui".to_string(),
                dir: Some(dir.to_string()),
                argv: vec!["jitui".to_string()],
                env: vec![],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let kills = daemon.sessions.kills.lock().unwrap();
        assert!(kills.is_empty(), "same argv must not restart: {kills:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert!(
            !launches
                .iter()
                .any(|argv| argv.contains(&"+new-tab".to_string())),
            "attached tool is presented, not reattached as a new tab"
        );
    }

    #[tokio::test]
    async fn tool_refreshes_the_stale_table_before_creating() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let tool = format!("{project}:lazygit");
        let mut existing = session(&tool, 1);
        existing.args = naming::argv_hash(&["lazygit".to_string()]);
        let daemon = tool_daemon(vec![session(&project, 1), existing], &project).await;
        daemon.table.write().await.local.retain(|s| s.name != tool);
        let reply = ask(
            &daemon,
            Request::Tool {
                name: "lazygit".to_string(),
                dir: Some(dir.to_string()),
                argv: vec!["lazygit".to_string()],
                env: vec![],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let kills = daemon.sessions.kills.lock().unwrap();
        assert!(
            kills.is_empty(),
            "a session alive in zmx must not be killed or duplicated: {kills:?}"
        );
        let launches = daemon.sessions.launches.lock().unwrap();
        assert!(
            !launches
                .iter()
                .any(|argv| argv.contains(&"ghostty".to_string())),
            "an attached live session is focused, not respawned: {launches:?}"
        );
    }

    #[tokio::test]
    async fn tool_create_in_flight_is_not_duplicated() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let tool = format!("{project}:lazygit");
        let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
        daemon.tool_creating.lock().await.insert(tool);
        let reply = ask(
            &daemon,
            Request::Tool {
                name: "lazygit".to_string(),
                dir: Some(dir.to_string()),
                argv: vec!["lazygit".to_string()],
                env: vec![],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert!(
            launches.is_empty(),
            "a create already in flight must not spawn a second tab: {launches:?}"
        );
    }

    #[tokio::test]
    async fn tool_env_reaches_the_created_session() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
        let reply = ask(
            &daemon,
            Request::Tool {
                name: "jitui".to_string(),
                dir: Some(dir.to_string()),
                argv: vec!["jitui".to_string()],
                env: vec!["NVIM=/run/user/1000/nvim/abcd.sock".to_string()],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1);
        let argv = &launches[0];
        let env_idx = argv.iter().position(|a| a == "env").expect("env wrapper");
        let c_idx = argv
            .iter()
            .position(|a| a == "-C")
            .expect("cwd wrapper: ghostty tabs do not inherit the CLI cwd");
        assert_eq!(argv[c_idx + 1], dir);
        assert!(argv.contains(&"NVIM=/run/user/1000/nvim/abcd.sock".to_string()));
        let zmx_idx = argv.iter().position(|a| a == "zmx").expect("zmx after env");
        assert!(
            env_idx < zmx_idx,
            "env vars travel inside the tab command line, not the spawning process"
        );
    }

    #[tokio::test]
    async fn tool_tab_title_respects_the_keep_mode() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let mut config = Config::default();
        config.tab_title.mode = crate::config::TabTitleMode::Keep;
        let daemon = tool_daemon_with_config(vec![session(&project, 1)], &project, config).await;
        let reply = ask(
            &daemon,
            Request::Tool {
                name: "lazygit".to_string(),
                dir: Some(dir.to_string()),
                argv: vec![],
                env: vec![],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert!(
            !launches[0].iter().any(|a| a.starts_with("--title")),
            "keep mode must not pin a tab title"
        );
    }

    #[tokio::test]
    async fn tool_tab_title_uses_the_icon_map() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let mut config = Config::default();
        config.tab_title.mode = crate::config::TabTitleMode::Icon;
        config
            .tab_title
            .icons
            .insert("lazygit".to_string(), "\u{e70b}".to_string());
        let daemon = tool_daemon_with_config(vec![session(&project, 1)], &project, config).await;
        let reply = ask(
            &daemon,
            Request::Tool {
                name: "lazygit".to_string(),
                dir: Some(dir.to_string()),
                argv: vec![],
                env: vec![],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert!(
            launches[0]
                .iter()
                .any(|a| *a == "--title=\u{e70b}  lazygit"),
            "icon mode prefixes the mapped glyph"
        );
    }

    #[tokio::test]
    async fn tool_with_explicit_argv_execs_it() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
        let reply = ask(
            &daemon,
            Request::Tool {
                name: "scooter".to_string(),
                dir: Some(dir.to_string()),
                argv: vec![
                    "scooter".to_string(),
                    "--hidden".to_string(),
                    "--files-to-exclude=build/**".to_string(),
                ],
                env: vec![],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1);
        let argv = &launches[0];
        let name_idx = argv
            .iter()
            .position(|a| *a == format!("{project}:scooter"))
            .unwrap();
        assert_eq!(argv[name_idx + 1], "den", "gate wraps exec argv");
        assert_eq!(argv[name_idx + 3], "--", "gate separator");
        assert_eq!(argv[name_idx + 4], "scooter", "exec argv[0]");
        assert_eq!(argv[name_idx + 5], "--hidden", "exec argv[1]");
        assert!(
            argv.contains(&"--files-to-exclude=build/**".to_string()),
            "exec argv[2]"
        );
    }

    #[tokio::test]
    async fn focus_attached_tool_presents_its_tab() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let tool = format!("{project}:shell");
        let table = vec![session(&project, 1), session(&tool, 2)];
        let sdir = crate::testutil::unique_dir("present");
        std::fs::create_dir_all(&sdir).unwrap();
        let state = sdir.join("registry.json");
        std::fs::remove_file(&state).ok();
        let registry = RegistryActor::spawn(state, EventBus::default()).await;
        let reg_for_cb = registry.clone();
        let coupler = Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(move |id| {
                let reg = reg_for_cb.clone();
                tokio::spawn(async move {
                    reg.wm_event(WmEvent::FocusChanged { id: Some(id) }).await;
                });
            }),
        });
        let (host_tx, _) = watch::channel(Vec::<String>::new());
        let mut surfaces = std::collections::HashMap::new();
        surfaces.insert(project.clone(), "0x1234".to_string());
        surfaces.insert(tool.clone(), "0xabcd".to_string());
        let daemon = Arc::new(Daemon::new(
            coupler,
            Arc::new(FakeSessions {
                table: table.clone(),
                launches: Mutex::new(vec![]),
                launch_envs: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                surface: Mutex::new(surfaces),
                env_var_errors: Mutex::new(vec![]),
            }),
            registry,
            Config::default(),
            table,
            EventBus::default(),
            HostState {
                remotes: SshRemotes::with_runner(Arc::new(FakeRunner)),
                hosts: RwLock::new(Hosts::default()),
                hosts_file: sdir.join("hosts.toml"),
                host_watch: host_tx,
            },
        ));
        let token = daemon.registry.launch(&project).await.unwrap();
        let title = crate::token::title_for(&token, "proj");
        daemon
            .registry
            .wm_event(WmEvent::Opened(crate::registry::Window {
                id: WindowId(42),
                title,
                app_id: None,
                workspace: None,
                focused: false,
            }))
            .await;

        let reply = ask(
            &daemon,
            Request::Focus {
                session: tool.clone(),
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1, "best-effort present-surface launch");
        let argv = &launches[0];
        assert_eq!(argv[0], "gdbus");
        assert!(argv.contains(&"present-surface".to_string()));
        assert!(
            argv.contains(&"[<uint64 0xabcd>]".to_string()),
            "presents the tool tab surface"
        );
    }

    #[tokio::test]
    async fn tool_creates_tab_in_project_window() {
        let dir = "/home/p/x";
        let project = naming::project_name(std::path::Path::new(dir));
        let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
        let reply = ask(
            &daemon,
            Request::Tool {
                name: "lazygit".to_string(),
                dir: Some(dir.to_string()),
                argv: vec![],
                env: vec![],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1);
        let argv = &launches[0];
        assert_eq!(argv[0], "ghostty");
        assert_eq!(argv[1], "+new-tab");
        assert_eq!(argv[2], "--surface-id=0x1234");
        assert!(
            argv.contains(&format!("{project}:lazygit")),
            "attach target"
        );
        let labels_idx = argv.iter().position(|a| a == "--labels").unwrap();
        assert!(argv[labels_idx + 1].starts_with("kind=tool"));
    }

    #[tokio::test]
    async fn tool_without_surface_is_a_typed_error() {
        let daemon = tool_daemon(vec![session("abcd1234-den", 1)], "other-session").await;
        let reply = ask(
            &daemon,
            Request::Tool {
                name: "lazygit".to_string(),
                dir: Some("/home/p/x".to_string()),
                argv: vec![],
                env: vec![],
            },
        )
        .await;
        let Reply::Err(error) = reply else {
            panic!("expected error, got ok");
        };
        assert_eq!(error.code, ErrorCode::SpawnFailed);
        assert!(error.message.contains("no window"));
        assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn restore_reopens_project_and_its_tools() {
        let daemon = tool_daemon(
            vec![
                session("abcd1234-den", 0),
                session("abcd1234-den:lazygit", 0),
                session("abcd1234-den:vibe", 0),
                session("ffff0000-other", 0),
            ],
            "abcd1234-den",
        )
        .await;
        let reply = ask(
            &daemon,
            Request::Restore {
                project: Some("abcd1234-den".to_string()),
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 3, "window + two tabs");
        assert_eq!(launches[0][1], "+new-window");
        assert!(launches[1][1] == "+new-tab" && launches[2][1] == "+new-tab");
        assert!(launches[1].contains(&"abcd1234-den:lazygit".to_string()));
        assert!(launches[2].contains(&"abcd1234-den:vibe".to_string()));
    }

    #[tokio::test]
    async fn set_table_auto_restores_detached_tools_when_project_attaches() {
        let daemon = tool_daemon(
            vec![
                session("abcd1234-den", 0),
                session("abcd1234-den:lazygit", 0),
            ],
            "abcd1234-den",
        )
        .await;
        daemon.start_background();
        daemon
            .set_table(vec![
                session("abcd1234-den", 0),
                session("abcd1234-den:lazygit", 0),
            ])
            .await;
        assert!(daemon.sessions.launches.lock().unwrap().is_empty());
        daemon
            .set_table(vec![
                session("abcd1234-den", 1),
                session("abcd1234-den:lazygit", 0),
            ])
            .await;
        crate::testutil::eventually("restore worker opens the tab", || {
            !daemon.sessions.launches.lock().unwrap().is_empty()
        })
        .await;
        {
            let launches = daemon.sessions.launches.lock().unwrap();
            assert_eq!(launches.len(), 1, "one tab for the detached member");
            assert_eq!(launches[0][1], "+new-tab");
            assert!(launches[0].contains(&"abcd1234-den:lazygit".to_string()));
        }
        daemon
            .set_table(vec![
                session("abcd1234-den", 1),
                session("abcd1234-den:lazygit", 0),
            ])
            .await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            daemon.sessions.launches.lock().unwrap().len(),
            1,
            "no duplicate restore while the project stays attached"
        );
    }

    #[tokio::test]
    async fn overlapping_and_repeated_restores_open_one_tab() {
        let table = vec![
            session("abcd1234-den", 1),
            session("abcd1234-den:lazygit", 0),
        ];
        let daemon = tool_daemon(table, "abcd1234-den").await;
        tokio::join!(
            daemon.restore_members(None, "abcd1234-den"),
            daemon.restore_members(None, "abcd1234-den")
        );
        // The table still says detached (no poll yet): the fresh tab must
        // not be opened a second time.
        daemon.restore_members(None, "abcd1234-den").await;
        assert_eq!(daemon.sessions.launches.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn set_table_auto_restore_skips_attached_members_and_detached_projects() {
        let daemon = tool_daemon(
            vec![
                session("abcd1234-den", 0),
                session("abcd1234-den:lazygit", 0),
            ],
            "abcd1234-den",
        )
        .await;
        daemon.start_background();
        daemon
            .set_table(vec![
                session("abcd1234-den", 1),
                session("abcd1234-den:lazygit", 1),
            ])
            .await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(
            daemon.sessions.launches.lock().unwrap().is_empty(),
            "attached member must not get a second tab"
        );
        daemon
            .set_table(vec![
                session("abcd1234-den", 0),
                session("abcd1234-den:lazygit", 0),
            ])
            .await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(
            daemon.sessions.launches.lock().unwrap().is_empty(),
            "detached project must not trigger restore"
        );
    }

    #[tokio::test]
    async fn config_reload_swaps_valid_config_and_keeps_it_on_errors() {
        let dir = crate::testutil::unique_dir("config-reload");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("den.toml");
        let daemon = Arc::try_unwrap(tool_daemon(vec![], "x").await)
            .ok()
            .expect("sole owner")
            .with_config_path(path.clone());
        std::fs::write(&path, "[launcher]\ncommand = \"helix\"\n").unwrap();
        let reply = ask(&daemon, Request::ConfigReload).await;
        assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
        assert_eq!(daemon.config().launcher.command, "helix");

        std::fs::write(&path, "[launcher]\ncomand = \"vim\"\n").unwrap();
        let Reply::Err(error) = ask(&daemon, Request::ConfigReload).await else {
            panic!("a broken config must be refused");
        };
        assert_eq!(error.code, ErrorCode::InvalidArgument);
        assert!(error.message.contains("keeping the current config"));
        assert_eq!(daemon.config().launcher.command, "helix");

        std::fs::write(&path, "[wm]\nbackend = \"niri\"\n").unwrap();
        let Reply::Ok(value) = ask(&daemon, Request::ConfigReload).await else {
            panic!("expected ok");
        };
        assert!(value["notes"][0].as_str().unwrap().contains("restart"));
    }

    #[tokio::test]
    async fn daemon_status_reports_backend_and_counts() {
        let daemon = test_daemon(vec![session("abcd1234-den", 0)], Box::new(|_| {})).await;
        let Reply::Ok(value) = ask(&daemon, Request::DaemonStatus).await else {
            panic!("expected ok");
        };
        let status: DaemonStatusInfo = serde_json::from_value(value).unwrap();
        assert_eq!(status.backend, "fake");
        assert_eq!(status.sessions, 1);
        assert_eq!(status.protocol_version, PROTOCOL_VERSION);
    }

    #[tokio::test]
    async fn set_table_publishes_session_lifecycle_events() {
        let daemon = test_daemon(vec![], Box::new(|_| {})).await;
        let sub = daemon.bus.subscribe(None);
        assert!(sub.replay.is_empty());

        daemon.set_table(vec![session("abcd1234-den", 0)]).await;
        daemon.set_table(vec![session("abcd1234-den", 1)]).await;
        daemon.set_table(vec![session("abcd1234-den", 1)]).await;
        daemon.set_table(vec![]).await;

        let events = daemon.bus.subscribe(Some(0));
        let kinds: Vec<&str> = events
            .replay
            .iter()
            .map(|e| match e {
                Event::SessionUpdated { session, .. } => {
                    assert_eq!(session, "abcd1234-den");
                    "updated"
                }
                Event::SessionEnded { session, .. } => {
                    assert_eq!(session, "abcd1234-den");
                    "ended"
                }
                other => panic!("unexpected event {other:?}"),
            })
            .collect();
        assert_eq!(kinds, vec!["updated", "updated", "ended"]);
        let seqs: Vec<u64> = events.replay.iter().map(Event::seq).collect();
        assert_eq!(seqs, vec![1, 2, 3]);
    }

    #[tokio::test]
    async fn events_stream_replays_then_tails_over_socket() {
        let dir = crate::testutil::unique_dir("sock-events");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("den.sock");
        std::fs::remove_file(&path).ok();
        let daemon = test_daemon(vec![], Box::new(|_| {})).await;
        daemon.bus.publish(|seq| Event::SessionUpdated {
            seq,
            session: "abcd1234-den".to_string(),
        });
        let server = tokio::spawn(serve(path.clone(), daemon.clone()));
        drop(crate::testutil::connect(&path).await);

        let mut stream = crate::testutil::connect(&path).await;
        let request = serde_json::to_string(&Request::Events { since: Some(0) }).unwrap();
        stream
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let mut lines = BufReader::new(stream).lines();
        let first: Event =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            first,
            Event::SessionUpdated {
                seq: 1,
                session: "abcd1234-den".to_string()
            }
        );
        let second: Event =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert!(matches!(second, Event::DaemonStarted { .. }));

        daemon.bus.publish(|seq| Event::SessionEnded {
            seq,
            session: "abcd1234-den".to_string(),
        });
        let third: Event =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(third.seq(), 3);
        server.abort();
    }

    #[tokio::test]
    async fn events_gap_on_ring_overflow_over_socket() {
        let dir = crate::testutil::unique_dir("sock-gap");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("den.sock");
        std::fs::remove_file(&path).ok();
        let bus = crate::bus::EventBus::new(2, 64);
        let dir2 = crate::testutil::unique_dir("gap-actor");
        std::fs::create_dir_all(&dir2).unwrap();
        let state = dir2.join("registry.json");
        std::fs::remove_file(&state).ok();
        let registry = RegistryActor::spawn(state, bus.clone()).await;
        let daemon = Arc::new(Daemon::new(
            Arc::new(FakeCoupler {
                focused: Mutex::new(vec![]),
                snap: Mutex::new(vec![]),
                on_focus: Box::new(|_| {}),
            }),
            Arc::new(FakeSessions {
                table: vec![],
                launches: Mutex::new(vec![]),
                launch_envs: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                surface: Mutex::new(std::collections::HashMap::new()),
                env_var_errors: Mutex::new(vec![]),
            }),
            registry,
            Config::default(),
            vec![],
            bus,
            HostState {
                remotes: SshRemotes::with_runner(Arc::new(FakeRunner)),
                hosts: RwLock::new(Hosts::default()),
                hosts_file: dir2.join("hosts.toml"),
                host_watch: watch::channel(Vec::<String>::new()).0,
            },
        ));
        let server = tokio::spawn(serve(path.clone(), daemon.clone()));
        drop(crate::testutil::connect(&path).await);

        for i in 0..3 {
            daemon.bus.publish(|seq| Event::StatusChanged {
                seq,
                session: format!("abcd1234-den-{i}"),
                status: "ok".to_string(),
            });
        }

        let mut stream = crate::testutil::connect(&path).await;
        let request = serde_json::to_string(&Request::Events { since: Some(0) }).unwrap();
        stream
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let mut lines = BufReader::new(stream).lines();
        let first: Event =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            first,
            Event::Gap {
                seq: 1,
                last_contiguous: 0
            }
        );
        let seqs: Vec<u64> = [
            lines.next_line().await.unwrap().unwrap(),
            lines.next_line().await.unwrap().unwrap(),
        ]
        .iter()
        .map(|l| serde_json::from_str::<Event>(l).unwrap().seq())
        .collect();
        assert_eq!(seqs, vec![3, 4]);
        server.abort();
    }

    #[tokio::test]
    async fn window_open_restore_survives_a_lagging_subscription() {
        let mut detached = tool_session("abcd1234-den:lazygit");
        detached.clients = 0;
        let daemon = tool_daemon(vec![session("abcd1234-den", 1), detached], "abcd1234-den").await;
        daemon.start_background();
        let task = spawn_window_open_restore(daemon.clone());
        // The task has not run yet (current-thread runtime): overflow its
        // subscription before it reads anything.
        for _ in 0..(crate::bus::LIVE_CAPACITY + 50) {
            daemon.bus.publish(|seq| Event::SessionUpdated {
                seq,
                session: "noise".to_string(),
            });
        }
        daemon.bus.publish(|seq| Event::WindowOpened {
            seq,
            session: "abcd1234-den".to_string(),
        });
        crate::testutil::eventually("detached tool tab restored", || {
            !daemon.sessions.launches.lock().unwrap().is_empty()
        })
        .await;
        assert!(!task.is_finished());
        task.abort();
    }

    #[tokio::test]
    async fn socket_round_trip_and_permissions() {
        let dir = crate::testutil::unique_dir("sock");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("den.sock");
        std::fs::remove_file(&path).ok();
        let daemon = test_daemon(vec![session("abcd1234-den", 0)], Box::new(|_| {})).await;
        let server = tokio::spawn(serve(path.clone(), daemon.clone()));

        let mut stream = crate::testutil::connect(&path).await;
        let request = serde_json::to_string(&Request::DaemonStatus).unwrap();
        stream
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let reply_line = BufReader::new(stream)
            .lines()
            .next_line()
            .await
            .unwrap()
            .unwrap();
        let reply: Reply = serde_json::from_str(&reply_line).unwrap();
        assert!(matches!(reply, Reply::Ok(_)));
        // A reply means the accept loop runs, so the chmod after bind is done.
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        server.abort();
    }

    #[tokio::test]
    async fn second_daemon_refuses_takeover() {
        let dir = crate::testutil::unique_dir("take");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("den.sock");
        std::fs::remove_file(&path).ok();
        let daemon = test_daemon(vec![], Box::new(|_| {})).await;
        let server = tokio::spawn(serve(path.clone(), daemon.clone()));
        drop(crate::testutil::connect(&path).await);

        let daemon2 = test_daemon(vec![], Box::new(|_| {})).await;
        let result = serve(path.clone(), daemon2).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("refusing takeover"));
        server.abort();
    }

    use std::collections::BTreeMap;
}
