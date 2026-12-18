use super::*;
use crate::config::AutostartTab;
use crate::server::remote_driven::SessionTarget;

enum RestorePlan<'a> {
    Members,
    Autostart {
        first: &'a AutostartTab,
        dir: &'a Path,
    },
    Launcher {
        dir: &'a Path,
    },
}

fn restore_plan<'a>(
    project: &str,
    members: &[ZmxSession],
    dir: Option<&'a Path>,
    autostart: &'a [AutostartTab],
) -> Result<RestorePlan<'a>, ApiError> {
    if !members.is_empty() {
        return Ok(RestorePlan::Members);
    }
    let Some(dir) = dir else {
        // Nothing of the workspace is left to read its directory from, and
        // the autostart placeholders ({dir}, {hash}) need the real one: the
        // workspace name must not stand in for it.
        return Err(ApiError::new(
            ErrorCode::InvalidArgument,
            format!(
                "workspace {project} has no sessions and its directory is unknown; \
                 use `den open <dir>`"
            ),
        ));
    };
    Ok(match autostart.first() {
        Some(first) => RestorePlan::Autostart { first, dir },
        None => RestorePlan::Launcher { dir },
    })
}

fn member_names(members: &[ZmxSession]) -> Vec<String> {
    members.iter().map(|m| m.name.clone()).collect()
}

struct ScreenSpawn<'a> {
    address: &'a str,
    display: &'a str,
    icon: Option<&'a str>,
    dir: Option<&'a Path>,
    env: &'a [(String, String)],
    command: &'a [String],
    kind: ScreenKind<'a>,
}

#[derive(Debug, Clone, Copy)]
enum ScreenKind<'a> {
    Onto,
    Own { session: &'a str },
}

/// How long a session counts as just spawned. The session table lags by up to
/// a poll interval, so a tab that was just created still looks detached and a
/// restore would open it a second time.
const SPAWN_GRACE: Duration = Duration::from_secs(5);

