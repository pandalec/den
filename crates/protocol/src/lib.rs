pub mod config;
pub mod journal;
pub mod reply;
pub mod socket;
pub mod zmx;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

pub const PROTOCOL_VERSION: u32 = 1;
pub const PROTOCOL_MIN: u32 = 1;

/// What a peer can actually do, so a caller never has to guess from a
/// backend name or make a second call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Capabilities(pub u32);

impl Capabilities {
    pub const DRAW: Self = Self(1 << 0);
    pub const ZMX: Self = Self(1 << 1);
    pub const TABS: Self = Self(1 << 2);
    pub const USER_SESSION: Self = Self(1 << 3);

    const NAMED: [(Self, &'static str); 4] = [
        (Self::DRAW, "draw"),
        (Self::ZMX, "zmx"),
        (Self::TABS, "tabs"),
        (Self::USER_SESSION, "user-session"),
    ];

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub fn names(self) -> Vec<&'static str> {
        Self::NAMED
            .iter()
            .filter(|(cap, _)| self.contains(*cap))
            .map(|(_, name)| *name)
            .collect()
    }
}

/// Whether two announced protocol ranges share a version.
pub fn protocol_negotiates(peer_min: u32, peer_max: u32) -> bool {
    peer_min <= PROTOCOL_VERSION && PROTOCOL_MIN <= peer_max
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Request {
    List {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<String>,
    },
    Focus {
        session: String,
    },
    Open {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dir: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        cmd: Vec<String>,
        #[serde(default)]
        attach: bool,
        /// How to reach a remote directory when the config leaves it open.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<crate::config::HostMode>,
        /// End the workspace's sessions and open it again in the requested
        /// mode. Without it den refuses to switch a running workspace.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reopen: bool,
    },
    /// Mount a remote directory here and print the mountpoint (for
    /// `cd $(den mount server:~/Git/x)`). Keeps the mount for a while.
    #[serde(rename = "mount", alias = "mount-path")]
    Mount {
        target: String,
    },
    Env {
        session: String,
        key: String,
    },
    #[serde(rename = "tool")]
    Tab {
        name: String,
        /// Start directory of the tab. Also names the workspace unless
        /// `workspace` is given.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dir: Option<String>,
        /// The workspace this tab belongs to, when the caller already knows
        /// it (its `DEN_PROJECT`). Routing hint: the daemon re-validates it.
        #[serde(default, skip_serializing_if = "Option::is_none", rename = "project")]
        workspace: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        argv: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        env: Vec<String>,
    },
    Ssh {
        host: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        /// Force the plain remote shell even on a host that runs den.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        plain: bool,
        /// Attach the shell in the caller's own terminal instead of opening a
        /// screen. The caller decides: only it knows whether it has one.
        #[serde(default)]
        attach: bool,
    },
    /// Liveness and capability probe: protocol version, den version, whether
    /// a compositor backend runs. What `den ssh` asks a host before it
    /// decides between remote-driven mode and a plain session.
    Ping,
    /// Create-or-attach a session by name on this machine; the reply carries
    /// the `attach` description the CLI execs (`den attach-session`).
    AttachSession {
        session: String,
        /// Display route (a unix socket path) of the client this attach
        /// comes from; bound to the session so screen actions go there.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        route: Option<String>,
        /// Name of the client machine (its hostname), shown as where the
        /// session is viewed from.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client: Option<String>,
    },
    /// The ssh argv one tab of a remote workspace runs (`den remote-attach`
    /// asks for it on every (re)connect). Registers the tab's local screen.
    RemoteArgv {
        host: String,
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none", rename = "surface")]
        screen: Option<String>,
        /// The wrapper's own pid, so a claim can close its tab.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
    },
    /// The tab of a remote session ended; forget its screen.
    RemoteTabGone {
        host: String,
        session: String,
    },
    /// A request made from inside session `from` (its `DEN_SESSION`). When
    /// that session was attached from a client screen, screen actions
    /// (open, tab, focus) are drawn there; otherwise it is `request`.
    Routed {
        from: String,
        request: Box<Request>,
    },
    /// Close this machine's own screen of a workspace: another screen
    /// claimed it (`den claim`, run on the host over ssh).
    Claim {
        #[serde(rename = "project")]
        workspace: String,
    },
    /// Open a workspace of a registered den host: the calling terminal (when
    /// it has a screen) becomes the master tab, the rest open as tabs.
    #[serde(rename = "open-remote-project")]
    OpenRemoteWorkspace {
        host: String,
        #[serde(rename = "project")]
        workspace: String,
        #[serde(default, skip_serializing_if = "Option::is_none", rename = "surface")]
        screen: Option<String>,
    },
    Attach {
        session: String,
    },
    Restore {
        #[serde(default, skip_serializing_if = "Option::is_none", rename = "project")]
        workspace: Option<String>,
    },
    Kill {
        sessions: Vec<String>,
        #[serde(default, rename = "project")]
        workspace: bool,
        #[serde(default)]
        force: bool,
    },
    Status {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
    },
    HostAdd {
        user_at_host: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fingerprint: Option<String>,
        /// A zmx binary to copy there instead of the release the host would
        /// fetch (an own build, or a host without egress).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zmx: Option<String>,
    },
    /// What a host has against what `host-add` would put there.
    HostStatus {
        user_at_host: String,
    },
    /// Forget a host and, unless `keep`, undo what `host-add` put there.
    HostRemove {
        user_at_host: String,
        #[serde(default)]
        keep: bool,
    },
    Dirs,
    Send {
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    Capture {
        session: String,
        #[serde(default, rename = "visible", alias = "screen")]
        visible: bool,
        #[serde(default)]
        format: CaptureFormat,
    },
    Events {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<u64>,
    },
    /// An image from the clipboard of the machine that views a session
    /// here, base64: written to this machine's clipboard so a tab that runs
    /// here finds it when it pastes. Sent over the tab's own forward.
    Clipboard {
        mime: String,
        data: String,
    },
    ConfigReload,
    DaemonStatus,
}

/// What a host may ask of the machine whose screen it is drawn on, through
/// the reverse route socket. A type of its own, not a subset check on
/// [`Request`]: whatever is not listed here cannot be said. Names only -
/// never a command line, a screen id or a host (the local dend knows the
/// host from which socket the request came in on). Two payloads are not
/// names, and both are bounded before use: a status (display text, cleaned
/// and cut the way `den status` shows it) and a clipboard image (an
/// `image/*` type and its bytes, which only ever reach the clipboard).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum ClientRequest {
    /// Open a workspace of the host: its first member on a screen, the rest
    /// as tabs of it. `from`, when the ask came from a terminal, is the
    /// session whose screen gets the first member instead.
    #[serde(rename = "open-project")]
    OpenWorkspace {
        #[serde(rename = "project")]
        workspace: String,
        members: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
    },
    /// A tab for `session` (a member of an opened workspace).
    EnsureTab {
        #[serde(rename = "project")]
        workspace: String,
        session: String,
    },
    /// Bring the tab of `session` forward.
    FocusTab { session: String },
    /// Close the tabs of `workspace` here: it is open on another screen now.
    Close {
        #[serde(rename = "project")]
        workspace: String,
    },
    /// `session` on the host has this status now (a tab that waits for the
    /// user reports `blocked`); the screen records it as its own.
    Status { session: String, status: String },
    /// An image from the host's clipboard, base64: put it on this screen's
    /// clipboard, so a copy made there can be pasted here.
    Clipboard { mime: String, data: String },
    /// A notification a tab on the host raised for `session` (an OSC 9 or
    /// 777 it printed): show it on this screen, where the user is looking.
    Notify { session: String, body: String },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum CaptureFormat {
    #[default]
    Vt,
    Html,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorCode {
    Ambiguous,
    NotFound,
    UnreachableHost,
    SpawnFailed,
    NoSession,
    NotProvisioned,
    Unsupported,
    FocusUnverified,
    InvalidArgument,
    /// host-add scanned host keys that the client has not confirmed yet;
    /// `matches` lists their fingerprints.
    Unconfirmed,
    Io,
    /// The workspace was claimed by another screen on this host: a client
    /// screen that still shows it must not attach again until it is opened
    /// afresh.
    #[serde(rename = "taken-over")]
    ClaimedByOther,
    /// A code this version does not know (a newer dend). Treated like `Io`.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matches: Vec<String>,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            matches: Vec::new(),
        }
    }

    pub fn ambiguous(matches: Vec<String>) -> Self {
        Self {
            code: ErrorCode::Ambiguous,
            message: format!("ambiguous session: matches [{}]", matches.join(", ")),
            matches,
        }
    }

    pub fn exit_code(&self) -> u8 {
        match self.code {
            ErrorCode::UnreachableHost => 2,
            ErrorCode::Ambiguous => 3,
            ErrorCode::NotFound
            | ErrorCode::NoSession
            | ErrorCode::SpawnFailed
            | ErrorCode::NotProvisioned
            | ErrorCode::Unsupported
            | ErrorCode::FocusUnverified
            | ErrorCode::InvalidArgument
            | ErrorCode::Unconfirmed
            | ErrorCode::Io
            | ErrorCode::ClaimedByOther
            | ErrorCode::Unknown => 1,
        }
    }
}

impl From<std::io::Error> for ApiError {
    fn from(error: std::io::Error) -> Self {
        ApiError::new(ErrorCode::Io, error.to_string())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Ok(serde_json::Value),
    Err(ApiError),
}

impl Serialize for Reply {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = match self {
            Reply::Ok(value) => serde_json::json!({ "ok": value }),
            Reply::Err(error) => serde_json::json!({ "err": error }),
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Reply {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        match &value {
            serde_json::Value::Object(map) => {
                if let Some(ok) = map.get("ok") {
                    return Ok(Reply::Ok(ok.clone()));
                }
                if let Some(err) = map.get("err") {
                    let error: ApiError =
                        serde_json::from_value(err.clone()).map_err(serde::de::Error::custom)?;
                    return Ok(Reply::Err(error));
                }
                Err(serde::de::Error::custom("reply needs an `ok` or `err` key"))
            }
            _ => Err(serde::de::Error::custom("reply must be an object")),
        }
    }
}

impl Reply {
    pub fn ok<T: Serialize>(value: T) -> Self {
        Reply::Ok(serde_json::to_value(value).expect("serializable"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKey {
    pub fingerprint: String,
    pub kind: Option<String>,
}

impl HostKey {
    pub fn parse(line: &str) -> Option<Self> {
        let fingerprint = line
            .split_whitespace()
            .find(|token| token.starts_with("SHA256:"))?
            .to_string();
        let kind = line
            .split_once('(')
            .and_then(|(_, rest)| rest.split_once(')'))
            .map(|(kind, _)| kind.to_string());
        Some(Self { fingerprint, kind })
    }

    pub fn is_ed25519(&self) -> bool {
        self.kind.as_deref() == Some("ED25519")
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum SessionKind {
    #[serde(rename = "project")]
    Workspace,
    #[serde(rename = "tool")]
    Tab,
    Ssh,
    Other,
}

impl SessionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Workspace => "project",
            Self::Tab => "tool",
            Self::Ssh => "ssh",
            Self::Other => "other",
        }
    }

    /// The word a `Request::List` filter carries, so the stringly form stops
    /// crossing the wire. The names are the ones serde writes.
    pub fn from_wire(word: &str) -> Option<Self> {
        match word {
            "project" => Some(Self::Workspace),
            "tool" => Some(Self::Tab),
            "ssh" => Some(Self::Ssh),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionInfo {
    pub name: String,
    pub kind: SessionKind,
    pub attached: bool,
    /// The screen that shows this session when that is not this machine:
    /// the name of the client that drives it over `den ssh`. Absent when it
    /// is viewed here, or not at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewed_from: Option<String>,
    pub created: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(rename = "display")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "project")]
    pub workspace: Option<String>,
    /// How the workspace is reached: `mount` for a local session that works on
    /// a mounted remote directory. Absent means local files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<crate::config::HostMode>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "window_alive"
    )]
    pub screen_alive: Option<bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DaemonStatusInfo {
    pub protocol_version: u32,
    pub uptime_secs: u64,
    pub backend: String,
    pub registry_size: usize,
    pub sessions: usize,
    pub last_reconcile_unix: Option<u64>,
    pub version: String,
    /// Registered hosts and whether their last poll worked.
    #[serde(default)]
    pub hosts: Vec<HostHealth>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HostHealth {
    pub host: String,
    pub reachable: bool,
    /// Unix seconds of the last successful poll.
    pub last_ok_unix: Option<u64>,
    /// Why the last poll failed, while unreachable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// This machine's socket for that host's display route, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_socket: Option<String>,
    /// Whether this dend listens there: a route to a stale socket is the one
    /// failure a tab cannot recover from by itself.
    #[serde(default)]
    pub client_socket_bound: bool,
    /// This machine's mount of the host, if it has one.
    #[serde(default)]
    pub mount: MountState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MountState {
    /// No mount of the host here.
    #[default]
    Absent,
    /// Mounted and answering.
    Mounted,
    /// Mounted, but the host side is gone (a dead sshfs, EIO on access).
    Stale,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Event {
    DaemonStarted {
        seq: u64,
    },
    SessionUpdated {
        seq: u64,
        session: String,
    },
    SessionEnded {
        seq: u64,
        session: String,
    },
    #[serde(rename = "window-opened")]
    ScreenOpened {
        seq: u64,
        session: String,
    },
    #[serde(rename = "window-closed")]
    ScreenClosed {
        seq: u64,
        session: String,
    },
    FocusChanged {
        seq: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
    },
    StatusChanged {
        seq: u64,
        session: String,
        status: String,
    },
    /// A tab in `session` asked for attention with a notification escape.
    Notification {
        seq: u64,
        session: String,
        body: String,
    },
    Gap {
        seq: u64,
        last_contiguous: u64,
    },
    /// An event type this version does not know (a newer dend). Clients skip
    /// it; its `seq` is not kept, so read it from the raw line if needed.
    #[serde(other)]
    Unknown,
}

impl Event {
    /// The event's sequence number; 0 for [`Event::Unknown`].
    pub fn seq(&self) -> u64 {
        match self {
            Event::Unknown => 0,
            Event::DaemonStarted { seq }
            | Event::SessionUpdated { seq, .. }
            | Event::SessionEnded { seq, .. }
            | Event::ScreenOpened { seq, .. }
            | Event::ScreenClosed { seq, .. }
            | Event::FocusChanged { seq, .. }
            | Event::StatusChanged { seq, .. }
            | Event::Notification { seq, .. }
            | Event::Gap { seq, .. } => *seq,
        }
    }
}

/// Checks that `host` is safe to hand to ssh as a destination: it must not
/// start with `-` (ssh would parse it as an option, e.g. `-oProxyCommand=`),
/// and must not contain whitespace, control characters or `/` (den
/// addresses remote sessions as `host/session`).
pub fn validate_host(host: &str) -> Result<(), String> {
    if host.is_empty() {
        return Err("host is empty".to_string());
    }
    if host.starts_with('-') {
        return Err(format!("host must not start with '-': {host:?}"));
    }
    if let Some(c) = host
        .chars()
        .find(|c| c.is_whitespace() || c.is_control() || *c == '/')
    {
        return Err(format!("host contains {c:?}: {host:?}"));
    }
    Ok(())
}

/// Splits a remote workspace address `host:path` (as in `den open
/// pandale.de:~/Git/den`) into host and path. Local paths never match: a
/// host part containing `/` is a local path with a colon in it.
pub fn split_remote_dir(dir: &str) -> Option<(&str, &str)> {
    let (host, path) = dir.split_once(':')?;
    let local = host.is_empty() || host.contains('/') || path.is_empty() || path.starts_with("//");
    (!local).then_some((host, path))
}

/// Lexically normalizes an absolute directory: drops `.` components,
/// duplicate and trailing slashes, and resolves `..` against the path
/// itself. Workspace identity hashes this form, so `/a/den`, `/a/den/` and
/// `/a/./den` are the same workspace. Returns `None` for relative paths,
/// which have no meaning to the daemon (its cwd is not the client's).
pub fn normalize_dir(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_name_what_they_hold() {
        let caps = Capabilities::DRAW.union(Capabilities::ZMX);
        assert!(caps.contains(Capabilities::DRAW));
        assert!(!caps.contains(Capabilities::TABS));
        assert_eq!(caps.names(), vec!["draw", "zmx"]);
        assert_eq!(Capabilities::default().names(), Vec::<&str>::new());
    }

    #[test]
    fn a_reply_carries_capabilities_as_plain_bits() {
        let reply = crate::reply::PingReply {
            protocol_version: PROTOCOL_VERSION,
            protocol_min: PROTOCOL_MIN,
            version: "0.8.1".to_string(),
            backend: "niri".to_string(),
            compositor: true,
            runtime_dir: None,
            capabilities: Some(Capabilities::DRAW),
            arch: Some("x86_64".to_string()),
        };
        let json = serde_json::to_value(&reply).unwrap();
        assert_eq!(json["capabilities"], 1);
        assert_eq!(json["protocol_min"], PROTOCOL_MIN);
        let back: crate::reply::PingReply = serde_json::from_value(json).unwrap();
        assert_eq!(back, reply);
    }

    #[test]
    fn an_older_reply_still_parses_without_the_new_fields() {
        let json = serde_json::json!({
            "protocol_version": 1, "version": "0.8.0", "backend": "none", "compositor": false
        });
        let reply: crate::reply::PingReply = serde_json::from_value(json).unwrap();
        assert_eq!(reply.protocol_min, PROTOCOL_MIN);
        assert_eq!(reply.capabilities, None);
        assert_eq!(reply.arch, None);
    }

    #[test]
    fn protocol_ranges_overlap_or_they_do_not() {
        assert!(protocol_negotiates(1, 1));
        assert!(protocol_negotiates(1, 5));
        assert!(!protocol_negotiates(2, 5));
        assert!(!protocol_negotiates(1, 0));
    }

    #[test]
    fn remote_dirs_split_only_on_a_host_prefix() {
        assert_eq!(
            split_remote_dir("pandale.de:~/Git/den"),
            Some(("pandale.de", "~/Git/den"))
        );
        assert_eq!(split_remote_dir("/tmp/a:b"), None);
        assert_eq!(split_remote_dir("/home/p/den"), None);
        assert_eq!(split_remote_dir(":x"), None);
        assert_eq!(split_remote_dir("host:"), None);
        assert_eq!(split_remote_dir("https://example"), None);
    }

    #[test]
    fn hostile_hosts_are_rejected() {
        assert!(validate_host("pandale.de").is_ok());
        assert!(validate_host("panda@pandale.de").is_ok());
        for bad in [
            "",
            "-oProxyCommand=touch /tmp/x",
            "a b",
            "a\nb",
            "host/x",
            "a\u{1b}b",
        ] {
            assert!(validate_host(bad).is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn normalize_dir_is_lexical_and_absolute_only() {
        let n = |p: &str| normalize_dir(Path::new(p)).map(|p| p.display().to_string());
        assert_eq!(n("/a/den/").as_deref(), Some("/a/den"));
        assert_eq!(n("/a/./den//").as_deref(), Some("/a/den"));
        assert_eq!(n("/a/b/../den").as_deref(), Some("/a/den"));
        assert_eq!(n("/..").as_deref(), Some("/"));
        assert_eq!(n("."), None);
        assert_eq!(n("den"), None);
    }

    #[test]
    fn a_scanned_host_key_line_yields_its_fingerprint_and_type() {
        let key = HostKey::parse("newhost.de ssh-ed25519 AAAAC3Nza SHA256:abc123").unwrap();
        assert_eq!(key.fingerprint, "SHA256:abc123");
        assert_eq!(key.kind, None);
        assert!(!key.is_ed25519());
        let key = HostKey::parse("256 SHA256:abc123 newhost.de (ED25519)").unwrap();
        assert_eq!(key.fingerprint, "SHA256:abc123");
        assert!(key.is_ed25519());
        let key = HostKey::parse("3072 SHA256:xyz newhost.de (RSA)").unwrap();
        assert_eq!(key.kind.as_deref(), Some("RSA"));
        assert!(!key.is_ed25519());
        assert!(HostKey::parse("no fingerprint here").is_none());
    }

    #[test]
    fn open_project_tolerates_a_peer_without_the_asking_tab() {
        let older: ClientRequest = serde_json::from_str(
            r#"{"op":"open-project","project":"abcd1234-den","members":["abcd1234-den:nvim"]}"#,
        )
        .unwrap();
        assert_eq!(
            older,
            ClientRequest::OpenWorkspace {
                workspace: "abcd1234-den".to_string(),
                members: vec!["abcd1234-den:nvim".to_string()],
                from: None,
            }
        );
        let newer = ClientRequest::OpenWorkspace {
            workspace: "abcd1234-den".to_string(),
            members: vec!["abcd1234-den:nvim".to_string()],
            from: Some("ssh-desktop".to_string()),
        };
        assert_eq!(
            serde_json::to_string(&newer).unwrap(),
            r#"{"op":"open-project","project":"abcd1234-den","members":["abcd1234-den:nvim"],"from":"ssh-desktop"}"#
        );
    }
}
