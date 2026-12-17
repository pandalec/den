mod client;

use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::Shell;
use client::{events_stream, exit_code, print_reply, request};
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
    /// Open a project session (focus or create) in a directory
    Open {
        dir: Option<String>,
        /// Open in a new window even when run from a terminal
        #[arg(long)]
        window: bool,
        /// How to reach a remote directory: auto (default), ssh or mount
        #[arg(long, value_name = "MODE")]
        mode: Option<String>,
        /// End the project's sessions and open it again in the requested mode
        #[arg(long)]
        reopen: bool,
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
        /// Only this kind: project, tool, ssh or other (project: projects only,
        /// including projects that have tool tabs only)
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Only this host's sessions
        #[arg(long)]
        host: Option<String>,
    },
    /// Kill sessions
    Kill {
        /// Session names, or <host>/<name> (also <host>/<project> with --project)
        sessions: Vec<String>,
        /// Take every tool session of the named projects too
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
    /// Mount a remote directory here and print where it is
    Path {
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
    /// Pick folders with fzf and open them as projects (the "new project"
    /// tab of `den ssh`, runs on the host)
    #[command(hide = true)]
    PickDir,
    /// Keep one tab of a remote project attached; reconnects when ssh drops
    RemoteAttach { host: String, session: String },
    /// Close this machine's own window of a project (another screen took it)
    Claim { project: String },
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
        shell: CompletionShell,
    },
    /// Start dend (for niri spawn-at-startup) or query its status
    Daemon {
        #[command(subcommand)]
        command: Option<DaemonCommand>,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum CompletionShell {
    Bash,
    Fish,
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
        /// Copy this zmx binary instead of letting the host fetch its own
        /// release (an own build, or a host without internet access)
        #[arg(long, value_name = "PATH")]
        zmx: Option<std::path::PathBuf>,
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
    if let Command::Completions { shell } = &cli.command {
        let shell = match shell {
            CompletionShell::Bash => Shell::Bash,
            CompletionShell::Fish => Shell::Fish,
        };
        clap_complete::generate(shell, &mut Cli::command(), "den", &mut std::io::stdout());
        return std::process::ExitCode::SUCCESS;
    }
    if matches!(cli.command, Command::Daemon { command: None }) {
        return exec_dend();
    }
    if let Command::Events { since, json } = cli.command {
        return run_events(since, json);
    }
    if let Command::Host {
        command:
            HostCommand::Add {
                user_at_host,
                fingerprint,
                zmx,
            },
    } = &cli.command
    {
        return run_host_add(user_at_host, fingerprint.as_deref(), zmx.as_deref());
    }
    if let Command::Gate { cmd } = &cli.command {
        return run_gate(cmd);
    }
    if let Command::RemoteAttach { host, session } = &cli.command {
        return run_remote_attach(host, session);
    }
    if let Command::AttachSession { session } = &cli.command {
        return run_attach_session(session);
    }
    if matches!(cli.command, Command::PickDir) {
        return run_pick_dir();
    }
    if let Command::Config {
        command: ConfigCommand::Check { path },
    } = &cli.command
    {
        return run_config_check(path.as_deref());
    }
    if matches!(cli.command, Command::Ssh { .. })
        && let Some(message) = nested_ssh_error(std::env::var("DEN_SESSION").ok().as_deref())
    {
        eprintln!("den: {message}");
        return std::process::ExitCode::FAILURE;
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
            | Command::Ping { json: true }
            | Command::Dirs { json: true }
            | Command::Status { json: true, .. }
    );
    let reply = match request_with_skew_fallback(req) {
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
        && matches!(cli.command, Command::Ssh { .. })
        && value.get("mode").and_then(|m| m.as_str()) == Some("den")
    {
        return run_ssh_den(value);
    }
    if let Reply::Ok(value) = &reply
        && matches!(cli.command, Command::Open { .. } | Command::Ssh { .. })
        && let Some(attach) = value.get("attach")
    {
        if let Some(hint) = value.get("hint").and_then(|h| h.as_str()) {
            eprintln!("den: {hint}");
        }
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
        // Over ssh the shell that ran us left PWD at the login directory.
        // Tools that trust $PWD (yazi among them) would start there instead
        // of in `dir`.
        cmd.env("PWD", dir);
    }
    cmd.env_remove("ZMX_SESSION");
    // The route is a fact about this connection, not about the session:
    // the session must not carry it into later attaches.
    cmd.env_remove("DEN_ROUTE");
    if let Some(vars) = attach.get("env").and_then(|e| e.as_array()) {
        for var in vars.iter().filter_map(|v| v.as_str()) {
            if let Some((key, value)) = var.split_once('=') {
                cmd.env(key, value);
            }
        }
    }
    let err = cmd.exec();
    eprintln!("den: open: could not attach to {session}: {err}");
    false
}

/// Sends `request`, wrapped as `routed` when it is made inside a den
/// session. A dend that still runs the previous build does not know that
/// wrapper (it answers "malformed request"): then the plain request goes,
/// so `n`, `den tool` and the editor keys keep working until dend restarts.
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

/// Window actions made inside a den session say which session asked, so a
/// session attached from another screen draws on that screen.
fn routed(request: Request, from: Option<&str>) -> Request {
    match (request, from.filter(|f| !f.is_empty())) {
        (
            request @ (Request::Open { .. }
            | Request::Tool { .. }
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
/// session over `den ssh` (it has no window on this machine).
fn state_label(info: &den_protocol::SessionInfo) -> String {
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
        Reply::Ok(value) => match value.get("attach") {
            Some(attach) if run_attach(attach) => std::process::ExitCode::SUCCESS,
            _ => std::process::ExitCode::FAILURE,
        },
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
/// remote project. It registers this tab's own surface with the local dend,
/// then runs the ssh the dend hands out, again after a dropped connection.
fn run_remote_attach(host: &str, session: &str) -> std::process::ExitCode {
    let surface = std::env::var("GHOSTTY_SURFACE_ID")
        .ok()
        .filter(|s| !s.is_empty());
    print_clean_title();
    let mut state = Reconnect::default();
    let mut code = std::process::ExitCode::SUCCESS;
    // A bad or missing den.toml only means no color: the tab must still work.
    let color = den_protocol::config::Config::load(&den_protocol::config::Config::path())
        .ok()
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
            surface: surface.clone(),
            pid: Some(std::process::id()),
        }) {
            Ok(reply) => reply,
            Err(down) => {
                eprintln!("den: {down}");
                return std::process::ExitCode::FAILURE;
            }
        };
        let argv: Vec<String> = match &reply {
            Reply::Ok(value) => value
                .get("argv")
                .and_then(|a| a.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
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

/// The picker row that starts a new project on the host (project names
/// start with a hash, so no project can be called this).
const NEW_PROJECT: &str = "+new";

/// The session of the "new project" tab: the host runs `den pick-dir` in it.
/// The pid keeps two clients (or two tries) apart.
fn new_project_session() -> String {
    format!("ssh-newproject-{}", std::process::id())
}

/// `den pick-dir`, on the host: pick folders like `n` does and open them.
/// The tab has a route (`DEN_SESSION`), so `den open` draws the project on
/// the client's screen. When the picker ends the session ends, and the tab
/// with it.
fn run_pick_dir() -> std::process::ExitCode {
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
    let mut dirs: Vec<String> = value["dirs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d.as_str())
        .filter(|d| *d != home)
        .map(|d| d.strip_prefix(&format!("{home}/")).unwrap_or(d).to_string())
        .collect();
    dirs.sort();
    let mut fzf = match std::process::Command::new("fzf")
        .args([
            "--multi",
            "--layout",
            "reverse",
            "--prompt",
            "new project> ",
        ])
        .arg("--preview")
        .arg(format!("ls -A {home}/{{}}"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
    {
        Ok(fzf) => fzf,
        Err(_) => {
            eprintln!("den: fzf not installed on this host (needed to pick a folder)");
            return std::process::ExitCode::FAILURE;
        }
    };
    {
        let stdin = fzf.stdin.as_mut().expect("fzf stdin");
        for dir in &dirs {
            let _ = writeln!(stdin, "{dir}");
        }
    }
    fzf.stdin = None;
    let output = match fzf.wait_with_output() {
        Ok(output) => output,
        Err(e) => {
            eprintln!("den: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let picked: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| format!("{home}/{l}"))
        .collect();
    let program = std::env::current_exe().unwrap_or_else(|_| "den".into());
    let mut code = 0u8;
    for (i, dir) in picked.iter().enumerate() {
        let mut command = std::process::Command::new(&program);
        command.arg("open");
        if i > 0 {
            command.arg("--window");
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

/// The project picker of `den ssh` on a host that runs den: projects only.
fn pick_project(projects: &[serde_json::Value]) -> Result<Option<String>, String> {
    let mut fzf = std::process::Command::new("fzf")
        .args([
            "--delimiter",
            "\t",
            "--with-nth",
            "2..",
            "--layout",
            "reverse",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|_| "den ssh: fzf not installed (needed to pick a project)".to_string())?;
    {
        let stdin = fzf.stdin.as_mut().expect("fzf stdin");
        let _ = writeln!(stdin, "{NEW_PROJECT}\t+ new project");
        for project in projects {
            let name = project["name"].as_str().unwrap_or_default();
            let state = if project["attached"].as_bool() == Some(true) {
                "attached"
            } else {
                "detached"
            };
            let _ = writeln!(
                stdin,
                "{name}\t{}\t{state}\t{} sessions",
                project["display"].as_str().unwrap_or(name),
                project["sessions"].as_u64().unwrap_or(0)
            );
        }
    }
    fzf.stdin = None;
    let output = fzf.wait_with_output().map_err(|e| e.to_string())?;
    let choice = String::from_utf8_lossy(&output.stdout);
    Ok(choice
        .lines()
        .next()
        .and_then(|line| line.split('\t').next())
        .filter(|name| !name.is_empty())
        .map(str::to_string))
}

/// `den ssh <host>` on a host that runs den: pick a project, then this
/// terminal becomes the project's first tab and the rest open beside it.
fn run_ssh_den(value: &serde_json::Value) -> std::process::ExitCode {
    use std::io::IsTerminal;
    use std::os::unix::process::CommandExt;
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        eprintln!("den: den ssh needs a terminal to pick a project");
        return std::process::ExitCode::FAILURE;
    }
    let host = value["host"].as_str().unwrap_or_default();
    let projects = value["projects"].as_array().cloned().unwrap_or_default();
    if projects.is_empty() {
        // Nothing to pick: a shell on the host (with a route, so `n` works).
        let shell = value["shell"].as_str().unwrap_or_default();
        let program = std::env::current_exe().unwrap_or_else(|_| "den".into());
        let err = std::process::Command::new(program)
            .args(["remote-attach", host, shell])
            .exec();
        eprintln!("den: cannot start the tab wrapper: {err}");
        return std::process::ExitCode::FAILURE;
    }
    let project = match pick_project(&projects) {
        Ok(Some(project)) => project,
        Ok(None) => return std::process::ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("den: {message}");
            return std::process::ExitCode::FAILURE;
        }
    };
    if project == NEW_PROJECT {
        let program = std::env::current_exe().unwrap_or_else(|_| "den".into());
        let err = std::process::Command::new(program)
            .args(["remote-attach", host, &new_project_session()])
            .exec();
        eprintln!("den: cannot start the tab wrapper: {err}");
        return std::process::ExitCode::FAILURE;
    }
    let reply = match request(Request::OpenRemoteProject {
        host: host.to_string(),
        project,
        surface: std::env::var("GHOSTTY_SURFACE_ID")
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
    for error in value["errors"].as_array().into_iter().flatten() {
        if let Some(error) = error.as_str() {
            eprintln!("den: {error}");
        }
    }
    let argv: Vec<&str> = value["attach"]["argv"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let Some((_, args)) = argv.split_first() else {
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
        "already inside a den project ({session}); open a fresh terminal and run den ssh there"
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
    match command {
        Command::Path { .. } => match value["path"].as_str() {
            Some(path) => println!("{path}"),
            None => println!("{value}"),
        },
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
                println!("{}", list_line(info));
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
        Command::Ping { .. } => {
            println!(
                "protocol {} - den {} - compositor {}",
                value["protocol_version"],
                value["version"].as_str().unwrap_or("?"),
                if value["compositor"].as_bool() == Some(true) {
                    "yes"
                } else {
                    "no"
                }
            );
        }
        Command::Ssh { .. } => {
            if let Some(hint) = value.get("hint").and_then(|h| h.as_str()) {
                eprintln!("den: {hint}");
            }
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

/// One `den list` row: a remote session prints as `host/name`, the form
/// `den focus` and `den kill` take.
fn list_line(info: &den_protocol::SessionInfo) -> String {
    let window = match info.window_alive {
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
        kind_str(&info.kind),
        state_label(info),
        window,
        info.display,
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
            let version = value["zmx_version"]
                .as_str()
                .map(|v| format!(" {v}"))
                .unwrap_or_default();
            match value["zmx_note"].as_str() {
                Some("present") => println!("  zmx present{version}"),
                Some(note) => println!("  zmx{version}: {note}"),
                None if value["zmx_pushed"].as_bool() == Some(true) => {
                    println!("  zmx binary pushed and verified{version}");
                }
                None => {}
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
        // A newer dend's event: show the raw line rather than guess.
        den_protocol::Event::Unknown => return raw.to_string(),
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
        print_clean_title();
    }
    let err = std::process::Command::new(&cmd[0]).args(&cmd[1..]).exec();
    eprintln!("den: gate: could not exec {}: {err}", cmd[0]);
    std::process::ExitCode::FAILURE
}

/// Replaces the correlation token in the visible title with the plain one:
/// the token is how dend finds the window, and it must not stay in what the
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

fn build_request(command: &Command) -> Result<Option<Request>, String> {
    let request = match command {
        Command::Open {
            dir,
            cmd,
            window,
            mode,
            reopen,
        } => {
            let dir = resolve_dir(dir.as_deref())?;
            let mode = match mode.as_deref() {
                Some(value) => Some(value.parse::<den_protocol::config::HostMode>()?),
                None => None,
            };
            Request::Open {
                dir: Some(dir),
                cmd: cmd.clone(),
                attach: !window && std::io::stdout().is_terminal(),
                mode,
                reopen: *reopen,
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
            project: std::env::var("DEN_PROJECT").ok().filter(|p| !p.is_empty()),
            argv: argv.clone(),
            env: env.clone(),
        },
        Command::Restore { project } => Request::Restore {
            project: project.clone(),
        },
        Command::Ssh { host, args } => {
            // The project picker needs a terminal; from a panel or a key
            // binding the plain session (in a new window) is what it was.
            let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
            Request::Ssh {
                host: host.clone(),
                args: args.clone(),
                plain: !terminal,
                attach: terminal,
            }
        }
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
                    zmx,
                },
        } => Request::HostAdd {
            user_at_host: user_at_host.clone(),
            fingerprint: fingerprint.clone(),
            zmx: zmx.as_ref().map(|p| p.display().to_string()),
        },
        Command::Path { target } => Request::MountPath {
            target: target.clone(),
        },
        Command::Pick => {
            return pick();
        }
        Command::Gate { .. }
        | Command::AttachSession { .. }
        | Command::PickDir
        | Command::RemoteAttach { .. }
        | Command::Completions { .. } => {
            return Ok(None);
        }
        Command::Ping { .. } => Request::Ping,
        Command::Claim { project } => Request::Claim {
            project: project.clone(),
        },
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
            let state = state_label(info);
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
    #[test]
    fn only_a_parse_failure_counts_as_an_older_daemon() {
        use den_protocol::{ApiError, ErrorCode};
        assert!(super::is_unknown_request(&ApiError::new(
            ErrorCode::Io,
            "malformed request: unknown variant `routed`"
        )));
        assert!(!super::is_unknown_request(&ApiError::new(
            ErrorCode::Io,
            "tool requires a directory"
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

    #[test]
    fn ssh_is_allowed_outside_a_den_session() {
        assert_eq!(super::nested_ssh_error(None), None);
        assert_eq!(super::nested_ssh_error(Some("")), None);
    }

    use super::{event_line, list_line, osc_title, resolve_dir};

    fn info(name: &str, host: Option<&str>) -> den_protocol::SessionInfo {
        den_protocol::SessionInfo {
            name: name.to_string(),
            kind: den_protocol::SessionKind::Tool,
            attached: false,
            viewed_from: None,
            created: 0,
            cwd: None,
            host: host.map(str::to_string),
            mode: None,
            display: "neovim".to_string(),
            project: None,
            window_alive: None,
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
            remote.starts_with("tool     detached  ?    neovim"),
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