impl<S: Sessions + 'static> Daemon<S> {
    async fn launch_window(&self, spawn: ScreenSpawn<'_>) -> Result<(), ApiError> {
        if !self.can_draw() {
            return Err(no_screen());
        }
        let ScreenSpawn {
            address,
            display,
            icon,
            dir,
            env,
            command,
            kind,
        } = spawn;
        let token = self.registry.launch(address).await?;
        let tab = match icon {
            Some(icon) => self
                .config()
                .tab_title
                .title_with_icon(icon, display)
                .unwrap_or_else(|| display.to_string()),
            None => display.to_string(),
        };
        let title = crate::token::title_for(&token, &tab);
        let terminal = crate::terminal::current();
        let argv = match kind {
            ScreenKind::Onto => terminal.new_screen_argv(Some(&title), dir, command),
            ScreenKind::Own { .. } => {
                let mut wrapped = vec![
                    "env".to_string(),
                    format!("DEN_TITLE={title}"),
                    format!("DEN_TITLE_CLEAN={}", crate::token::sanitize(&tab)),
                ];
                wrapped.extend(env_args(env));
                wrapped.extend(command.iter().cloned());
                terminal.new_screen_argv(None, dir, &wrapped)
            }
        };
        self.sessions
            .launch(&title, dir, env, &argv)
            .await
            .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))?;
        if let ScreenKind::Own { session } = kind {
            self.journal_append(
                "session_opened",
                serde_json::json!({ "session": session, "origin": "den" }),
            );
            if !self.settle_local(&[(session.to_string(), true)]).await {
                tracing::warn!(
                    "session {session} is not listed yet; the next command may not see it"
                );
            }
        }
        Ok(())
    }

    async fn attach_argv(&self, target: &Target) -> Vec<String> {
        let session = &target.session;
        match &target.host {
            None => zmx_attach_argv(session, &[], &[], false),
            Some(host) => self.remote_attach_argv(host, session, None, &[]).await,
        }
    }

    async fn remote_attach_argv(
        &self,
        host: &str,
        session: &str,
        dir: Option<&str>,
        cmd: &[String],
    ) -> Vec<String> {
        let route = self.route_forward(host).await;
        let clipboard = self.clipboard_forward(host).await;
        match dir {
            None => crate::ssh::ssh_tab_argv(host, session, route.as_ref(), clipboard.as_ref()),
            Some(dir) => crate::ssh::ssh_open_tab_argv(
                host,
                dir,
                session,
                route.as_ref(),
                clipboard.as_ref(),
                cmd,
            ),
        }
    }

    pub(super) async fn attach_window(&self, target: &Target) -> Result<(), ApiError> {
        let address = target.address();
        let command = self.attach_argv(target).await;
        self.launch_window(ScreenSpawn {
            address: &address,
            display: naming::project_display(&target.session),
            icon: None,
            dir: None,
            env: &[],
            command: &command,
            kind: ScreenKind::Onto,
        })
        .await
    }

    pub(super) async fn launch_remote_window(
        &self,
        host: &str,
        session: &str,
        display: &str,
        dir: Option<&str>,
        cmd: &[String],
    ) -> Result<(), ApiError> {
        let address = format!("{host}/{session}");
        let command = self.remote_attach_argv(host, session, dir, cmd).await;
        self.launch_window(ScreenSpawn {
            address: &address,
            display,
            icon: None,
            dir: None,
            env: &[],
            command: &command,
            kind: ScreenKind::Onto,
        })
        .await
    }

    pub(super) async fn present_tool_tab(&self, session: &str) -> bool {
        if !self.can_draw() {
            return false;
        }
        let terminal = crate::terminal::current();
        let Ok(Some(screen)) = self
            .sessions
            .env_var(session, terminal.screen_env_var())
            .await
        else {
            return false;
        };
        if !crate::terminal::is_screen_id(&screen) {
            return false;
        }
        let Some(argv) = terminal.present_argv(&screen) else {
            return false;
        };
        self.sessions.launch("", None, &[], &argv).await.is_ok()
    }

    /// Whether anyone views the session. Local tables already exclude den's
    /// status tails from `clients`; remote sessions are never tailed.
    pub(super) fn is_attached(&self, session: &ZmxSession) -> bool {
        session.clients > 0
    }

    pub(super) fn tool_argv(display: &str) -> Vec<String> {
        if display == "shell" {
            vec![std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string())]
        } else {
            vec![display.to_string()]
        }
    }

    pub(super) async fn project_screen(&self, project: &str) -> Option<String> {
        let candidates: Vec<String> = self
            .table
            .with(|table| {
                table
                    .local
                    .iter()
                    .filter(|s| naming::is_member(s, project))
                    .map(|s| s.name.clone())
                    .collect::<Vec<String>>()
            })
            .await;
        for name in candidates {
            if let Ok(Some(screen)) = self
                .sessions
                .env_var(&name, crate::terminal::current().screen_env_var())
                .await
                && crate::terminal::is_screen_id(&screen)
            {
                return Some(screen);
            }
        }
        None
    }

    pub(super) async fn spawn_project_window(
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
        let display = naming::project_display(project).to_string();
        let mut labels = Vec::new();
        if let Some(tool) = tool_name {
            labels.push(("kind".to_string(), "tool".to_string()));
            labels.push(("tool".to_string(), tool.to_string()));
            labels.push(("project".to_string(), project.to_string()));
        }
        labels.extend(extra.labels.iter().cloned());
        let attach = zmx_attach_argv(session, &labels, argv, true);
        let exists = self
            .table
            .with(|table| table.local.iter().any(|s| s.name == session))
            .await;
        let mut command = Vec::new();
        if exists {
            command.extend(["den".to_string(), "gate".to_string(), "--".to_string()]);
        }
        command.extend(attach);
        let env = env_for(session, Some(project), SessionKind::Tab);
        self.launch_window(ScreenSpawn {
            address: project,
            display: &display,
            icon,
            dir,
            env: &env,
            command: &command,
            kind: ScreenKind::Own { session },
        })
        .await
    }

    pub(super) fn project_members(&self, table: &Tables, project: &str) -> Vec<ZmxSession> {
        let mut members: Vec<ZmxSession> = table
            .local
            .iter()
            .filter(|s| naming::is_member(s, project))
            .cloned()
            .collect();
        members.sort_by_key(|s| s.created);
        members
    }

    pub async fn is_recent_spawn(&self, address: &str) -> bool {
        self.spawned_within(address, SPAWN_GRACE).await
    }

    pub async fn spawned_within(&self, address: &str, ttl: Duration) -> bool {
        let Some(journal) = &self.journal else {
            return false;
        };
        let Ok(Some(at)) = journal.query_spawned(address).await else {
            return false;
        };
        crate::journal::now_unix_ms().saturating_sub(at) < ttl.as_millis() as u64
    }

    pub(super) async fn restore_project(
        &self,
        project: &str,
        dir: Option<&Path>,
    ) -> Result<(Vec<String>, Vec<String>), ApiError> {
        self.mark_spawned(project).await;
        let members = self
            .table
            .with(|table| self.project_members(table, project))
            .await;
        if let Some(member) = members.iter().find(|m| self.is_attached(m))
            && self.present_tool_tab(&member.name).await
        {
            return Ok((member_names(&members), Vec::new()));
        }
        let config = self.config();
        let errors = match restore_plan(project, &members, dir, &config.workspace.autostart)? {
            RestorePlan::Members => self.restore_member_windows(project, dir, &members).await,
            RestorePlan::Autostart { first, dir } => {
                self.restore_autostart_windows(project, dir, first).await?
            }
            RestorePlan::Launcher { dir } => {
                self.restore_launcher_window(project, dir).await?;
                Vec::new()
            }
        };
        Ok((member_names(&members), errors))
    }

    async fn restore_member_windows(
        &self,
        project: &str,
        dir: Option<&Path>,
        members: &[ZmxSession],
    ) -> Vec<String> {
        let mut errors = Vec::new();
        let Some(first) = members.first() else {
            return errors;
        };
        let tool = naming::label_tab(&first.labels).map(str::to_string);
        let icon = tool.clone().or_else(|| naming::program_of(&first.cmd));
        let argv = match &tool {
            Some(t) => Self::tool_argv(t),
            None => Vec::new(),
        };
        let cwd_buf = dir
            .map(|d| d.to_path_buf())
            .or_else(|| crate::sessions::table_cwd_path(first));
        let cwd = cwd_buf.as_deref().map(Path::new);
        // A restored mount workspace must keep naming its host, or it
        // would look local and lose its mount on the next reconcile.
        let extra = TabExtras {
            env: Vec::new(),
            labels: first
                .labels
                .get("host")
                .filter(|_| first.labels.get("mode").map(String::as_str) == Some("mount"))
                .map(|host| {
                    vec![
                        ("host".to_string(), host.clone()),
                        ("mode".to_string(), "mount".to_string()),
                    ]
                })
                .unwrap_or_default(),
        };
        if let Err(e) = self
            .spawn_project_window(
                project,
                &ProjectSpawn {
                    session: &first.name,
                    tool_name: tool.as_deref(),
                    icon: icon.as_deref(),
                    dir: cwd,
                    argv: &argv,
                    extra: &extra,
                },
            )
            .await
        {
            errors.push(format!("{}: {}", first.name, e.message));
        }
        for member in members.iter().skip(1) {
            if self.is_attached(member) {
                continue;
            }
            let display = naming::label_tab(&member.labels)
                .map(str::to_string)
                .unwrap_or_else(|| member.name.clone());
            let command = Self::tool_argv(&display);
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
        errors
    }

    async fn restore_autostart_windows(
        &self,
        project: &str,
        dir: &Path,
        first: &AutostartTab,
    ) -> Result<Vec<String>, ApiError> {
        let hash = naming::dir_hash(dir);
        let runtime = crate::config::runtime_dir();
        let session = naming::tool_name(project, &first.name);
        let argv = first.argv_for(dir, &hash, &runtime);
        self.spawn_project_window(
            project,
            &ProjectSpawn {
                session: &session,
                tool_name: Some(&first.name),
                icon: Some(&first.name),
                dir: Some(dir),
                argv: &argv,
                extra: &TabExtras::default(),
            },
        )
        .await?;
        let config = self.config();
        let mut errors = Vec::new();
        for tool in config.workspace.autostart.iter().skip(1) {
            let session = naming::tool_name(project, &tool.name);
            let argv = tool.argv_for(dir, &hash, &runtime);
            if let Err(e) = self
                .create_tab(
                    &Target::local(project.to_string()),
                    &session,
                    &tool.name,
                    Some(dir),
                    &argv,
                    &TabExtras::default(),
                )
                .await
            {
                errors.push(format!("{session}: {}", e.message));
            }
        }
        Ok(errors)
    }

    async fn restore_launcher_window(&self, project: &str, dir: &Path) -> Result<(), ApiError> {
        let display = naming::project_display(project).to_string();
        let command = self.config().launcher.command.argv();
        let env = env_for(project, Some(project), SessionKind::Workspace);
        self.launch_session(
            project,
            &display,
            Some(dir),
            &[("kind".to_string(), "project".to_string())],
            env,
            &command,
        )
        .await
    }

    pub(super) async fn create_tab(
        &self,
        project: &Target,
        tab_session: &str,
        display: &str,
        dir: Option<&Path>,
        command: &[String],
        extra: &TabExtras,
    ) -> Result<(), ApiError> {
        if !self.can_draw() {
            return Err(no_screen());
        }
        let (extra_env, extra_labels) = (&extra.env, &extra.labels);
        if project.host.is_none() {
            ensure_socket_parents(command);
        }
        let project_name = &project.session;
        let mut screen = None;
        let mut last_err = None;
        for _ in 0..10 {
            let attempt = match &project.host {
                None => Ok(self.project_screen(project_name).await),
                Some(host) => self
                    .host_state
                    .remotes
                    .env_var(
                        host,
                        project_name,
                        crate::terminal::current().screen_env_var(),
                    )
                    .await
                    .map_err(|e| e.message().to_string()),
            };
            match attempt {
                Ok(value) => {
                    // The id comes from the host: only a plain token may
                    // reach the local ghostty command line.
                    screen = value.filter(|v| crate::terminal::is_screen_id(v));
                }
                Err(e) => last_err = Some(e),
            }
            if screen.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let screen = match screen {
            Some(screen) => screen,
            None => {
                if let Some(e) = last_err {
                    return Err(ApiError::new(ErrorCode::SpawnFailed, e));
                }
                return Err(ApiError::new(
                    ErrorCode::SpawnFailed,
                    format!(
                        "workspace session {} has no screen - den open first",
                        project.address()
                    ),
                ));
            }
        };
        tracing::info!(
            "tab target: workspace {} screen {screen}",
            project.address()
        );
        // zmx accepts only [a-zA-Z0-9-_.] in a label value and refuses the whole
        // attach otherwise: a tab name with a space or a path in it would kill
        // the tab instead of drawing it.
        let mut labels = vec![
            ("kind".to_string(), "tool".to_string()),
            ("tool".to_string(), naming::slug(display)),
            ("project".to_string(), naming::slug(project_name)),
        ];
        labels.extend(extra_labels.iter().cloned());
        let mut wrapped = Vec::new();
        // A remote workspace has no local directory to start in.
        let dir = if project.host.is_none() { dir } else { None };
        let den_env = env_for(tab_session, Some(project_name), SessionKind::Tab);
        // The tab process learns who it is, so it can route its own
        // requests (`den tab` uses DEN_WORKSPACE). Local only: nothing of
        // this is forwarded over ssh.
        let local_env = project.host.is_none();
        if dir.is_some() || !extra_env.is_empty() || local_env {
            wrapped.push("env".to_string());
            if let Some(dir) = dir {
                wrapped.push("-C".to_string());
                wrapped.push(dir.display().to_string());
            }
            if local_env {
                wrapped.extend(env_args(&den_env));
            }
            for (key, value) in extra_env {
                wrapped.push(format!("{key}={value}"));
            }
        }
        wrapped.extend(match &project.host {
            None => zmx_attach_argv(tab_session, &labels, command, true),
            Some(host) => ssh_attach_argv(host, tab_session, &labels, command),
        });
        let attach = wrapped;
        let title = self
            .config()
            .tab_title
            .title_for(display)
            .map(|t| crate::token::sanitize(&t));
        let argv = crate::terminal::current().new_tab_argv(&screen, title.as_deref(), &attach);
        let env = env_for(tab_session, Some(project_name), SessionKind::Tab);
        {
            // Only the launch itself is serialized: two concurrent
            // `ghostty +new-tab` calls race and one tab is lost. The screen
            // lookup above (retries, ssh) runs outside, so one slow host no
            // longer stalls every other tab.
            let _serialized = self.tab_launcher.slot().await;
            self.sessions
                .launch("", dir, &env, &argv)
                .await
                .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))?;
        }
        if project.host.is_none() {
            self.journal_append(
                "session_opened",
                serde_json::json!({ "session": tab_session, "origin": "den" }),
            );
            if !self.settle_local(&[(tab_session.to_string(), true)]).await {
                tracing::warn!("tab {tab_session} is not listed yet");
            }
        }
        self.mark_spawned(
            &Target {
                host: project.host.clone(),
                session: tab_session.to_string(),
            }
            .address(),
        )
        .await;
        Ok(())
    }

    /// Opens a tab for every detached member of workspace `root`. Restores of
    /// the same workspace never overlap: a second call while one runs returns
    /// without doing anything.
    pub(super) async fn restore_members(
        &self,
        host: Option<&str>,
        root: &str,
    ) -> (Vec<String>, Vec<String>) {
        let project = Target {
            host: host.map(str::to_string),
            session: root.to_string(),
        }
        .address();
        // A workspace drawn on another screen (a client's, or this dend's own
        // view of a host) is not ours to restore: the tabs would land on
        // the wrong screen.
        if self.remote_owned(host, root).await {
            tracing::debug!("restore of {project} skipped: it lives on another screen");
            return (Vec::new(), Vec::new());
        }
        let Some(_restoring) = self.restores.mark(&project) else {
            tracing::debug!("restore of {project} already in flight");
            return (Vec::new(), Vec::new());
        };
        self.restore_members_locked(host, root).await
    }

    pub(super) async fn restore_members_locked(
        &self,
        host: Option<&str>,
        root: &str,
    ) -> (Vec<String>, Vec<String>) {
        let members: Vec<String> = self
            .table
            .with(|table| {
                let sessions = match host {
                    Some(host) => table.host_table(host).map(|s| s.as_slice()).unwrap_or(&[]),
                    None => table.local.as_slice(),
                };
                sessions
                    .iter()
                    .filter(|s| naming::is_member(s, root))
                    .map(|s| s.name.clone())
                    .collect()
            })
            .await;
        let mut errors: Vec<String> = Vec::new();
        for member in members.iter().filter(|m| *m != root) {
            let member_attached = self
                .table
                .with(|table| {
                    let found = match host {
                        Some(host) => table
                            .host_table(host)
                            .and_then(|sessions| sessions.iter().find(|s| s.name == *member)),
                        None => table.local.iter().find(|s| s.name == *member),
                    };
                    found.is_some_and(|s| self.is_attached(s))
                })
                .await;
            let address = Target {
                host: host.map(str::to_string),
                session: member.clone(),
            }
            .address();
            if member_attached || self.is_recent_spawn(&address).await {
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
                    &Self::tool_argv(display),
                    &TabExtras::default(),
                )
                .await
            {
                errors.push(format!("{member}: {}", e.message));
            }
        }
        (members, errors)
    }

    /// Queues a member restore for every workspace that just became attached.
    pub(super) fn auto_restore_attached(
        &self,
        host: Option<&str>,
        old: &[ZmxSession],
        new: &[ZmxSession],
    ) {
        let mut queued = 0;
        for session in new {
            if naming::classify(&session.name, &session.labels, &session.cmd)
                != SessionKind::Workspace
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
            // A host that reports many workspaces as newly attached must not
            // make den open that many local tabs in one poll.
            if queued >= MAX_AUTO_RESTORES_PER_POLL {
                tracing::warn!(
                    "auto-restore: more than {MAX_AUTO_RESTORES_PER_POLL} newly attached workspaces at once; skipping the rest"
                );
                break;
            }
            queued += 1;
            self.queue_restore(Target {
                host: host.map(str::to_string),
                session: session.name.clone(),
            });
        }
    }

    pub(super) async fn focus_or_reopen(&self, target: &Target) -> Result<(), ApiError> {
        match target.session.split_once(':') {
            Some((root, tool)) => self.focus_or_open_tool(target, root, tool).await,
            None => self.focus_window(target).await,
        }
    }

    async fn focus_or_open_tool(
        &self,
        target: &Target,
        root: &str,
        tool: &str,
    ) -> Result<(), ApiError> {
        let root_target = Target {
            host: target.host.clone(),
            session: root.to_string(),
        };
        if self.session_attached(target).await {
            self.focus_window(&root_target).await?;
            if target.host.is_none() {
                self.present_tool_tab(&target.session).await;
            }
            return Ok(());
        }
        let cwd = self.table_cwd_of(target, root).await;
        let command = Self::tool_argv(tool);
        self.create_tab(
            &root_target,
            &target.session,
            tool,
            cwd.as_deref().map(Path::new),
            &command,
            &TabExtras::default(),
        )
        .await
    }

    async fn focus_window(&self, target: &Target) -> Result<(), ApiError> {
        let address = target.address();
        match self.registry.focus_query(&address).await? {
            FocusDecision::FocusScreen(id) => {
                let focused = self.screen.focus(id).await;
                tracing::debug!("focus {address}: screen {id:?} live, action {focused:?}");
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
                        "compositor accepted the focus action for screen {} but no focus event followed - the screen is alive; another screen may be holding keyboard focus",
                        id.0
                    ),
                ))
            }
            FocusDecision::Reattach | FocusDecision::Unknown => {
                if !self.ssh_session(target).await {
                    tracing::debug!("focus {address}: no live screen, restoring workspace");
                    self.restore_project(&target.session, None).await?;
                    return Ok(());
                }
                if self.session_attached(target).await
                    && target.host.is_none()
                    && self.present_tool_tab(&target.session).await
                {
                    tracing::debug!("focus {address}: untracked screen, presented live screen");
                    return Ok(());
                }
                tracing::debug!("focus {address}: no live screen, reattaching");
                self.attach_window(target).await
            }
        }
    }

    async fn ssh_session(&self, target: &Target) -> bool {
        if target.host.is_some() {
            return true;
        }
        self.table
            .with(|table| {
                table
                    .local
                    .iter()
                    .find(|s| s.name == target.session)
                    .map(|s| naming::classify(&s.name, &s.labels, &s.cmd) == SessionKind::Ssh)
                    .unwrap_or_else(|| {
                        matches!(
                            SessionTarget::parse(&target.session),
                            SessionTarget::Ssh | SessionTarget::NewProject(_)
                        )
                    })
            })
            .await
    }

    async fn session_attached(&self, target: &Target) -> bool {
        self.table
            .with(|table| {
                let sessions: &[ZmxSession] = match &target.host {
                    None => &table.local,
                    Some(host) => table.host_table(host).map(|v| v.as_slice()).unwrap_or(&[]),
                };
                sessions
                    .iter()
                    .find(|s| s.name == target.session)
                    .is_some_and(|s| self.is_attached(s))
            })
            .await
    }

    async fn table_cwd_of(&self, target: &Target, root: &str) -> Option<PathBuf> {
        // A host's session cwd is the host's say-so: never a local path.
        if target.host.is_some() {
            return None;
        }
        self.table
            .with(|table| {
                table
                    .local
                    .iter()
                    .find(|s| s.name == root)
                    .and_then(crate::sessions::table_cwd_path)
            })
            .await
    }

    pub(super) async fn snapshot_focus(&self, id: ScreenId) -> bool {
        self.screen
            .snapshot()
            .await
            .map(|windows| windows.iter().any(|w| w.id == id && w.focused))
            .unwrap_or(false)
    }

    pub(super) async fn wait_focus_verified(&self, id: ScreenId) -> bool {
        // niri emits no focus event when the action is a no-op (the screen is
        // already focused, e.g. switching a tab inside it), so the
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

    pub(super) async fn launch_session(
        &self,
        session: &str,
        display: &str,
        dir: Option<&Path>,
        labels: &[(String, String)],
        env: Vec<(String, String)>,
        argv: &[String],
    ) -> Result<(), ApiError> {
        let program = argv
            .first()
            .map(|a| {
                std::path::Path::new(a)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| a.clone())
            })
            .unwrap_or_default();
        let command = zmx_attach_argv(session, labels, argv, true);
        self.launch_window(ScreenSpawn {
            address: session,
            display,
            icon: Some(&program),
            dir,
            env: &env,
            command: &command,
            kind: ScreenKind::Own { session },
        })
        .await
    }
}
