use crate::client::{exit_code, print_reply, request};
use den_protocol::{Reply, Request};
use std::io::Write;

const ATTACH_READY_ENV: &str = "DEN_ATTACH_READY";
const ATTACH_READY_MARKER: &[u8] = b"DEN_ATTACH_READY_V1:";
const ATTACH_ERROR_PREFIX: &str = "DEN_ATTACH_ERROR_V1 ";

fn emit_attach_ready() -> std::io::Result<()> {
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(ATTACH_READY_MARKER)?;
    stdout.flush()
}

fn emit_attach_error(error: &den_protocol::ApiError) {
    if let Ok(payload) = serde_json::to_string(error) {
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{ATTACH_ERROR_PREFIX}{payload}");
        let _ = stdout.flush();
    }
}

fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

// Mirrors REMOTE_ZMX on the daemon side: a host-add copy installs into
// ~/.local/bin, which the non-interactive ssh PATH may not contain.
fn resolve_zmx(
    path: &std::ffi::OsStr,
    home: Option<&std::path::Path>,
) -> (std::path::PathBuf, Option<std::path::PathBuf>) {
    if let Some(found) = std::env::split_paths(path)
        .map(|dir| dir.join("zmx"))
        .find(|candidate| is_executable(candidate))
    {
        return (found, None);
    }
    if let Some(home) = home {
        let bin = home.join(".local/bin");
        let fallback = bin.join("zmx");
        if is_executable(&fallback) {
            return (fallback, Some(bin));
        }
    }
    (std::path::PathBuf::from("zmx"), None)
}

pub(crate) fn run_attach(attach: &den_protocol::reply::AttachSpec, ready: bool) -> bool {
    use std::os::unix::process::CommandExt;
    let session = &attach.session;
    if session.is_empty() {
        let message = "open attach reply has no session";
        if ready {
            emit_attach_error(&den_protocol::ApiError::new(
                den_protocol::ErrorCode::InvalidArgument,
                message,
            ));
        }
        eprintln!("den: {message}");
        return false;
    }
    let dir = attach.dir.as_deref();
    let labels: Vec<&str> = attach.labels.iter().map(String::as_str).collect();
    let argv = attach.argv.clone();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let (zmx, extra_path) = resolve_zmx(&path, home.as_deref());
    let mut cmd = std::process::Command::new(zmx);
    if let Some(dir) = extra_path {
        let mut paths = vec![dir];
        paths.extend(std::env::split_paths(&path));
        if let Ok(joined) = std::env::join_paths(paths) {
            cmd.env("PATH", joined);
        }
    }
    cmd.arg("attach");
    if !labels.is_empty() {
        cmd.arg("--labels").arg(labels.join(" "));
    }
    cmd.arg(session);
    if !argv.is_empty() {
        cmd.args(["den", "gate", "--"]);
    }
    cmd.args(argv);
    if let Some(dir) = dir {
        cmd.current_dir(dir);
        cmd.env("PWD", dir);
    }
    cmd.env_remove("ZMX_SESSION");
    for var in attach.env.iter().flatten() {
        if let Some((key, value)) = var.split_once('=') {
            cmd.env(key, value);
        }
    }
    // The route is a fact about this connection, not about the session:
    // the session must not carry it into later attaches.
    cmd.env_remove("DEN_ROUTE");
    cmd.env_remove("DEN_ATTACH_READY");
    if ready && let Err(error) = emit_attach_ready() {
        let message = format!("open: could not confirm attach readiness: {error}");
        emit_attach_error(&den_protocol::ApiError::new(
            den_protocol::ErrorCode::Io,
            &message,
        ));
        eprintln!("den: {message}");
        return false;
    }
    let err = cmd.exec();
    eprintln!("den: open: could not attach to {session}: {err}");
    false
}

pub(crate) fn run_attach_session(session: &str) -> std::process::ExitCode {
    let (route, client) = route_client();
    run_attach_request(
        Request::AttachSession {
            session: session.to_string(),
            route,
            client,
        },
        false,
    )
}

pub(crate) fn run_attach_existing(session: &str, created: u64, pid: u32) -> std::process::ExitCode {
    let (route, client) = route_client();
    let ready = std::env::var(ATTACH_READY_ENV).is_ok_and(|value| value == "1");
    run_attach_request(
        Request::AttachExisting {
            session: session.to_string(),
            created,
            pid,
            route,
            client,
        },
        ready,
    )
}

fn route_client() -> (Option<String>, Option<String>) {
    let route = std::env::var("DEN_ROUTE").ok().filter(|r| !r.is_empty());
    let client = std::env::var("DEN_CLIENT").ok().filter(|c| !c.is_empty());
    (route, client)
}

