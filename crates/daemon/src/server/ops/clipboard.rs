//! The clipboard a tab's ssh forwards into this machine.

use super::super::*;

pub(super) async fn put<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    mime: String,
    data: String,
) -> Result<Reply, ApiError> {
    let bytes = daemon.write_clipboard(&mime, &data).await?;
    Ok(Reply::ok(serde_json::json!({ "bytes": bytes })))
}
