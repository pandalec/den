use den_protocol::{Reply, Request};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

pub fn socket_path() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    socket_path_in(&runtime)
}

fn socket_path_in(runtime: &std::path::Path) -> PathBuf {
    runtime.join("den.sock")
}

#[derive(Debug)]
pub struct DaemonDown;

pub fn request(request: Request) -> Result<Reply, DaemonDown> {
    let stream = UnixStream::connect(socket_path()).map_err(|_| DaemonDown)?;
    request_on(stream, request)
}

pub fn request_on(mut stream: UnixStream, request: Request) -> Result<Reply, DaemonDown> {
    let mut payload = serde_json::to_string(&request).expect("request serializes");
    payload.push('\n');
    stream
        .write_all(payload.as_bytes())
        .map_err(|_| DaemonDown)?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|_| DaemonDown)?;
    if line.is_empty() {
        return Err(DaemonDown);
    }
    serde_json::from_str(&line).map_err(|_| DaemonDown)
}

pub fn daemon_down_message() -> String {
    "dend not running — start with `den daemon`".to_string()
}

pub fn events_stream(since: Option<u64>) -> Result<impl Iterator<Item = String>, DaemonDown> {
    let mut stream = UnixStream::connect(socket_path()).map_err(|_| DaemonDown)?;
    let request = serde_json::to_string(&Request::Events { since }).expect("request serializes");
    stream
        .write_all(format!("{request}\n").as_bytes())
        .map_err(|_| DaemonDown)?;
    let reader = BufReader::new(stream);
    Ok(reader.lines().map(|l| l.expect("event stream line")))
}

pub fn exit_code(reply: &Reply) -> u8 {
    match reply {
        Reply::Ok(_) => 0,
        Reply::Err(error) => error.exit_code(),
    }
}

pub fn print_reply(reply: &Reply, json: bool) {
    match reply {
        Reply::Ok(value) => {
            if json {
                println!("{}", serde_json::to_string_pretty(value).unwrap());
            } else {
                println!("{}", serde_json::to_string(value).unwrap());
            }
        }
        Reply::Err(error) => {
            eprintln!("den: {}", error.message);
            if !error.matches.is_empty() {
                eprintln!("  matches: {}", error.matches.join(", "));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use den_protocol::{ApiError, ErrorCode};
    use std::os::unix::net::{UnixListener, UnixStream};

    #[test]
    fn client_round_trips_a_request_over_the_socket() {
        let dir = std::env::temp_dir().join(format!("den-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = socket_path_in(&dir);
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();

        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let request: Request = serde_json::from_str(&line).unwrap();
            assert!(matches!(request, Request::DaemonStatus));
            let reply = Reply::ok(serde_json::json!({ "ok": true }));
            let mut out = serde_json::to_string(&reply).unwrap();
            out.push('\n');
            stream.write_all(out.as_bytes()).unwrap();
        });

        let stream = UnixStream::connect(&path).unwrap();
        let reply = request_on(stream, Request::DaemonStatus).unwrap();
        assert!(matches!(reply, Reply::Ok(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn daemon_down_maps_to_hint() {
        let dir = std::env::temp_dir().join("den-cli-nonexistent-den-test");
        let path = socket_path_in(&dir);
        let stream = UnixStream::connect(&path);
        assert!(stream.is_err());
        assert!(daemon_down_message().contains("den daemon"));
    }

    #[test]
    fn exit_codes_follow_the_contract() {
        assert_eq!(exit_code(&Reply::ok(serde_json::json!({}))), 0);
        assert_eq!(
            exit_code(&Reply::Err(ApiError::new(ErrorCode::NotFound, "x"))),
            1
        );
        assert_eq!(
            exit_code(&Reply::Err(ApiError::new(ErrorCode::UnreachableHost, "x"))),
            2
        );
        assert_eq!(
            exit_code(&Reply::Err(ApiError::ambiguous(vec!["a".into()]))),
            3
        );
    }
}
