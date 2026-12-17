//! Request dispatch: one call per protocol operation.

use super::support::{check_host, local_dir, remote_error, scan_dirs};
use super::*;

mod list;

/// Who a request speaks for. `Deferred` is a request made from a session a
/// client screen shows: it must not take its own project away from that
/// screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ownership {
    Own,
    Deferred,
}

impl<S: Sessions + 'static> Daemon<S> {
    pub(super) async fn dispatch(
        &self,
        request: Request,
        ownership: Ownership,
    ) -> Result<Reply, ApiError> {
        let takeover = ownership == Ownership::Own;
        match request {
            Request::List { kind, host } => list::run(self, kind, host).await,
            Request::Focus { session } => {
                let target = match self.resolve(&session).await {
                    Ok(target) => target,
                    Err(e) => match self.tools_only_project(&session).await {
                        Some(target) => target,
                        None => return Err(e),
                    },
                };
                if let Some(host) = &target.host
                    && self.is_remote_driven(host).await
                    && !self.host_has_session(host, &target.session).await
                {
                    return self.open_remote_from_panel(host, &target.session).await;
                }
                if takeover
                    && let Some(host) = &target.host
                    && self.is_remote_driven(host).await
                {
                    let root = target.session.split(':').next().unwrap_or(&target.session);
                    return self.open_remote_from_panel(host, root).await;
                }
                if takeover && target.host.is_none() {
                    // Showing a session here that a client screen views is
                    // opening it here: last opener owns.
                    let root = target.session.split(':').next().unwrap_or(&target.session);
                    if self.has_viewers(root).await {
                        self.take_back(root).await;
                    }
                }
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
            Request::Open {
                dir,
                cmd,
                attach,
                mode,
                reopen,
            } => {
                let _ = reopen;
                let Some(dir) = dir else {
                    return Err(ApiError::new(ErrorCode::Io, "open requires a directory"));
                };
                let argv: Vec<String> = if cmd.is_empty() {
                    self.config().launcher.command.words()
                } else {
                    cmd.clone()
                };
                let explicit_cmd = !cmd.is_empty();
                if let Some(remote) = self.resolve_remote_dir(&dir).await? {
                    let host = remote.host;
                    let remote_path = remote.path;
                    let remote_home = remote.home.clone().map(PathBuf::from);
                    let path = PathBuf::from(&remote_path);
                    let name = naming::project_name_in(
                        &path,
                        remote_home.as_deref(),
                        remote.machine.as_deref(),
                    );
                    let registered = self.host_state.hosts.read().await.contains(&host);
                    let mode = self.mode_for(&host, mode).await;
                    if mode == den_protocol::config::HostMode::Ssh && !registered {
                        return Err(ApiError::new(
                            ErrorCode::NotProvisioned,
                            format!(
                                "host {host} is not registered: den would have to write there, so \
                                 it can only mount it - `den open {host}:{remote_path} --mode mount`, \
                                 or `den host add {host}` if that machine is yours"
                            ),
                        ));
                    }
                    let display = path
                        .file_name()
                        .map(|d| d.to_string_lossy().to_string())
                        .unwrap_or_else(|| name.clone());
                    if mode == den_protocol::config::HostMode::Mount {
                        return self
                            .open_mounted_project(
                                &host,
                                &name,
                                &remote_path,
                                &argv,
                                explicit_cmd,
                                reopen,
                            )
                            .await;
                    }
                    let target = Target {
                        host: Some(host.clone()),
                        session: name.clone(),
                    };
                    if self.host_has_session(&host, &name).await {
                        if let Err(e) = self.host_state.remotes.claim(&host, &name).await {
                            tracing::warn!("claim {name} on {host}: {}", e.message());
                        }
                        self.focus_or_reopen(&target).await?;
                        return Ok(Reply::ok(serde_json::json!({
                            "session": target.address(),
                            "existing": true,
                            "mode": mode.as_str(),
                        })));
                    }
                    if reopen {
                        self.kill_project_sessions(&host, &name).await?;
                    }
                    self.launch_remote_window(&host, &name, &display, Some(&remote_path), &argv)
                        .await?;
                    return Ok(Reply::ok(serde_json::json!({
                        "session": target.address(),
                        "existing": false,
                        "mode": mode.as_str(),
                    })));
                }
                let path = local_dir(&dir)?;
                let name = naming::project_name(&path);
                if takeover {
                    self.take_back(&name).await;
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
                                    format!("tool={}", naming::slug(tool)),
                                    format!("project={}", naming::slug(&name)),
                                ];
                            }
                            (first.name.clone(), labels, argv)
                        }
                        None => match self.config().project.autostart.first() {
                            Some(tool) => (
                                naming::tool_name(&name, &tool.name),
                                vec![
                                    "kind=tool".to_string(),
                                    format!("tool={}", naming::slug(&tool.name)),
                                    format!("project={}", naming::slug(&name)),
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
            Request::Ping => Ok(self.ping()),
            // The socket loop passes the connection's pid; a request that
            // arrives some other way has none.
            Request::AttachSession {
                session,
                route,
                client,
            } => self.attach_session(&session, route, client, None).await,
            Request::RemoteArgv {
                host,
                session,
                surface,
                pid,
            } => {
                self.remote_argv(&host, &session, surface.as_deref(), pid)
                    .await
            }
            Request::Routed { from, request } => self.handle_routed(&from, *request).await,
            Request::Claim { project } => {
                remote_driven::check_session_name(&project)?;
                // A fresh open on the client screen: its tabs may attach again.
                self.taken_back.lock().await.remove(&project);
                self.claim_local_window(&project).await;
                Ok(Reply::ok(serde_json::json!({ "claimed": project })))
            }
            Request::RemoteTabGone { host, session } => {
                check_host(&host)?;
                self.forget_remote_tab(&host, &session);
                Ok(Reply::ok(serde_json::json!({ "forgot": true })))
            }
            Request::OpenRemoteProject {
                host,
                project,
                surface,
            } => {
                self.open_remote_project(&host, &project, surface.as_deref())
                    .await
            }
            Request::Ssh {
                host,
                args,
                plain,
                attach,
            } => {
                check_host(&host)?;
                let name = naming::ssh_name(&host);
                if self.host_state.hosts.read().await.contains(&host) {
                    if !plain && let Some(reply) = self.den_mode_reply(&host).await {
                        return Ok(reply);
                    }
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
                    self.launch_remote_window(&host, &name, &host_label, None, &[])
                        .await?;
                    return Ok(Reply::ok(serde_json::json!({
                        "session": target.address(),
                        "existing": false
                    })));
                }
                let existing = self.exists(&name).await;
                if existing && !attach {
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
                // Only a registered host can be driven; say what a plain
                // shell here still gets you, and where files come from.
                let hint = format!(
                    "{host} is not registered: a plain `ssh` inside a zmx session, so it \
                     survives the window. `den host add {host}` adds projects and tabs on this \
                     screen; `den open {host}:<path>` mounts files instead"
                );
                if attach {
                    let attach_labels = if existing {
                        Vec::new()
                    } else {
                        vec!["kind=ssh".to_string(), format!("host={host_label}")]
                    };
                    let attach_argv = if existing { Vec::new() } else { argv };
                    return Ok(Reply::ok(serde_json::json!({
                        "session": name,
                        "existing": existing,
                        "attach": {
                            "session": name,
                            "labels": attach_labels,
                            "argv": attach_argv,
                            "env": env_args(&env),
                        },
                        "hint": hint,
                    })));
                }
                self.launch_session(&name, &host_label, None, &labels, env, &argv)
                    .await?;
                Ok(Reply::ok(serde_json::json!({
                    "session": name,
                    "existing": false,
                    "hint": hint,
                })))
            }
            Request::Kill {
                sessions, project, ..
            } => {
                let mut targets = Vec::new();
                for session in &sessions {
                    match self.resolve(session).await {
                        Ok(target) => targets.push(target),
                        Err(e) if project => match self.tools_only_project(session).await {
                            Some(target) => targets.push(target),
                            None => return Err(e),
                        },
                        Err(e) => return Err(e),
                    }
                }
                // The window registry is keyed by project; a project whose
                // tabs are all tools has no zmx session of its own, so it is
                // not among the expanded targets. Its entry goes too.
                let roots = targets.clone();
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
                    let gone: Vec<(String, bool)> =
                        local.iter().map(|name| (name.clone(), false)).collect();
                    if !self.settle_local(&gone).await {
                        tracing::warn!("killed sessions are still listed: {local:?}");
                    }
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
                if project {
                    for root in &roots {
                        self.registry.drop_session(&root.address()).await;
                    }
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
                    hosts: {
                        let health: Vec<den_protocol::HostHealth> = self
                            .host_health
                            .lock_or_recover()
                            .values()
                            .cloned()
                            .collect();
                        let mut hosts = Vec::with_capacity(health.len());
                        for mut entry in health {
                            let (path, listening) = self.client_socket_state(&entry.host).await;
                            entry.client_socket = path.map(|p| p.display().to_string());
                            entry.client_socket_bound = listening;
                            hosts.push(entry);
                        }
                        self.fill_mount_states(&mut hosts);
                        hosts
                    },
                };
                Ok(Reply::ok(info))
            }
            Request::HostAdd {
                user_at_host,
                fingerprint,
                zmx,
            } => {
                check_host(&user_at_host)?;
                crate::fsutil::ensure_private_dir(&crate::remote::ssh_cache_dir())
                    .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?;
                let info = self
                    .host_state
                    .remotes
                    .provision(&user_at_host, fingerprint.as_deref(), zmx.as_deref())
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
                self.client_socket(&user_at_host).await;
                Ok(Reply::ok(serde_json::json!({
                    "host": user_at_host,
                    "linger": info.linger,
                    "zmx_pushed": info.zmx_pushed,
                    "zmx_version": info.zmx_version,
                    "zmx_note": info.zmx_note,
                    "terminfo_pushed": info.terminfo_pushed,
                    "warnings": info.warnings,
                    "registered": true,
                })))
            }
            Request::MountPath { target } => {
                let Some(remote) = self.resolve_remote_dir(&target).await? else {
                    return Err(ApiError::new(
                        ErrorCode::InvalidArgument,
                        format!("expected host:path, got {target:?}"),
                    ));
                };
                let point = self.ensure_mount(&remote.host, &remote.path).await?;
                self.keep_mount(&remote.host);
                Ok(Reply::ok(serde_json::json!({
                    "path": point.display().to_string(),
                    "host": remote.host,
                    "mode": "mount",
                })))
            }
            Request::Clipboard { mime, data } => {
                let bytes = self.write_clipboard(&mime, &data).await?;
                Ok(Reply::ok(serde_json::json!({ "bytes": bytes })))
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
                    let address = target.address();
                    Ok(Reply::ok(serde_json::json!({
                        "session": address,
                        "status": self.status.get(&address),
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
                        "remote env reads are post-v1 - use the poll table",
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
                project,
                argv,
                env,
            } => {
                if name.trim().is_empty() || naming::slug(&name).is_empty() {
                    return Err(ApiError::new(
                        ErrorCode::InvalidArgument,
                        "a tool needs a name: den tool <name> <dir> [-- argv]",
                    ));
                }
                let dir =
                    dir.ok_or_else(|| ApiError::new(ErrorCode::Io, "tool requires a directory"))?;
                let path = local_dir(&dir)?;
                let project = match project {
                    Some(project) => self.known_project(&project).await?,
                    None => naming::project_name(&path),
                };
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
                let Some(_creating) = mark(&self.tool_creating, &tool_session) else {
                    return Ok(Reply::ok(
                        serde_json::json!({ "session": tool_session, "existing": true }),
                    ));
                };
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
                if takeover && target.host.is_none() {
                    self.take_back(&root).await;
                }
                if takeover
                    && let Some(host) = &target.host
                    && self.is_remote_driven(host).await
                {
                    return self.open_remote_from_panel(host, &root).await;
                }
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
                        self.remount_project(&root).await;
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
