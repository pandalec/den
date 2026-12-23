use super::super::resolve::RemoteDir;
use super::super::support::local_dir;
use super::super::*;
use super::Ownership;
use den_protocol::reply::{AttachSpec, OpenReply, SessionAttach, SessionOpened};

pub(super) async fn run<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    dir: Option<String>,
    cmd: Vec<String>,
    attach: bool,
    mode: Option<den_config::HostMode>,
    reopen: bool,
    ownership: Ownership,
) -> Result<Reply, ApiError> {
    let _ = reopen;
    let Some(dir) = dir else {
        return Err(ApiError::new(ErrorCode::Io, "open requires a directory"));
    };
    let argv: Vec<String> = if cmd.is_empty() {
        daemon.config().launcher.command.argv()
    } else {
        cmd.clone()
    };
    let explicit_cmd = !cmd.is_empty();
    match daemon.resolve_remote_dir(&dir).await? {
        Some(remote) => open_on_host(daemon, remote, argv, explicit_cmd, mode, reopen).await,
        None => open_here(daemon, dir, argv, explicit_cmd, attach, ownership).await,
    }
}

pub(super) async fn run_detached<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    dir: Option<String>,
    cmd: Vec<String>,
) -> Result<Reply, ApiError> {
    let Some(dir) = dir else {
        return Err(ApiError::new(ErrorCode::Io, "open requires a directory"));
    };
    let path = local_dir(&dir)?;
    let name = naming::workspace_name(&path);
    let explicit_cmd = !cmd.is_empty();
    let argv = if cmd.is_empty() {
        daemon.config().launcher.command.argv()
    } else {
        cmd
    };
    let (existing, _, errors) = daemon
        .open_detached_workspace(&name, &path, &argv, explicit_cmd)
        .await?;
    for error in &errors {
        tracing::warn!("open {name}: {error}");
    }
    daemon.settle_open_local(&name).await;
    Ok(Reply::ok(SessionOpened::new(&name, existing)))
}

async fn open_on_host<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    remote: RemoteDir,
    argv: Vec<String>,
    explicit_cmd: bool,
    mode: Option<den_config::HostMode>,
    reopen: bool,
) -> Result<Reply, ApiError> {
    let host = remote.host;
    let remote_path = remote.path;
    let remote_home = remote.home.clone().map(PathBuf::from);
    let path = PathBuf::from(&remote_path);
    let name = naming::workspace_name_in(&path, remote_home.as_deref(), remote.machine.as_deref());
    let registered = daemon.host_state.hosts.read().await.contains(&host);
    let mode = daemon.mode_for(&host, mode).await;
    if mode == den_config::HostMode::Ssh && !registered {
        return Err(ApiError::new(
            ErrorCode::NotProvisioned,
            format!(
                "host {host} is not registered: den would have to write there, so \
                     it can only mount it - `den open {host}:{remote_path} --mode mount`, \
                     or `den host add {host}` if that machine is yours"
            ),
        ));
    }
    if mode == den_config::HostMode::Ssh {
        let probe = daemon.probe_host(&host).await.map_err(|error| {
            ApiError::new(
                ErrorCode::UnreachableHost,
                format!("{host} does not answer over ssh: {}", error.message),
            )
        })?;
        let Some(probe) = probe else {
            return Err(ApiError::new(
                ErrorCode::NotProvisioned,
                format!(
                    "no den answers on {host}; run `den host add {host}` before opening over ssh"
                ),
            ));
        };
        if !probe.speaks_our_protocol() {
            return Err(ApiError::new(
                ErrorCode::Unsupported,
                format!(
                    "{host} runs den protocol {}, this machine requires {}; upgrade the older one before opening over ssh",
                    probe.protocol_range(),
                    den_protocol::PROTOCOL_VERSION
                ),
            ));
        }
        if probe.has_zmx() == Some(false) {
            return Err(ApiError::new(
                ErrorCode::NotProvisioned,
                format!("den on {host} has no zmx; run `den host add {host}` to install it"),
            ));
        }
    }
    let display = path
        .file_name()
        .map(|d| d.to_string_lossy().to_string())
        .unwrap_or_else(|| name.clone());
    if mode == den_config::HostMode::Mount {
        let reply = daemon
            .open_mounted_workspace(&host, &name, &remote_path, &argv, explicit_cmd, reopen)
            .await?;
        daemon.settle_open_local(&name).await;
        return Ok(reply);
    }
    let target = Target {
        host: Some(host.clone()),
        session: name.clone(),
    };
    if reopen {
        // Under `--reopen` the reuse below is skipped: the host's table may still list
        // the session just ended, and "already open" would show the caller a dead one.
        let home = remote_home.as_deref().and_then(|p| p.to_str());
        daemon.retire_mirror(&host, &remote_path, home).await;
        daemon.kill_workspace_sessions(&host, &name).await?;
    }
    if !reopen && daemon.host_has_session(&host, &name).await {
        if let Err(e) = daemon.host_state.remotes.claim(&host, &name).await {
            tracing::warn!("claim {name} on {host}: {}", e.message());
        }
        daemon.focus_or_reopen(&target).await?;
        daemon.session_routes.mark_opened(&host, &name);
        return Ok(Reply::ok(OpenReply {
            session: target.address(),
            existing: true,
            mode: Some(mode.as_str().to_string()),
            path: None,
        }));
    }
    daemon
        .launch_remote_screen(&host, &name, &display, Some(&remote_path), &argv)
        .await?;
    daemon.session_routes.mark_opened(&host, &name);
    daemon.settle_open_host(&host, &name).await;
    Ok(Reply::ok(OpenReply {
        session: target.address(),
        existing: false,
        mode: Some(mode.as_str().to_string()),
        path: None,
    }))
}

