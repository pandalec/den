mod args;
mod attach;
mod client;
mod host;
mod pick;
mod render;

use args::{Cli, Command, ConfigCommand, DaemonCommand, HostCommand};
use attach::{run_attach, run_attach_existing, run_attach_session, run_remote_attach};
use clap::{CommandFactory, Parser};
use client::{events_stream, exit_code, print_reply, request};
use den_protocol::{CaptureFormat, Reply, Request};
use host::{run_host_add, run_host_remove, run_host_status};
use pick::{nested_ssh_error, pick, run_pick_workspace, run_ssh_den};
use render::{event_line, list_kind_wire, print_command_output};
use std::io::{IsTerminal, Read, Write};

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    let json = cli.command.wants_json();
    let request = match cli.command.plan(json) {
        Plan::Run(request) => request,
        Plan::Done(code) => return code,
    };
    let reply = match request_with_skew_fallback(request) {
        Ok(reply) => reply,
        Err(down) => {
            eprintln!("den: {down}");
            return std::process::ExitCode::FAILURE;
        }
    };
    cli.command.render(&reply, json)
}

enum Plan {
    Run(Request),
    Done(std::process::ExitCode),
}

fn done(code: std::process::ExitCode) -> Plan {
    Plan::Done(code)
}

fn run_route_bridge(route: &str) -> std::process::ExitCode {
    if std::io::stdin().is_terminal() || std::io::stdout().is_terminal() {
        eprintln!("den: route bridge requires a non-PTY exec stream");
        return std::process::ExitCode::FAILURE;
    }
    match den_route_bridge::run(
        std::path::Path::new(route),
        std::io::stdin(),
        std::io::stdout(),
    ) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("den: route bridge: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn planned(request: Result<Request, String>) -> Plan {
    match request {
        Ok(request) => Plan::Run(request),
        Err(message) => {
            eprintln!("den: {message}");
            done(std::process::ExitCode::FAILURE)
        }
    }
}

impl Command {
    fn wants_json(&self) -> bool {
        matches!(
            self,
            Command::List { json: true, .. }
                | Command::Ping { json: true }
                | Command::Dirs { json: true }
                | Command::Tools { json: true }
                | Command::Status { json: true, .. }
                | Command::Events { json: true, .. }
        )
    }

    fn plan(&self, json: bool) -> Plan {
        match self {
            Command::Completions { shell } => {
                clap_complete::generate(*shell, &mut Cli::command(), "den", &mut std::io::stdout());
                done(std::process::ExitCode::SUCCESS)
            }
            Command::Daemon { command: None } => done(exec_dend()),
            Command::Daemon {
                command: Some(DaemonCommand::Status),
            } => Plan::Run(Request::DaemonStatus),
            Command::Events { since, .. } => done(run_events(*since, json)),
            Command::Host {
                command:
                    HostCommand::Add {
                        user_at_host,
                        fingerprint,
                        zmx,
                    },
            } => done(run_host_add(
                user_at_host,
                fingerprint.as_deref(),
                zmx.as_deref(),
            )),
            Command::Host {
                command: HostCommand::Status { user_at_host, json },
            } => done(run_host_status(user_at_host.as_deref(), *json)),
            Command::Host {
                command:
                    HostCommand::Update {
                        user_at_host,
                        fingerprint,
                        zmx,
                    },
            } => done(run_host_add(
                user_at_host,
                fingerprint.as_deref(),
                zmx.as_deref(),
            )),
            Command::Host {
                command: HostCommand::Remove { user_at_host, keep },
            } => done(run_host_remove(user_at_host, *keep)),
            Command::Host {
                command: HostCommand::Attach { host, session },
            } => done(run_remote_attach(host, session)),
            Command::Gate { cmd } => done(run_gate(cmd)),
            Command::AttachSession { session } => done(run_attach_session(session)),
            Command::AttachExisting {
                session,
                created,
                pid,
            } => done(run_attach_existing(session, *created, *pid)),
            Command::DetachViewer { session, route } => Plan::Run(Request::DetachViewer {
                session: session.clone(),
                route: route.clone(),
            }),
            Command::RouteBridge { route } => done(run_route_bridge(route)),
            Command::PickWorkspace => done(run_pick_workspace()),
            Command::Config {
                command: ConfigCommand::Check { path },
            } => done(run_config_check(path.as_deref())),
            Command::Config {
                command: ConfigCommand::Reload,
            } => Plan::Run(Request::ConfigReload),
            Command::Doctor { json } => done(run_doctor(*json)),
            Command::Ssh { host, args, plain } => {
                if let Some(message) =
                    nested_ssh_error(std::env::var("DEN_SESSION").ok().as_deref())
                {
                    eprintln!("den: {message}");
                    return done(std::process::ExitCode::FAILURE);
                }
                let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
                Plan::Run(Request::Ssh {
                    host: host.clone(),
                    args: args.clone(),
                    plain: *plain || !terminal,
                    attach: terminal,
                })
            }
            Command::Pick => match pick() {
                Ok(Some(request)) => Plan::Run(request),
                Ok(None) => done(std::process::ExitCode::SUCCESS),
                Err(message) => {
                    eprintln!("den: {message}");
                    done(std::process::ExitCode::FAILURE)
                }
            },
            Command::Open {
                dir,
                screen,
                mode,
                reopen,
                cmd,
            } => planned(open_request(
                dir.as_deref(),
                *screen,
                mode.as_deref(),
                *reopen,
                cmd,
            )),
            Command::OpenDetached { dir, cmd } => {
                planned(open_detached_request(dir.as_deref(), cmd))
            }
            Command::Env { session, key } => Plan::Run(Request::Env {
                session: session.clone(),
                key: key.clone(),
            }),
            Command::Tab {
                name,
                dir,
                env,
                argv,
            } => planned(tab_request(name, dir.as_deref(), env, argv)),
            Command::Restore { workspace } => Plan::Run(Request::Restore {
                workspace: workspace.clone(),
            }),
            Command::Focus { session } => Plan::Run(Request::Focus {
                session: session.clone(),
            }),
            Command::Attach { session } => Plan::Run(Request::Attach {
                session: session.clone(),
            }),
            Command::List { kind, host, .. } => {
                planned(list_request(kind.as_deref(), host.as_deref()))
            }
            Command::Kill {
                sessions,
                workspace,
                force,
            } => planned(kill_request(sessions, *workspace, *force)),
            Command::Send { session, text } => planned(send_request(session, text)),
            Command::Clipboard { mime } => planned(clipboard_request(mime, std::io::stdin())),
            Command::OpenUrl { url } => done(run_open_url(url)),
            Command::Capture {
                session,
                visible,
                html,
            } => Plan::Run(Request::Capture {
                session: session.clone(),
                visible: *visible,
                format: if *html {
                    CaptureFormat::Html
                } else {
                    CaptureFormat::Vt
                },
            }),
            Command::Dirs { .. } => Plan::Run(Request::Dirs),
            Command::Tools { .. } => Plan::Run(Request::Tools),
            Command::Status { session, .. } => Plan::Run(Request::Status {
                session: session.clone(),
            }),
            Command::Mount { target } => Plan::Run(Request::Mount {
                target: target.clone(),
            }),
            Command::Port { target } => Plan::Run(Request::Port {
                target: target.clone(),
            }),
            Command::Ping { .. } => Plan::Run(Request::Ping),
            Command::Claim { workspace } => Plan::Run(Request::Claim {
                workspace: workspace.clone(),
            }),
        }
    }

    fn render(&self, reply: &Reply, json: bool) -> std::process::ExitCode {
        if matches!(self, Command::Pick) {
            return std::process::ExitCode::from(exit_code(reply));
        }
        if let Reply::Ok(value) = reply
            && matches!(self, Command::Ssh { .. })
            && value.get("mode").and_then(|m| m.as_str()) == Some("den")
        {
            return match serde_json::from_value::<den_protocol::reply::DenModeReply>(value.clone())
            {
                Ok(reply) => run_ssh_den(&reply),
                Err(_) => {
                    print_reply(&Reply::Ok(value.clone()), false);
                    std::process::ExitCode::FAILURE
                }
            };
        }
        if matches!(self, Command::Open { .. } | Command::Ssh { .. })
            && let Reply::Ok(value) = reply
            && let Ok(attach) =
                serde_json::from_value::<den_protocol::reply::SessionAttach>(value.clone())
        {
            if let Some(hint) = &attach.hint {
                eprintln!("den: {hint}");
            }
            return if run_attach(&attach.attach, false) {
                std::process::ExitCode::SUCCESS
            } else {
                std::process::ExitCode::FAILURE
            };
        }
        print_command_output(self, reply, json);
        std::process::ExitCode::from(exit_code(reply))
    }
}

fn list_request(kind: Option<&str>, host: Option<&str>) -> Result<Request, String> {
    Ok(Request::List {
        kind: kind.map(list_kind_wire).transpose()?,
        host: host.map(str::to_string),
    })
}

fn open_request(
    dir: Option<&str>,
    screen: bool,
    mode: Option<&str>,
    reopen: bool,
    cmd: &[String],
) -> Result<Request, String> {
    let dir = resolve_dir(dir)?;
    let mode = match mode {
        Some(value) => Some(value.parse::<den_config::HostMode>()?),
        None => None,
    };
    Ok(Request::Open {
        dir: Some(dir),
        cmd: cmd.to_vec(),
        attach: !screen && std::io::stdout().is_terminal(),
        mode,
        reopen,
    })
}

fn open_detached_request(dir: Option<&str>, cmd: &[String]) -> Result<Request, String> {
    Ok(Request::OpenDetached {
        dir: Some(resolve_dir(dir)?),
        cmd: cmd.to_vec(),
    })
}

fn tab_request(
    name: &str,
    dir: Option<&str>,
    env: &[String],
    argv: &[String],
) -> Result<Request, String> {
    Ok(Request::Tab {
        name: name.to_string(),
        dir: Some(resolve_dir(dir)?),
        workspace: std::env::var("DEN_WORKSPACE")
            .ok()
            .filter(|w| !w.is_empty()),
        argv: argv.to_vec(),
        env: env.to_vec(),
    })
}

fn kill_request(sessions: &[String], workspace: bool, force: bool) -> Result<Request, String> {
    confirm_kill(sessions, workspace, force)?;
    Ok(Request::Kill {
        sessions: sessions.to_vec(),
        workspace,
        force,
    })
}

fn confirm_kill(sessions: &[String], workspace: bool, force: bool) -> Result<(), String> {
    if force || !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return Ok(());
    }
    let what = sessions.join(", ");
    let scope = if workspace {
        " and every tab session of those workspaces"
    } else {
        ""
    };
    if ask_yes_no(&format!("kill {what}{scope}?"))
        .map_err(|e| format!("cannot read the answer: {e}"))?
    {
        Ok(())
    } else {
        Err("aborted".to_string())
    }
}

