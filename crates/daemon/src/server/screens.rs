use super::remote_driven_procfs::{DIRECT_HOST_ENV, DIRECT_SESSION_ENV};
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
    workspace: &str,
    members: &[ZmxSession],
    dir: Option<&'a Path>,
    autostart: &'a [AutostartTab],
) -> Result<RestorePlan<'a>, ApiError> {
    if !members.is_empty() {
        return Ok(RestorePlan::Members);
    }
    let Some(dir) = dir else {
        // The autostart placeholders ({dir}, {hash}) need the real directory:
        // the workspace name must not stand in for it.
        return Err(ApiError::new(
            ErrorCode::InvalidArgument,
            format!(
                "workspace {workspace} has no sessions and its directory is unknown; \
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
    identity: Option<ScreenIdentity<'a>>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ScreenIdentity<'a> {
    pub host: Option<&'a str>,
    pub display: Option<&'a str>,
    pub mode: Option<&'a str>,
}

#[derive(Debug, Clone, Copy)]
enum ScreenKind<'a> {
    Onto,
    Own { session: &'a str },
}

const SPAWN_GRACE: Duration = Duration::from_secs(5);

impl<S: Sessions + 'static> Daemon<S> {
    async fn launch_screen(&self, spawn: ScreenSpawn<'_>) -> Result<(), ApiError> {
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
            identity,
        } = spawn;
        let token = self.registry.launch(address).await?;
        let session_name = address
            .rsplit_once(':')
            .map(|(ws, _)| ws)
            .unwrap_or(address);
        let session_display = crate::naming::workspace_display(session_name);
        let tab = match icon {
            Some(icon) => self
                .config()
                .tab_title
                .render_title(icon, display, session_display)
                .unwrap_or_else(|| display.to_string()),
            None => display.to_string(),
        };
        let title = crate::token::sanitize(&tab);
        let terminal = crate::terminal::current();
        let class = crate::naming::screen_class(address);
        let argv = match kind {
            ScreenKind::Onto => {
                let mut wrapped = vec!["env".to_string(), format!("DEN_LAUNCH={token}")];
                wrapped.extend(command.iter().cloned());
                terminal.new_screen_argv(&class, Some(&title), dir, &wrapped)
            }
            ScreenKind::Own { .. } => {
                let mut wrapped = vec!["env".to_string(), format!("DEN_LAUNCH={token}")];
                wrapped.extend(env_args(env));
                wrapped.extend(command.iter().cloned());
                terminal.new_screen_argv(&class, Some(&title), dir, &wrapped)
            }
        };
        self.launch_owned_screen(&class, &title, dir, env, &argv)
            .await?;
        if let ScreenKind::Own { session } = kind {
            let identity = identity.unwrap_or(ScreenIdentity {
                host: None,
                display: Some(display),
                mode: None,
            });
            self.journal_append_entry(&crate::journal_entry::JournalEntry::SessionOpened {
                session: session.to_string(),
                origin: "den".to_string(),
                host: identity.host.map(str::to_string),
                display: identity.display.map(str::to_string),
                mode: identity.mode.map(str::to_string),
            });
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
        let argv = match dir {
            None => crate::ssh::ssh_tab_argv(host, session, route.as_ref(), clipboard.as_ref()),
            Some(dir) => crate::ssh::ssh_open_tab_argv(
                host,
                dir,
                session,
                route.as_ref(),
                clipboard.as_ref(),
                cmd,
            ),
        };
        let mut marked = vec![
            "env".to_string(),
            format!("{DIRECT_HOST_ENV}={host}"),
            format!("{DIRECT_SESSION_ENV}={session}"),
        ];
        marked.extend(argv);
        marked
    }

    pub(super) async fn attach_screen(&self, target: &Target) -> Result<(), ApiError> {
        let address = target.address();
        let command = self.attach_argv(target).await;
        self.launch_screen(ScreenSpawn {
            address: &address,
            display: naming::workspace_display(&target.session),
            icon: None,
            dir: None,
            env: &[],
            command: &command,
            kind: ScreenKind::Onto,
            identity: None,
        })
        .await
    }

    pub(super) async fn launch_remote_screen(
        &self,
        host: &str,
        session: &str,
        display: &str,
        dir: Option<&str>,
        cmd: &[String],
    ) -> Result<(), ApiError> {
        let address = format!("{host}/{session}");
        let command = self.remote_attach_argv(host, session, dir, cmd).await;
        self.launch_screen(ScreenSpawn {
            address: &address,
            display,
            icon: None,
            dir: None,
            env: &[],
            command: &command,
            kind: ScreenKind::Onto,
            identity: None,
        })
        .await
    }

    pub(super) async fn present_tab(&self, session: &str) -> bool {
        if !self.can_draw() {
            return false;
        }
        let raised = self.raise_session_screen(session).await;
        self.select_session_tab(session).await;
        raised
    }

    async fn raise_session_screen(&self, session: &str) -> bool {
        let class = crate::naming::screen_class(session);
        if let Ok(screens) = self.screen.snapshot().await
            && let Some(id) = screens
                .iter()
                .find(|w| w.app_id.as_deref() == Some(class.as_str()))
                .map(|w| w.id)
            && self.screen.focus(id).await.is_ok()
            && self.wait_focus_verified(id).await
        {
            return true;
        }
        if let Ok(FocusDecision::FocusScreen(id)) = self.registry.focus_query(session).await
            && self.screen.focus(id).await.is_ok()
            && self.wait_focus_verified(id).await
        {
            return true;
        }
        false
    }

    async fn select_session_tab(&self, session: &str) -> bool {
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
        let class = crate::naming::screen_class(session);
        if self.screen_name_owned(&class).await != Some(true) {
            return false;
        }
        let Some(argv) = terminal.present_argv(&class, &screen) else {
            return false;
        };
        self.sessions.launch("", None, &[], &argv).await.is_ok()
    }

    pub(super) async fn ensure_screen_owner(&self, class: &str) -> Result<bool, ApiError> {
        if self.screen_name_owned(class).await == Some(true) {
            return Ok(false);
        }
        let terminal = crate::terminal::current();
        let Some(owner) = terminal.owner_argv(class) else {
            return Ok(false);
        };
        self.sessions
            .launch_detached(&owner)
            .await
            .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))?;
        for _ in 0..30 {
            match self.screen_name_owned(class).await {
                Some(true) => return Ok(true),
                Some(false) => tokio::time::sleep(Duration::from_millis(100)).await,
                None => return Ok(true),
            }
        }
        Ok(true)
    }

    pub(super) async fn quit_screen_owner(&self, class: &str) {
        let terminal = crate::terminal::current();
        let Some(argv) = terminal.quit_argv(class) else {
            return;
        };
        let _ = self.sessions.run_capture(&argv).await;
    }

    pub(super) async fn launch_owned_screen(
        &self,
        class: &str,
        title: &str,
        dir: Option<&Path>,
        env: &[(String, String)],
        argv: &[String],
    ) -> Result<(), ApiError> {
        let spawned = self.ensure_screen_owner(class).await?;
        let first = self.sessions.launch(title, dir, env, argv).await;
        if first.is_ok() {
            return Ok(());
        }
        // A reopen races the previous owner's exit: the probe still saw the dying
        // owner, so no fresh one was started and the handoff hit an unowned name.
        self.wait_screen_name_free(class).await;
        let respawned = self.ensure_screen_owner(class).await?;
        let retry = self.sessions.launch(title, dir, env, argv).await;
        if retry.is_err() && (spawned || respawned) {
            self.quit_screen_owner(class).await;
        }
        retry.map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))
    }

    async fn wait_screen_name_free(&self, class: &str) {
        for _ in 0..20 {
            if self.screen_name_owned(class).await == Some(false) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub(super) async fn screen_name_owned(&self, class: &str) -> Option<bool> {
        let terminal = crate::terminal::current();
        let probe = terminal.name_owner_probe_argv(class)?;
        match self.sessions.run_capture(&probe).await {
            Ok(out) => Some(out.contains("true")),
            Err(_) => None,
        }
    }

    pub async fn adopt_orphaned_screens(&self) -> usize {
        if !self.can_draw() {
            return 0;
        }
        let Ok(screens) = self.screen.snapshot().await else {
            return 0;
        };
        let mut den_classes: std::collections::HashSet<String> = std::collections::HashSet::new();
        for w in &screens {
            if let Some(app_id) = &w.app_id
                && app_id.starts_with("den.s")
            {
                den_classes.insert(app_id.clone());
            }
        }
        if den_classes.is_empty() {
            return 0;
        }
        let sessions = self.table.with(|t| t.local.clone()).await;
        let mut adopted = 0;
        for session in &sessions {
            let class = crate::naming::screen_class(&session.name);
            if den_classes.contains(&class) {
                #[cfg(test)]
                self.adopt_owner_calls.lock().unwrap().push(class.clone());
                if let Ok(spawned) = self.ensure_screen_owner(&class).await
                    && spawned
                {
                    tracing::info!(
                        "adopted orphaned screen for {session:?}: respawned owner for {class}"
                    );
                    adopted += 1;
                }
            }
        }
        adopted
    }

    pub(super) fn is_attached(&self, session: &ZmxSession) -> bool {
        session.clients > 0
    }

    pub(super) fn tab_argv(display: &str) -> Vec<String> {
        if display == "shell" {
            vec![std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string())]
        } else {
            vec![display.to_string()]
        }
    }

    pub(super) fn tool_argv(&self, name: &str, dir: &Path, workspace: &str) -> Option<Vec<String>> {
        let config = self.config();
        let tool = config.tool_named(name)?;
        let hash = workspace.split('-').next().unwrap_or_default();
        Some(tool.argv_for(dir, hash, &crate::config::runtime_dir()))
    }

    pub(super) async fn workspace_screen(&self, workspace: &str) -> Option<String> {
        let candidates: Vec<String> = self
            .table
            .with(|table| {
                table
                    .local
                    .iter()
                    .filter(|s| naming::is_member(s, workspace))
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

    pub(super) async fn spawn_workspace_screen(
        &self,
        workspace: &str,
        spawn: &WorkspaceSpawn<'_>,
    ) -> Result<(), ApiError> {
        let WorkspaceSpawn {
            session,
            tab_name,
            icon,
            dir,
            argv,
            extra,
            host,
            mode,
        } = *spawn;
        ensure_socket_parents(argv);
        let display = naming::workspace_display(workspace).to_string();
        let mut labels = Vec::new();
        if tab_name.is_some() {
            labels.push(("kind".to_string(), "tab".to_string()));
            labels.push(("tab".to_string(), naming::argv_hash(argv)));
            labels.push(("workspace".to_string(), naming::slug(workspace)));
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
        let mut env = env_for(session, Some(workspace), SessionKind::Tab);
        env.extend(self.port_env(session).await?);
        self.launch_screen(ScreenSpawn {
            // The launch belongs to the session the screen attaches to, never
            // the workspace name: the reconciler's pending-launch guard and the
            // DEN_LAUNCH correlator both key on it.
            address: session,
            display: &display,
            icon,
            dir,
            env: &env,
            command: &command,
            kind: ScreenKind::Own { session },
            identity: Some(ScreenIdentity {
                host,
                display: Some(tab_name.unwrap_or(display.as_str())),
                mode,
            }),
        })
        .await
    }

    pub(super) fn workspace_members(&self, table: &Tables, workspace: &str) -> Vec<ZmxSession> {
        let mut members: Vec<ZmxSession> = table
            .local
            .iter()
            .filter(|s| naming::is_member(s, workspace))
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

    pub(super) async fn restore_workspace(
        &self,
        workspace: &str,
        dir: Option<&Path>,
    ) -> Result<(Vec<String>, Vec<String>), ApiError> {
        self.mark_spawned(workspace).await;
        let members = self
            .table
            .with(|table| self.workspace_members(table, workspace))
            .await;
        if let Some(member) = members.iter().find(|m| self.is_attached(m))
            && self.present_tab(&member.name).await
        {
            return Ok((member_names(&members), Vec::new()));
        }
        let config = self.config();
        let errors = match restore_plan(workspace, &members, dir, &config.workspace.autostart)? {
            RestorePlan::Members => self.restore_member_screens(workspace, dir, &members).await,
            RestorePlan::Autostart { first, dir } => {
                self.restore_autostart_screens(workspace, dir, first)
                    .await?
            }
            RestorePlan::Launcher { dir } => {
                self.restore_launcher_screen(workspace, dir).await?;
                Vec::new()
            }
        };
        Ok((member_names(&members), errors))
    }

    async fn restore_member_screens(
        &self,
        workspace: &str,
        dir: Option<&Path>,
        members: &[ZmxSession],
    ) -> Vec<String> {
        let mut errors = Vec::new();
        let Some(first) = members.first() else {
            return errors;
        };
        let stale_screens = self.workspace_screen_ids(workspace).await;
        let identities = self.journal_identities().await;
        let first_identity = identities.get(&first.name);
        let tab = (naming::classify(&first.name, &first.labels, &first.cmd) == SessionKind::Tab)
            .then(|| naming::tab_display(&first.name, &first.labels, first_identity))
            .flatten();
        let icon = tab.clone().or_else(|| naming::program_of(&first.cmd));
        let argv = match &tab {
            Some(t) => Self::tab_argv(t),
            None => Vec::new(),
        };
        let cwd_buf = dir
            .map(|d| d.to_path_buf())
            .or_else(|| crate::sessions::table_cwd_path(first));
        let cwd = cwd_buf.as_deref().map(Path::new);
        let extra = TabExtras {
            env: Vec::new(),
            labels: Vec::new(),
        };
        let host = first_identity.and_then(|i| i.host.as_deref());
        let mode = first_identity.and_then(|i| i.mode.as_deref());
        if let Err(e) = self
            .spawn_workspace_screen(
                workspace,
                &WorkspaceSpawn {
                    session: &first.name,
                    tab_name: tab.as_deref(),
                    icon: icon.as_deref(),
                    dir: cwd,
                    argv: &argv,
                    extra: &extra,
                    host,
                    mode,
                },
            )
            .await
        {
            errors.push(format!("{}: {}", first.name, e.message));
        }
        self.wait_for_fresh_workspace_screen(workspace, &stale_screens)
            .await;
        for member in members.iter().skip(1) {
            if self.is_attached(member) {
                continue;
            }
            let display =
                naming::tab_display(&member.name, &member.labels, identities.get(&member.name))
                    .unwrap_or_else(|| member.name.clone());
            let command = Self::tab_argv(&display);
            if let Err(e) = self
                .create_tab(
                    &Target::local(workspace.to_string()),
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

    pub(super) async fn workspace_screen_ids(
        &self,
        workspace: &str,
    ) -> std::collections::HashSet<String> {
        let candidates: Vec<String> = self
            .table
            .with(|table| {
                table
                    .local
                    .iter()
                    .filter(|s| naming::is_member(s, workspace))
                    .map(|s| s.name.clone())
                    .collect::<Vec<String>>()
            })
            .await;
        let mut ids = std::collections::HashSet::new();
        for name in candidates {
            if let Ok(Some(screen)) = self
                .sessions
                .env_var(&name, crate::terminal::current().screen_env_var())
                .await
                && crate::terminal::is_screen_id(&screen)
            {
                ids.insert(screen);
            }
        }
        ids
    }

    pub(super) async fn wait_for_fresh_workspace_screen(
        &self,
        workspace: &str,
        stale: &std::collections::HashSet<String>,
    ) {
        if stale.is_empty() {
            return;
        }
        let deadline = std::time::Instant::now() + SPAWN_GRACE;
        let mut wait = Duration::from_millis(50);
        loop {
            let current = self.workspace_screen_ids(workspace).await;
            if current.iter().any(|id| !stale.contains(id)) {
                return;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                tracing::warn!(
                    "workspace {workspace}: no fresh surface id within {:?}; tabs may open as top-level windows",
                    SPAWN_GRACE
                );
                return;
            }
            tokio::time::sleep(left.min(wait)).await;
            wait = (wait * 2).min(Duration::from_millis(400));
        }
    }

    async fn restore_autostart_screens(
        &self,
        workspace: &str,
        dir: &Path,
        first: &AutostartTab,
    ) -> Result<Vec<String>, ApiError> {
        let hash = naming::dir_hash(dir);
        let runtime = crate::config::runtime_dir();
        let session = naming::tab_name(workspace, &first.name);
        let argv = first.argv_for(dir, &hash, &runtime);
        self.spawn_workspace_screen(
            workspace,
            &WorkspaceSpawn {
                session: &session,
                tab_name: Some(&first.name),
                icon: Some(&first.name),
                dir: Some(dir),
                argv: &argv,
                extra: &TabExtras::default(),
                host: None,
                mode: None,
            },
        )
        .await?;
        let config = self.config();
        let mut errors = Vec::new();
        for tab in config.workspace.autostart.iter().skip(1) {
            let session = naming::tab_name(workspace, &tab.name);
            let argv = tab.argv_for(dir, &hash, &runtime);
            if let Err(e) = self
                .create_tab(
                    &Target::local(workspace.to_string()),
                    &session,
                    &tab.name,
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

    pub(super) async fn open_detached_workspace(
        &self,
        workspace: &str,
        dir: &Path,
        argv: &[String],
        explicit_cmd: bool,
    ) -> Result<(bool, Vec<String>, Vec<String>), ApiError> {
        let _serialized = self.tab_launcher.slot().await;
        let _ = tokio::time::timeout(REQUEST_RELIST_WITHIN, self.refresh_local()).await;
        let members = self
            .table
            .with(|table| self.workspace_members(table, workspace))
            .await;
        let existing = !members.is_empty();
        if existing {
            return Ok((true, member_names(&members), Vec::new()));
        }
        self.mark_spawned(workspace).await;
        let config = self.config();
        let plan = if explicit_cmd {
            RestorePlan::Launcher { dir }
        } else {
            restore_plan(workspace, &members, Some(dir), &config.workspace.autostart)?
        };
        match plan {
            RestorePlan::Members => Ok((existing, member_names(&members), Vec::new())),
            RestorePlan::Autostart { dir, .. } => {
                let hash = naming::dir_hash(dir);
                let runtime = crate::config::runtime_dir();
                let mut created = Vec::new();
                let mut errors = Vec::new();
                for (index, tab) in config.workspace.autostart.iter().enumerate() {
                    let session = naming::tab_name(workspace, &tab.name);
                    let command = tab.argv_for(dir, &hash, &runtime);
                    let labels = vec![
                        ("kind".to_string(), "tab".to_string()),
                        ("tab".to_string(), naming::argv_hash(&command)),
                        ("workspace".to_string(), naming::slug(workspace)),
                    ];
                    let mut env = env_for(&session, Some(workspace), SessionKind::Tab);
                    env.extend(self.port_env(&session).await?);
                    match self
                        .launch_detached(&session, &tab.name, Some(dir), &labels, env, &command)
                        .await
                    {
                        Ok(()) => {
                            self.mark_spawned(&session).await;
                            created.push(session);
                        }
                        Err(error) if index == 0 => return Err(error),
                        Err(error) => errors.push(format!("{session}: {}", error.message)),
                    }
                }
                Ok((existing, created, errors))
            }
            RestorePlan::Launcher { dir } => {
                let display = naming::workspace_display(workspace).to_string();
                let labels = vec![("kind".to_string(), "workspace".to_string())];
                let mut env = env_for(workspace, Some(workspace), SessionKind::Workspace);
                env.extend(self.port_env(workspace).await?);
                self.launch_detached(workspace, &display, Some(dir), &labels, env, argv)
                    .await?;
                Ok((existing, vec![workspace.to_string()], Vec::new()))
            }
        }
    }

    async fn create_detached_tab(
        &self,
        workspace: &Target,
        tab_session: &str,
        display: &str,
        dir: Option<&Path>,
        command: &[String],
        extra: &TabExtras,
    ) -> Result<(), ApiError> {
        if workspace.host.is_some() {
            return Err(no_screen());
        }
        let workspace_name = &workspace.session;
        let members = self
            .table
            .with(|table| self.workspace_members(table, workspace_name))
            .await;
        if members.is_empty() {
            return Err(ApiError::new(
                ErrorCode::NoSession,
                format!(
                    "workspace session {} has no sessions - den open first",
                    workspace.address()
                ),
            ));
        }
        let mut labels = vec![
            ("kind".to_string(), "tab".to_string()),
            ("tab".to_string(), naming::argv_hash(command)),
            ("workspace".to_string(), naming::slug(workspace_name)),
        ];
        labels.extend(extra.labels.iter().cloned());
        let mut env = env_for(tab_session, Some(workspace_name), SessionKind::Tab);
        env.extend(self.port_env(tab_session).await?);
        env.extend(extra.env.iter().cloned());
        self.launch_detached(tab_session, display, dir, &labels, env, command)
            .await?;
        self.mark_spawned(tab_session).await;
        Ok(())
    }

    async fn launch_detached(
        &self,
        session: &str,
        display: &str,
        dir: Option<&Path>,
        labels: &[(String, String)],
        mut env: Vec<(String, String)>,
        argv: &[String],
    ) -> Result<(), ApiError> {
        ensure_socket_parents(argv);
        let token = crate::token::Token::generate();
        env.push(("DEN_LAUNCH".to_string(), token.to_string()));
        self.sessions
            .launch_detached_session(session, dir, &env, labels, argv)
            .await
            .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))?;
        self.journal_append_entry(&crate::journal_entry::JournalEntry::SessionOpened {
            session: session.to_string(),
            origin: "den".to_string(),
            host: None,
            display: Some(display.to_string()),
            mode: None,
        });
        if !self.settle_local(&[(session.to_string(), true)]).await {
            tracing::warn!("detached session {session} is not listed yet");
        }
        Ok(())
    }

    async fn restore_launcher_screen(&self, workspace: &str, dir: &Path) -> Result<(), ApiError> {
        let display = naming::workspace_display(workspace).to_string();
        let command = self.config().launcher.command.argv();
        let mut env = env_for(workspace, Some(workspace), SessionKind::Workspace);
        env.extend(self.port_env(workspace).await?);
        self.launch_session(
            workspace,
            &display,
            Some(dir),
            &[("kind".to_string(), "workspace".to_string())],
            env,
            &command,
            None,
        )
        .await
    }

    pub(super) async fn create_tab(
        &self,
        workspace: &Target,
        tab_session: &str,
        display: &str,
        dir: Option<&Path>,
        command: &[String],
        extra: &TabExtras,
    ) -> Result<(), ApiError> {
        if !self.can_draw() {
            return self
                .create_detached_tab(workspace, tab_session, display, dir, command, extra)
                .await;
        }
        let (extra_env, extra_labels) = (&extra.env, &extra.labels);
        if workspace.host.is_none() {
            ensure_socket_parents(command);
        }
        let workspace_name = &workspace.session;
        let mut screen = None;
        let mut last_err = None;
        for _ in 0..10 {
            let attempt = match &workspace.host {
                None => Ok(self.workspace_screen(workspace_name).await),
                Some(host) => self
                    .host_state
                    .remotes
                    .env_var(
                        host,
                        workspace_name,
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
                        workspace.address()
                    ),
                ));
            }
        };
        tracing::info!(
            "tab target: workspace {} screen {screen}",
            workspace.address()
        );
        // zmx accepts only [a-zA-Z0-9-_.] in a label value and refuses the whole attach
        // otherwise: a tab name with a space would kill the tab instead of drawing it.
        let mut labels = vec![
            ("kind".to_string(), "tab".to_string()),
            ("tab".to_string(), naming::argv_hash(command)),
            ("workspace".to_string(), naming::slug(workspace_name)),
        ];
        labels.extend(extra_labels.iter().cloned());
        let address = Target {
            host: workspace.host.clone(),
            session: tab_session.to_string(),
        }
        .address();
        let owner_class = match &workspace.host {
            Some(host) => self.discover_owner_class(host, tab_session, &screen).await,
            None => Some(crate::naming::screen_class(&address)),
        };
        let Some(owner_class) = owner_class else {
            return Err(ApiError::new(
                ErrorCode::Unsupported,
                format!(
                    "the terminal owner of workspace {} is unknown; open it on a new screen first",
                    workspace.address()
                ),
            ));
        };
        let serialized = self.tab_launcher.slot().await;
        let token = crate::token::Token::generate();
        let mut wrapped = Vec::new();
        let dir = if workspace.host.is_none() { dir } else { None };
        let mut den_env = env_for(tab_session, Some(workspace_name), SessionKind::Tab);
        den_env.push(("DEN_LAUNCH".to_string(), token.to_string()));
        let local_env = workspace.host.is_none();
        if local_env {
            den_env.extend(self.port_env(tab_session).await?);
        }
        wrapped.push("env".to_string());
        if let Some(dir) = dir {
            wrapped.push("-C".to_string());
            wrapped.push(dir.display().to_string());
        }
        if local_env {
            wrapped.extend(env_args(&den_env));
        } else {
            wrapped.push(format!("DEN_LAUNCH={token}"));
        }
        for (key, value) in extra_env {
            wrapped.push(format!("{key}={value}"));
        }
        wrapped.extend(match &workspace.host {
            None => zmx_attach_argv(tab_session, &labels, command, true),
            Some(host) => ssh_attach_argv(host, tab_session, &labels, command),
        });
        let attach = wrapped;
        let session_display = crate::naming::workspace_display(workspace_name);
        let title = self
            .config()
            .tab_title
            .render_title(display, display, session_display)
            .map(|t| crate::token::sanitize(&t));
        let argv = crate::terminal::current().new_tab_argv(
            &owner_class,
            &screen,
            title.as_deref(),
            &attach,
        );
        let env = den_env;
        self.sessions
            .launch("", dir, &env, &argv)
            .await
            .map_err(|e| ApiError::new(ErrorCode::SpawnFailed, e.to_string()))?;
        self.registry.register_launch(&address, token).await;
        drop(serialized);
        if workspace.host.is_none() {
            self.journal_append_entry(&crate::journal_entry::JournalEntry::SessionOpened {
                session: tab_session.to_string(),
                origin: "den".to_string(),
                host: None,
                display: Some(display.to_string()),
                mode: None,
            });
            if !self.settle_local(&[(tab_session.to_string(), true)]).await {
                tracing::warn!("tab {tab_session} is not listed yet");
            }
        }
        self.mark_spawned(
            &Target {
                host: workspace.host.clone(),
                session: tab_session.to_string(),
            }
            .address(),
        )
        .await;
        Ok(())
    }

    pub(super) async fn restore_members(
        &self,
        host: Option<&str>,
        root: &str,
    ) -> (Vec<String>, Vec<String>) {
        let workspace = Target {
            host: host.map(str::to_string),
            session: root.to_string(),
        }
        .address();
        // A workspace drawn on another screen is not ours to restore: the tabs
        // would land on the wrong screen.
        if self.remote_owned(host, root).await {
            tracing::debug!("restore of {workspace} skipped: it lives on another screen");
            return (Vec::new(), Vec::new());
        }
        let Some(_restoring) = self.mark_restoring(&workspace) else {
            tracing::debug!("restore of {workspace} already in flight");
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
                    &Self::tab_argv(display),
                    &TabExtras::default(),
                )
                .await
            {
                errors.push(format!("{member}: {}", e.message));
            }
        }
        (members, errors)
    }

    pub(super) async fn focus_or_reopen(&self, target: &Target) -> Result<(), ApiError> {
        if !self.can_draw() {
            return Err(no_screen());
        }
        match target.session.split_once(':') {
            Some((root, tab)) => self.focus_or_open_tab(target, root, tab).await,
            None => self.focus_screen(target).await,
        }
    }

    async fn focus_or_open_tab(
        &self,
        target: &Target,
        root: &str,
        tab: &str,
    ) -> Result<(), ApiError> {
        let root_target = Target {
            host: target.host.clone(),
            session: root.to_string(),
        };
        if self.session_attached(target).await {
            self.focus_screen(&root_target).await?;
            if target.host.is_none() {
                self.present_tab(&target.session).await;
            }
            return Ok(());
        }
        let cwd = self.table_cwd_of(target, root).await;
        let command = Self::tab_argv(tab);
        self.create_tab(
            &root_target,
            &target.session,
            tab,
            cwd.as_deref().map(Path::new),
            &command,
            &TabExtras::default(),
        )
        .await
    }

    async fn focus_screen(&self, target: &Target) -> Result<(), ApiError> {
        let address = target.address();
        if target.host.is_none() {
            self.correlate_launches().await;
        }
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
                    self.restore_workspace(&target.session, None).await?;
                    return Ok(());
                }
                if self.session_attached(target).await
                    && target.host.is_none()
                    && self.present_tab(&target.session).await
                {
                    tracing::debug!("focus {address}: untracked screen, presented live screen");
                    return Ok(());
                }
                tracing::debug!("focus {address}: no live screen, reattaching");
                self.attach_screen(target).await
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
                            SessionTarget::Ssh | SessionTarget::NewWorkspace(_)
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
            .map(|screens| screens.iter().any(|w| w.id == id && w.focused))
            .unwrap_or(false)
    }

    pub(super) async fn wait_focus_verified(&self, id: ScreenId) -> bool {
        // niri emits no focus event for a no-op (screen already focused), so the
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

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn launch_session(
        &self,
        session: &str,
        display: &str,
        dir: Option<&Path>,
        labels: &[(String, String)],
        env: Vec<(String, String)>,
        argv: &[String],
        identity: Option<ScreenIdentity<'_>>,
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
        self.launch_screen(ScreenSpawn {
            address: session,
            display,
            icon: Some(&program),
            dir,
            env: &env,
            command: &command,
            kind: ScreenKind::Own { session },
            identity,
        })
        .await
    }
}
