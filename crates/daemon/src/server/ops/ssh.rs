//! `den ssh`: a shell on a host, or the projects of a host that runs den.

use super::super::support::check_host;
use super::super::*;

pub(super) async fn run<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    host: String,
    args: Vec<String>,
    plain: bool,
    attach: bool,
) -> Result<Reply, ApiError> {
    check_host(&host)?;
    let name = naming::ssh_name(&host);
    if daemon.host_state.hosts.read().await.contains(&host) {
        if !plain && let Some(reply) = daemon.den_mode_reply(&host).await {
            return Ok(reply);
        }
        let target = Target {
            host: Some(host.clone()),
            session: name.clone(),
        };
        if daemon.host_has_session(&host, &name).await {
            daemon.focus_or_reopen(&target).await?;
            return Ok(Reply::ok(serde_json::json!({
                "session": target.address(),
                "existing": true
            })));
        }
        let host_label = naming::slug(&host);
        daemon
            .launch_remote_window(&host, &name, &host_label, None, &[])
            .await?;
        return Ok(Reply::ok(serde_json::json!({
            "session": target.address(),
            "existing": false
        })));
    }
    let existing = daemon.exists(&name).await;
    if existing && !attach {
        daemon.focus_or_reopen(&Target::local(name.clone())).await?;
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
    daemon
        .launch_session(&name, &host_label, None, &labels, env, &argv)
        .await?;
    Ok(Reply::ok(serde_json::json!({
        "session": name,
        "existing": false,
        "hint": hint,
    })))
}