fn send_request(session: &str, text: &[String]) -> Result<Request, String> {
    let text = if text.is_empty() {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| e.to_string())?;
        buf
    } else {
        text.join(" ")
    };
    if text.is_empty() {
        return Err("send needs text or stdin".into());
    }
    Ok(Request::Send {
        session: session.to_string(),
        text: Some(text),
    })
}

fn clipboard_request(mime: &str, mut input: impl Read) -> Result<Request, String> {
    let mut data = String::new();
    input
        .read_to_string(&mut data)
        .map_err(|_| "cannot read clipboard data from stdin".to_string())?;
    let data = data.trim();
    if data.is_empty() {
        return Err("clipboard needs base64 image data on stdin".into());
    }
    Ok(Request::Clipboard {
        mime: mime.to_string(),
        data: data.to_string(),
    })
}

fn run_open_url(url: &str) -> std::process::ExitCode {
    if let Err(why) = den_protocol::validate_url(url) {
        eprintln!("den: {why}");
        return std::process::ExitCode::FAILURE;
    }
    match request(Request::OpenUrl {
        url: url.to_string(),
    }) {
        Ok(Reply::Ok(value)) => {
            let opened = value.get("opened").and_then(|n| n.as_u64()).unwrap_or(0);
            if opened >= 1 {
                return std::process::ExitCode::SUCCESS;
            }
        }
        Ok(Reply::Err(error)) => {
            eprintln!("den: {}", error.message);
        }
        _ => {}
    }
    open_url_locally(url)
}