async fn open_here<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    dir: String,
    argv: Vec<String>,
    explicit_cmd: bool,
    attach: bool,
    ownership: Ownership,
) -> Result<Reply, ApiError> {
    let path = local_dir(&dir)?;
    let name = naming::workspace_name(&path);
    if daemon.claims_back(&name, ownership).await {
        daemon.claim_back(&name).await;
    }
    let alive = daemon.screen_alive(&name).await;
    if alive == Some(true) {
        daemon.focus_or_reopen(&Target::local(name.clone())).await?;
        return Ok(Reply::ok(SessionOpened::new(&name, true)));
    }
    let members = daemon
        .table
        .with(|table| daemon.workspace_members(table, &name))
        .await;
    if let Some(member) = members.iter().find(|m| daemon.is_attached(m))
        && daemon.present_tab(&member.name).await
    {
        return Ok(Reply::ok(SessionOpened::new(&name, true)));
    }
    if attach {
        return attach_first_member(daemon, &path, &name, dir, &members, argv).await;
    }
    let existing = !members.is_empty();
    if !daemon.can_draw() {
        let (existing, _, errors) = daemon
            .open_detached_workspace(&name, &path, &argv, explicit_cmd)
            .await?;
        for error in &errors {
            tracing::warn!("open {name}: {error}");
        }
        daemon.settle_open_local(&name).await;
        return Ok(Reply::ok(SessionOpened::new(&name, existing)));
    }
    if !existing && explicit_cmd {
        let display = path
            .file_name()
            .map(|d| d.to_string_lossy().to_string())
            .unwrap_or_else(|| name.clone());
        let mut env = env_for(&name, Some(&name), SessionKind::Workspace);
        env.extend(daemon.port_env(&name).await?);
        daemon
            .launch_session(
                &name,
                &display,
                Some(&path),
                &[("kind".to_string(), "workspace".to_string())],
                env,
                &argv,
                None,
            )
            .await?;
        daemon.settle_open_local(&name).await;
        return Ok(Reply::ok(SessionOpened::new(&name, false)));
    }
    let dir_arg = Some(path.as_path());
    let (_, errors) = daemon.restore_workspace(&name, dir_arg).await?;
    for error in &errors {
        tracing::warn!("open {name}: {error}");
    }
    daemon.settle_open_local(&name).await;
    Ok(Reply::ok(SessionOpened::new(&name, existing)))
}

async fn attach_first_member<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    path: &Path,
    name: &str,
    dir: String,
    members: &[ZmxSession],
    argv: Vec<String>,
) -> Result<Reply, ApiError> {
    let hash = naming::dir_hash(path);
    let identities = daemon.journal_identities().await;
    let first_tab = |first: &ZmxSession| {
        (naming::classify(&first.name, &first.labels, &first.cmd) == SessionKind::Tab)
            .then(|| naming::tab_display(&first.name, &first.labels, identities.get(&first.name)))
            .flatten()
    };
    let (session, labels, argv) = match members.first() {
        Some(first) => {
            let tab = first_tab(first);
            let argv = tab
                .as_deref()
                .map(Daemon::<S>::tab_argv)
                .unwrap_or_default();
            let mut labels = vec!["kind=workspace".to_string()];
            if tab.is_some() {
                labels = vec![
                    "kind=tab".to_string(),
                    format!("tab={}", naming::argv_hash(&argv)),
                    format!("workspace={}", naming::slug(name)),
                ];
            }
            (first.name.to_string(), labels, argv)
        }
        None => match daemon.config().workspace.autostart.first() {
            Some(tab) => {
                let argv = tab.argv_for(path, &hash, &crate::config::runtime_dir());
                (
                    naming::tab_name(name, &tab.name),
                    vec![
                        "kind=tab".to_string(),
                        format!("tab={}", naming::argv_hash(&argv)),
                        format!("workspace={}", naming::slug(name)),
                    ],
                    argv,
                )
            }
            None => (name.to_string(), vec!["kind=workspace".to_string()], argv),
        },
    };
    let token = daemon.registry.launch(name).await?;
    Ok(Reply::ok(SessionAttach {
        session: session.clone(),
        existing: !members.is_empty(),
        hint: None,
        attach: AttachSpec {
            session,
            dir: Some(dir),
            labels,
            argv,
            env: Some(vec![format!("DEN_LAUNCH={token}")]),
            title: None,
        },
    }))
}
