//! The requests that touch one thing: send, capture, env, the directory scan
//! and the config reload.

use super::super::support::{remote_error, scan_dirs};
use super::super::*;
use den_protocol::CaptureFormat;
use den_protocol::reply::{CaptureReply, ConfigReloadReply, DirsReply, EnvReply, SendReply};

pub(super) async fn send<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    session: String,
    text: Option<String>,
) -> Result<Reply, ApiError> {
    let target = daemon.resolve(&session).await?;
    let text = text.unwrap_or_default();
    match &target.host {
        None => {
            daemon
                .sessions
                .send(&target.session, &text)
                .await
                .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?;
        }
        Some(host) => {
            daemon
                .host_state
                .remotes
                .send(host, &target.session, &text)
                .await
                .map_err(remote_error)?;
        }
    }
    Ok(Reply::ok(SendReply { sent: true }))
}

pub(super) async fn capture<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    session: String,
    screen: bool,
    format: CaptureFormat,
) -> Result<Reply, ApiError> {
    let target = daemon.resolve(&session).await?;
    let output = match &target.host {
        None => daemon
            .sessions
            .capture(&target.session, screen, format)
            .await
            .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?,
        Some(host) => daemon
            .host_state
            .remotes
            .capture(host, &target.session, screen, format)
            .await
            .map_err(remote_error)?,
    };
    Ok(Reply::ok(CaptureReply { capture: output }))
}

pub(super) async fn env<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    session: String,
    key: String,
) -> Result<Reply, ApiError> {
    let target = daemon.resolve(&session).await?;
    if target.host.is_some() {
        return Err(ApiError::new(
            ErrorCode::Unsupported,
            "remote env reads are post-v1 - use the poll table",
        ));
    }
    let value = daemon
        .sessions
        .env_var(&target.session, &key)
        .await
        .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?;
    Ok(Reply::ok(EnvReply { value }))
}

/// `den events` needs the connection itself: `serve` hands it to the stream.
pub(super) fn events_not_a_request() -> Result<Reply, ApiError> {
    Err(ApiError::new(
        ErrorCode::Unsupported,
        "events requires a dedicated connection (serve handles it)",
    ))
}

pub(super) async fn dirs() -> Result<Reply, ApiError> {
    let dirs = scan_dirs().await;
    Ok(Reply::ok(DirsReply { dirs }))
}

pub(super) async fn config_reload<S: Sessions + 'static>(
    daemon: &Daemon<S>,
) -> Result<Reply, ApiError> {
    let notes = daemon.reload_config()?;
    Ok(Reply::ok(ConfigReloadReply {
        path: daemon.config_path.display().to_string(),
        notes,
    }))
}
