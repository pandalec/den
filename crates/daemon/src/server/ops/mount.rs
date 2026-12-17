//! `den path`: mount a remote directory here and print where it landed.

use super::super::*;
use den_protocol::reply::MountPathReply;

pub(super) async fn path<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    target: String,
) -> Result<Reply, ApiError> {
    let Some(remote) = daemon.resolve_remote_dir(&target).await? else {
        return Err(ApiError::new(
            ErrorCode::InvalidArgument,
            format!("expected host:path, got {target:?}"),
        ));
    };
    let point = daemon.ensure_mount(&remote.host, &remote.path).await?;
    daemon.keep_mount(&remote.host);
    Ok(Reply::ok(MountPathReply {
        path: point.display().to_string(),
        host: remote.host,
        mode: "mount".to_string(),
    }))
}