fn open_url_locally(url: &str) -> std::process::ExitCode {
    let spawned = std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    match spawned {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("den: could not open {url} here (xdg-open: {e})");
            std::process::ExitCode::FAILURE
        }
    }
}

fn request_with_skew_fallback(plain: Request) -> Result<Reply, client::DaemonDown> {
    let wrapped = routed(plain.clone(), std::env::var("DEN_SESSION").ok().as_deref());
    if wrapped == plain {
        return request(plain);
    }
    match request(wrapped)? {
        Reply::Err(error) if is_unknown_request(&error) => request(plain),
        reply => Ok(reply),
    }
}

fn is_unknown_request(error: &den_protocol::ApiError) -> bool {
    error.code == den_protocol::ErrorCode::Io && error.message.starts_with("malformed request")
}

fn routed(request: Request, from: Option<&str>) -> Request {
    match (request, from.filter(|f| !f.is_empty())) {
        (
            request @ (Request::Open { .. }
            | Request::Tab { .. }
            | Request::Focus { .. }
            | Request::Restore { .. }),
            Some(from),
        ) => Request::Routed {
            from: from.to_string(),
            request: Box::new(request),
        },
        (request, _) => request,
    }
}

fn run_config_check(path: Option<&std::path::Path>) -> std::process::ExitCode {
    use den_config::Config;
    let path = match path {
        Some(path) => path.to_path_buf(),
        None => match Config::path() {
            Ok(path) => path,
            Err(e) => {
                eprintln!("den: {e}");
                return std::process::ExitCode::FAILURE;
            }
        },
    };
    if !path.exists() {
        println!("{}: not present, defaults apply", path.display());
        return std::process::ExitCode::SUCCESS;
    }
    match Config::load(&path) {
        Ok(_) => {
            println!("{}: ok", path.display());
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("den: {}: {e}", path.display());
            std::process::ExitCode::FAILURE
        }
    }
}

