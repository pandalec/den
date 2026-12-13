use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;

pub const PROTOCOL_VERSION: u32 = 1;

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
    },
    Env {
        session: String,
        key: String,
    },
    Tool {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dir: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        argv: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        env: Vec<String>,
    },
    Ssh {
        host: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
    },
    Attach {
        session: String,
    },
    Restore {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
    },
    Kill {
        sessions: Vec<String>,
        #[serde(default)]
        project: bool,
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
    },
    Dirs,
    Send {
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    Capture {
        session: String,
        #[serde(default)]
        screen: bool,
        #[serde(default)]
        format: CaptureFormat,
    },
    Events {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<u64>,
    },
    ConfigReload,
    DaemonStatus,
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
    Io,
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
            ErrorCode::NotFound | ErrorCode::NoSession => 1,
            ErrorCode::UnreachableHost => 2,
            ErrorCode::Ambiguous => 3,
            _ => 1,
        }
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

    pub fn err(error: ApiError) -> Self {
        Reply::Err(error)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum SessionKind {
    Project,
    Tool,
    Ssh,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionInfo {
    pub name: String,
    pub kind: SessionKind,
    pub attached: bool,
    pub created: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub display: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_alive: Option<bool>,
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
    WindowOpened {
        seq: u64,
        session: String,
    },
    WindowClosed {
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
    Gap {
        seq: u64,
        last_contiguous: u64,
    },
}

impl Event {
    pub fn seq(&self) -> u64 {
        match self {
            Event::DaemonStarted { seq }
            | Event::SessionUpdated { seq, .. }
            | Event::SessionEnded { seq, .. }
            | Event::WindowOpened { seq, .. }
            | Event::WindowClosed { seq, .. }
            | Event::FocusChanged { seq, .. }
            | Event::StatusChanged { seq, .. }
            | Event::Gap { seq, .. } => *seq,
        }
    }
}