fn run_attach_request(req: Request, ready: bool) -> std::process::ExitCode {
    let reply = match request(req) {
        Ok(reply) => reply,
        Err(down) => {
            if ready {
                emit_attach_error(&den_protocol::ApiError::new(
                    den_protocol::ErrorCode::Io,
                    down.to_string(),
                ));
            }
            eprintln!("den: {down}");
            return std::process::ExitCode::FAILURE;
        }
    };
    match &reply {
        Reply::Ok(value) => {
            let attach =
                serde_json::from_value::<den_protocol::reply::SessionAttach>(value.clone());
            match attach {
                Ok(attach) if run_attach(&attach.attach, ready) => std::process::ExitCode::SUCCESS,
                Ok(_) => std::process::ExitCode::FAILURE,
                Err(error) => {
                    let message = format!("invalid attach reply from daemon: {error}");
                    if ready {
                        emit_attach_error(&den_protocol::ApiError::new(
                            den_protocol::ErrorCode::Unsupported,
                            &message,
                        ));
                    }
                    eprintln!("den: {message}");
                    std::process::ExitCode::FAILURE
                }
            }
        }
        Reply::Err(error) => {
            if ready {
                emit_attach_error(error);
            }
            print_reply(&reply, false);
            std::process::ExitCode::from(exit_code(&reply))
        }
        _ => {
            let message = "unexpected reply from daemon (version mismatch?)";
            if ready {
                emit_attach_error(&den_protocol::ApiError::new(
                    den_protocol::ErrorCode::Unsupported,
                    message,
                ));
            }
            eprintln!("den: {message}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Done,
    Retry(std::time::Duration),
    Fail,
}

const CONNECTED_AFTER: std::time::Duration = std::time::Duration::from_secs(7);

const MAX_QUICK_FAILURES: u32 = 12;

#[derive(Default)]
struct Reconnect {
    connected_once: bool,
    quick_failures: u32,
}

impl Reconnect {
    fn next(&mut self, code: Option<i32>, ran: std::time::Duration) -> Step {
        if code != Some(255) {
            return Step::Done;
        }
        if ran >= CONNECTED_AFTER {
            self.connected_once = true;
            self.quick_failures = 0;
        } else {
            self.quick_failures += 1;
        }
        if !self.connected_once || self.quick_failures >= MAX_QUICK_FAILURES {
            return Step::Fail;
        }
        let secs = 1u64 << self.quick_failures.min(4);
        Step::Retry(std::time::Duration::from_secs(secs))
    }
}

fn process_start() -> Option<u64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

pub(crate) fn run_remote_attach(host: &str, session: &str) -> std::process::ExitCode {
    let start = process_start();
    let surface = std::env::var("GHOSTTY_SURFACE_ID")
        .ok()
        .filter(|s| !s.is_empty());
    let mut state = Reconnect::default();
    let mut code = std::process::ExitCode::SUCCESS;
    let mut send_gone = true;
    let color = den_config::Config::path()
        .ok()
        .and_then(|path| den_config::Config::load(&path).ok())
        .and_then(|c| c.remote.color_for(host).map(str::to_string));
    loop {
        if let Some(color) = &color {
            print!("\x1b]11;{color}\x07");
            let _ = std::io::stdout().flush();
        }
        let reply = match request(Request::RemoteArgv {
            host: host.to_string(),
            session: session.to_string(),
            screen: surface.clone(),
            pid: Some(std::process::id()),
        }) {
            Ok(reply) => reply,
            Err(down) => {
                eprintln!("den: {down}");
                return std::process::ExitCode::FAILURE;
            }
        };
        let argv: Vec<String> = match &reply {
            Reply::Ok(value) => {
                match serde_json::from_value::<den_protocol::reply::RemoteArgvReply>(value.clone())
                {
                    Ok(reply) => {
                        if reply.existing {
                            send_gone = false;
                            break;
                        }
                        reply.argv
                    }
                    Err(e) => {
                        eprintln!("den: the daemon sent no ssh command: {e}");
                        return std::process::ExitCode::FAILURE;
                    }
                }
            }
            Reply::Err(_) => {
                print_reply(&reply, false);
                return std::process::ExitCode::from(exit_code(&reply));
            }
            _ => {
                eprintln!("den: unexpected reply from daemon (version mismatch?)");
                return std::process::ExitCode::FAILURE;
            }
        };
        let Some((program, args)) = argv.split_first() else {
            eprintln!("den: the daemon sent no ssh command");
            return std::process::ExitCode::FAILURE;
        };
        let started = std::time::Instant::now();
        let status = std::process::Command::new(program).args(args).status();
        let exit = match &status {
            Ok(status) => status.code(),
            Err(e) => {
                eprintln!("den: cannot run {program}: {e}");
                code = std::process::ExitCode::FAILURE;
                break;
            }
        };
        match state.next(exit, started.elapsed()) {
            Step::Done => break,
            Step::Fail => {
                code = std::process::ExitCode::FAILURE;
                break;
            }
            Step::Retry(wait) => {
                eprintln!(
                    "\r\nden: connection to {host} lost, reconnecting in {}s ...",
                    wait.as_secs()
                );
                std::thread::sleep(wait);
            }
        }
    }
    if color.is_some() {
        print!("\x1b]111\x07");
        let _ = std::io::stdout().flush();
    }
    if send_gone {
        let _ = request(Request::RemoteTabGone {
            host: host.to_string(),
            session: session.to_string(),
            pid: Some(std::process::id()),
            start,
        });
    }
    code
}

#[cfg(test)]
mod tests {

    use std::time::Duration;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("den-attach-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put_file(dir: &std::path::Path, name: &str, executable: bool) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, b"#!/bin/sh\n").unwrap();
        let mode = if executable { 0o755 } else { 0o644 };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn zmx_resolution_prefers_the_path() {
        let path_dir = temp_dir("prefers-path");
        let home = temp_dir("prefers-home");
        let on_path = put_file(&path_dir, "zmx", true);
        put_file(&home.join(".local/bin"), "zmx", true);
        let path = std::env::join_paths([&path_dir]).unwrap();
        let (program, extra) = super::resolve_zmx(&path, Some(&home));
        assert_eq!(program, on_path);
        assert_eq!(extra, None);
        let _ = std::fs::remove_dir_all(path_dir);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn zmx_resolution_falls_back_to_home_local_bin() {
        let path_dir = temp_dir("falls-empty");
        let home = temp_dir("falls-home");
        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let fallback = put_file(&bin, "zmx", true);
        let path = std::env::join_paths([&path_dir]).unwrap();
        let (program, extra) = super::resolve_zmx(&path, Some(&home));
        assert_eq!(program, fallback);
        assert_eq!(extra, Some(bin));
        let _ = std::fs::remove_dir_all(path_dir);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn zmx_resolution_skips_files_that_are_not_executable() {
        let path_dir = temp_dir("skips-path");
        let home = temp_dir("skips-home");
        put_file(&path_dir, "zmx", false);
        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        put_file(&bin, "zmx", false);
        let path = std::env::join_paths([&path_dir]).unwrap();
        let (program, extra) = super::resolve_zmx(&path, Some(&home));
        assert_eq!(program, std::path::PathBuf::from("zmx"));
        assert_eq!(extra, None);
        let _ = std::fs::remove_dir_all(path_dir);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn zmx_resolution_without_a_home_keeps_the_bare_name() {
        let path_dir = temp_dir("nohome");
        let path = std::env::join_paths([&path_dir]).unwrap();
        let (program, extra) = super::resolve_zmx(&path, None);
        assert_eq!(program, std::path::PathBuf::from("zmx"));
        assert_eq!(extra, None);
        let _ = std::fs::remove_dir_all(path_dir);
    }

    #[test]
    fn reconnect_never_retries_a_link_that_never_attached() {
        let mut state = super::Reconnect::default();
        assert_eq!(
            state.next(Some(255), Duration::from_millis(300)),
            super::Step::Fail
        );
    }

    #[test]
    fn reconnect_retries_a_dropped_link_with_backoff_and_gives_up() {
        let mut state = super::Reconnect::default();
        assert_eq!(
            state.next(Some(255), Duration::from_secs(60)),
            super::Step::Retry(Duration::from_secs(1))
        );
        let mut waits = Vec::new();
        let mut last = super::Step::Done;
        for _ in 0..20 {
            last = state.next(Some(255), Duration::from_secs(1));
            match &last {
                super::Step::Retry(wait) => waits.push(wait.as_secs()),
                _ => break,
            }
        }
        assert_eq!(last, super::Step::Fail);
        assert_eq!(waits.len(), 11);
        assert_eq!(waits[..4], [2, 4, 8, 16]);
        assert!(waits[3..].iter().all(|w| *w == 16));
    }

    #[test]
    fn reconnect_treats_any_other_exit_as_the_session_ending() {
        let mut state = super::Reconnect {
            connected_once: true,
            ..Default::default()
        };
        assert_eq!(
            state.next(Some(0), Duration::from_secs(5)),
            super::Step::Done
        );
        assert_eq!(
            state.next(Some(1), Duration::from_secs(5)),
            super::Step::Done
        );
        assert_eq!(state.next(None, Duration::from_secs(5)), super::Step::Done);
    }
}