fn run_doctor(json: bool) -> std::process::ExitCode {
    let path = den_journal::journal_path();
    let read = match den_journal::read_journal(&path) {
        Ok(read) => Some(read),
        Err(den_journal::JournalReadError::NotFound(_)) => None,
        Err(e) => {
            eprintln!("den: {}: {e}", path.display());
            return std::process::ExitCode::FAILURE;
        }
    };
    if json {
        let (entries, seq_last, version, torn_tail, present) = match &read {
            Some(read) => (
                read.entries.clone(),
                read.seq_last,
                read.version,
                read.torn_tail,
                true,
            ),
            None => (Vec::new(), 0, den_journal::JOURNAL_VERSION, false, false),
        };
        let observations = den_journal::fold_observations(&entries);
        let dump = serde_json::json!({
            "journal": entries,
            "observations": observations,
            "path": path.display().to_string(),
            "seq_last": seq_last,
            "version": version,
            "torn_tail": torn_tail,
            "present": present,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&dump).unwrap_or_default()
        );
        return std::process::ExitCode::SUCCESS;
    }
    match &read {
        None => println!(
            "{}: no journal yet (a fresh install or an upgrade from before the journal)",
            path.display()
        ),
        Some(read) => {
            println!("journal: {}", path.display());
            if read.entries.is_empty() {
                println!("entries: none");
            } else {
                let boot = read
                    .entries
                    .last()
                    .and_then(|e| e["boot"].as_str())
                    .unwrap_or("-");
                println!(
                    "entries: {} (last seq {}, boot {boot})",
                    read.entries.len(),
                    read.seq_last
                );
            }
            if !read.header {
                println!("note: the file is empty (no header yet)");
            }
            if read.torn_tail {
                println!("note: a torn tail line was skipped (a crash mid-write)");
            }
        }
    }
    std::process::ExitCode::SUCCESS
}

pub(crate) fn ask_yes_no(question: &str) -> std::io::Result<bool> {
    eprint!("{question} [y/N] ");
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes" | "Yes"))
}

