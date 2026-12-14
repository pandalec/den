mod client;

use clap::{Parser, Subcommand};
use client::{events_stream, exit_code, print_reply, request};
use den_protocol::{CaptureFormat, ErrorCode, Reply, Request};
use std::io::{IsTerminal, Read, Write};

#[derive(Parser)]
#[command(
    name = "den",
    version,
    about = "niri-native session multiplexer client"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Open a project session (focus or create) in a directory
    Open {
        dir: Option<String>,
        /// Open in a new window even when run from a terminal
        #[arg(long)]
        window: bool,
        #[arg(last = true)]
        cmd: Vec<String>,
    },
    /// Print a tracked session environment variable
    Env { session: String, key: String },
    /// Open a tool session as a tab in the project window
    Tool {
        name: String,
        dir: Option<String>,
        #[arg(long = "env")]
        env: Vec<String>,
        #[arg(last = true)]
        argv: Vec<String>,
    },
    /// Reattach a project's window and all its tool tabs
    Restore { project: Option<String> },
    /// ssh inside a zmx session that survives window close
    Ssh {
        host: String,
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Focus a session's window, or reopen it in a new window
    Focus { session: String },
    /// Reattach a session in a new window
    Attach { session: String },
    /// List sessions
    List {
        #[arg(short, long)]
        json: bool,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        host: Option<String>,
    },
    /// Kill sessions (with --project: the whole project incl. tools)
    Kill {
        sessions: Vec<String>,
        #[arg(long)]
        project: bool,
        /// Do not ask for confirmation at a terminal
        #[arg(long)]
        force: bool,
    },
    /// Send text to a session (argv or stdin)
    Send { session: String, text: Vec<String> },
    /// Dump a session's screen or scrollback
    Capture {
        session: String,
        #[arg(long)]
        screen: bool,
        #[arg(long)]
        html: bool,
    },
    /// List project directories for pickers
    Dirs {
        #[arg(short, long)]
        json: bool,
    },
    /// Manage remote hosts
    Host {
        #[command(subcommand)]
        command: HostCommand,
    },
    /// Show tool session status (OSC 7501, OSC 9;4 progress, notifications)
    Status {
        session: Option<String>,
        #[arg(short, long)]
        json: bool,
    },
    /// Stream daemon events (NDJSON) until Ctrl-C
    Events {
        #[arg(long)]
        since: Option<u64>,
        #[arg(short, long)]
        json: bool,
    },
    /// Pick a session with fzf and focus it
    Pick,
    /// Hold until this zmx session has a client, then exec the command
    Gate {
        #[arg(last = true)]
        cmd: Vec<String>,
    },
    /// Work with den.toml
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Start dend (for niri spawn-at-startup) or query its status
    Daemon {
        #[command(subcommand)]
        command: Option<DaemonCommand>,
    },
}

#[derive(Subcommand)]
enum HostCommand {
    /// Connect, provision zmx, and register a remote host
    Add {
        user_at_host: String,
        /// Accept this host key (SHA256:...) without asking; required when
        /// stdin is not a terminal
        #[arg(long)]
        fingerprint: Option<String>,
    },
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Validate den.toml locally (works with the daemon down)
    Check {
        /// File to check instead of the default den.toml
        path: Option<std::path::PathBuf>,
    },
    /// Make the running daemon re-read den.toml
    Reload,
}

#[derive(Subcommand)]
enum DaemonCommand {
    /// Query daemon health
    Status,
}

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    if matches!(cli.command, Command::Daemon { command: None }) {
        return exec_dend();
    }
    if let Command::Events { since, json } = cli.command {
        return run_events(since, json);
    }
    if let Command::Host {
        command: HostCommand::Add {
            user_at_host,
            fingerprint,
        },
    } = &cli.command
    {
        return run_host_add(user_at_host, fingerprint.as_deref());
    }
    if let Command::Gate { cmd } = &cli.command {
        return run_gate(cmd);
    }
    if let Command::Config {
        command: ConfigCommand::Check { path },
    } = &cli.command
    {
        return run_config_check(path.as_deref());
    }
    let req = match build_request(&cli.command) {
        Ok(Some(request)) => request,
        Ok(None) => return std::process::ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("den: {message}");
            return std::process::ExitCode::FAILURE;
        }
    };

    let json = matches!(
        cli.command,
        Command::List { json: true, .. }
            | Command::Dirs { json: true }
            | Command::Status { json: true, .. }
    );
    let reply = match request(req) {
        Ok(reply) => reply,
        Err(down) => {
            eprintln!("den: {down}");
            return std::process::ExitCode::FAILURE;
        }
    };
    if matches!(cli.command, Command::Pick) {
        return std::process::ExitCode::from(exit_code(&reply));
    }
    if let Reply::Ok(value) = &reply
        && matches!(cli.command, Command::Open { .. })
        && let Some(attach) = value.get("attach")
    {
        if run_attach(attach) {
            return std::process::ExitCode::SUCCESS;
        }
        return std::process::ExitCode::FAILURE;
    }
    print_command_output(&cli.command, &reply, json);
    std::process::ExitCode::from(exit_code(&reply))
}

