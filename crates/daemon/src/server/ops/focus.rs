//! `den focus`: show a session that is already open somewhere.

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
        Err(e) => match daemon.tools_only_project(&session).await {
            Some(target) => target,
            None => return Err(e),
        },
    };
    match daemon.route_for(&target, ownership).await {
        Route::RemotePanel { host, session } => {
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
