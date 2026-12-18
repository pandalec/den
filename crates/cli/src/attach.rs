use crate::client::{exit_code, print_reply, request};
use den_protocol::{Reply, Request};
use std::io::Write;

pub(crate) fn run_attach(attach: &den_protocol::reply::AttachSpec) -> bool {
    use std::os::unix::process::CommandExt;
    let session = &attach.session;
    if session.is_empty() {
        eprintln!("den: open attach reply has no session");
        return false;
    }
    let dir = attach.dir.as_deref();
    let labels: Vec<&str> = attach.labels.iter().map(String::as_str).collect();
    let argv = attach.argv.clone();
    let mut cmd = std::process::Command::new("zmx");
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
    // The route is a fact about this connection, not about the session:
    // the session must not carry it into later attaches.
    cmd.env_remove("DEN_ROUTE");
    for var in attach.env.iter().flatten() {
        if let Some((key, value)) = var.split_once('=') {
            cmd.env(key, value);
        }
    }
    let err = cmd.exec();
    eprintln!("den: open: could not attach to {session}: {err}");
    false
}

pub(crate) fn run_attach_session(session: &str) -> std::process::ExitCode {
    let route = std::env::var("DEN_ROUTE").ok().filter(|r| !r.is_empty());
    let client = std::env::var("DEN_CLIENT").ok().filter(|c| !c.is_empty());
    let reply = match request(Request::AttachSession {
        session: session.to_string(),
        route,
        client,
    }) {
        Ok(reply) => reply,
        Err(down) => {
            eprintln!("den: {down}");
            return std::process::ExitCode::FAILURE;
        }
    };
    match &reply {
        Reply::Ok(value) => {
            let attach =
                serde_json::from_value::<den_protocol::reply::SessionAttach>(value.clone());
            match attach {
                Ok(attach) if run_attach(&attach.attach) => std::process::ExitCode::SUCCESS,
                _ => std::process::ExitCode::FAILURE,
            }
        }
        Reply::Err(_) => {
            print_reply(&reply, false);
            std::process::ExitCode::from(exit_code(&reply))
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

pub(crate) fn run_remote_attach(host: &str, session: &str) -> std::process::ExitCode {
    let surface = std::env::var("GHOSTTY_SURFACE_ID")
        .ok()
        .filter(|s| !s.is_empty());
    let mut state = Reconnect::default();
    let mut code = std::process::ExitCode::SUCCESS;
    // A bad or missing den.toml only means no color: the tab must still work.
    let color = den_protocol::config::Config::path()
        .ok()
        .and_then(|path| den_protocol::config::Config::load(&path).ok())
        .and_then(|c| c.remote.color_for(host).map(str::to_string));
    loop {
        if let Some(color) = &color {
            // OSC 11: background. Again after each reconnect, a remote
            // program may have reset it.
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
                    Ok(reply) => reply.argv,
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
    let _ = request(Request::RemoteTabGone {
        host: host.to_string(),
        session: session.to_string(),
    });
    code
}

#[cfg(test)]
mod tests {

    use std::time::Duration;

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
