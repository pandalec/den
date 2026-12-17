//! The clipboard a tab's ssh forwards into this machine.

use super::super::*;
use den_protocol::reply::ClipboardReply;

pub(super) async fn put<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    mime: String,
    data: String,
) -> Result<Reply, ApiError> {
    let bytes = daemon.write_clipboard(&mime, &data).await?;
    Ok(Reply::ok(ClipboardReply { bytes }))
}
