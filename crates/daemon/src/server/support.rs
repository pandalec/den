//! Helpers the operations share: name and directory checks, host health and
//! the directory scan behind the picker.

use super::*;

pub(super) fn check_host(host: &str) -> Result<(), ApiError> {
    den_protocol::validate_host(host).map_err(|e| ApiError::new(ErrorCode::InvalidArgument, e))
}

/// The local workspace directory of an `open`/`tab` request, in the
/// normalized form workspace names are hashed from.
pub(super) fn local_dir(dir: &str) -> Result<PathBuf, ApiError> {
    den_protocol::normalize_dir(Path::new(dir)).ok_or_else(|| {
        ApiError::new(
            ErrorCode::NotFound,
            format!("directory must be an absolute path: {dir:?}"),
        )
    })
}

pub(super) fn health_entry<'a>(
    health: &'a mut BTreeMap<String, den_protocol::HostHealth>,
    host: &str,
) -> &'a mut den_protocol::HostHealth {
    health
        .entry(host.to_string())
        .or_insert_with(|| den_protocol::HostHealth {
            host: host.to_string(),
            reachable: false,
            last_ok_unix: None,
            error: None,
            client_socket: None,
            client_socket_bound: false,
            mount: den_protocol::MountState::Absent,
        })
}

pub(super) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl From<crate::actor::RegistryStopped> for ApiError {
    fn from(error: crate::actor::RegistryStopped) -> Self {
        ApiError::new(ErrorCode::Io, error.to_string())
    }
}

impl From<crate::sessions::SessionError> for ApiError {
    fn from(error: crate::sessions::SessionError) -> Self {
        ApiError::new(ErrorCode::Io, error.to_string())
    }
}

impl From<crate::process::ProcessError> for ApiError {
    fn from(error: crate::process::ProcessError) -> Self {
        ApiError::new(ErrorCode::Io, error.to_string())
    }
}

impl From<RemoteError> for ApiError {
    fn from(error: RemoteError) -> Self {
        match error {
            RemoteError::Unreachable(message) => ApiError::new(ErrorCode::UnreachableHost, message),
            RemoteError::FingerprintMismatch(message) => {
                ApiError::new(ErrorCode::NotProvisioned, message)
            }
            RemoteError::Unconfirmed {
                message,
                fingerprints,
            } => ApiError {
                code: ErrorCode::Unconfirmed,
                message,
                matches: fingerprints,
            },
            RemoteError::Failed(message) => ApiError::new(ErrorCode::Io, message),
        }
    }
}

/// How long a directory scan answers further `dirs` requests.
const DIRS_TTL: Duration = Duration::from_secs(30);

type DirsCache = std::sync::Mutex<Option<(std::ffi::OsString, std::time::Instant, Vec<String>)>>;

/// The last successful scan, with the home directory it was taken for.
static DIRS_CACHE: DirsCache = std::sync::Mutex::new(None);

pub(super) async fn scan_dirs() -> Vec<String> {
    let home = std::env::var_os("HOME").unwrap_or_default();
    if let Some((cached_home, at, dirs)) = DIRS_CACHE.lock_or_recover().as_ref()
        && *cached_home == home
        && at.elapsed() < DIRS_TTL
    {
        return dirs.clone();
    }
    let walked = walk_home(home.clone()).await;
    match walked {
        Ok(dirs) => {
            *DIRS_CACHE.lock_or_recover() = Some((home, std::time::Instant::now(), dirs.clone()));
            dirs
        }
        // A failed scan is not cached: the next request retries.
        Err(_) => Vec::new(),
    }
}

async fn walk_home(home: std::ffi::OsString) -> Result<Vec<String>, tokio::task::JoinError> {
    tokio::task::spawn_blocking(move || {
        let excludes = [
            ".cache",
            ".cargo",
            ".local",
            ".gnupg",
            ".gradle",
            ".android",
            "node_modules",
            "target",
            "__pycache__",
            ".git",
            ".venv",
        ];
        jwalk::WalkDir::new(&home)
            .max_depth(3)
            .skip_hidden(false)
            .process_read_dir(move |_depth, _path, _state, entries| {
                entries.retain(|entry| {
                    entry
                        .as_ref()
                        .map(|e| {
                            e.file_name
                                .to_str()
                                .is_none_or(|name| !excludes.contains(&name))
                        })
                        .unwrap_or(false)
                });
            })
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type.is_dir())
            .map(|e| e.path().display().to_string())
            .collect()
    })
    .await
}
