pub mod reply;
pub mod util;

pub use util::{MAX_URL_CHARS, normalize_dir, split_remote_dir, validate_host, validate_url};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;

pub const PROTOCOL_VERSION: u32 = 2;
pub const PROTOCOL_MIN: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Capabilities(pub u32);

impl Capabilities {
    pub const DRAW: Self = Self(1 << 0);
    pub const ZMX: Self = Self(1 << 1);
    pub const TABS: Self = Self(1 << 2);
    pub const USER_SESSION: Self = Self(1 << 3);
    pub const ATTACH_EXISTING: Self = Self(1 << 4);
    pub const ATTACH_READY: Self = Self(1 << 5);

    const NAMED: [(Self, &'static str); 6] = [
        (Self::DRAW, "draw"),
        (Self::ZMX, "zmx"),
        (Self::TABS, "tabs"),
        (Self::USER_SESSION, "user-session"),
        (Self::ATTACH_EXISTING, "attach-existing"),
        (Self::ATTACH_READY, "attach-ready"),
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
        mode: Option<den_config::HostMode>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reopen: bool,
    },
    OpenDetached {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dir: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        cmd: Vec<String>,
    },
    Mount {
        target: String,
    },
    Env {
        session: String,
        key: String,
    },
    Tab {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dir: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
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
    AttachExisting {
        session: String,
        created: u64,
        pid: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        route: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client: Option<String>,
    },
    DetachViewer {
        session: String,
        route: String,
    },
    RemoteArgv {
        host: String,
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        screen: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
    },
    RemoteTabGone {
        host: String,
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<u64>,
    },
    Routed {
        from: String,
        request: Box<Request>,
    },
    Claim {
        workspace: String,
    },
    OpenRemoteWorkspace {
        host: String,
        workspace: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        screen: Option<String>,
    },
    Attach {
        session: String,
    },
    Restore {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
    },
    Kill {
        sessions: Vec<String>,
        #[serde(default)]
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        take_back: Option<Vec<String>>,
    },
    HostStatus {
        user_at_host: String,
    },
    HostRemove {
        user_at_host: String,
        #[serde(default)]
        keep: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        take_back: Option<Vec<String>>,
    },
    Dirs,
    Tools,
    Send {
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    Capture {
        session: String,
        #[serde(default)]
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
    OpenUrl {
        url: String,
    },
    Port {
        target: String,
    },
    ConfigReload,
    DaemonStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum ClientRequest {
    OpenWorkspace {
        workspace: String,
        members: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
    },
    EnsureTab {
        workspace: String,
        session: String,
    },
    FocusTab {
        session: String,
    },
    Close {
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
    OpenUrl {
        url: String,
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
    ConfirmTools,
    Io,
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
            | ErrorCode::ConfirmTools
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
    SessionOpened(reply::SessionOpened),
    SessionAttach(reply::SessionAttach),
    Open(reply::OpenReply),
    SessionFocus(reply::SessionFocus),
    SessionStatus(reply::SessionStatus),
    Send(reply::SendReply),
    Capture(reply::CaptureReply),
    Env(reply::EnvReply),
    Dirs(reply::DirsReply),
    ConfigReload(reply::ConfigReloadReply),
    Kill(reply::KillReply),
    Restore(reply::RestoreReply),
    Claim(reply::ClaimReply),
    RemoteTabGone(reply::RemoteTabGoneReply),
    Clipboard(reply::ClipboardReply),
    Mount(reply::MountReply),
    RemoteArgv(reply::RemoteArgvReply),
    Ping(reply::PingReply),
    HostAdd(reply::HostAddReply),
    HostStatus(reply::HostStatusReply),
    HostRemove(reply::HostRemoveReply),
    DenMode(reply::DenModeReply),
    OpenRemoteWorkspace(reply::OpenRemoteWorkspaceReply),
    RemotePanel(reply::RemotePanelReply),
    Err(ApiError),
}

impl Reply {
    fn to_ok_value(&self) -> Result<serde_json::Value, serde_json::Error> {
        match self {
            Reply::Ok(v) => Ok(v.clone()),
            Reply::SessionOpened(v) => serde_json::to_value(v),
            Reply::SessionAttach(v) => serde_json::to_value(v),
            Reply::Open(v) => serde_json::to_value(v),
            Reply::SessionFocus(v) => serde_json::to_value(v),
            Reply::SessionStatus(v) => serde_json::to_value(v),
            Reply::Send(v) => serde_json::to_value(v),
            Reply::Capture(v) => serde_json::to_value(v),
            Reply::Env(v) => serde_json::to_value(v),
            Reply::Dirs(v) => serde_json::to_value(v),
            Reply::ConfigReload(v) => serde_json::to_value(v),
            Reply::Kill(v) => serde_json::to_value(v),
            Reply::Restore(v) => serde_json::to_value(v),
            Reply::Claim(v) => serde_json::to_value(v),
            Reply::RemoteTabGone(v) => serde_json::to_value(v),
            Reply::Clipboard(v) => serde_json::to_value(v),
            Reply::Mount(v) => serde_json::to_value(v),
            Reply::RemoteArgv(v) => serde_json::to_value(v),
            Reply::Ping(v) => serde_json::to_value(v),
            Reply::HostAdd(v) => serde_json::to_value(v),
            Reply::HostStatus(v) => serde_json::to_value(v),
            Reply::HostRemove(v) => serde_json::to_value(v),
            Reply::DenMode(v) => serde_json::to_value(v),
            Reply::OpenRemoteWorkspace(v) => serde_json::to_value(v),
            Reply::RemotePanel(v) => serde_json::to_value(v),
            Reply::Err(_) => unreachable!("Err variant has no ok value"),
        }
    }
}

impl Serialize for Reply {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Reply::Err(error) => serde_json::json!({ "err": error }).serialize(serializer),
            _ => {
                let value = self.to_ok_value().map_err(serde::ser::Error::custom)?;
                serde_json::json!({ "ok": value }).serialize(serializer)
            }
        }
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

macro_rules! impl_reply_from {
    ($($variant:ident => $type:ty),* $(,)?) => {
        $(impl From<$type> for Reply {
            fn from(value: $type) -> Self {
                Reply::$variant(value)
            }
        })*
    };
}

impl_reply_from! {
    SessionOpened => reply::SessionOpened,
    SessionAttach => reply::SessionAttach,
    Open => reply::OpenReply,
    SessionFocus => reply::SessionFocus,
    SessionStatus => reply::SessionStatus,
    Send => reply::SendReply,
    Capture => reply::CaptureReply,
    Env => reply::EnvReply,
    Dirs => reply::DirsReply,
    ConfigReload => reply::ConfigReloadReply,
    Kill => reply::KillReply,
    Restore => reply::RestoreReply,
    Claim => reply::ClaimReply,
    RemoteTabGone => reply::RemoteTabGoneReply,
    Clipboard => reply::ClipboardReply,
    Mount => reply::MountReply,
    RemoteArgv => reply::RemoteArgvReply,
    Ping => reply::PingReply,
    HostAdd => reply::HostAddReply,
    HostStatus => reply::HostStatusReply,
    HostRemove => reply::HostRemoveReply,
    DenMode => reply::DenModeReply,
    OpenRemoteWorkspace => reply::OpenRemoteWorkspaceReply,
    RemotePanel => reply::RemotePanelReply,
}

impl Reply {
    pub fn ok<T: Serialize>(value: T) -> Self {
        Reply::Ok(serde_json::to_value(value).expect("serializable"))
    }

    pub fn decode<T: serde::de::DeserializeOwned>(self) -> Result<T, ApiError> {
        match self {
            Reply::Err(e) => Err(e),
            _ => {
                let value = self.to_ok_value().map_err(|e| {
                    ApiError::new(ErrorCode::Io, format!("reply encode failed: {e}"))
                })?;
                serde_json::from_value(value)
                    .map_err(|e| ApiError::new(ErrorCode::Io, format!("reply decode failed: {e}")))
            }
        }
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
    Workspace,
    Tab,
    Ssh,
    Other,
}

impl SessionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Tab => "tab",
            Self::Ssh => "ssh",
            Self::Other => "other",
        }
    }

    pub fn env_str(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Tab => "tab",
            Self::Ssh => "ssh",
            Self::Other => "other",
        }
    }

    pub fn from_wire(word: &str) -> Option<Self> {
        match word {
            "workspace" => Some(Self::Workspace),
            "tab" => Some(Self::Tab),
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
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote: bool,
    #[serde(rename = "display")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<den_config::HostMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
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
    ScreenOpened {
        seq: u64,
        session: String,
    },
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_name_what_they_hold() {
        let caps = Capabilities::DRAW.union(Capabilities::ZMX);
        assert!(caps.contains(Capabilities::DRAW));
        assert!(!caps.contains(Capabilities::TABS));
        assert_eq!(caps.names(), vec!["draw", "zmx"]);
        assert_eq!(Capabilities::ATTACH_EXISTING.0, 16);
        assert_eq!(
            Capabilities::ATTACH_EXISTING.names(),
            vec!["attach-existing"]
        );
        assert_eq!(Capabilities::ATTACH_READY.0, 32);
        assert_eq!(Capabilities::ATTACH_READY.names(), vec!["attach-ready"]);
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
    fn a_reply_without_optional_fields_still_parses() {
        let json = serde_json::json!({
            "protocol_version": 2, "version": "0.10.9", "backend": "none", "compositor": false
        });
        let reply: crate::reply::PingReply = serde_json::from_value(json).unwrap();
        assert_eq!(reply.protocol_min, PROTOCOL_MIN);
        assert_eq!(reply.capabilities, None);
        assert_eq!(reply.arch, None);
    }

    #[test]
    fn protocol_ranges_overlap_only_when_the_peer_includes_version_two() {
        assert!(!protocol_negotiates(1, 1));
        assert!(protocol_negotiates(1, 2));
        assert!(protocol_negotiates(1, 5));
        assert!(protocol_negotiates(2, 2));
        assert!(protocol_negotiates(2, 5));
        assert!(!protocol_negotiates(3, 5));
        assert!(!protocol_negotiates(1, 0));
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
    fn open_workspace_round_trips_with_and_without_the_asking_tab() {
        let without_from: ClientRequest = serde_json::from_str(
            r#"{"op":"open-workspace","workspace":"abcd1234-den","members":["abcd1234-den:nvim"]}"#,
        )
        .unwrap();
        assert_eq!(
            without_from,
            ClientRequest::OpenWorkspace {
                workspace: "abcd1234-den".to_string(),
                members: vec!["abcd1234-den:nvim".to_string()],
                from: None,
            }
        );
        let with_from = ClientRequest::OpenWorkspace {
            workspace: "abcd1234-den".to_string(),
            members: vec!["abcd1234-den:nvim".to_string()],
            from: Some("ssh-desktop".to_string()),
        };
        assert_eq!(
            serde_json::to_string(&with_from).unwrap(),
            r#"{"op":"open-workspace","workspace":"abcd1234-den","members":["abcd1234-den:nvim"],"from":"ssh-desktop"}"#
        );
        assert!(
            serde_json::from_str::<ClientRequest>(
                r#"{"op":"open-project","project":"abcd1234-den","members":[]}"#
            )
            .is_err()
        );
    }
}
