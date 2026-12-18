mod client;

use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::Shell;
use client::{events_stream, exit_code, print_reply, request};
use den_protocol::DaemonStatusInfo;
use den_protocol::reply::HostStatusReply;
use den_protocol::{CaptureFormat, ErrorCode, Reply, Request};
use std::io::{IsTerminal, Read, Write};

#[derive(Parser)]
#[command(name = "den", version, about = "niri-native session manager client")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Open a workspace session (focus or create) in a directory
    Open {
        dir: Option<String>,
        /// Open on a new screen even when run from a terminal
        #[arg(long, alias = "window")]
        screen: bool,
        /// How to reach a remote directory: auto (default), ssh or mount
        #[arg(long, value_name = "MODE")]
        mode: Option<String>,
        /// End the workspace's sessions and open it again in the requested mode
        #[arg(long)]
        reopen: bool,
        #[arg(last = true)]
        cmd: Vec<String>,
    },
    /// Print a tracked session environment variable
    Env { session: String, key: String },
    /// Open a session as a tab on the workspace screen (alias: den tool, deprecated)
    #[command(alias = "tool")]
    Tab {
        name: String,
        dir: Option<String>,
        #[arg(long = "env")]
        env: Vec<String>,
        #[arg(last = true)]
        argv: Vec<String>,
    },
    /// Reattach a workspace's screen and all its tabs
    Restore { workspace: Option<String> },
    /// ssh inside a zmx session that survives screen close
    Ssh {
        host: String,
        /// Take the plain ssh session, even on a host that runs den
        #[arg(long)]
        plain: bool,
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Focus a session's screen, or reopen it on a new screen
    Focus { session: String },
    /// Reattach a session on a new screen
    Attach { session: String },
    /// List sessions
    List {
        #[arg(short, long)]
        json: bool,
        /// Only this kind: workspace, tab, ssh or other (workspace: workspaces
        /// only, including workspaces that have tab sessions only)
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Only this host's sessions
        #[arg(long)]
        host: Option<String>,
    },
    /// Kill sessions
    Kill {
        /// Session names, or <host>/<name> (also <host>/<workspace> with --workspace)
        sessions: Vec<String>,
        /// Take every tab session of the named workspaces too (alias: --project, deprecated)
        #[arg(long, alias = "project")]
        workspace: bool,
        /// Do not ask for confirmation at a terminal
        #[arg(long)]
        force: bool,
    },
    /// Send text to a session (argv or stdin)
    Send { session: String, text: Vec<String> },
    /// Dump a session's visible output or scrollback
    Capture {
        session: String,
        #[arg(long, alias = "screen")]
        visible: bool,
        #[arg(long)]
        html: bool,
    },
    /// List workspace directories for pickers
    Dirs {
        #[arg(short, long)]
        json: bool,
    },
    /// Manage remote hosts
    Host {
        #[command(subcommand)]
        command: HostCommand,
    },
    /// Show tab session status (OSC 7501, OSC 9;4 progress, notifications)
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
    /// Mount a remote directory here and print where it is (alias: den path, deprecated)
    #[command(alias = "path")]
    Mount {
        /// host:path
        target: String,
    },
    /// Pick a session with fzf and focus it
    Pick,
    /// Report protocol version and capabilities (`den ssh` asks this of a host)
    Ping {
        #[arg(long)]
        json: bool,
    },
    /// Create or attach a session by name (what remote tabs run on the host)
    AttachSession { session: String },
    /// Pick folders with fzf and open them as workspaces (the "new workspace"
    /// tab of `den ssh`, runs on the host)
    #[command(hide = true, alias = "pick-dir")]
    PickWorkspace,
    /// Keep one tab of a remote workspace attached; reconnects when ssh drops
    RemoteAttach { host: String, session: String },
    /// Close this machine's own screen of a workspace (another screen claimed it)
    Claim { workspace: String },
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
    /// Print a shell completion script (bash or fish) to stdout
    Completions {
        #[arg(value_enum)]
        shell: Shell,
    },
    /// Start dend (for niri spawn-at-startup) or query its status
    Daemon {
        #[command(subcommand)]
        command: Option<DaemonCommand>,
    },
    /// Check the local journal (read-only, works with the daemon down)
    Doctor {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum HostCommand {
    /// Install den there (den, dend, zmx, terminfo, linger, the user unit) and
    /// register the host
    Add {
        user_at_host: String,
        /// Accept this host key (SHA256:...) without asking; required when
        /// stdin is not a terminal
        #[arg(long)]
        fingerprint: Option<String>,
        /// Copy this zmx binary instead of letting the host fetch its own
        /// release (an own build, or a host without internet access)
        #[arg(long, value_name = "PATH")]
        zmx: Option<std::path::PathBuf>,
    },
    /// Show what a host has against what `add` would put there; no host means
    /// every registered one
    Status {
        user_at_host: Option<String>,
        #[arg(short, long)]
        json: bool,
    },
    /// Re-apply the install on a host: what `add` does, again
    Update {
        user_at_host: String,
        /// Accept this host key (SHA256:...) without asking; required when
        /// stdin is not a terminal
        #[arg(long)]
        fingerprint: Option<String>,
        /// Copy this zmx binary instead of letting the host fetch its own
        /// release (an own build, or a host without internet access)
        #[arg(long, value_name = "PATH")]
        zmx: Option<std::path::PathBuf>,
    },
    /// Take back what `add` installed there and forget the host
    Remove {
        user_at_host: String,
        /// Only forget the host; leave den, dend and its unit in place
        #[arg(long)]
        keep: bool,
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
            Command::Gate { cmd } => done(run_gate(cmd)),
            Command::RemoteAttach { host, session } => done(run_remote_attach(host, session)),
            Command::AttachSession { session } => done(run_attach_session(session)),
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
            Command::List { kind, host, .. } => Plan::Run(Request::List {
                kind: kind.clone().map(|kind| list_kind_wire(&kind)),
                host: host.clone(),
            }),
            Command::Kill {
                sessions,
                workspace,
                force,
            } => planned(kill_request(sessions, *workspace, *force)),
            Command::Send { session, text } => planned(send_request(session, text)),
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
            Command::Status { session, .. } => Plan::Run(Request::Status {
                session: session.clone(),
            }),
            Command::Mount { target } => Plan::Run(Request::Mount {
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
            return if run_attach(&attach.attach) {
                std::process::ExitCode::SUCCESS
            } else {
                std::process::ExitCode::FAILURE
            };
        }
        print_command_output(self, reply, json);
        std::process::ExitCode::from(exit_code(reply))
    }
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
        Some(value) => Some(value.parse::<den_protocol::config::HostMode>()?),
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
            .filter(|w| !w.is_empty())
            .or_else(|| std::env::var("DEN_PROJECT").ok().filter(|w| !w.is_empty())),
        argv: argv.to_vec(),
        env: env.to_vec(),
    })
}

fn list_kind_wire(kind: &str) -> String {
    match kind {
        "workspace" => "project".to_string(),
        "tab" => "tool".to_string(),
        other => other.to_string(),
    }
}

fn kind_display(kind: den_protocol::SessionKind) -> &'static str {
    match kind {
        den_protocol::SessionKind::Workspace => "workspace",
        den_protocol::SessionKind::Tab => "tab",
        den_protocol::SessionKind::Ssh => "ssh",
        den_protocol::SessionKind::Other => "other",
    }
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

fn run_attach(attach: &den_protocol::reply::AttachSpec) -> bool {
    use std::io::IsTerminal;
    use std::os::unix::process::CommandExt;
    let session = &attach.session;
    if session.is_empty() {
        eprintln!("den: open attach reply has no session");
        return false;
    }
    let dir = attach.dir.as_deref();
    let title = attach.title.as_deref();
    let labels: Vec<&str> = attach.labels.iter().map(String::as_str).collect();
    let argv = attach.argv.clone();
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
        // Over ssh the shell that ran us left PWD at the login directory.
        // Programs that trust $PWD (yazi among them) would start there instead
        // of in `dir`.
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

/// Sends `request`, wrapped as `routed` when it is made inside a den
/// session. A dend that still runs the previous build does not know that
/// wrapper (it answers "malformed request"): then the plain request goes,
/// so `n`, `den tab` and the editor keys keep working until dend restarts.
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

/// The daemon could not parse the request: it is older than this CLI.
fn is_unknown_request(error: &den_protocol::ApiError) -> bool {
    error.code == den_protocol::ErrorCode::Io && error.message.starts_with("malformed request")
}

/// Screen actions made inside a den session say which session asked, so a
/// session attached from another screen draws on that screen.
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

/// `den attach-session <name>`: what a remote tab runs on the host. The
/// host's own dend turns the name into the session (and its command).
/// `attached`, `detached`, or `on laptop` when another screen shows the
/// session over `den ssh` (it has no screen on this machine).
fn view_state(info: &den_protocol::SessionInfo) -> String {
    match &info.viewed_from {
        Some(client) => format!("on {client}"),
        None if info.attached => "attached".to_string(),
        None => "detached".to_string(),
    }
}

fn run_attach_session(session: &str) -> std::process::ExitCode {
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

/// How a `den remote-attach` run ended, and what to do about it.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// The session ended or was detached: close the tab.
    Done,
    Retry(std::time::Duration),
    /// Give up; ssh has printed why.
    Fail,
}

/// A run shorter than this never got as far as an attached session
/// (ConnectTimeout is 5 s), so its 255 is a failure to connect.
const CONNECTED_AFTER: std::time::Duration = std::time::Duration::from_secs(7);
const MAX_QUICK_FAILURES: u32 = 12;

#[derive(Default)]
struct Reconnect {
    connected_once: bool,
    quick_failures: u32,
}

impl Reconnect {
    /// ssh exits 255 for every connection-level failure: a dropped link, but
    /// also a rejected key or a changed host key. Only a link that carried a
    /// session before is retried; one that never did stops at once, so a
    /// wrong key is not hammered forever. Any other exit code is the remote
    /// command's own: the session ended.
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

/// `den remote-attach <host> <session>`: the process of every tab of a
/// remote workspace. It registers this tab's own screen with the local dend,
/// then runs the ssh the dend hands out, again after a dropped connection.
fn run_remote_attach(host: &str, session: &str) -> std::process::ExitCode {
    let surface = std::env::var("GHOSTTY_SURFACE_ID")
        .ok()
        .filter(|s| !s.is_empty());
    print_clean_title();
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
        // OSC 111: back to the terminal's own background, for the shell
        // that may follow in this terminal.
        print!("\x1b]111\x07");
        let _ = std::io::stdout().flush();
    }
    let _ = request(Request::RemoteTabGone {
        host: host.to_string(),
        session: session.to_string(),
    });
    code
}

/// The picker row that starts a new workspace on the host (workspace names
/// start with a hash, so no workspace can be called this).
const NEW_WORKSPACE: &str = "+new";

/// The session of the "new workspace" tab: the host runs `den pick-workspace` in it.
/// The pid keeps two clients (or two tries) apart.
fn new_workspace_tab_session() -> String {
    format!("ssh-newproject-{}", std::process::id())
}

/// `den pick-workspace`, on the host: pick folders like `n` does and open them.
/// The tab has a route (`DEN_SESSION`), so `den open` draws the workspace on
/// the client's screen. When the picker ends the session ends, and the tab
/// with it.
fn run_pick_workspace() -> std::process::ExitCode {
    let reply = match request(Request::Dirs) {
        Ok(reply) => reply,
        Err(down) => {
            eprintln!("den: {down}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let Reply::Ok(value) = &reply else {
        print_reply(&reply, false);
        return std::process::ExitCode::from(exit_code(&reply));
    };
    let home = std::env::var("HOME").unwrap_or_default();
    let dirs = serde_json::from_value::<den_protocol::reply::DirsReply>(value.clone())
        .map(|reply| reply.dirs)
        .unwrap_or_default();
    let mut dirs: Vec<String> = dirs
        .iter()
        .filter(|d| **d != home)
        .map(|d| d.strip_prefix(&format!("{home}/")).unwrap_or(d).to_string())
        .collect();
    dirs.sort();
    let preview = format!("ls -A {home}/{{}}");
    let picked = match fzf_pick(
        &[
            "--multi",
            "--layout",
            "reverse",
            "--prompt",
            "new workspace> ",
            "--preview",
            &preview,
        ],
        &dirs,
    ) {
        Ok(lines) => lines
            .iter()
            .map(|line| format!("{home}/{line}"))
            .collect::<Vec<String>>(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("den: fzf not installed on this host (needed to pick a folder)");
            return std::process::ExitCode::FAILURE;
        }
        Err(e) => {
            eprintln!("den: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let program = std::env::current_exe().unwrap_or_else(|_| "den".into());
    let mut code = 0u8;
    for (i, dir) in picked.iter().enumerate() {
        let mut command = std::process::Command::new(&program);
        command.arg("open");
        if i > 0 {
            command.arg("--screen");
        }
        let exit = command
            .arg(dir)
            .status()
            .ok()
            .and_then(|status| status.code());
        // The code of the first failure, not 1: an unreachable host (2) or an
        // ambiguous name (3) must keep reaching the caller of the picker.
        if code == 0 {
            code = match exit {
                Some(0) => 0,
                Some(code) => u8::try_from(code).unwrap_or(1),
                None => 1,
            };
        }
    }
    std::process::ExitCode::from(code)
}

/// The workspace picker of `den ssh` on a host that runs den: workspaces only.
fn fzf_pick(args: &[&str], rows: &[String]) -> std::io::Result<Vec<String>> {
    let mut child = std::process::Command::new("fzf")
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        for row in rows {
            let _ = writeln!(stdin, "{row}");
        }
    }
    let output = child.wait_with_output()?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

fn fzf_available() -> bool {
    std::process::Command::new("fzf")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .stdin(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn pick_workspace(
    workspaces: &[den_protocol::reply::RemoteWorkspace],
) -> Result<Option<String>, String> {
    let mut rows = vec![format!("{NEW_WORKSPACE}\t+ new workspace")];
    for workspace in workspaces {
        let state = if workspace.attached {
            "attached"
        } else {
            "detached"
        };
        rows.push(format!(
            "{}\t{}\t{state}\t{} sessions",
            workspace.name, workspace.display, workspace.sessions
        ));
    }
    let lines = fzf_pick(
        &[
            "--delimiter",
            "\t",
            "--with-nth",
            "2..",
            "--layout",
            "reverse",
        ],
        &rows,
    )
    .map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => {
            "den ssh: fzf not installed (needed to pick a workspace)".to_string()
        }
        _ => e.to_string(),
    })?;
    Ok(lines
        .first()
        .and_then(|line| line.split('\t').next())
        .filter(|name| !name.is_empty())
        .map(str::to_string))
}

/// What a `den ssh` to a host that runs den does next.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SshAction {
    /// The plain session: `--plain`, or a picker that cannot be shown.
    Shell(String),
    /// The picker, empty host or not: its first row is `+new`.
    Pick,
}

/// The host's answer decides, and an empty list is a picker with one row
/// (`+new`), not a shell: a freshly added host has no workspace yet, and that is
/// exactly when a new one is wanted. Without fzf an empty host falls back to
/// the shell, because the picker cannot be shown at all.
fn ssh_action(reply: &den_protocol::reply::DenModeReply, fzf: bool) -> SshAction {
    if !fzf && reply.workspaces.is_empty() {
        return SshAction::Shell(reply.shell.clone());
    }
    SshAction::Pick
}

/// `den ssh <host>` on a host that runs den: pick a workspace, then this
/// terminal becomes the workspace's first tab and the rest open beside it.
fn run_ssh_den(reply: &den_protocol::reply::DenModeReply) -> std::process::ExitCode {
    use std::io::IsTerminal;
    use std::os::unix::process::CommandExt;
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        eprintln!("den: den ssh needs a terminal to pick a workspace");
        return std::process::ExitCode::FAILURE;
    }
    let host = &reply.host;
    if let SshAction::Shell(shell) = ssh_action(reply, fzf_available()) {
        if reply.workspaces.is_empty() {
            eprintln!(
                "den: fzf is not installed, so there is no picker here (a host without it cannot run `den pick-workspace` either); opening a shell instead"
            );
        }
        let program = std::env::current_exe().unwrap_or_else(|_| "den".into());
        let err = std::process::Command::new(program)
            .args(["remote-attach", host, &shell])
            .exec();
        eprintln!("den: cannot start the tab wrapper: {err}");
        return std::process::ExitCode::FAILURE;
    }
    let workspace = match pick_workspace(&reply.workspaces) {
        Ok(Some(workspace)) => workspace,
        Ok(None) => return std::process::ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("den: {message}");
            return std::process::ExitCode::FAILURE;
        }
    };
    if workspace == NEW_WORKSPACE {
        let program = std::env::current_exe().unwrap_or_else(|_| "den".into());
        let err = std::process::Command::new(program)
            .args(["remote-attach", host, &new_workspace_tab_session()])
            .exec();
        eprintln!("den: cannot start the tab wrapper: {err}");
        return std::process::ExitCode::FAILURE;
    }
    let reply = match request(Request::OpenRemoteWorkspace {
        host: host.to_string(),
        workspace,
        screen: std::env::var("GHOSTTY_SURFACE_ID")
            .ok()
            .filter(|s| !s.is_empty()),
    }) {
        Ok(reply) => reply,
        Err(down) => {
            eprintln!("den: {down}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let Reply::Ok(value) = &reply else {
        print_reply(&reply, false);
        return std::process::ExitCode::from(exit_code(&reply));
    };
    let Ok(opened) =
        serde_json::from_value::<den_protocol::reply::OpenRemoteWorkspaceReply>(value.clone())
    else {
        print_reply(&reply, false);
        return std::process::ExitCode::FAILURE;
    };
    for error in &opened.errors {
        eprintln!("den: {error}");
    }
    let Some((_, args)) = opened.attach.argv.split_first() else {
        eprintln!("den: the daemon sent no attach command");
        return std::process::ExitCode::FAILURE;
    };
    // This binary, not whatever `den` PATH resolves to.
    let program = std::env::current_exe().unwrap_or_else(|_| "den".into());
    let err = std::process::Command::new(program).args(args).exec();
    eprintln!("den: cannot start the tab wrapper: {err}");
    std::process::ExitCode::FAILURE
}

/// `den ssh` from inside a den session would nest one session in another
/// (like tmux in tmux), so it refuses; a fresh terminal has no `DEN_SESSION`.
fn nested_ssh_error(den_session: Option<&str>) -> Option<String> {
    let session = den_session.filter(|s| !s.is_empty())?;
    Some(format!(
        "already inside a den workspace ({session}); open a fresh terminal and run den ssh there"
    ))
}

fn print_command_output(command: &Command, reply: &Reply, json: bool) {
    if json || matches!(reply, Reply::Err(_)) {
        print_reply(reply, json);
        return;
    }
    let Reply::Ok(value) = reply else {
        return;
    };
    use den_protocol::reply::{
        CaptureReply, ConfigReloadReply, DirsReply, MountReply, PingReply, RestoreReply,
        SessionFocus, SessionOpened, SessionStatus,
    };
    match command {
        Command::Mount { .. } => match serde_json::from_value::<MountReply>(value.clone()).ok() {
            Some(reply) => println!("{}", reply.path),
            None => println!("{value}"),
        },
        Command::Config {
            command: ConfigCommand::Reload,
        } => match serde_json::from_value::<ConfigReloadReply>(value.clone()).ok() {
            Some(reply) => {
                println!("reloaded {}", reply.path);
                for note in &reply.notes {
                    eprintln!("  note: {note}");
                }
            }
            None => print_reply(reply, json),
        },
        Command::List { .. } => {
            let infos: Vec<den_protocol::SessionInfo> =
                serde_json::from_value(value.clone()).unwrap_or_default();
            for info in &infos {
                println!("{}", list_line(info));
            }
        }
        Command::Dirs { .. } => {
            let dirs = serde_json::from_value::<DirsReply>(value.clone())
                .ok()
                .map(|reply| reply.dirs);
            for dir in dirs.iter().flatten() {
                println!("{dir}");
            }
        }
        Command::Capture { .. } => {
            if let Ok(reply) = serde_json::from_value::<CaptureReply>(value.clone()) {
                print!("{}", reply.capture);
            }
        }
        Command::Open { .. } | Command::Ssh { .. } | Command::Tab { .. } => {
            let Some(opened) = serde_json::from_value::<SessionOpened>(value.clone()).ok() else {
                print_reply(reply, json);
                return;
            };
            if let Some(hint) = &opened.hint {
                eprintln!("den: {hint}");
            }
            if opened.existing {
                println!("{} already open", opened.session);
            } else {
                println!("opened {}", opened.session);
            }
        }
        Command::Ping { .. } => match serde_json::from_value::<PingReply>(value.clone()).ok() {
            Some(reply) => {
                let caps = reply
                    .capabilities
                    .map(|caps| caps.names().join(", "))
                    .unwrap_or_else(|| "unknown (older den)".to_string());
                println!(
                    "protocol {} - den {} - compositor {} - caps {}{}",
                    reply.protocol_version,
                    reply.version,
                    if reply.compositor { "yes" } else { "no" },
                    if caps.is_empty() { "none" } else { &caps },
                    reply
                        .arch
                        .as_deref()
                        .map(|arch| format!(" - {arch}"))
                        .unwrap_or_default()
                )
            }
            None => print_reply(reply, json),
        },
        Command::Focus { .. } | Command::Attach { .. } => {
            match serde_json::from_value::<SessionFocus>(value.clone()).ok() {
                Some(reply) => println!("focused {}", reply.session),
                None => print_reply(reply, json),
            }
        }
        Command::Restore { .. } => match serde_json::from_value::<RestoreReply>(value.clone()).ok()
        {
            Some(reply) => {
                for name in &reply.restored {
                    println!("restored {name}");
                }
                for error in &reply.errors {
                    eprintln!("den: {error}");
                }
            }
            None => print_reply(reply, json),
        },
        Command::Status { session, .. } => {
            if session.is_none() {
                let statuses =
                    serde_json::from_value::<std::collections::BTreeMap<String, String>>(
                        value.clone(),
                    )
                    .unwrap_or_default();
                if statuses.is_empty() {
                    eprintln!("den: {NO_STATUS_HINT}");
                }
                for (name, status) in &statuses {
                    println!("{:<32} {}", name, status);
                }
            } else if let Ok(reply) = serde_json::from_value::<SessionStatus>(value.clone()) {
                match reply.status {
                    Some(status) => println!("{status}"),
                    None => eprintln!("den: {NO_STATUS_HINT}"),
                }
            } else {
                eprintln!("den: {NO_STATUS_HINT}");
            }
        }
        _ => print_reply(reply, json),
    }
}

const NO_STATUS_HINT: &str = "no status reported yet - tab sessions report one by emitting \
     OSC 9;4 progress, an OSC 9 notification or OSC 7501 (status changes only, so a tab that \
     is idle since dend started shows nothing)";

/// One `den list` row: a remote session prints as `host/name`, the form
/// `den focus` and `den kill` take.
fn list_line(info: &den_protocol::SessionInfo) -> String {
    let screen = match info.screen_alive {
        Some(true) => "win",
        Some(false) => "-",
        None => "?",
    };
    let address = match &info.host {
        Some(host) => format!("{host}/{}", info.name),
        None => info.name.clone(),
    };
    let mode = match info.mode {
        Some(mode) => format!(" ({})", mode.as_str()),
        None => String::new(),
    };
    format!(
        "{:<8} {:<9} {:<4} {:<24} {}{mode}",
        kind_display(info.kind),
        view_state(info),
        screen,
        info.display_name,
        address
    )
}

fn run_host_add(
    user_at_host: &str,
    fingerprint: Option<&str>,
    zmx: Option<&std::path::Path>,
) -> std::process::ExitCode {
    let zmx = zmx.map(|p| p.display().to_string());
    let send = |fingerprint: Option<String>| {
        request(Request::HostAdd {
            user_at_host: user_at_host.to_string(),
            fingerprint,
            zmx: zmx.clone(),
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

fn run_host_remove(user_at_host: &str, keep: bool) -> std::process::ExitCode {
    let send = || {
        request(Request::HostRemove {
            user_at_host: user_at_host.to_string(),
            keep,
        })
    };
    match send() {
        Ok(reply) => print_host_remove(user_at_host, &reply),
        Err(down) => {
            eprintln!("den: {down}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn print_host_remove(user_at_host: &str, reply: &Reply) -> std::process::ExitCode {
    match reply {
        Reply::Ok(value) => {
            let Ok(reply) =
                serde_json::from_value::<den_protocol::reply::HostRemoveReply>(value.clone())
            else {
                println!("host {user_at_host} unregistered");
                return std::process::ExitCode::SUCCESS;
            };
            println!("host {} unregistered", reply.host);
            for path in &reply.removed {
                println!("  removed {path}");
            }
            for path in &reply.kept {
                println!("  kept {path} (it was there before den)");
            }
            for warning in &reply.warnings {
                eprintln!("  warning: {warning}");
            }
            std::process::ExitCode::SUCCESS
        }
        Reply::Err(error) => {
            eprintln!("den: {}", error.message);
            std::process::ExitCode::from(error.exit_code())
        }
    }
}

fn run_config_check(path: Option<&std::path::Path>) -> std::process::ExitCode {
    use den_protocol::config::Config;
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
    let path = den_protocol::journal::journal_path();
    let read = match den_protocol::journal::read_journal(&path) {
        Ok(read) => Some(read),
        Err(den_protocol::journal::JournalReadError::NotFound(_)) => None,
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
            None => (
                Vec::new(),
                0,
                den_protocol::journal::JOURNAL_VERSION,
                false,
                false,
            ),
        };
        let observations = den_protocol::journal::fold_observations(&entries);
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

fn print_host_add(user_at_host: &str, reply: &Reply) -> std::process::ExitCode {
    match reply {
        Reply::Ok(value) => {
            let Ok(reply) =
                serde_json::from_value::<den_protocol::reply::HostAddReply>(value.clone())
            else {
                println!("host {user_at_host} registered");
                return std::process::ExitCode::SUCCESS;
            };
            println!("host {} registered", reply.host);
            let version = reply
                .zmx_version
                .as_deref()
                .map(|v| format!(" {v}"))
                .unwrap_or_default();
            match reply.zmx_note.as_deref() {
                Some("present") => println!("  zmx present{version}"),
                Some(note) => println!("  zmx{version}: {note}"),
                None if reply.zmx_pushed => println!("  zmx binary pushed and verified{version}"),
                None => {}
            }
            let note = reply
                .den_note
                .as_deref()
                .map(|note| format!(" ({note})"))
                .unwrap_or_default();
            if let Some(version) = &reply.den_version {
                println!("  den {version} installed, ready to run there{note}");
            } else if reply.den_pushed {
                println!("  den installed, ready to run there{note}");
            }
            if reply.service_started {
                println!("  dend service enabled and running");
            } else if reply.service_installed {
                println!("  dend service installed");
            }
            for warning in &reply.warnings {
                eprintln!("  warning: {warning}");
            }
            std::process::ExitCode::SUCCESS
        }
        Reply::Err(error) => {
            eprintln!("den: {}", error.message);
            std::process::ExitCode::from(error.exit_code())
        }
    }
}

/// `den host status`: one row per provisioned item, the drift next to it, and
/// a non-zero exit when anything drifted, so a script can gate on it.
fn run_host_status(user_at_host: Option<&str>, json: bool) -> std::process::ExitCode {
    let hosts = match user_at_host {
        Some(host) => vec![host.to_string()],
        None => match request(Request::DaemonStatus) {
            Ok(Reply::Ok(value)) => serde_json::from_value::<DaemonStatusInfo>(value)
                .map(|status| status.hosts.into_iter().map(|h| h.host).collect())
                .unwrap_or_default(),
            Ok(Reply::Err(error)) => {
                eprintln!("den: {}", error.message);
                return std::process::ExitCode::from(error.exit_code());
            }
            Err(message) => {
                eprintln!("den: {message}");
                return std::process::ExitCode::FAILURE;
            }
        },
    };
    if hosts.is_empty() {
        eprintln!("den: no hosts registered: `den host add USER@HOST`");
        return std::process::ExitCode::FAILURE;
    }
    let mut drifted = false;
    for host in hosts {
        match request(Request::HostStatus {
            user_at_host: host.clone(),
        }) {
            Ok(reply) => {
                let Reply::Ok(value) = &reply else {
                    print_reply(&reply, json);
                    return std::process::ExitCode::FAILURE;
                };
                if json {
                    print_reply(&reply, true);
                    continue;
                }
                let Ok(status) = serde_json::from_value::<HostStatusReply>(value.clone()) else {
                    print_reply(&reply, false);
                    continue;
                };
                print_host_status(&status);
                drifted |= status.drift > 0;
            }
            Err(message) => {
                eprintln!("den: {message}");
                return std::process::ExitCode::FAILURE;
            }
        }
    }
    if drifted {
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

fn print_host_status(status: &HostStatusReply) {
    let state = if status.registered {
        ""
    } else {
        " (not registered)"
    };
    let arch = status
        .arch
        .as_deref()
        .map(|arch| format!(" [{arch}]"))
        .unwrap_or_default();
    println!("{}{arch}{state}", status.host);
    let width = status
        .items
        .iter()
        .map(|item| item.item.len())
        .max()
        .unwrap_or(0);
    for item in &status.items {
        let version = item
            .version
            .as_deref()
            .map(|v| format!(" ({v})"))
            .unwrap_or_default();
        match &item.drift {
            Some(drift) => println!(
                "  {:width$}  want {}  have {}{version}: {drift}",
                item.item,
                item.wanted,
                item.present,
                width = width
            ),
            None => println!(
                "  {:width$}  want {}  have {}{version}",
                item.item,
                item.wanted,
                item.present,
                width = width
            ),
        }
    }
    if status.drift == 0 {
        println!("  no drift");
    }
}

/// Shows the scanned host keys and returns the fingerprint the user
/// accepts (ED25519 preferred). Refuses when nobody can be asked.
fn confirm_host_keys(user_at_host: &str, keys: &[String]) -> Result<String, String> {
    use den_protocol::HostKey;
    let confirmed = keys
        .iter()
        .find_map(|line| HostKey::parse(line).filter(HostKey::is_ed25519))
        .or_else(|| keys.iter().find_map(|line| HostKey::parse(line)))
        .ok_or_else(|| format!("no host keys scanned for {user_at_host}"))?
        .fingerprint;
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
        // A newer dend's event: show the raw line rather than guess.
        den_protocol::Event::Unknown => return raw.to_string(),
        den_protocol::Event::DaemonStarted { .. } => ("daemon-started", None),
        den_protocol::Event::SessionUpdated { session, .. } => {
            ("session-updated", Some(session.clone()))
        }
        den_protocol::Event::SessionEnded { session, .. } => {
            ("session-ended", Some(session.clone()))
        }
        den_protocol::Event::ScreenOpened { session, .. } => {
            ("screen-opened", Some(session.clone()))
        }
        den_protocol::Event::ScreenClosed { session, .. } => {
            ("screen-closed", Some(session.clone()))
        }
        den_protocol::Event::FocusChanged { session, .. } => ("focus-changed", session.clone()),
        den_protocol::Event::StatusChanged {
            session, status, ..
        } => ("status-changed", Some(format!("{session} {status}"))),
        den_protocol::Event::Notification { session, body, .. } => {
            ("notification", Some(format!("{session} {body}")))
        }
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
        print_clean_title();
    }
    let err = std::process::Command::new(&cmd[0]).args(&cmd[1..]).exec();
    eprintln!("den: gate: could not exec {}: {err}", cmd[0]);
    std::process::ExitCode::FAILURE
}

/// Replaces the correlation token in the visible title with the plain one:
/// the token is how dend finds the screen, and it must not stay in what the
/// user reads. Dend sets `DEN_TITLE_CLEAN`; absent means keep the title.
fn print_clean_title() {
    use std::io::Write;
    let Ok(clean) = std::env::var("DEN_TITLE_CLEAN") else {
        return;
    };
    if clean.is_empty() {
        return;
    }
    print!("{}", osc_title(&clean));
    let _ = std::io::stdout().flush();
}

/// OSC 0 (set window title) for `title`, with control characters dropped:
/// a BEL or ESC inside would end the sequence early and let the rest of
/// the title through as terminal escapes.
fn osc_title(title: &str) -> String {
    let clean: String = title.chars().filter(|c| !c.is_control()).collect();
    format!("\x1b]0;{clean}\x07")
}

/// Whether a client is attached to `session`, via zmx's Info request (its
/// reply does not count the asking connection).
fn session_has_client(session: &str) -> bool {
    use den_protocol::zmx;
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

/// Turns a user-supplied directory into the absolute form the daemon
/// hashes workspace names from. Existing directories are canonicalized (like
/// the cwd default, which the kernel reports symlink-free); `host:path`
/// stays as is; anything else is made absolute lexically.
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
    let rows: Vec<String> = infos
        .iter()
        .map(|info| format!("{}\t{}\t{}", info.name, info.display_name, view_state(info)))
        .collect();
    let lines = match fzf_pick(
        &[
            "--delimiter",
            "\t",
            "--with-nth",
            "2..",
            "--layout",
            "reverse",
        ],
        &rows,
    ) {
        Ok(lines) => lines,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("den pick: fzf not installed");
            return Ok(None);
        }
        Err(e) => return Err(e.to_string()),
    };
    let Some(name) = lines
        .first()
        .and_then(|line| line.split('\t').next())
        .filter(|name| !name.is_empty())
    else {
        return Ok(None);
    };
    Ok(Some(Request::Focus {
        session: name.to_string(),
    }))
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
    fn window_actions_name_the_asking_session_and_nothing_else_does() {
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
        // A long-lived connection drops: retry.
        assert_eq!(
            state.next(Some(255), Duration::from_secs(60)),
            super::Step::Retry(Duration::from_secs(1))
        );
        // The host stays away: quick failures back off, then stop.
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
        // 2, 4, 8, then 16 s apart: about three minutes in all, enough for
        // wifi to come back after a resume.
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

    #[test]
    fn ssh_refuses_inside_a_den_session() {
        let message = super::nested_ssh_error(Some("abc12345-den")).expect("refused");
        assert!(message.contains("abc12345-den"), "{message}");
        assert!(message.contains("fresh terminal"), "{message}");
    }

    fn den_reply(workspaces: Vec<(&str, bool)>) -> den_protocol::reply::DenModeReply {
        den_protocol::reply::DenModeReply {
            host: "testhost".to_string(),
            mode: "den".to_string(),
            workspaces: workspaces
                .into_iter()
                .map(|(name, attached)| den_protocol::reply::RemoteWorkspace {
                    name: name.to_string(),
                    display: name.to_string(),
                    attached,
                    sessions: 1,
                })
                .collect(),
            shell: "ssh-testhost".to_string(),
        }
    }

    /// A host with no workspace is a picker with its `+new` row, not a shell:
    /// a freshly added host is exactly when a new workspace is wanted.
    #[test]
    fn an_empty_host_still_gets_the_picker() {
        assert_eq!(
            super::ssh_action(&den_reply(vec![]), true),
            super::SshAction::Pick
        );
        assert_eq!(
            super::ssh_action(&den_reply(vec![("abcd1234-den", false)]), true),
            super::SshAction::Pick
        );
    }

    #[test]
    fn without_fzf_an_empty_host_falls_back_to_the_plain_session() {
        assert_eq!(
            super::ssh_action(&den_reply(vec![]), false),
            super::SshAction::Shell("ssh-testhost".to_string())
        );
        // A host with workspaces still asks the picker, which reports the
        // missing fzf itself instead of opening a shell nobody asked for.
        assert_eq!(
            super::ssh_action(&den_reply(vec![("abcd1234-den", true)]), false),
            super::SshAction::Pick
        );
    }

    #[test]
    fn ssh_is_allowed_outside_a_den_session() {
        assert_eq!(super::nested_ssh_error(None), None);
        assert_eq!(super::nested_ssh_error(Some("")), None);
    }

    use super::{event_line, list_line, osc_title, resolve_dir};

    fn info(name: &str, host: Option<&str>) -> den_protocol::SessionInfo {
        den_protocol::SessionInfo {
            name: name.to_string(),
            kind: den_protocol::SessionKind::Tab,
            attached: false,
            viewed_from: None,
            created: 0,
            cwd: None,
            host: host.map(str::to_string),
            mode: None,
            display_name: "neovim".to_string(),
            workspace: None,
            screen_alive: None,
            labels: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn list_rows_carry_the_host_in_the_address_form() {
        assert!(list_line(&info("abcd1234-den:neovim", None)).ends_with("abcd1234-den:neovim"));
        let remote = list_line(&info("39b0b07f-den-sessions:neovim", Some("desktop")));
        assert!(
            remote.ends_with("desktop/39b0b07f-den-sessions:neovim"),
            "{remote}"
        );
        assert!(
            remote.starts_with("tab      detached  ?    neovim"),
            "{remote}"
        );
    }

    #[test]
    fn osc_title_cannot_be_escaped() {
        let osc = osc_title("den:ab x\x07\x1b]52;c;cHduZWQ=\x07");
        assert_eq!(osc, "\x1b]0;den:ab x]52;c;cHduZWQ=\x07");
        assert_eq!(osc.matches('\x07').count(), 1);
        assert_eq!(osc.matches('\x1b').count(), 1);
    }

    #[test]
    fn event_line_shows_unknown_events_raw() {
        let raw = r#"{"type":"future-thing","seq":9}"#;
        assert_eq!(event_line(raw), raw);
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

    use super::{Command, ConfigCommand, DaemonCommand, Plan};

    fn planned(command: Command) -> den_protocol::Request {
        match command.plan(false) {
            Plan::Run(request) => request,
            Plan::Done(code) => panic!("expected a request, got exit {:?}", code),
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

    #[test]
    fn event_line_renders_kind_and_detail() {
        let raw = r#"{"type":"session-updated","seq":12,"session":"abcd1234-den"}"#;
        assert_eq!(event_line(raw), "    12  session-updated  abcd1234-den");
        let raw = r#"{"type":"gap","seq":42,"last_contiguous":41}"#;
        assert!(event_line(raw).contains("gap"));
        assert!(event_line(raw).contains("den list"));
        assert_eq!(event_line("not json"), "not json");
    }

    #[test]
    fn window_events_display_as_screen_events() {
        let raw = r#"{"type":"window-opened","seq":3,"session":"abcd1234-den"}"#;
        assert_eq!(event_line(raw), "     3  screen-opened    abcd1234-den");
        let raw = r#"{"type":"window-closed","seq":4,"session":"abcd1234-den"}"#;
        assert_eq!(event_line(raw), "     4  screen-closed    abcd1234-den");
    }

    #[test]
    fn list_kind_words_map_to_the_wire_values() {
        assert_eq!(super::list_kind_wire("workspace"), "project");
        assert_eq!(super::list_kind_wire("tab"), "tool");
        assert_eq!(super::list_kind_wire("ssh"), "ssh");
        assert_eq!(super::list_kind_wire("project"), "project");
    }
}
