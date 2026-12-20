use den_protocol::{Reply, Request};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;

const REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(660);
const MAX_REPLY_BYTES: usize = 16 << 20;

#[derive(Debug)]
pub struct DaemonDown {
    why: String,
}

impl DaemonDown {
    fn down() -> Self {
        Self {
            why: daemon_down_message(),
        }
    }

    fn why(why: impl Into<String>) -> Self {
        Self { why: why.into() }
    }
}

impl std::fmt::Display for DaemonDown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.why)
    }
}

fn lost(e: &std::io::Error) -> DaemonDown {
    match e.kind() {
        std::io::ErrorKind::BrokenPipe
        | std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::UnexpectedEof => {
            DaemonDown::why("dend stopped while answering - start it again with `den daemon`")
        }
        _ => DaemonDown::why(format!("{}: {e}", daemon_down_message())),
    }
}

fn connect() -> Result<UnixStream, DaemonDown> {
    let path = den_socket::socket_path().map_err(|e| DaemonDown::why(e.to_string()))?;
    match den_socket::check_socket(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(DaemonDown::down()),
        Err(e) => return Err(DaemonDown::why(e.to_string())),
    }
    match UnixStream::connect(&path) {
        Ok(stream) => Ok(stream),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            Err(DaemonDown::down())
        }
        Err(e) => Err(DaemonDown::why(format!(
            "cannot reach dend at {}: {e}",
            path.display()
        ))),
    }
}

pub fn request(request: Request) -> Result<Reply, DaemonDown> {
    request_on(connect()?, request)
}

pub fn request_on(stream: UnixStream, request: Request) -> Result<Reply, DaemonDown> {
    request_within(stream, request, REPLY_TIMEOUT)
}

fn request_within(
    mut stream: UnixStream,
    request: Request,
    timeout: std::time::Duration,
) -> Result<Reply, DaemonDown> {
    let mut payload = serde_json::to_string(&request).expect("request serializes");
    payload.push('\n');
    stream.write_all(payload.as_bytes()).map_err(|e| lost(&e))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| DaemonDown::why(format!("cannot set a reply deadline: {e}")))?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let read = {
        let mut limited = BufReader::new(reader.by_ref().take(MAX_REPLY_BYTES as u64));
        limited.read_line(&mut line)
    };
    match read {
        Ok(0) => {
            return Err(DaemonDown::why(
                "dend closed the connection without answering - it may be restarting",
            ));
        }
        Ok(_) => {}
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            return Err(DaemonDown::why(
                "dend did not answer - it may be wedged; check `den status` on that host",
            ));
        }
        Err(e) => return Err(lost(&e)),
    }
    if line.len() == MAX_REPLY_BYTES && !line.ends_with('\n') {
        return Err(DaemonDown::why("dend sent a reply over the size limit"));
    }
    serde_json::from_str(&line)
        .map_err(|e| DaemonDown::why(format!("dend sent a reply den cannot read: {e}")))
}

pub fn daemon_down_message() -> String {
    "dend not running - start with `den daemon`".to_string()
}

pub fn events_stream(
    since: Option<u64>,
) -> Result<impl Iterator<Item = std::io::Result<String>>, DaemonDown> {
    let mut stream = connect()?;
    let request = serde_json::to_string(&Request::Events { since }).expect("request serializes");
    stream
        .write_all(format!("{request}\n").as_bytes())
        .map_err(|e| lost(&e))?;
    let reader = BufReader::new(stream);
    Ok(reader.lines())
}

pub fn exit_code(reply: &Reply) -> u8 {
    match reply {
        Reply::Err(error) => error.exit_code(),
        _ => 0,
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
        _ => eprintln!("den: unexpected reply from daemon (version mismatch?)"),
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
        let path = dir.join("den.sock");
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
        assert!(DaemonDown::down().to_string().contains("den daemon"));
        let untrusted = DaemonDown::why("refusing /x: it is owned by uid 0");
        assert!(untrusted.to_string().contains("refusing"));
    }

    #[test]
    fn a_socket_that_never_answers_times_out_instead_of_hanging() {
        let dir = std::env::temp_dir().join(format!("den-cli-timeout-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("quiet.sock");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            let (_held, _) = listener.accept().unwrap();
            std::thread::sleep(std::time::Duration::from_secs(2));
        });

        let stream = UnixStream::connect(&path).unwrap();
        let err = request_within(
            stream,
            Request::DaemonStatus,
            std::time::Duration::from_millis(50),
        )
        .expect_err("a silent daemon answered");
        assert!(
            err.to_string().contains("did not answer"),
            "a wedged dend reads as a stopped one: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_daemon_that_hangs_up_mid_request_is_not_reported_as_stopped() {
        let dir = std::env::temp_dir().join(format!("den-cli-hangup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hangup.sock");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            let (_held, _) = listener.accept().unwrap();
        });

        let stream = UnixStream::connect(&path).unwrap();
        let err = request_on(stream, Request::DaemonStatus).expect_err("nobody answered");
        assert!(
            err.to_string().contains("answering"),
            "a daemon that died mid-request reads as a stopped one: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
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
