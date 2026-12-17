//! `den restore`: open the tabs of a project again.

use super::super::*;
use super::{Ownership, Route};

pub(super) async fn run<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    project: Option<String>,
    ownership: Ownership,
) -> Result<Reply, ApiError> {
    let Some(project) = project else {
        return Err(ApiError::new(ErrorCode::Io, "restore requires a project"));
    };
    let target = daemon.resolve(&project).await?;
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
        match daemon.route_for(&root_target, ownership).await {
            Route::RemotePanel { host, session } => {
                return daemon.open_remote_from_panel(&host, &session).await;
            }
            Route::TakeBack { root } => daemon.take_back(&root).await,
            Route::Local => {}
        }
    }
    let alive = daemon.registry.alive_query(&root).await;
    let (restored, errors) = match (&target.host, alive) {
        (None, Some(true)) => {
            daemon.focus_or_reopen(&root_target).await?;
            daemon.restore_members(None, &root).await
        }
        (None, _) => {
            daemon.remount_project(&root).await;
            daemon.restore_project(&root, None).await?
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
    Ok(Reply::ok(
        serde_json::json!({ "restored": restored, "errors": errors }),
    ))
}
