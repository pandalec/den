//! `den open`: put a workspace on screen, here or on the host that has it.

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
    mode: Option<den_protocol::config::HostMode>,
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

/// A directory on a host: mount it, reuse the workspace that is there, or open a
/// screen that draws it.
async fn open_on_host<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    remote: RemoteDir,
    argv: Vec<String>,
    explicit_cmd: bool,
    mode: Option<den_protocol::config::HostMode>,
    reopen: bool,
) -> Result<Reply, ApiError> {
    let host = remote.host;
    let remote_path = remote.path;
    let remote_home = remote.home.clone().map(PathBuf::from);
    let path = PathBuf::from(&remote_path);
    let name = naming::project_name_in(&path, remote_home.as_deref(), remote.machine.as_deref());
    let registered = daemon.host_state.hosts.read().await.contains(&host);
    let mode = daemon.mode_for(&host, mode).await;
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
        return daemon
            .open_mounted_project(&host, &name, &remote_path, &argv, explicit_cmd, reopen)
            .await;
    }
    let target = Target {
        host: Some(host.clone()),
        session: name.clone(),
    };
    if reopen {
        // The other mode's workspace is the same work by another path: end it and
        // take its mirror away, or the restore pass brings that mode back. The
        // reuse below is skipped under `--reopen`: the host's table may still
        // list the session that was just ended, and answering "already open"
        // would leave the caller looking at a dead one.
        let home = remote_home.as_deref().and_then(|p| p.to_str());
        daemon.retire_mirror(&host, &remote_path, home).await;
        daemon.kill_project_sessions(&host, &name).await?;
    }
    if !reopen && daemon.host_has_session(&host, &name).await {
        if let Err(e) = daemon.host_state.remotes.claim(&host, &name).await {
            tracing::warn!("claim {name} on {host}: {}", e.message());
        }
        daemon.focus_or_reopen(&target).await?;
        return Ok(Reply::ok(OpenReply {
            session: target.address(),
            existing: true,
            mode: Some(mode.as_str().to_string()),
            path: None,
        }));
    }
    daemon
        .launch_remote_window(&host, &name, &display, Some(&remote_path), &argv)
        .await?;
    Ok(Reply::ok(OpenReply {
        session: target.address(),
        existing: false,
        mode: Some(mode.as_str().to_string()),
        path: None,
    }))
}

/// A directory here: attach it in the caller's terminal, focus what is there,
/// or open the workspace (and its autostart tab).
async fn open_here<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    dir: String,
    argv: Vec<String>,
    explicit_cmd: bool,
    attach: bool,
    ownership: Ownership,
) -> Result<Reply, ApiError> {
    let path = local_dir(&dir)?;
    let name = naming::project_name(&path);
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
        .with(|table| daemon.project_members(table, &name))
        .await;
    if let Some(member) = members.iter().find(|m| daemon.is_attached(m))
        && daemon.present_tool_tab(&member.name).await
    {
        return Ok(Reply::ok(SessionOpened::new(&name, true)));
    }
    if attach {
        return attach_first_member(daemon, &path, &name, dir, &members, argv).await;
    }
    if !daemon.can_draw() {
        return Err(no_screen());
    }
    let existing = !members.is_empty();
    if !existing && explicit_cmd {
        let display = path
            .file_name()
            .map(|d| d.to_string_lossy().to_string())
            .unwrap_or_else(|| name.clone());
        let env = env_for(&name, Some(&name), SessionKind::Workspace);
        daemon
            .launch_session(
                &name,
                &display,
                Some(&path),
                &[("kind".to_string(), "project".to_string())],
                env,
                &argv,
            )
            .await?;
        return Ok(Reply::ok(SessionOpened::new(&name, false)));
    }
    let dir_arg = Some(path.as_path());
    let (_, errors) = daemon.restore_project(&name, dir_arg).await?;
    for error in &errors {
        tracing::warn!("open {name}: {error}");
    }
    Ok(Reply::ok(SessionOpened::new(&name, existing)))
}

/// The tab the caller's own terminal becomes: the workspace's first member,
/// its autostart tab, or the workspace itself, with the title dend finds it by.
async fn attach_first_member<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    path: &Path,
    name: &str,
    dir: String,
    members: &[ZmxSession],
    argv: Vec<String>,
) -> Result<Reply, ApiError> {
    let display = path
        .file_name()
        .map(|d| d.to_string_lossy().to_string())
        .unwrap_or_else(|| name.to_string());
    let hash = naming::dir_hash(path);
    let (session, labels, argv) = match members.first() {
        Some(first) => {
            let argv = naming::label_tab(&first.labels)
                .map(|t| Daemon::<S>::tool_argv(t))
                .unwrap_or_default();
            let mut labels = vec!["kind=project".to_string()];
            if let Some(tool) = naming::label_tab(&first.labels) {
                labels = vec![
                    "kind=tool".to_string(),
                    format!("tool={}", naming::slug(tool)),
                    format!("project={}", naming::slug(name)),
                ];
            }
            (first.name.to_string(), labels, argv)
        }
        None => match daemon.config().workspace.autostart.first() {
            Some(tool) => (
                naming::tool_name(name, &tool.name),
                vec![
                    "kind=tool".to_string(),
                    format!("tool={}", naming::slug(&tool.name)),
                    format!("project={}", naming::slug(name)),
                ],
                tool.argv_for(path, &hash, &crate::config::runtime_dir()),
            ),
            None => (name.to_string(), vec!["kind=project".to_string()], argv),
        },
    };
    let token = daemon.registry.launch(name).await?;
    let icon = match members.first() {
        Some(first) => naming::label_tab(&first.labels)
            .map(str::to_string)
            .or_else(|| naming::program_of(&first.cmd)),
        None => daemon
            .config()
            .workspace
            .autostart
            .first()
            .map(|t| t.name.to_string()),
    };
    let tab = match icon {
        Some(icon) => daemon
            .config()
            .tab_title
            .title_with_icon(&icon, &display)
            .unwrap_or_else(|| display.clone()),
        None => display.clone(),
    };
    let title = crate::token::title_for(&token, &tab);
    Ok(Reply::ok(SessionAttach {
        session: session.clone(),
        existing: !members.is_empty(),
        hint: None,
        attach: AttachSpec {
            session,
            dir: Some(dir),
            labels: naming::both_label_spellings_str(&labels),
            argv,
            env: None,
            title: Some(title),
        },
    }))
}
