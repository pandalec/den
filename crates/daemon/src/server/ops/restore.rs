use super::super::*;
use super::{Ownership, Route};
use den_protocol::reply::RestoreReply;

pub(super) async fn run<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    workspace: Option<String>,
    ownership: Ownership,
) -> Result<Reply, ApiError> {
    let Some(workspace) = workspace else {
        return Err(ApiError::new(ErrorCode::Io, "restore requires a workspace"));
    };
    if !daemon.can_draw() {
        return Err(no_screen());
    }
    let target = match daemon.resolve(&workspace).await {
        Ok(target) => target,
        Err(e) => match daemon.tabs_only_workspace(&workspace).await {
            Some(target) => target,
            None => return Err(e),
        },
    };
    let root = target
        .session
        .split(':')
        .next()
        .unwrap_or(&target.session)
        .to_string();
    let root_target = Target {
        host: target.host.clone(),
        session: root.clone(),
    };
    if ownership == Ownership::Own {
        match daemon.route_for(&root_target, ownership).await? {
            Route::RemotePanel { host, session } => {
                return daemon.open_remote_from_panel(&host, &session).await;
            }
            Route::ClaimBack { root } => daemon.claim_back(&root).await,
            Route::Local => {}
        }
    }
    let alive = daemon.screen_alive(&root).await;
    let (restored, errors) = match (&target.host, alive) {
        (None, Some(true)) => {
            daemon.focus_or_reopen(&root_target).await?;
            daemon.restore_members(None, &root).await
        }
        (None, _) => {
            daemon.remount_workspace(&root).await;
            daemon.restore_workspace(&root, None).await?
        }
        (Some(host), _) => {
            daemon.focus_or_reopen(&root_target).await?;
            let (mut members, errors) = daemon.restore_members(Some(host), &root).await;
            for m in members.iter_mut() {
                *m = format!("{host}/{m}");
            }
            (members, errors)
        }
    };
    Ok(Reply::ok(RestoreReply { restored, errors }))
}
