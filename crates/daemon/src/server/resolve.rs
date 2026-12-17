//! Turning what the user typed into a session address (local or host/).

use super::support::{check_host, remote_error};
use super::*;

/// A `host:path` directory as the host sees it. Together with the host
/// user's home directory and the host's machine key, the path names the
/// project the way the host's own dend would, so both sides agree.
pub(super) struct RemoteDir {
    pub host: String,
    pub path: String,
    pub home: Option<String>,
    pub machine: Option<String>,
}

impl<S: Sessions + 'static> Daemon<S> {
    pub(super) async fn resolve(&self, wanted: &str) -> Result<Target, ApiError> {
        match self.resolve_from_table(wanted).await {
            Err(e) if e.code == ErrorCode::NotFound => {
                if let Err(err) = self.refresh_local().await {
                    tracing::warn!("resolve refresh failed: {err}");
                }
                self.resolve_from_table(wanted).await
            }
            other => other,
        }
    }

    pub(super) async fn resolve_from_table(&self, wanted: &str) -> Result<Target, ApiError> {
        let table = self.table.copy().await;
        if let Some((host, name)) = wanted.split_once('/')
            && !host.is_empty()
        {
            let registered = self.host_state.hosts.read().await.contains(host);
            // A mount session runs here but belongs to the host, so it is
            // addressed like the host's own project: same name, same prefix.
            let mounted: Vec<String> = table
                .local
                .iter()
                .filter(|s| {
                    s.labels.get("mode").map(String::as_str) == Some("mount")
                        && s.labels.get("host").map(String::as_str) == Some(host)
                })
                .map(|s| s.name.clone())
                .collect();
            let mut candidates: Vec<Target> = Vec::new();
            let host_sessions = table.host_table(host).unwrap_or(&Vec::new()).clone();
            for session in &host_sessions {
                if session.name == name {
                    candidates.push(Target {
                        host: Some(host.to_string()),
                        session: session.name.clone(),
                    });
                }
            }
            for session in &mounted {
                if *session == name {
                    candidates.push(Target::local(session.clone()));
                }
            }
            if candidates.is_empty() {
                if name.len() < SUFFIX_MIN {
                    return Err(ApiError::new(
                        ErrorCode::NotFound,
                        format!("session address too short (min {SUFFIX_MIN} chars): {wanted}"),
                    ));
                }
                for session in &host_sessions {
                    if session.name.ends_with(name) {
                        candidates.push(Target {
                            host: Some(host.to_string()),
                            session: session.name.clone(),
                        });
                    }
                }
                for session in &mounted {
                    if session.ends_with(name) {
                        candidates.push(Target::local(session.clone()));
                    }
                }
            }
            return match candidates.len() {
                0 if !registered => Err(ApiError::new(
                    ErrorCode::NotFound,
                    format!(
                        "no session matches {wanted} ({host} is not registered, so it has no \
                         sessions of its own; a mount session would be listed as {wanted})"
                    ),
                )),
                0 => Err(ApiError::new(
                    ErrorCode::NotFound,
                    format!("no session matches {wanted}"),
                )),
                1 => Ok(candidates.remove(0)),
                _ => Err(ApiError::ambiguous(
                    candidates.iter().map(Target::address).collect(),
                )),
            };
        }
        if table.local.iter().any(|s| s.name == wanted) {
            return Ok(Target::local(wanted.to_string()));
        }
        let matches: Vec<(Option<String>, String)> = table
            .snapshot()
            .into_iter()
            .filter(|(_, s)| {
                s.name == wanted || { wanted.len() >= SUFFIX_MIN && s.name.ends_with(wanted) }
            })
            .map(|(host, s)| (host, s.name))
            .collect();
        let mut local: Vec<String> = matches
            .iter()
            .filter(|(h, _)| h.is_none())
            .map(|(_, n)| n.clone())
            .collect();
        if local.len() == 1 {
            return Ok(Target::local(local.remove(0)));
        }
        if local.len() > 1 {
            return Err(ApiError::ambiguous(local));
        }
        let prefix = format!("{wanted}:");
        if table.local.iter().any(|s| {
            s.labels
                .get("project")
                .map(|p| p == wanted)
                .unwrap_or(false)
        }) || table.local.iter().any(|s| s.name.starts_with(&prefix))
        {
            return Ok(Target::local(wanted.to_string()));
        }
        let mut remote: Vec<Target> = matches
            .iter()
            .filter_map(|(h, n)| {
                h.as_ref().map(|host| Target {
                    host: Some(host.clone()),
                    session: n.clone(),
                })
            })
            .collect();
        match remote.len() {
            0 => Err(ApiError::new(
                ErrorCode::NotFound,
                format!("no session matches {wanted}"),
            )),
            1 => Ok(remote.remove(0)),
            _ => Err(ApiError::ambiguous(
                remote.iter().map(Target::address).collect(),
            )),
        }
    }

    /// The root of a project that exists on `host` only through its tool
    /// sessions: there is no session named after it to resolve, but the
    /// project is what its tools belong to.
    pub(super) async fn tools_only_project(&self, wanted: &str) -> Option<Target> {
        let (host, project) = wanted.split_once('/')?;
        if project.is_empty()
            || project.contains(':')
            || check_host(host).is_err()
            || !self.host_state.hosts.read().await.contains(host)
        {
            return None;
        }
        self.host_table_or_fetch(host).await;
        let prefix = format!("{project}:");
        self.table
            .with(|table| {
                table
                    .host_table(host)?
                    .iter()
                    .any(|s| {
                        s.labels.get("project").map(String::as_str) == Some(project)
                            || s.name.starts_with(&prefix)
                    })
                    .then(|| Target {
                        host: Some(host.to_string()),
                        session: project.to_string(),
                    })
            })
            .await
    }

    pub(super) async fn expand_projects(&self, targets: &[Target]) -> Vec<Target> {
        self.table
            .with(|table| {
                let mut expanded: Vec<Target> = Vec::new();
                for target in targets {
                    let root = &target.session;
                    let candidates: &[ZmxSession] = match &target.host {
                        None => &table.local,
                        Some(host) => table.host_table(host).map_or(&[], Vec::as_slice),
                    };
                    for session in candidates {
                        if naming::is_member(session, root) {
                            let expanded_target = Target {
                                host: target.host.clone(),
                                session: session.name.clone(),
                            };
                            if !expanded.contains(&expanded_target) {
                                expanded.push(expanded_target);
                            }
                        }
                    }
                }
                expanded
            })
            .await
    }

    pub(super) async fn host_has_session(&self, host: &str, name: &str) -> bool {
        self.table
            .with(|table| {
                table
                    .host_table(host)
                    .is_some_and(|sessions| sessions.iter().any(|s| s.name == name))
            })
            .await
    }

    pub(super) async fn exists(&self, name: &str) -> bool {
        self.table
            .with(|table| table.local.iter().any(|s| s.name == name))
            .await
    }

    /// A caller-named project (its `DEN_PROJECT`) is a routing hint, not
    /// authority: it must be one plain session name of a project that has
    /// sessions here. Anything else fails closed; a project is never
    /// created from it.
    pub(super) async fn known_project(&self, project: &str) -> Result<String, ApiError> {
        if den_protocol::zmx::session_socket(project).is_none()
            || project.contains(':')
            || project.chars().any(|c| c.is_control())
        {
            return Err(ApiError::new(
                ErrorCode::InvalidArgument,
                format!("invalid project name {project:?}"),
            ));
        }
        let has_members =
            |table: &Tables| table.local.iter().any(|s| naming::is_member(s, project));
        if !self.table.with(has_members).await {
            if let Err(err) = self.refresh_local().await {
                tracing::warn!("project existence refresh failed: {err}");
            }
            if !self.table.with(has_members).await {
                return Err(ApiError::new(
                    ErrorCode::NotFound,
                    format!("project {project} has no sessions - den open first"),
                ));
            }
        }
        Ok(project.to_string())
    }

    pub(super) async fn parse_remote_dir(&self, dir: &str) -> Result<Option<RemoteDir>, ApiError> {
        let Some((host, _)) = den_protocol::split_remote_dir(dir) else {
            return Ok(None);
        };
        if !self.host_state.hosts.read().await.contains(host) {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                format!("host {host} is not registered - `den host add {host}` first"),
            ));
        }
        self.resolve_remote_dir(dir).await
    }

    /// A `host:path` without asking whether the host is registered: mounting
    /// is the one mode that must work on a foreign machine.
    pub(super) async fn resolve_remote_dir(
        &self,
        dir: &str,
    ) -> Result<Option<RemoteDir>, ApiError> {
        let Some((host, path)) = den_protocol::split_remote_dir(dir) else {
            return Ok(None);
        };
        let (path, home, machine) = self
            .host_state
            .remotes
            .remote_path(host, path)
            .await
            .map_err(remote_error)?;
        Ok(Some(RemoteDir {
            host: host.to_string(),
            path,
            home,
            machine,
        }))
    }
}
