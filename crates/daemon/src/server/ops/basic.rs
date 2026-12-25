use super::super::support::scan_dirs;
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
            daemon.sessions.send(&target.session, &text).await?;
        }
        Some(host) => {
            daemon
                .host_state
                .remotes
                .send(host, &target.session, &text)
                .await?;
        }
    }
    Ok(Reply::ok(SendReply { sent: true }))
}

pub(super) async fn capture<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    session: String,
    visible: bool,
    format: CaptureFormat,
) -> Result<Reply, ApiError> {
    let target = daemon.resolve(&session).await?;
    let output = match &target.host {
        None => {
            daemon
                .sessions
                .capture(&target.session, visible, format)
                .await?
        }
        Some(host) => {
            daemon
                .host_state
                .remotes
                .capture(host, &target.session, visible, format)
                .await?
        }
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
    let value = daemon.sessions.env_var(&target.session, &key).await?;
    Ok(Reply::ok(EnvReply { value }))
}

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

pub(super) fn tools<S: Sessions + 'static>(daemon: &Daemon<S>) -> Result<Reply, ApiError> {
    let mut names: Vec<String> = daemon
        .config()
        .tools
        .iter()
        .map(|tool| tool.name.clone())
        .collect();
    names.sort();
    Ok(Reply::ok(names))
}

pub(super) async fn config_reload<S: Sessions + 'static>(
    daemon: &Daemon<S>,
) -> Result<Reply, ApiError> {
    let notes = daemon.reload_config()?;
    Ok(Reply::ok(ConfigReloadReply {
        path: daemon.config_path().display().to_string(),
        notes,
    }))
}
