//! `den kill`: end sessions here or on their host, and forget their screens.

use super::super::*;
use den_protocol::reply::KillReply;

pub(super) async fn run<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    sessions: Vec<String>,
    workspace: bool,
) -> Result<Reply, ApiError> {
    let mut targets = Vec::new();
    for session in &sessions {
        match daemon.resolve(session).await {
            Ok(target) => targets.push(target),
            Err(e) if workspace => match daemon.tools_only_project(session).await {
                Some(target) => targets.push(target),
                None => return Err(e),
            },
            Err(e) => return Err(e),
        }
    }
    // The screen registry is keyed by workspace; a workspace whose
    // members are all tabs has no zmx session of its own, so it is
    // not among the expanded targets. Its entry goes too.
    let roots = targets.clone();
    if workspace {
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
        daemon.sessions.kill(&local).await?;
    }
    for (host, names) in &remote {
        daemon.host_state.remotes.kill(host, names).await?;
    }
    for target in &targets {
        daemon.end_session(&target.address(), "den-kill").await;
    }
    if workspace {
        for root in &roots {
            daemon.end_session(&root.address(), "den-kill").await;
        }
    }
    if !local.is_empty() {
        let gone: Vec<(String, bool)> = local.iter().map(|name| (name.clone(), false)).collect();
        if !daemon.settle_local(&gone).await {
            tracing::warn!("killed sessions are still listed: {local:?}");
        }
    }
    let killed: Vec<String> = targets.iter().map(Target::address).collect();
    Ok(Reply::ok(KillReply { killed }))
}
