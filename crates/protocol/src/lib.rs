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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<crate::config::HostMode>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reopen: bool,
    },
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dir: Option<String>,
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
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        plain: bool,
        #[serde(default)]
        attach: bool,
    },
    Ping,
    AttachSession {
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        route: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client: Option<String>,
    },
    RemoteArgv {
        host: String,
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none", rename = "surface")]
        screen: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
    },
    RemoteTabGone {
        host: String,
        session: String,
    },
    Routed {
        from: String,
        request: Box<Request>,
    },
    Claim {
        #[serde(rename = "project")]
        workspace: String,
    },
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zmx: Option<String>,
    },
    HostStatus {
        user_at_host: String,
    },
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
    Clipboard {
        mime: String,
        data: String,
    },
    ConfigReload,
    DaemonStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum ClientRequest {
    #[serde(rename = "open-project")]
    OpenWorkspace {
        #[serde(rename = "project")]
        workspace: String,
        members: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
    },
    EnsureTab {
        #[serde(rename = "project")]
        workspace: String,
        session: String,
    },
    FocusTab {
        session: String,
    },
    Close {
        #[serde(rename = "project")]
        workspace: String,
    },
    Status {
        session: String,
        status: String,
    },
    Clipboard {
        mime: String,
        data: String,
    },
    Notify {
        session: String,
        body: String,
    },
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
    Unconfirmed,
    Io,
    #[serde(rename = "taken-over")]
    ClaimedByOther,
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
    #[serde(default)]
    pub hosts: Vec<HostHealth>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HostHealth {
    pub host: String,
    pub reachable: bool,
    pub last_ok_unix: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_socket: Option<String>,
    #[serde(default)]
    pub client_socket_bound: bool,
    #[serde(default)]
    pub mount: MountState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MountState {
    #[default]
    Absent,
    Mounted,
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
    Notification {
        seq: u64,
        session: String,
        body: String,
    },
    Gap {
        seq: u64,
        last_contiguous: u64,
    },
    #[serde(other)]
    Unknown,
}

impl Event {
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

pub fn split_remote_dir(dir: &str) -> Option<(&str, &str)> {
    let (host, path) = dir.split_once(':')?;
    let local = host.is_empty() || host.contains('/') || path.is_empty() || path.starts_with("//");
    (!local).then_some((host, path))
}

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
    fn validate_host_never_panics_on_arbitrary_input() {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        for seed in 0..10_000u64 {
            let mut hasher = DefaultHasher::new();
            seed.hash(&mut hasher);
            let mut state = hasher.finish();

            let len = (state % 64) as usize;
            let mut input = String::new();
            for _ in 0..len {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let byte = (state >> 33) as u8;
                input.push(byte as char);
            }

            let result = std::panic::catch_unwind(|| validate_host(&input));
            assert!(result.is_ok(), "validate_host panicked on {input:?}");

            if let Ok(Ok(())) = result {
                assert!(!input.is_empty(), "empty host accepted");
                assert!(
                    !input.starts_with('-'),
                    "dash-prefixed host accepted: {input:?}"
                );
                assert!(
                    !input
                        .chars()
                        .any(|c| c.is_whitespace() || c.is_control() || c == '/'),
                    "host with whitespace/control/slash accepted: {input:?}"
                );
            }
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
