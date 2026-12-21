use super::super::support::check_host;
use super::super::*;
use den_protocol::reply::{AttachSpec, SessionAttach, SessionOpened};

pub(super) async fn run<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    host: String,
    args: Vec<String>,
    plain: bool,
    attach: bool,
) -> Result<Reply, ApiError> {
    check_host(&host)?;
    let name = naming::ssh_name(&host);
    let registered = daemon.host_state.hosts.read().await.contains(&host);
    let probe = match registered {
        true => Some(daemon.probe_host(&host).await),
        false => None,
    };
    if let Some(Err(error)) = &probe {
        return Err(ApiError::new(
            ErrorCode::UnreachableHost,
            format!("{host} does not answer over ssh: {}", error.message),
        ));
    }
    // A registered host is driven only when its den speaks this protocol; anything
    // else is a plain ssh shell - saying why beats a tab that dies with `env: ...`.
    let shell_only = match &probe {
        Some(Ok(Some(den))) if den.speaks_our_protocol() && den.has_zmx() != Some(false) => None,
        Some(Ok(Some(den))) if den.speaks_our_protocol() => Some(format!(
            "den on {host} has no zmx, so a tab there would not survive its screen: `den host \
             add {host}` installs it. This shell is a plain ssh, wrapped in zmx so it survives \
             the screen"
        )),
        Some(Ok(Some(den))) => Some(format!(
            "{host} runs den with protocol {}, this machine {}: upgrade the older one. That \
             den can still {}; this shell is a plain ssh, wrapped in zmx so it survives the \
             screen",
            den.protocol_range(),
            den_protocol::PROTOCOL_VERSION,
            den.capabilities_summary()
        )),
        Some(Ok(None)) => Some(format!(
            "no den on {host}: `den host add {host}` installs it. This shell is a plain ssh, \
             wrapped in zmx so it survives the screen"
        )),
        _ => None,
    };
    if registered && !plain && shell_only.is_none() {
        if let Some(reply) = daemon.den_mode_reply(&host).await {
            return Ok(reply);
        }
        let target = Target {
            host: Some(host.clone()),
            session: name.clone(),
        };
        if daemon.host_has_session(&host, &name).await {
            daemon.focus_or_reopen(&target).await?;
            return Ok(Reply::ok(SessionOpened::new(target.address(), true)));
        }
        let host_label = naming::slug(&host);
        daemon
            .launch_remote_screen(&host, &name, &host_label, None, &[])
            .await?;
        return Ok(Reply::ok(SessionOpened::new(target.address(), false)));
    }
    let existing = daemon.exists(&name).await;
    if existing && !attach {
        daemon.focus_or_reopen(&Target::local(name.clone())).await?;
        return Ok(Reply::ok(SessionOpened::new(&name, true)));
    }
    let mut argv = vec!["ssh".to_string(), host.clone()];
    argv.extend(args);
    let mut env = env_for(&name, None, SessionKind::Ssh);
    env.extend(daemon.port_env(&name).await?);
    let host_label = naming::slug(&host);
    let labels = vec![("kind".to_string(), "ssh".to_string())];
    let hint = shell_only.clone().unwrap_or_else(|| {
        format!(
            "{host} is not registered: a plain `ssh` inside a zmx session, so it \
             survives the screen. `den host add {host}` adds workspaces and tabs on this \
             screen; `den open {host}:<path>` mounts files instead"
        )
    });
    if attach {
        let attach_labels = if existing {
            Vec::new()
        } else {
            vec!["kind=ssh".to_string()]
        };
        let attach_argv = if existing { Vec::new() } else { argv };
        return Ok(Reply::ok(SessionAttach {
            session: name.clone(),
            existing,
            hint: Some(hint),
            attach: AttachSpec {
                session: name,
                labels: attach_labels,
                argv: attach_argv,
                env: Some(env_args(&env)),
                ..AttachSpec::default()
            },
        }));
    }
    daemon
        .launch_session(
            &name,
            &host_label,
            None,
            &labels,
            env,
            &argv,
            Some(super::super::screens::ScreenIdentity {
                host: Some(&host),
                display: Some(&host),
                mode: None,
            }),
        )
        .await?;
    Ok(Reply::ok(SessionOpened::new(&name, false).with_hint(hint)))
}
