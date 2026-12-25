use super::super::*;
use den_protocol::ClientRequest;

const OPEN_URL_REPLY_WITHIN: Duration = Duration::from_secs(5);

pub(super) async fn run<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    url: String,
) -> Result<Reply, ApiError> {
    den_protocol::validate_url(&url)
        .map_err(|why| ApiError::new(ErrorCode::InvalidArgument, why))?;
    let request = ClientRequest::OpenUrl { url };
    let mut opened = 0;
    for route in daemon.viewed_routes().await {
        match daemon
            .send_route_raw(&route, &request, OPEN_URL_REPLY_WITHIN)
            .await
        {
            Ok(_) => opened += 1,
            Err(fail) => {
                tracing::debug!("open-url not sent over {route}: {}", fail.reason());
            }
        }
    }
    Ok(Reply::ok(serde_json::json!({ "opened": opened })))
}