fn run_events(since: Option<u64>, json: bool) -> std::process::ExitCode {
    let stream = match events_stream(since) {
        Ok(stream) => stream,
        Err(down) => {
            eprintln!("den: {down}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let mut out = std::io::stdout().lock();
    for line in stream {
        let line = match line {
            Ok(line) => line,
            Err(e) => {
                eprintln!("den: event stream broke: {e}");
                return std::process::ExitCode::FAILURE;
            }
        };
        let text = if json { line } else { event_line(&line) };
        // A closed pipe (`den events | head`) ends the stream quietly.
        if writeln!(out, "{text}").and_then(|()| out.flush()).is_err() {
            return std::process::ExitCode::SUCCESS;
        }
    }
    eprintln!("den: event stream ended (dend stopped)");
    std::process::ExitCode::FAILURE
}

fn exec_dend() -> std::process::ExitCode {
    use std::os::unix::process::CommandExt;
    let err = std::process::Command::new("dend").exec();
    eprintln!("den: could not exec dend: {err}");
    std::process::ExitCode::FAILURE
}

const GATE_FAST_POLLS: u32 = 100;
const GATE_MAX_POLLS: u32 = 250;

fn run_gate(cmd: &[String]) -> std::process::ExitCode {
    use std::os::unix::process::CommandExt;
    if cmd.is_empty() {
        eprintln!("den: gate requires a command after --");
        return std::process::ExitCode::FAILURE;
    }
    if let Ok(session) = std::env::var("ZMX_SESSION")
        && !session.is_empty()
    {
        let mut polls = 0;
        while !session_has_client(&session) {
            polls += 1;
            if polls > GATE_MAX_POLLS {
                eprintln!("den: gate: no client attached to {session} within 60s");
                return std::process::ExitCode::FAILURE;
            }
            let delay = if polls <= GATE_FAST_POLLS { 20 } else { 400 };
            std::thread::sleep(std::time::Duration::from_millis(delay));
        }
    }
    let err = std::process::Command::new(&cmd[0]).args(&cmd[1..]).exec();
    eprintln!("den: gate: could not exec {}: {err}", cmd[0]);
    std::process::ExitCode::FAILURE
}

fn session_has_client(session: &str) -> bool {
    use den_zmx as zmx;
    let Some(path) = zmx::session_socket(session) else {
        return false;
    };
    let Ok(mut stream) = std::os::unix::net::UnixStream::connect(path) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(1000)));
    if stream.write_all(&zmx::header(zmx::TAG_INFO)).is_err() {
        return false;
    }
    let mut header = [0u8; zmx::HEADER_LEN];
    if stream.read_exact(&mut header).is_err() || header[0] != zmx::TAG_INFO {
        return false;
    }
    let len = zmx::payload_len(&header);
    // An Info reply is a few dozen bytes; never allocate what a corrupt
    // header claims.
    if !(8..=64 * 1024).contains(&len) {
        return false;
    }
    let mut payload = vec![0u8; len];
    if stream.read_exact(&mut payload).is_err() {
        return false;
    }
    let mut clients = [0u8; 8];
    clients.copy_from_slice(&payload[..8]);
    u64::from_le_bytes(clients) > 0
}

fn resolve_dir(dir: Option<&str>) -> Result<String, String> {
    let cwd = || std::env::current_dir().map_err(|e| format!("no usable cwd: {e}"));
    let Some(dir) = dir else {
        return Ok(cwd()?.display().to_string());
    };
    let path = std::path::Path::new(dir);
    if path.exists() {
        return std::fs::canonicalize(path)
            .map(|p| p.display().to_string())
            .map_err(|e| format!("{dir}: {e}"));
    }
    if den_protocol::split_remote_dir(dir).is_some() {
        return Ok(dir.to_string());
    }
    let absolute = cwd()?.join(path);
    den_protocol::normalize_dir(&absolute)
        .map(|p| p.display().to_string())
        .ok_or_else(|| format!("cannot resolve directory {dir}"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_parse_failure_counts_as_an_older_daemon() {
        use den_protocol::{ApiError, ErrorCode};
        assert!(super::is_unknown_request(&ApiError::new(
            ErrorCode::Io,
            "malformed request: unknown variant `routed`"
        )));
        assert!(!super::is_unknown_request(&ApiError::new(
            ErrorCode::Io,
            "tab requires a directory"
        )));
        assert!(!super::is_unknown_request(&ApiError::new(
            ErrorCode::NotFound,
            "malformed request"
        )));
    }

    #[test]
    fn screen_actions_name_the_asking_session_and_nothing_else_does() {
        let open = || den_protocol::Request::Open {
            dir: Some("/p".to_string()),
            cmd: vec![],
            attach: false,
            mode: None,
            reopen: false,
        };
        match super::routed(open(), Some("abcd1234-den")) {
            den_protocol::Request::Routed { from, request } => {
                assert_eq!(from, "abcd1234-den");
                assert_eq!(*request, open());
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(super::routed(open(), None), open());
        assert_eq!(super::routed(open(), Some("")), open());
        assert_eq!(
            super::routed(den_protocol::Request::Ping, Some("x")),
            den_protocol::Request::Ping
        );
    }

    use super::resolve_dir;

    #[test]
    fn resolve_dir_makes_relative_dirs_absolute_and_keeps_remote_ones() {
        let cwd = std::fs::canonicalize(std::env::current_dir().unwrap()).unwrap();
        assert_eq!(resolve_dir(Some(".")).unwrap(), cwd.display().to_string());
        assert_eq!(resolve_dir(None).unwrap(), cwd.display().to_string());
        assert_eq!(
            resolve_dir(Some("pandale.de:~/Git/den")).unwrap(),
            "pandale.de:~/Git/den"
        );
        assert_eq!(
            resolve_dir(Some("no/such/./dir/")).unwrap(),
            cwd.join("no/such/dir").display().to_string()
        );
        assert_eq!(resolve_dir(Some("/no/such/den/")).unwrap(), "/no/such/den");
    }

    use super::{Command, ConfigCommand, DaemonCommand, Plan};

    fn planned(command: Command) -> den_protocol::Request {
        match command.plan(false) {
            Plan::Run(request) => request,
            Plan::Done(code) => panic!("expected a request, got exit {:?}", code),
        }
    }

    #[test]
    fn detached_open_is_a_hidden_internal_command_with_an_explicit_wire_request() {
        use clap::{CommandFactory, Parser};
        let cli = super::Cli::try_parse_from([
            "den",
            "open-detached",
            "/p",
            "--",
            "sh",
            "-c",
            "sleep 30",
        ])
        .unwrap();
        assert_eq!(
            planned(cli.command),
            den_protocol::Request::OpenDetached {
                dir: Some("/p".to_string()),
                cmd: vec!["sh".to_string(), "-c".to_string(), "sleep 30".to_string()],
            }
        );
        assert!(
            super::Cli::command()
                .get_subcommands()
                .any(|command| { command.get_name() == "open-detached" && command.is_hide_set() })
        );
    }

    #[test]
    fn clipboard_request_reads_input_and_has_the_explicit_wire_shape() {
        let request = super::clipboard_request(
            "image/png",
            std::io::Cursor::new(b"iVBORw0KGgo=\n".to_vec()),
        )
        .unwrap();
        assert_eq!(
            request,
            den_protocol::Request::Clipboard {
                mime: "image/png".to_string(),
                data: "iVBORw0KGgo=".to_string(),
            }
        );
        assert_eq!(
            serde_json::to_value(request).unwrap(),
            serde_json::json!({
                "op": "clipboard",
                "mime": "image/png",
                "data": "iVBORw0KGgo="
            })
        );
    }

    #[test]
    fn clipboard_is_hidden_and_takes_only_a_mime_argument() {
        use clap::{CommandFactory, Parser};
        let cli = super::Cli::try_parse_from(["den", "clipboard", "image/png"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Clipboard { ref mime } if mime == "image/png"
        ));
        assert!(
            super::Cli::command()
                .get_subcommands()
                .any(|command| { command.get_name() == "clipboard" && command.is_hide_set() })
        );
        assert!(super::Cli::try_parse_from(["den", "clipboard", "image/png", "aGVsbG8="]).is_err());
    }

    #[test]
    fn clipboard_input_errors_do_not_echo_the_payload() {
        struct BrokenInput;
        impl std::io::Read for BrokenInput {
            fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("private-image-payload"))
            }
        }
        let error = super::clipboard_request("image/png", BrokenInput).unwrap_err();
        assert!(!error.contains("private-image-payload"), "{error}");
    }

    #[test]
    fn open_url_is_hidden_and_takes_exactly_one_argument() {
        use clap::{CommandFactory, Parser};
        let cli = super::Cli::try_parse_from(["den", "open-url", "https://example.com/x"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::OpenUrl { ref url } if url == "https://example.com/x"
        ));
        assert!(
            super::Cli::command()
                .get_subcommands()
                .any(|command| { command.get_name() == "open-url" && command.is_hide_set() })
        );
        assert!(super::Cli::try_parse_from(["den", "open-url"]).is_err());
        assert!(
            super::Cli::try_parse_from([
                "den",
                "open-url",
                "https://a.example",
                "https://b.example"
            ])
            .is_err()
        );
    }

    #[test]
    fn open_url_request_has_the_explicit_wire_shape() {
        let request = den_protocol::Request::OpenUrl {
            url: "https://example.com/a?b=c".to_string(),
        };
        assert_eq!(
            serde_json::to_value(request).unwrap(),
            serde_json::json!({"op": "open-url", "url": "https://example.com/a?b=c"})
        );
    }

    #[test]
    fn open_url_validation_accepts_web_and_mail_schemes_in_any_case() {
        for good in [
            "http://example.com",
            "https://example.com/a?b=c",
            "HTTP://EXAMPLE.COM",
            "Http://example.com",
            "mailto:panda@example.com",
            "MAILTO:panda@example.com",
        ] {
            assert!(
                den_protocol::validate_url(good).is_ok(),
                "{good:?} must be accepted"
            );
        }
    }

    #[test]
    fn only_the_listing_commands_answer_json() {
        assert!(Command::Ping { json: true }.wants_json());
        assert!(Command::Dirs { json: true }.wants_json());
        assert!(
            Command::List {
                json: true,
                kind: None,
                host: None
            }
            .wants_json()
        );
        assert!(
            Command::Status {
                session: None,
                json: true
            }
            .wants_json()
        );
        assert!(
            Command::Events {
                since: None,
                json: true
            }
            .wants_json()
        );
        assert!(!Command::Ping { json: false }.wants_json());
        assert!(
            !Command::Events {
                since: Some(1),
                json: false
            }
            .wants_json()
        );
        assert!(
            !Command::Status {
                session: Some("a".to_string()),
                json: false
            }
            .wants_json()
        );
        assert!(
            !Command::Claim {
                workspace: "a".to_string()
            }
            .wants_json()
        );
    }

    #[test]
    fn every_request_command_names_the_operation_the_daemon_expects() {
        for (command, expected) in [
            (Command::Ping { json: false }, den_protocol::Request::Ping),
            (Command::Dirs { json: false }, den_protocol::Request::Dirs),
            (
                Command::Config {
                    command: ConfigCommand::Reload,
                },
                den_protocol::Request::ConfigReload,
            ),
            (
                Command::Daemon {
                    command: Some(DaemonCommand::Status),
                },
                den_protocol::Request::DaemonStatus,
            ),
            (
                Command::Claim {
                    workspace: "abcd1234-den".to_string(),
                },
                den_protocol::Request::Claim {
                    workspace: "abcd1234-den".to_string(),
                },
            ),
            (
                Command::Mount {
                    target: "desk:/p".to_string(),
                },
                den_protocol::Request::Mount {
                    target: "desk:/p".to_string(),
                },
            ),
            (
                Command::Focus {
                    session: "abcd1234-den".to_string(),
                },
                den_protocol::Request::Focus {
                    session: "abcd1234-den".to_string(),
                },
            ),
            (
                Command::Attach {
                    session: "abcd1234-den".to_string(),
                },
                den_protocol::Request::Attach {
                    session: "abcd1234-den".to_string(),
                },
            ),
            (
                Command::Env {
                    session: "abcd1234-den".to_string(),
                    key: "FOO".to_string(),
                },
                den_protocol::Request::Env {
                    session: "abcd1234-den".to_string(),
                    key: "FOO".to_string(),
                },
            ),
        ] {
            assert_eq!(planned(command), expected);
        }
    }

    #[test]
    fn render_hands_a_pick_reply_straight_to_the_exit_code() {
        use den_protocol::{ApiError, Reply};
        let command = Command::Pick;
        let ambiguous = Reply::Err(ApiError::ambiguous(vec!["a".to_string()]));
        assert_eq!(
            command.render(&ambiguous, false),
            std::process::ExitCode::from(3)
        );
        let missing = Reply::Err(ApiError::new(
            den_protocol::ErrorCode::NotFound,
            "no such session",
        ));
        assert_eq!(
            command.render(&missing, false),
            std::process::ExitCode::from(1)
        );
    }
}
