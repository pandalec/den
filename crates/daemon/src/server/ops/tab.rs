//! The tabs: attaching a window, and what a client screen's own tab asks for.

use super::super::support::check_host;
use super::super::*;
use den_protocol::reply::{ClaimReply, RemoteTabGoneReply, SessionFocus};

pub(super) async fn attach<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    session: String,
) -> Result<Reply, ApiError> {
    let target = daemon.resolve(&session).await?;
    daemon.attach_window(&target).await?;
    Ok(Reply::ok(SessionFocus {
        session: target.address(),
        host: target.host,
    }))
}

/// The connection is the `den attach-session` that becomes the `zmx attach`:
/// its pid is how the host can end that attach again, and only the socket
/// loop knows it.
pub(super) async fn attach_session<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    session: String,
    route: Option<String>,
    client: Option<String>,
) -> Result<Reply, ApiError> {
    daemon.attach_session(&session, route, client, None).await
}

pub(super) async fn remote_argv<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    host: String,
    session: String,
    surface: Option<String>,
    pid: Option<u32>,
) -> Result<Reply, ApiError> {
    daemon
        .remote_argv(&host, &session, surface.as_deref(), pid)
        .await
}

pub(super) async fn claim<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    project: String,
) -> Result<Reply, ApiError> {
    remote_driven::check_session_name(&project)?;
    // A fresh open on the client screen: its tabs may attach again.
    daemon.session_routes.lift_taken_back(&project).await;
    daemon.claim_local_window(&project).await;
    Ok(Reply::ok(ClaimReply { claimed: project }))
}

pub(super) async fn remote_tab_gone<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    host: String,
    session: String,
) -> Result<Reply, ApiError> {
    check_host(&host)?;
    daemon.forget_remote_tab(&host, &session);
    Ok(Reply::ok(RemoteTabGoneReply { forgot: true }))
}
