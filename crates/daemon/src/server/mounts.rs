use super::*;
use crate::mount::{self, LEASE};
use den_config::{HostMode, MountRoot};
use den_protocol::MountState;
use std::path::PathBuf;

pub(super) fn session_here(
    identities: &std::collections::BTreeMap<String, naming::SessionIdentity>,
    local: &[crate::sessions::ZmxSession],
    host: &str,
) -> bool {
    local.iter().any(|s| {
        match identities
            .get(&s.name)
            .and_then(|identity| identity.host.as_deref())
        {
            Some(journaled) => journaled == host,
            None => naming::legacy_host(&s.labels).as_deref() == Some(host),
        }
    })
}

impl<S: Sessions + 'static> Daemon<S> {
    pub(super) async fn mode_for(&self, host: &str, requested: Option<HostMode>) -> HostMode {
        let chosen = requested.unwrap_or_else(|| self.config().host_config(host).mode);
        match chosen {
            HostMode::Auto => {
                if self.host_state.hosts.read().await.contains(host) {
                    HostMode::Ssh
                } else {
                    HostMode::Mount
                }
            }
            mode => mode,
        }
    }

    fn host_mount_root(&self, host: &str) -> MountRoot {
        self.config().host_config(host).root
    }

    pub(super) async fn ensure_mount(
        &self,
        host: &str,
        resolved: &str,
    ) -> Result<PathBuf, ApiError> {
        #[cfg(test)]
        let override_point = self.mount_point_override.lock_or_recover().clone();
        #[cfg(not(test))]
        let override_point: Option<PathBuf> = None;
        if let Some(point) = override_point {
            return Ok(point);
        }
        mount::ensure(
            &self.host_state.remotes,
            host,
            resolved,
            self.host_mount_root(host),
        )
        .await
        .map_err(|e| ApiError::new(ErrorCode::UnreachableHost, e))
    }

    pub(super) fn keep_mount(&self, host: &str) {
        self.mount_leases.keep(host);
    }

    pub async fn reconcile_mounts(&self) {
        // `mountinfo` and `fusermount` are blocking calls: they get a
        // blocking thread, never a runtime one.
        let Some(entries) = blocking(mount::mounts).await else {
            return;
        };
        if entries.is_empty() {
            return;
        }
        let root = mount::mount_root();
        let leases = self.mount_leases.snapshot();
        let identities = self.journal_identities().await;
        let mut busy: Vec<(PathBuf, String, bool)> = Vec::new();
        self.table
            .with(|table| {
                for entry in entries.iter().filter(|e| e.mountpoint.starts_with(&root)) {
                    let Some(host) = mount::host_of(entry) else {
                        continue;
                    };
                    let here = session_here(&identities, &table.local, &host);
                    let session_there = table
                        .host_table(&host)
                        .is_some_and(|sessions| !sessions.is_empty());
                    busy.push((entry.mountpoint.clone(), host, here || session_there));
                }
            })
            .await;
        let mut states: Vec<(String, MountState)> = Vec::new();
        for (mountpoint, host, wanted) in busy {
            let leased = leases.get(&host).is_some_and(|at| at.elapsed() < LEASE);
            if wanted || leased {
                let point = mountpoint.clone();
                let mounted = blocking(move || mount::is_responsive(&point))
                    .await
                    .unwrap_or(false);
                let state = if mounted {
                    MountState::Mounted
                } else {
                    MountState::Stale
                };
                states.push((host, state));
                continue;
            }
            let point = mountpoint.clone();
            let unmounted = blocking(move || mount::unmount(&point)).await;
            if let Some(Err(e)) = unmounted {
                tracing::warn!("unmount {}: {e}", mountpoint.display());
                continue;
            }
            tracing::info!("unmounted {host}: no session works there any more");
            states.push((host, MountState::Absent));
        }
        // A `fusermount` per mount, none of them under the health lock.
        let mut health = self.host_state.health.lock_or_recover();
        for (host, state) in states {
            health_entry(&mut health, &host).mount = state;
        }
    }

    pub(super) async fn fill_mount_states(&self, hosts: &mut Vec<den_protocol::HostHealth>) {
        let root = mount::mount_root();
        let Some(listed) = blocking(mount::mounts).await else {
            return;
        };
        let entries: Vec<crate::mount::MountEntry> = listed
            .into_iter()
            .filter(|e| e.mountpoint.starts_with(&root))
            .collect();
        for health in hosts.iter_mut() {
            let entry = entries
                .iter()
                .find(|e| mount::host_of(e).as_deref() == Some(health.host.as_str()));
            health.mount = match entry {
                Some(entry) => {
                    let point = entry.mountpoint.clone();
                    match blocking(move || mount::is_responsive(&point)).await {
                        Some(true) => MountState::Mounted,
                        _ => MountState::Stale,
                    }
                }
                None => MountState::Absent,
            };
        }
        for entry in &entries {
            let Some(host) = mount::host_of(entry) else {
                continue;
            };
            if hosts.iter().any(|h| h.host == host) {
                continue;
            }
            hosts.push(den_protocol::HostHealth {
                host,
                reachable: false,
                last_ok_unix: None,
                error: None,
                client_socket: None,
                client_socket_bound: false,
                mount: if blocking({
                    let point = entry.mountpoint.clone();
                    move || mount::is_responsive(&point)
                })
                .await
                .unwrap_or(false)
                {
                    MountState::Mounted
                } else {
                    MountState::Stale
                },
            });
        }
    }

    pub(super) async fn retire_mirror(&self, host: &str, remote_path: &str, home: Option<&str>) {
        for point in mount::mirrors_of(host, remote_path, home) {
            if mount::is_mounted(&point) {
                let unmounted = blocking({
                    let point = point.clone();
                    move || mount::unmount(&point)
                })
                .await;
                if let Some(Err(message)) = unmounted {
                    tracing::warn!("{}: {message}", point.display());
                }
            }
        }
        self.mount_leases.release(host);
    }

    pub(super) async fn kill_workspace_sessions(
        &self,
        host: &str,
        workspace: &str,
    ) -> Result<(), ApiError> {
        let (local, remote) = self.workspace_sessions(host, workspace).await;
        let mut problems = Vec::new();
        if !local.is_empty()
            && let Err(e) = self.sessions.kill(&local).await
        {
            problems.push(format!("here: {e}"));
        }
        if !remote.is_empty()
            && let Err(e) = self.host_state.remotes.kill(host, &remote).await
        {
            problems.push(format!("{host}: {}", e.message()));
        }
        for name in local.iter().chain(remote.iter()) {
            self.end_session(&format!("{host}/{name}"), "den-kill")
                .await;
            self.end_session(name, "den-kill").await;
        }
        if problems.is_empty() {
            return Ok(());
        }
        // A kill fails when the session ended between the listing and the kill;
        // ending a workspace is idempotent, so look again before refusing.
        let _ = self.refresh_local().await;
        let listed_at = std::time::Instant::now();
        if let Ok(sessions) = self.host_state.remotes.list(host).await {
            self.host_poll_ok(host, sessions, listed_at).await;
        }
        let (local_left, remote_left) = self.workspace_sessions(host, workspace).await;
        if local_left.is_empty() && remote_left.is_empty() {
            tracing::debug!(
                "{workspace}: kill said {} but nothing is left",
                problems.join("; ")
            );
            return Ok(());
        }
        Err(ApiError::new(
            ErrorCode::Io,
            format!(
                "could not end {workspace} on {host}: {} ({} still listed)",
                problems.join("; "),
                local_left.len() + remote_left.len()
            ),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn open_mounted_workspace(
        &self,
        host: &str,
        name: &str,
        resolved: &str,
        argv: &[String],
        explicit_cmd: bool,
        reopen: bool,
    ) -> Result<Reply, ApiError> {
        let point = self.ensure_mount(host, resolved).await?;
        let alive = self.screen_alive(name).await;
        let (local, remote) = self.workspace_sessions(host, name).await;
        let running_locally = alive == Some(true) || !local.is_empty();
        if running_locally && !reopen {
            self.focus_or_reopen(&Target::local(name.to_string()))
                .await?;
            return Ok(Reply::ok(den_protocol::reply::OpenReply {
                session: name.to_string(),
                existing: true,
                mode: Some("mount".to_string()),
                path: None,
            }));
        }
        if !running_locally && !remote.is_empty() && !reopen {
            return Err(ApiError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "{name} is open on {host} over ssh; `--reopen` ends that and opens it as a \
                     mount instead"
                ),
            ));
        }
        if reopen {
            self.kill_workspace_sessions(host, name).await?;
        }
        let argv = if explicit_cmd {
            argv.to_vec()
        } else {
            self.config().launcher.command.argv()
        };
        let extras = TabExtras {
            env: Vec::new(),
            labels: vec![("mode".to_string(), "mount".to_string())],
        };
        self.spawn_workspace_screen(
            name,
            &WorkspaceSpawn {
                session: name,
                tab_name: None,
                icon: None,
                dir: Some(&point),
                argv: &argv,
                extra: &extras,
                host: Some(host),
                mode: Some("mount"),
            },
        )
        .await?;
        Ok(Reply::ok(den_protocol::reply::OpenReply {
            session: format!("{host}/{name}"),
            existing: false,
            mode: Some("mount".to_string()),
            path: Some(point.display().to_string()),
        }))
    }

    pub(super) async fn remount_workspace(&self, workspace: &str) {
        let identities = self.journal_identities().await;
        let host = self
            .table
            .with(|table| {
                table
                    .local
                    .iter()
                    .filter(|s| naming::is_member(s, workspace))
                    .find_map(|s| naming::mount_host(&identities, s))
            })
            .await;
        let Some(host) = host else {
            return;
        };
        let home = match self.host_state.remotes.remote_home(&host).await {
            Ok(home) => home,
            Err(e) => {
                tracing::warn!(
                    "restore of {workspace}: re-mount of {host} failed: {}",
                    e.message()
                );
                return;
            }
        };
        if let Err(e) = self.ensure_mount(&host, &home).await {
            tracing::warn!(
                "restore of {workspace}: re-mount of {host} failed: {}",
                e.message
            );
            return;
        }
        self.keep_mount(&host);
    }

    pub(super) async fn workspace_sessions(
        &self,
        host: &str,
        workspace: &str,
    ) -> (Vec<String>, Vec<String>) {
        self.table
            .with(|table| {
                let local: Vec<String> = table
                    .local
                    .iter()
                    .filter(|s| naming::is_member(s, workspace))
                    .map(|s| s.name.clone())
                    .collect();
                let remote: Vec<String> = table
                    .host_table(host)
                    .map(|sessions| {
                        sessions
                            .iter()
                            .filter(|s| naming::is_member(s, workspace))
                            .map(|s| s.name.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                (local, remote)
            })
            .await
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let handle = tokio::task::spawn_blocking(work);
    tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .ok()?
        .ok()
}
