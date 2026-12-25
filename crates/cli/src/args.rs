use clap::{Parser, Subcommand};
use clap_complete::Shell;

#[derive(Parser)]
#[command(name = "den", version, about = "niri-native session manager client")]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Open a workspace session (focus or create) in a directory
    Open {
        dir: Option<String>,
        /// Open on a new screen even when run from a terminal
        #[arg(long)]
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
    #[command(hide = true)]
    OpenDetached {
        dir: Option<String>,
        #[arg(last = true)]
        cmd: Vec<String>,
    },
    /// Print a tracked session environment variable
    Env { session: String, key: String },
    #[command(
        about = "Open a session as a tab on the workspace screen. With no `-- argv` the tab name is the command (a program on PATH, or `shell` for $SHELL); with `-- argv` the name is only the tab's label"
    )]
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
    #[command(
        after_long_help = "Columns: KIND (workspace, tab, ssh, other), STATE (attached, \
         detached, or on <client> when a remote screen draws the session), SCREEN (yes = a screen \
         is active on this machine, no = none here, remote = the session lives on a host), TITLE, \
         NAME (host/name for remote sessions). Rows sort by kind, then name. The --json output \
         is unchanged by the text columns."
    )]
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
        #[arg(long, help = "Take every tab session of the named workspaces too")]
        workspace: bool,
        /// Do not ask for confirmation at a terminal
        #[arg(long)]
        force: bool,
    },
    /// Send text to a session (argv or stdin)
    Send { session: String, text: Vec<String> },
    #[command(
        hide = true,
        about = "Write a base64 image from stdin to the clipboard"
    )]
    Clipboard { mime: String },
    #[command(
        hide = true,
        about = "Open a link on the machine that views this session"
    )]
    OpenUrl { url: String },
    /// Dump a session's visible output or scrollback
    Capture {
        session: String,
        #[arg(long)]
        visible: bool,
        #[arg(long)]
        html: bool,
    },
    /// List workspace directories for pickers
    Dirs {
        #[arg(short, long)]
        json: bool,
    },
    #[command(about = "List the configured tool names of den.toml")]
    Tools {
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
    #[command(about = "Mount a remote directory here and print where it is")]
    Mount {
        /// host:path
        target: String,
    },
    /// Forward a host port to 127.0.0.1 and print the local endpoint
    Port {
        /// host:port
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
    #[command(hide = true, about = "Attach only an exact existing session identity")]
    AttachExisting {
        session: String,
        created: u64,
        pid: u32,
    },
    #[command(hide = true, about = "Forget an exact client viewer route")]
    DetachViewer { session: String, route: String },
    #[command(hide = true, about = "Serve a thin-client UNIX route over stdio")]
    RouteBridge { route: String },
    /// Pick folders with fzf and open them as workspaces (the "new workspace"
    /// tab of `den ssh`, runs on the host)
    #[command(hide = true)]
    PickWorkspace,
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
pub(crate) enum HostCommand {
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
    /// Keep one tab of a remote workspace attached; reconnects when ssh drops
    Attach {
        /// user@host
        host: String,
        /// session name on that host
        session: String,
    },
}

#[derive(Subcommand)]
pub(crate) enum ConfigCommand {
    /// Validate den.toml locally (works with the daemon down)
    Check {
        /// File to check instead of the default den.toml
        path: Option<std::path::PathBuf>,
    },
    /// Make the running daemon re-read den.toml
    Reload,
}

#[derive(Subcommand)]
pub(crate) enum DaemonCommand {
    /// Query daemon health
    Status,
}
