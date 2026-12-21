use super::super::*;
use den_protocol::reply::PortReply;

use super::super::port_forwards::local_port;

pub(super) async fn run<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    target: String,
) -> Result<Reply, ApiError> {
    let Some((host, remote)) = parse_target(&target) else {
        return Err(ApiError::new(
            ErrorCode::InvalidArgument,
            format!("expected host:port, got {target:?}"),
        ));
    };
    let local = local_port(&format!("{host}:{remote}"));
    daemon
        .ensure_forward(&host, local, remote)
        .await
        .map_err(|message| {
            ApiError::new(
                ErrorCode::UnreachableHost,
                format!("port {target}: host {host} unreachable: {message}"),
            )
        })?;
    Ok(Reply::ok(PortReply {
        local: format!("127.0.0.1:{local}"),
    }))
}

fn parse_target(target: &str) -> Option<(String, u16)> {
    let (host, port) = target.rsplit_once(':')?;
    if host.is_empty() {
        return None;
    }
    let remote: u16 = port.parse().ok()?;
    if remote == 0 {
        return None;
    }
    Some((host.to_string(), remote))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_parsing() {
        assert_eq!(
            parse_target("server:5432"),
            Some(("server".to_string(), 5432))
        );
        assert_eq!(
            parse_target("user@host:22"),
            Some(("user@host".to_string(), 22))
        );
        assert_eq!(parse_target("server"), None);
        assert_eq!(parse_target(":5432"), None);
        assert_eq!(parse_target("server:0"), None);
        assert_eq!(parse_target("server:70000"), None);
        assert_eq!(parse_target("server:abc"), None);
    }
}
