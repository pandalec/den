//! Request dispatch: one call per protocol operation.

use super::support::{check_host, remote_error, scan_dirs};
use super::*;

mod focus;
mod list;
mod open;
mod restore;
mod tool;

/// Who a request speaks for. `Deferred` is a request made from a session a
/// client screen shows: it must not take its own project away from that
/// screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ownership {
    Own,
    Deferred,
}

/// Where a request belongs: this screen, the panel of the host that drives
/// the session, or - when this screen claims a project a client screen shows
/// - back here.
pub(super) enum Route {
    Local,
    RemotePanel { host: String, session: String },
    TakeBack { root: String },
}

impl<S: Sessions + 'static> Daemon<S> {
    pub(super) async fn dispatch(
        &self,
        request: Request,
        ownership: Ownership,
    ) -> Result<Reply, ApiError> {
        match request {
            Request::List { kind, host } => list::run(self, kind, host).await,
            Request::Focus { session } => focus::run(self, session, ownership).await,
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
            } => open::run(self, dir, cmd, attach, mode, reopen, ownership).await,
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
            } => tool::run(self, name, dir, project, argv, env).await,
            Request::Restore { project } => restore::run(self, project, ownership).await,
            Request::Dirs => {
                let dirs = scan_dirs().await;
                Ok(Reply::ok(serde_json::json!({ "dirs": dirs })))
            }
        }
    }

    /// The one place that decides which screen a request for `target` belongs
    /// to. `focus`, `restore` and `open` used to work this out each on their
    /// own, with slightly different rules.
    pub(super) async fn route_for(&self, target: &Target, ownership: Ownership) -> Route {
        let root = || target.session.split(':').next().unwrap_or(&target.session);
        if let Some(host) = &target.host
            && self.is_remote_driven(host).await
        {
            // A host that drives this and has no such session is asked to
            // draw it there; otherwise only a request made on this screen's
            // own behalf may move it.
            if !self.host_has_session(host, &target.session).await {
                return Route::RemotePanel {
                    host: host.clone(),
                    session: target.session.clone(),
                };
            }
            if ownership == Ownership::Own {
                return Route::RemotePanel {
                    host: host.clone(),
                    session: root().to_string(),
                };
            }
        }
        if ownership == Ownership::Own && target.host.is_none() && self.has_viewers(root()).await {
            return Route::TakeBack {
                root: root().to_string(),
            };
        }
        Route::Local
    }

    /// Whether this request takes `project` back from a client screen that
    /// shows it: showing it here is opening it here, last opener owns.
    pub(super) async fn takes_back(&self, project: &str, ownership: Ownership) -> bool {
        ownership == Ownership::Own && self.has_viewers(project).await
    }
}
