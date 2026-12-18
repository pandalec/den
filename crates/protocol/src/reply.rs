use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AttachSpec {
    pub session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionOpened {
    pub session: String,
    pub existing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl SessionOpened {
    pub fn new(session: impl Into<String>, existing: bool) -> Self {
        Self {
            session: session.into(),
            existing,
            hint: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionAttach {
    pub session: String,
    pub existing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    pub attach: AttachSpec,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenReply {
    pub session: String,
    pub existing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionFocus {
    pub session: String,
    #[serde(default)]
    pub host: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionStatus {
    pub session: String,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SendReply {
    pub sent: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptureReply {
    pub capture: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnvReply {
    #[serde(default)]
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DirsReply {
    pub dirs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigReloadReply {
    pub path: String,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KillReply {
    pub killed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RestoreReply {
    #[serde(default)]
    pub restored: Vec<String>,
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClaimReply {
    pub claimed: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteTabGoneReply {
    pub forgot: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipboardReply {
    pub bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MountReply {
    pub path: String,
    pub host: String,
    pub mode: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteArgvReply {
    pub argv: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PingReply {
    pub protocol_version: u32,
    #[serde(default = "protocol_min_default")]
    pub protocol_min: u32,
    pub version: String,
    pub backend: String,
    pub compositor: bool,
    #[serde(default)]
    pub runtime_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<crate::Capabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
}

fn protocol_min_default() -> u32 {
    crate::PROTOCOL_MIN
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostAddReply {
    pub host: String,
    pub linger: bool,
    /// Whether `host-add` enabled linger itself (it turns it off again on
    /// `host-remove`).
    #[serde(default)]
    pub lingered: bool,
    pub registered: bool,
    pub terminfo_pushed: bool,
    #[serde(default)]
    pub den_pushed: bool,
    #[serde(default)]
    pub den_version: Option<String>,
    /// How the binaries got there: `fetched 0.8.1 for arm64`, `copied ...`,
    /// `kept`, or why neither happened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub den_note: Option<String>,
    #[serde(default)]
    pub service_installed: bool,
    #[serde(default)]
    pub service_started: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub zmx_note: Option<String>,
    pub zmx_pushed: bool,
    pub zmx_version: Option<String>,
}

/// One provisioned thing on a host: what den wants there, what is there, and
/// how the two differ.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostItem {
    pub item: String,
    pub wanted: String,
    pub present: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostStatusReply {
    pub host: String,
    #[serde(default)]
    pub registered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    pub items: Vec<HostItem>,
    pub drift: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostRemoveReply {
    pub host: String,
    pub unregistered: bool,
    #[serde(default)]
    pub removed: Vec<String>,
    #[serde(default)]
    pub kept: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteWorkspace {
    pub name: String,
    pub display: String,
    pub attached: bool,
    pub sessions: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DenModeReply {
    pub host: String,
    pub mode: String,
    #[serde(default, rename = "projects")]
    pub workspaces: Vec<RemoteWorkspace>,
    pub shell: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttachArgv {
    pub argv: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenRemoteWorkspaceReply {
    pub session: String,
    pub attach: AttachArgv,
    #[serde(default)]
    pub tabs: Vec<String>,
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemotePanelReply {
    pub session: String,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub errors: Option<Vec<String>>,
}