fn run_attach(attach: &serde_json::Value) -> bool {
    use std::io::IsTerminal;
    use std::os::unix::process::CommandExt;
    let Some(session) = attach.get("session").and_then(|s| s.as_str()) else {
        eprintln!("den: open attach reply has no session");
        return false;
    };
    let dir = attach.get("dir").and_then(|d| d.as_str());
    let title = attach.get("title").and_then(|t| t.as_str());
    let labels: Vec<&str> = attach
        .get("labels")
        .and_then(|l| l.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let argv: Vec<String> = attach
        .get("argv")
        .and_then(|a| a.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if let Some(title) = title
        && std::io::stdout().is_terminal()
    {
        print!("{}", osc_title(title));
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }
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
    }
    cmd.env_remove("ZMX_SESSION");
    let err = cmd.exec();
    eprintln!("den: open: could not attach to {session}: {err}");
    false
}

fn print_command_output(command: &Command, reply: &Reply, json: bool) {
    if json || matches!(reply, Reply::Err(_)) {
        print_reply(reply, json);
        return;
    }
    let Reply::Ok(value) = reply else {
        return;
    };
    match command {
        Command::Config {
            command: ConfigCommand::Reload,
        } => {
            println!("reloaded {}", value["path"].as_str().unwrap_or("den.toml"));
            for note in value["notes"].as_array().into_iter().flatten() {
                if let Some(note) = note.as_str() {
                    eprintln!("  note: {note}");
                }
            }
        }
        Command::List { .. } => {
            let infos: Vec<den_protocol::SessionInfo> =
                serde_json::from_value(value.clone()).unwrap_or_default();
            for info in &infos {
                let state = if info.attached {
                    "attached"
                } else {
                    "detached"
                };
                let window = match info.window_alive {
                    Some(true) => "win",
                    Some(false) => "-",
                    None => "?",
                };
                println!(
                    "{:<8} {:<9} {:<4} {:<24} {}",
                    kind_str(&info.kind),
                    state,
                    window,
                    info.display,
                    info.name
                );
            }
        }
        Command::Dirs { .. } => {
            if let Some(dirs) = value.get("dirs").and_then(|d| d.as_array()) {
                for dir in dirs {
                    if let Some(dir) = dir.as_str() {
                        println!("{dir}");
                    }
                }
            }
        }
        Command::Capture { .. } => {
            if let Some(capture) = value.get("capture").and_then(|c| c.as_str()) {
                print!("{capture}");
            }
        }
        Command::Open { .. } => {
            let session = value.get("session").and_then(|s| s.as_str());
            let existing = value.get("existing").and_then(|e| e.as_bool());
            match (session, existing) {
                (Some(session), Some(true)) => println!("{session} already open"),
                (Some(session), Some(false)) => println!("opened {session}"),
                _ => print_reply(reply, json),
            }
        }
        Command::Focus { .. } | Command::Attach { .. } => {
            let session = value.get("session").and_then(|s| s.as_str());
            match session {
                Some(session) => println!("focused {session}"),
                None => print_reply(reply, json),
            }
        }
        Command::Restore { .. } => {
            let restored = value
                .get("restored")
                .and_then(|r| r.as_array())
                .map(|names| names.iter().filter_map(|n| n.as_str()).collect::<Vec<_>>());
            let errors = value
                .get("errors")
                .and_then(|e| e.as_array())
                .map(|errs| errs.iter().filter_map(|e| e.as_str()).collect::<Vec<_>>());
            match (restored, errors) {
                (Some(restored), Some(errors)) => {
                    for name in &restored {
                        println!("restored {name}");
                    }
                    for error in &errors {
                        eprintln!("den: {error}");
                    }
                }
                _ => print_reply(reply, json),
            }
        }
        Command::Tool { .. } => {
            let session = value.get("session").and_then(|s| s.as_str());
            let existing = value.get("existing").and_then(|e| e.as_bool());
            match (session, existing) {
                (Some(session), Some(true)) => println!("{session} already open"),
                (Some(session), Some(false)) => println!("opened {session}"),
                _ => print_reply(reply, json),
            }
        }
        Command::Status { session, .. } => {
            if session.is_none()
                && let Some(statuses) = value.as_object()
            {
                if statuses.is_empty() {
                    eprintln!("den: {NO_STATUS_HINT}");
                }
                for (name, status) in statuses {
                    println!("{:<32} {}", name, status.as_str().unwrap_or(""));
                }
            } else if let Some(status) = value.get("status").and_then(|s| s.as_str()) {
                println!("{status}");
            } else {
                eprintln!("den: {NO_STATUS_HINT}");
            }
        }
        _ => print_reply(reply, json),
    }
}

const NO_STATUS_HINT: &str = "no status reported yet - tool sessions report one by emitting \
     OSC 9;4 progress, an OSC 9 notification or OSC 7501 (status changes only, so a tool that \
     is idle since dend started shows nothing)";

fn kind_str(kind: &den_protocol::SessionKind) -> &'static str {
    match kind {
        den_protocol::SessionKind::Project => "project",
        den_protocol::SessionKind::Tool => "tool",
        den_protocol::SessionKind::Ssh => "ssh",
        den_protocol::SessionKind::Other => "other",
    }
}

