//! `den kill`: end sessions here or on their host, and forget their windows.

use super::super::support::remote_error;
use super::super::*;
use den_protocol::reply::KillReply;

pub(super) async fn run<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    sessions: Vec<String>,
    project: bool,
) -> Result<Reply, ApiError> {
    let mut targets = Vec::new();
    for session in &sessions {
        match daemon.resolve(session).await {
            Ok(target) => targets.push(target),
            Err(e) if project => match daemon.tools_only_project(session).await {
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
        targets = daemon.expand_projects(&targets).await;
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
        daemon
            .sessions
            .kill(&local)
            .await
            .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?;
        let gone: Vec<(String, bool)> = local.iter().map(|name| (name.clone(), false)).collect();
        if !daemon.settle_local(&gone).await {
            tracing::warn!("killed sessions are still listed: {local:?}");
        }
    }
    for (host, names) in &remote {
        daemon
            .host_state
            .remotes
            .kill(host, names)
            .await
            .map_err(remote_error)?;
    }
    for target in &targets {
        daemon.registry.drop_session(&target.address()).await;
    }
    if project {
        for root in &roots {
            daemon.registry.drop_session(&root.address()).await;
        }
    }
    let killed: Vec<String> = targets.iter().map(Target::address).collect();
    Ok(Reply::ok(KillReply { killed }))
}
