use super::super::*;
use super::{Ownership, Route};
use den_protocol::reply::SessionFocus;

pub(super) async fn run<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    session: String,
    ownership: Ownership,
) -> Result<Reply, ApiError> {
    let target = match daemon.resolve(&session).await {
        Ok(target) => target,
        Err(e) => match daemon.tabs_only_workspace(&session).await {
            Some(target) => target,
            None => return Err(e),
        },
    };
    let tab_member = target.host.is_some().then(|| {
        target
            .session
            .split_once(':')
            .map(|(root, _)| (root.to_string(), target.session.clone()))
    });
    match daemon.route_for(&target, ownership).await? {
        Route::RemotePanel { host, session } => {
            if ownership == Ownership::Own
                && let Some(Some((root, member))) = tab_member
            {
                let opened = daemon.open_remote_tab(&host, &root, &member).await?;
                return Ok(Reply::ok(SessionFocus {
                    session: if opened {
                        format!("{host}/{member}")
                    } else {
                        format!("{host}/{session}")
                    },
                    host: Some(host),
                }));
            }
            return daemon.open_remote_from_panel(&host, &session).await;
        }
        Route::ClaimBack { root } => daemon.claim_back(&root).await,
        Route::Local => {}
    }
    daemon.focus_or_reopen(&target).await?;
    Ok(Reply::ok(SessionFocus {
        session: target.address(),
        host: target.host,
    }))
}
