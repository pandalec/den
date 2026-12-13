use crate::actor::RegistryActor;
use crate::bus::EventBus;
use crate::config::Config;
use crate::coupler::Coupler;
use crate::env::env_for;
use crate::naming;
use crate::registry::{FocusDecision, WindowId};
use crate::sessions::{Sessions, ZmxSession, ghostty_argv, ghostty_tab_argv, zmx_attach_argv};
use den_protocol::{
    ApiError, DaemonStatusInfo, ErrorCode, Event, PROTOCOL_VERSION, Reply, Request, SessionInfo,
    SessionKind,
};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::RwLock;

const FOCUS_VERIFY_TIMEOUT: Duration = Duration::from_millis(2000);
const SUFFIX_MIN: usize = 4;

pub struct Daemon<S: Sessions> {
    coupler: Arc<dyn Coupler>,
    sessions: Arc<S>,
    registry: RegistryActor,
    config: Config,
    started: std::time::Instant,
    table: RwLock<Vec<ZmxSession>>,
    pub bus: EventBus,
}

impl<S: Sessions + 'static> Daemon<S> {
    pub fn new(
        coupler: Arc<dyn Coupler>,
        sessions: Arc<S>,
        registry: RegistryActor,
        config: Config,
        table: Vec<ZmxSession>,
        bus: EventBus,
    ) -> Self {
        Self {
            coupler,
            sessions,
            registry,
            config,
            started: std::time::Instant::now(),
            table: RwLock::new(table),
            bus,
        }
    }

    pub async fn set_table(&self, table: Vec<ZmxSession>) {
        let old = {
            let mut current = self.table.write().await;
            std::mem::replace(&mut *current, table.clone())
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
    }

    async fn resolve(&self, wanted: &str) -> Result<String, ApiError> {
        let table = self.table.read().await;
        if table.iter().any(|s| s.name == wanted) {
            return Ok(wanted.to_string());
        }
        if wanted.len() < SUFFIX_MIN {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                format!("session address too short (min {SUFFIX_MIN} chars): {wanted}"),
            ));
        }
        let mut matches: Vec<String> = table
            .iter()
            .filter(|s| s.name.ends_with(wanted))
            .map(|s| s.name.clone())
            .collect();
        match matches.len() {
            0 => Err(ApiError::new(
                ErrorCode::NotFound,
                format!("no session matches {wanted}"),
            )),
            1 => Ok(matches.remove(0)),
            _ => Err(ApiError::ambiguous(matches)),
        }
    }

    async fn expand_projects(&self, names: &[String]) -> Vec<String> {
        let table = self.table.read().await;
        let mut expanded: Vec<String> = Vec::new();
        for name in names {
            let root = name.split(':').next().unwrap_or(name);
            for session in table.iter() {
                let in_project =
                    session.name == root || session.name.starts_with(&format!("{root}:"));
                if in_project && !expanded.contains(&session.name) {
                    expanded.push(session.name.clone());
                }
            }
        }
        expanded
    }

    async fn exists(&self, name: &str) -> bool {
        self.table.read().await.iter().any(|s| s.name == name)
    }

    async fn attach_window(&self, session: &str) -> Result<(), ApiError> {
        let display = session
            .split_once('-')
            .map(|(_, d)| d.to_string())
            .unwrap_or_else(|| session.to_string());
        let token = self.registry.launch(session, &display).await;
        let title = crate::token::title_for(&token, &display);
        let argv = ghostty_argv(&title, None, &zmx_attach_argv(session, &[], &[]));
        self.sessions
            .launch(&title, None, &[], &argv)
            .await
            .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e))?;
        Ok(())
    }

    async fn create_tab(
        &self,
        project: &str,
        tool_session: &str,
        display: &str,
        dir: Option<&Path>,
    ) -> Result<(), ApiError> {
        let mut surface = None;
        for _ in 0..3 {
            surface = self
                .sessions
                .env_var(project, "GHOSTTY_SURFACE_ID")
                .await
                .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e))?;
            if surface.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let surface = surface.ok_or_else(|| {
            ApiError::new(
                ErrorCode::SpawnFailed,
                format!("project session {project} has no window — den open first"),
            )
        })?;
        tracing::info!("tab target: project {project} surface {surface}");
        let labels = vec![
            ("kind".to_string(), "tool".to_string()),
            ("tool".to_string(), display.to_string()),
            ("project".to_string(), project.to_string()),
        ];
        let attach = zmx_attach_argv(tool_session, &labels, &[display.to_string()]);
        let argv = ghostty_tab_argv(&surface, display, &attach);
        let env = env_for(tool_session, Some(project), SessionKind::Tool);
        self.sessions
            .launch("", dir, &env, &argv)
            .await
            .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e))?;
        Ok(())
    }

    async fn focus_or_reopen(&self, session: &str) -> Result<(), ApiError> {
        match self.registry.focus_query(session).await {
            FocusDecision::FocusWindow(id) => {
                let focused = self.coupler.focus(id).await;
                tracing::debug!("focus {session}: window {id:?} live, action {focused:?}");
                if focused.is_ok() {
                    let verified = self.wait_focus_verified(id).await;
                    tracing::debug!("focus {session}: verified={verified}");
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
                tracing::debug!("focus {session}: no live window, reattaching");
                self.attach_window(session).await
            }
        }
    }

    async fn wait_focus_verified(&self, id: WindowId) -> bool {
        let mut watch = self.registry.focus_watch();
        if *watch.borrow() == Some(id) {
            return true;
        }
        tokio::time::timeout(FOCUS_VERIFY_TIMEOUT, async {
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
        .unwrap_or(false)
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
        let token = self.registry.launch(session, display).await;
        let title = crate::token::title_for(&token, display);
        let attach = zmx_attach_argv(session, labels, argv);
        let ghostty = ghostty_argv(&title, dir, &attach);
        self.sessions
            .launch(&title, dir, &env, &ghostty)
            .await
            .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e))?;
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
                let table = self.table.read().await;
                let mut infos = Vec::new();
                for session in table.iter() {
                    let alive = self.registry.alive_query(&session.name).await;
                    infos.push(naming::session_info(
                        &session.name,
                        session.clients,
                        session.created,
                        session.cwd.clone(),
                        &session.cmd,
                        &session.labels,
                        alive,
                    ));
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
                let name = self.resolve(&session).await?;
                self.focus_or_reopen(&name).await?;
                Ok(Reply::ok(serde_json::json!({ "session": name })))
            }
            Request::Attach { session } => {
                let name = self.resolve(&session).await?;
                self.attach_window(&name).await?;
                Ok(Reply::ok(serde_json::json!({ "session": name })))
            }
            Request::Open { dir, cmd } => {
                let Some(dir) = dir else {
                    return Err(ApiError::new(ErrorCode::Io, "open requires a directory"));
                };
                let path = PathBuf::from(&dir);
                let name = naming::project_name(&path);
                if self.exists(&name).await {
                    self.focus_or_reopen(&name).await?;
                    return Ok(Reply::ok(
                        serde_json::json!({ "session": name, "existing": true }),
                    ));
                }
                let display = path
                    .file_name()
                    .map(|d| d.to_string_lossy().to_string())
                    .unwrap_or_else(|| name.clone());
                let argv: Vec<String> = if cmd.is_empty() {
                    vec![self.config.launcher.command.clone()]
                } else {
                    cmd
                };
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
                Ok(Reply::ok(
                    serde_json::json!({ "session": name, "existing": false }),
                ))
            }
            Request::Ssh { host, args } => {
                let name = naming::ssh_name(&host);
                if self.exists(&name).await {
                    self.focus_or_reopen(&name).await?;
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
                let mut names = Vec::new();
                for session in &sessions {
                    names.push(self.resolve(session).await?);
                }
                if project {
                    names = self.expand_projects(&names).await;
                }
                self.sessions
                    .kill(&names)
                    .await
                    .map_err(|e| ApiError::new(ErrorCode::Io, e))?;
                for name in &names {
                    self.registry.drop_session(name).await;
                }
                Ok(Reply::ok(serde_json::json!({ "killed": names })))
            }
            Request::Send { session, text } => {
                let name = self.resolve(&session).await?;
                let text = text.unwrap_or_default();
                self.sessions
                    .send(&name, &text)
                    .await
                    .map_err(|e| ApiError::new(ErrorCode::Io, e))?;
                Ok(Reply::ok(serde_json::json!({ "sent": true })))
            }
            Request::Capture {
                session,
                screen,
                format,
            } => {
                let name = self.resolve(&session).await?;
                let output = self
                    .sessions
                    .capture(&name, screen, format)
                    .await
                    .map_err(|e| ApiError::new(ErrorCode::Io, e))?;
                Ok(Reply::ok(serde_json::json!({ "capture": output })))
            }
            Request::DaemonStatus => {
                let info = DaemonStatusInfo {
                    protocol_version: PROTOCOL_VERSION,
                    uptime_secs: self.started.elapsed().as_secs(),
                    backend: self.coupler.backend().to_string(),
                    registry_size: self.registry.count().await,
                    sessions: self.table.read().await.len(),
                    last_reconcile_unix: None,
                    version: env!("CARGO_PKG_VERSION").to_string(),
                };
                Ok(Reply::ok(info))
            }
            Request::Status { .. } | Request::HostAdd { .. } | Request::ConfigReload => Err(
                ApiError::new(ErrorCode::Unsupported, "op not implemented in this version"),
            ),
            Request::Events { .. } => Err(ApiError::new(
                ErrorCode::Unsupported,
                "events requires a dedicated connection (serve handles it)",
            )),
            Request::Tool { name, dir } => {
                let dir =
                    dir.ok_or_else(|| ApiError::new(ErrorCode::Io, "tool requires a directory"))?;
                let path = PathBuf::from(&dir);
                let project = naming::project_name(&path);
                let tool_session = naming::tool_name(&project, &name);
                if self.exists(&tool_session).await {
                    let attached = self
                        .table
                        .read()
                        .await
                        .iter()
                        .find(|s| s.name == tool_session)
                        .is_some_and(|s| s.clients > 0);
                    if attached {
                        self.focus_or_reopen(&project).await?;
                    } else {
                        self.create_tab(&project, &tool_session, &name, Some(&path))
                            .await?;
                    }
                    return Ok(Reply::ok(
                        serde_json::json!({ "session": tool_session, "existing": true }),
                    ));
                }
                self.create_tab(&project, &tool_session, &name, Some(&path))
                    .await?;
                Ok(Reply::ok(
                    serde_json::json!({ "session": tool_session, "existing": false }),
                ))
            }
            Request::Restore { project } => {
                let Some(project) = project else {
                    return Err(ApiError::new(ErrorCode::Io, "restore requires a project"));
                };
                let resolved = self.resolve(&project).await?;
                let root = resolved.split(':').next().unwrap_or(&resolved).to_string();
                let members: Vec<String> = self
                    .table
                    .read()
                    .await
                    .iter()
                    .filter(|s| s.name == root || s.name.starts_with(&format!("{root}:")))
                    .map(|s| s.name.clone())
                    .collect();
                self.focus_or_reopen(&root).await?;
                let mut errors: Vec<String> = Vec::new();
                for member in members.iter().filter(|m| **m != root) {
                    let display = member.split(':').next_back().unwrap_or(member);
                    if let Err(e) = self.create_tab(&root, member, display, None).await {
                        errors.push(format!("{member}: {}", e.message));
                    }
                }
                Ok(Reply::ok(
                    serde_json::json!({ "restored": members, "errors": errors }),
                ))
            }
            Request::Dirs => {
                let dirs = scan_dirs().await;
                Ok(Reply::ok(serde_json::json!({ "dirs": dirs })))
            }
        }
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
            .max_depth(6)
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
    daemon.bus.publish(|seq| Event::DaemonStarted { seq });
    loop {
        let (stream, _) = match listener.accept().await {
            Ok(s) => s,
            Err(e) => return Err(e.to_string()),
        };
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
    use async_trait::async_trait;
    use den_protocol::{CaptureFormat, Request};
    use std::sync::Mutex;

    struct FakeCoupler {
        focused: Mutex<Vec<WindowId>>,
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
            Ok(vec![])
        }
        async fn focus(&self, id: WindowId) -> Result<(), crate::coupler::CouplerError> {
            self.focused.lock().unwrap().push(id);
            (self.on_focus)(id);
            Ok(())
        }
        async fn event_loop(
            &self,
            _tx: tokio::sync::mpsc::Sender<WmEvent>,
            _on_disconnect: Box<dyn Fn() + Send + Sync>,
        ) -> Result<(), crate::coupler::CouplerError> {
            Err(crate::coupler::CouplerError::Unavailable(
                "fake coupler has no event loop".into(),
            ))
        }
    }

    struct FakeSessions {
        table: Vec<ZmxSession>,
        launches: Mutex<Vec<Vec<String>>>,
        kills: Mutex<Vec<String>>,
        surface: Mutex<std::collections::HashMap<String, String>>,
    }

    #[async_trait]
    impl Sessions for FakeSessions {
        async fn list(&self) -> Result<Vec<ZmxSession>, String> {
            Ok(self.table.clone())
        }

        async fn env_var(&self, session: &str, key: &str) -> Result<Option<String>, String> {
            if key == "GHOSTTY_SURFACE_ID" {
                Ok(self.surface.lock().unwrap().get(session).cloned())
            } else {
                Ok(None)
            }
        }
        async fn kill(&self, names: &[String]) -> Result<(), String> {
            self.kills.lock().unwrap().extend(names.iter().cloned());
            Ok(())
        }
        async fn send(&self, _session: &str, _text: &str) -> Result<(), String> {
            Ok(())
        }
        async fn capture(
            &self,
            _session: &str,
            _screen: bool,
            _format: CaptureFormat,
        ) -> Result<String, String> {
            Ok("screen dump".to_string())
        }
        async fn launch(
            &self,
            _title: &str,
            _dir: Option<&Path>,
            _env: &[(String, String)],
            argv: &[String],
        ) -> Result<(), String> {
            self.launches.lock().unwrap().push(argv.to_vec());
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
        let dir = std::env::temp_dir().join(format!("den-server-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("registry.json");
        std::fs::remove_file(&state).ok();
        let registry = RegistryActor::spawn(state, EventBus::default()).await;
        let coupler = Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
            on_focus,
        });
        Arc::new(Daemon::new(
            coupler,
            Arc::new(FakeSessions {
                table: table.clone(),
                launches: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                surface: Mutex::new(std::collections::HashMap::new()),
            }),
            registry,
            Config::default(),
            table,
            EventBus::default(),
        ))
    }

    async fn ask(daemon: &Daemon<FakeSessions>, request: Request) -> Reply {
        daemon.handle(request).await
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
        let dir = std::env::temp_dir().join(format!("den-focus-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("registry.json");
        std::fs::remove_file(&state).ok();
        let registry = RegistryActor::spawn(state, EventBus::default()).await;
        let reg_for_cb = registry.clone();
        let coupler = Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
            on_focus: Box::new(move |id| {
                let reg = reg_for_cb.clone();
                tokio::spawn(async move {
                    reg.wm_event(WmEvent::FocusChanged { id: Some(id) }).await;
                });
            }),
        });
        let daemon = Arc::new(Daemon::new(
            coupler.clone(),
            Arc::new(FakeSessions {
                table: vec![session("abcd1234-den", 1)],
                launches: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                surface: Mutex::new(std::collections::HashMap::new()),
            }),
            registry,
            Config::default(),
            vec![session("abcd1234-den", 1)],
            EventBus::default(),
        ));

        let token = daemon.registry.launch("abcd1234-den", "den").await;
        let title = crate::token::title_for(&token, "den");
        daemon
            .registry
            .wm_event(WmEvent::Opened(crate::registry::Window {
                id: WindowId(42),
                title,
                app_id: None,
                workspace: None,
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
        let token = daemon.registry.launch("abcd1234-den", "den").await;
        let title = crate::token::title_for(&token, "den");
        daemon
            .registry
            .wm_event(WmEvent::Opened(crate::registry::Window {
                id: WindowId(7),
                title,
                app_id: None,
                workspace: None,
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
        assert!(launches[0][2].starts_with("--title=den:"));
        assert_eq!(launches[0][4], "zmx");
        assert_eq!(launches[0][6], "abcd1234-den");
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
        let dir = std::env::temp_dir().join(format!("den-tool-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("registry.json");
        std::fs::remove_file(&state).ok();
        let registry = RegistryActor::spawn(state, EventBus::default()).await;
        let registry_cb = registry.clone();
        let coupler = Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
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
            kills: Mutex::new(vec![]),
            surface: Mutex::new(
                [(surface_of.to_string(), "0x1234".to_string())]
                    .into_iter()
                    .collect(),
            ),
        });
        Arc::new(Daemon::new(
            coupler,
            sessions,
            registry,
            Config::default(),
            table,
            EventBus::default(),
        ))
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
        let dir = std::env::temp_dir().join(format!("den-sock-events-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("den.sock");
        std::fs::remove_file(&path).ok();
        let daemon = test_daemon(vec![], Box::new(|_| {})).await;
        daemon.bus.publish(|seq| Event::SessionUpdated {
            seq,
            session: "abcd1234-den".to_string(),
        });
        let server = tokio::spawn(serve(path.clone(), daemon.clone()));
        tokio::time::sleep(Duration::from_millis(100)).await;

        let mut stream = tokio::net::UnixStream::connect(&path).await.unwrap();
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
        let dir = std::env::temp_dir().join(format!("den-sock-gap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("den.sock");
        std::fs::remove_file(&path).ok();
        let bus = crate::bus::EventBus::new(2, 64);
        let dir2 = std::env::temp_dir().join(format!("den-gap-actor-{}", std::process::id()));
        std::fs::create_dir_all(&dir2).unwrap();
        let state = dir2.join("registry.json");
        std::fs::remove_file(&state).ok();
        let registry = RegistryActor::spawn(state, bus.clone()).await;
        let daemon = Arc::new(Daemon::new(
            Arc::new(FakeCoupler {
                focused: Mutex::new(vec![]),
                on_focus: Box::new(|_| {}),
            }),
            Arc::new(FakeSessions {
                table: vec![],
                launches: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                surface: Mutex::new(std::collections::HashMap::new()),
            }),
            registry,
            Config::default(),
            vec![],
            bus,
        ));
        let server = tokio::spawn(serve(path.clone(), daemon.clone()));
        tokio::time::sleep(Duration::from_millis(100)).await;

        for i in 0..3 {
            daemon.bus.publish(|seq| Event::StatusChanged {
                seq,
                session: format!("abcd1234-den-{i}"),
                status: "ok".to_string(),
            });
        }

        let mut stream = tokio::net::UnixStream::connect(&path).await.unwrap();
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
    async fn socket_round_trip_and_permissions() {
        let dir = std::env::temp_dir().join(format!("den-sock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("den.sock");
        std::fs::remove_file(&path).ok();
        let daemon = test_daemon(vec![session("abcd1234-den", 0)], Box::new(|_| {})).await;
        let server = tokio::spawn(serve(path.clone(), daemon.clone()));

        tokio::time::sleep(Duration::from_millis(100)).await;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        let mut stream = tokio::net::UnixStream::connect(&path).await.unwrap();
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
        server.abort();
    }

    #[tokio::test]
    async fn second_daemon_refuses_takeover() {
        let dir = std::env::temp_dir().join(format!("den-take-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("den.sock");
        std::fs::remove_file(&path).ok();
        let daemon = test_daemon(vec![], Box::new(|_| {})).await;
        let server = tokio::spawn(serve(path.clone(), daemon.clone()));
        tokio::time::sleep(Duration::from_millis(100)).await;

        let daemon2 = test_daemon(vec![], Box::new(|_| {})).await;
        let result = serve(path.clone(), daemon2).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("refusing takeover"));
        server.abort();
    }

    use std::collections::BTreeMap;
}