fn run_host_add(user_at_host: &str, fingerprint: Option<&str>) -> std::process::ExitCode {
    let send = |fingerprint: Option<String>| {
        request(Request::HostAdd {
            user_at_host: user_at_host.to_string(),
            fingerprint,
        })
    };
    let fingerprint = match fingerprint {
        Some(fingerprint) => fingerprint.to_string(),
        // Without a fingerprint the daemon only scans the host keys (as ssh
        // will connect: ~/.ssh/config applies) and returns them unconfirmed.
        None => match send(None) {
            Err(down) => {
                eprintln!("den: {down}");
                return std::process::ExitCode::FAILURE;
            }
            Ok(Reply::Err(error)) if error.code == ErrorCode::Unconfirmed => {
                match confirm_host_keys(user_at_host, &error.matches) {
                    Ok(fingerprint) => fingerprint,
                    Err(message) => {
                        eprintln!("den: {message}");
                        return std::process::ExitCode::FAILURE;
                    }
                }
            }
            Ok(reply) => return print_host_add(user_at_host, &reply),
        },
    };
    match send(Some(fingerprint)) {
        Ok(reply) => print_host_add(user_at_host, &reply),
        Err(down) => {
            eprintln!("den: {down}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run_config_check(path: Option<&std::path::Path>) -> std::process::ExitCode {
    use den_protocol::config::Config;
    let path = path.map_or_else(Config::path, std::path::Path::to_path_buf);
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

fn print_host_add(user_at_host: &str, reply: &Reply) -> std::process::ExitCode {
    match reply {
        Reply::Ok(value) => {
            println!(
                "host {} registered",
                value["host"].as_str().unwrap_or(user_at_host)
            );
            if value["zmx_pushed"].as_bool() == Some(true) {
                println!("  zmx binary pushed and verified");
            }
            for warning in value["warnings"].as_array().into_iter().flatten() {
                if let Some(warning) = warning.as_str() {
                    eprintln!("  warning: {warning}");
                }
            }
            std::process::ExitCode::SUCCESS
        }
        Reply::Err(error) => {
            eprintln!("den: {}", error.message);
            std::process::ExitCode::from(error.exit_code())
        }
    }
}

/// Shows the scanned host keys and returns the fingerprint the user
/// accepts (ED25519 preferred). Refuses when nobody can be asked.
fn confirm_host_keys(user_at_host: &str, keys: &[String]) -> Result<String, String> {
    let confirmed = keys
        .iter()
        .find(|line| line.contains("(ED25519)"))
        .or_else(|| keys.first())
        .and_then(|line| line.split_whitespace().find(|t| t.starts_with("SHA256:")))
        .ok_or_else(|| format!("no host keys scanned for {user_at_host}"))?
        .to_string();
    for line in keys {
        println!("  {line}");
    }
    if !std::io::stdin().is_terminal() {
        return Err(format!(
            "not a terminal - verify the key out of band, then re-run with \
             --fingerprint {confirmed}"
        ));
    }
    if ask_yes_no(&format!("add {user_at_host} with host key {confirmed}?"))
        .map_err(|e| e.to_string())?
    {
        Ok(confirmed)
    } else {
        Err("aborted".to_string())
    }
}

/// Asks on stderr (stdout may be piped), defaulting to no.
fn ask_yes_no(question: &str) -> std::io::Result<bool> {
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

fn event_line(raw: &str) -> String {
    let event: Result<den_protocol::Event, _> = serde_json::from_str(raw);
    let Ok(event) = event else {
        return raw.to_string();
    };
    let (kind, detail) = match &event {
        den_protocol::Event::DaemonStarted { .. } => ("daemon-started", None),
        den_protocol::Event::SessionUpdated { session, .. } => {
            ("session-updated", Some(session.clone()))
        }
        den_protocol::Event::SessionEnded { session, .. } => {
            ("session-ended", Some(session.clone()))
        }
        den_protocol::Event::WindowOpened { session, .. } => {
            ("window-opened", Some(session.clone()))
        }
        den_protocol::Event::WindowClosed { session, .. } => {
            ("window-closed", Some(session.clone()))
        }
        den_protocol::Event::FocusChanged { session, .. } => ("focus-changed", session.clone()),
        den_protocol::Event::StatusChanged {
            session, status, ..
        } => ("status-changed", Some(format!("{session} {status}"))),
        den_protocol::Event::Gap {
            last_contiguous, ..
        } => (
            "gap",
            Some(format!(
                "resync via `den list`; you have through {last_contiguous}"
            )),
        ),
    };
    match detail {
        Some(detail) => format!("{:>6}  {kind:<16} {detail}", event.seq()),
        None => format!("{:>6}  {kind}", event.seq()),
    }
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
    if let Ok(title) = std::env::var("DEN_TITLE")
        && !title.is_empty()
    {
        use std::io::Write;
        for _ in 0..5 {
            print!("{}", osc_title(&title));
            let _ = std::io::stdout().flush();
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    let err = std::process::Command::new(&cmd[0]).args(&cmd[1..]).exec();
    eprintln!("den: gate: could not exec {}: {err}", cmd[0]);
    std::process::ExitCode::FAILURE
}

/// OSC 0 (set window title) for `title`, with control characters dropped:
/// a BEL or ESC inside would end the sequence early and let the rest of
/// the title through as terminal escapes.
fn osc_title(title: &str) -> String {
    let clean: String = title.chars().filter(|c| !c.is_control()).collect();
    format!("\x1b]0;{clean}\x07")
}

// zmx session-socket IPC: 8-byte header (tag, protocol version, u16
// reserved, u32 payload len). The daemon's Info reply subtracts the
// probing connection itself, so clients_len is the real client count.
const ZMX_TAG_INFO: u8 = 6;
const ZMX_HEADER_LEN: usize = 8;

fn session_has_client(session: &str) -> bool {
    let dir = std::env::var_os("ZMX_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("XDG_RUNTIME_DIR").map(|d| std::path::PathBuf::from(d).join("zmx"))
        });
    let Some(dir) = dir else {
        return false;
    };
    let Ok(mut stream) =
        std::os::unix::net::UnixStream::connect(std::path::Path::new(&dir).join(session))
    else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(1000)));
    let request = [ZMX_TAG_INFO, 1u8, 0, 0, 0, 0, 0, 0];
    if stream.write_all(&request).is_err() {
        return false;
    }
    let mut header = [0u8; ZMX_HEADER_LEN];
    if stream.read_exact(&mut header).is_err() || header[0] != ZMX_TAG_INFO {
        return false;
    }
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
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

fn build_request(command: &Command) -> Result<Option<Request>, String> {
    let request = match command {
        Command::Open { dir, cmd, window } => {
            let dir = resolve_dir(dir.as_deref())?;
            Request::Open {
                dir: Some(dir),
                cmd: cmd.clone(),
                attach: !window && std::io::stdout().is_terminal(),
            }
        }
        Command::Env { session, key } => Request::Env {
            session: session.clone(),
            key: key.clone(),
        },
        Command::Tool {
            name,
            dir,
            env,
            argv,
        } => Request::Tool {
            name: name.clone(),
            dir: Some(resolve_dir(dir.as_deref())?),
            argv: argv.clone(),
            env: env.clone(),
        },
        Command::Restore { project } => Request::Restore {
            project: project.clone(),
        },
        Command::Ssh { host, args } => Request::Ssh {
            host: host.clone(),
            args: args.clone(),
        },
        Command::Focus { session } => Request::Focus {
            session: session.clone(),
        },
        Command::Attach { session } => Request::Attach {
            session: session.clone(),
        },
        Command::List { kind, host, .. } => Request::List {
            kind: kind.clone(),
            host: host.clone(),
        },
        Command::Kill {
            sessions,
            project,
            force,
        } => {
            // Ask only a person at a terminal; scripts and agents (no TTY)
            // and --force go straight through.
            if !*force && std::io::stdin().is_terminal() && std::io::stderr().is_terminal() {
                let what = sessions.join(", ");
                let scope = if *project {
                    " and every tool session of those projects"
                } else {
                    ""
                };
                if !ask_yes_no(&format!("kill {what}{scope}?"))
                    .map_err(|e| format!("cannot read the answer: {e}"))?
                {
                    return Err("aborted".to_string());
                }
            }
            Request::Kill {
                sessions: sessions.clone(),
                project: *project,
                force: *force,
            }
        }
        Command::Send { session, text } => {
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
            Request::Send {
                session: session.clone(),
                text: Some(text),
            }
        }
        Command::Capture {
            session,
            screen,
            html,
        } => Request::Capture {
            session: session.clone(),
            screen: *screen,
            format: if *html {
                CaptureFormat::Html
            } else {
                CaptureFormat::Vt
            },
        },
        Command::Dirs { .. } => Request::Dirs,
        Command::Status { session, .. } => Request::Status {
            session: session.clone(),
        },
        Command::Events { since, .. } => Request::Events { since: *since },
        Command::Host {
            command:
                HostCommand::Add {
                    user_at_host,
                    fingerprint,
                },
        } => Request::HostAdd {
            user_at_host: user_at_host.clone(),
            fingerprint: fingerprint.clone(),
        },
        Command::Pick => {
            return pick();
        }
        Command::Gate { .. } => return Ok(None),
        Command::Config {
            command: ConfigCommand::Reload,
        } => Request::ConfigReload,
        Command::Config {
            command: ConfigCommand::Check { .. },
        } => return Ok(None),
        Command::Daemon { command } => match command {
            Some(DaemonCommand::Status) => Request::DaemonStatus,
            None => return Ok(None),
        },
    };
    Ok(Some(request))
}

/// Turns a user-supplied directory into the absolute form the daemon
/// hashes project names from. Existing directories are canonicalized (like
/// the cwd default, which the kernel reports symlink-free); `host:path`
/// stays as is; anything else is made absolute lexically, so a project that
/// only exists on another machine can still roam to it.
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

fn pick() -> Result<Option<Request>, String> {
    let reply = match request(Request::List {
        kind: None,
        host: None,
    }) {
        Ok(reply) => reply,
        Err(down) => {
            eprintln!("den: {down}");
            std::process::exit(1);
        }
    };
    let Reply::Ok(value) = reply else {
        return Ok(None);
    };
    let infos: Vec<den_protocol::SessionInfo> =
        serde_json::from_value(value).map_err(|e| e.to_string())?;
    let mut fzf = match std::process::Command::new("fzf")
        .arg("--delimiter")
        .arg("\t")
        .arg("--with-nth")
        .arg("2..")
        .arg("--layout")
        .arg("reverse")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
    {
        Ok(fzf) => fzf,
        Err(_) => {
            eprintln!("den pick: fzf not installed");
            return Ok(None);
        }
    };
    {
        let stdin = fzf.stdin.as_mut().expect("fzf stdin");
        for info in &infos {
            let state = if info.attached {
                "attached"
            } else {
                "detached"
            };
            let _ = writeln!(stdin, "{}\t{}\t{}", info.name, info.display, state);
        }
    }
    fzf.stdin = None;
    let output = fzf.wait_with_output().map_err(|e| e.to_string())?;
    let choice = String::from_utf8_lossy(&output.stdout);
    let name = choice
        .lines()
        .next()
        .and_then(|line| line.split('\t').next())
        .unwrap_or("");
    if name.is_empty() {
        return Ok(None);
    }
    Ok(Some(Request::Focus {
        session: name.to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::{event_line, osc_title, resolve_dir};

    #[test]
    fn osc_title_cannot_be_escaped() {
        let osc = osc_title("den:ab x\x07\x1b]52;c;cHduZWQ=\x07");
        assert_eq!(osc, "\x1b]0;den:ab x]52;c;cHduZWQ=\x07");
        assert_eq!(osc.matches('\x07').count(), 1);
        assert_eq!(osc.matches('\x1b').count(), 1);
    }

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

    #[test]
    fn event_line_renders_kind_and_detail() {
        let raw = r#"{"type":"session-updated","seq":12,"session":"abcd1234-den"}"#;
        assert_eq!(event_line(raw), "    12  session-updated  abcd1234-den");
        let raw = r#"{"type":"gap","seq":42,"last_contiguous":41}"#;
        assert!(event_line(raw).contains("gap"));
        assert!(event_line(raw).contains("den list"));
        assert_eq!(event_line("not json"), "not json");
    }
}
