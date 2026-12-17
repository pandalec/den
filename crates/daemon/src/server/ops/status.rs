//! `den status` and `den daemon status`: what is running, and how it is doing.

use super::super::*;

pub(super) async fn daemon_status<S: Sessions + 'static>(
    daemon: &Daemon<S>,
) -> Result<Reply, ApiError> {
    let sessions = daemon.table.read().await.snapshot().len();
    let stats = daemon.registry.stats().await?;
    let info = DaemonStatusInfo {
        protocol_version: PROTOCOL_VERSION,
        uptime_secs: daemon.started.elapsed().as_secs(),
        backend: daemon.coupler.backend().to_string(),
        registry_size: stats.entries,
        sessions,
        last_reconcile_unix: stats.last_reconcile_unix,
        version: env!("CARGO_PKG_VERSION").to_string(),
        hosts: {
            let health: Vec<den_protocol::HostHealth> = daemon
                .host_health
                .lock_or_recover()
                .values()
                .cloned()
                .collect();
            let mut hosts = Vec::with_capacity(health.len());
            for mut entry in health {
                let (path, listening) = daemon.client_socket_state(&entry.host).await;
                entry.client_socket = path.map(|p| p.display().to_string());
                entry.client_socket_bound = listening;
                hosts.push(entry);
            }
            daemon.fill_mount_states(&mut hosts);
            hosts
        },
    };
    Ok(Reply::ok(info))
}

pub(super) async fn run<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    session: Option<String>,
) -> Result<Reply, ApiError> {
    match session {
        None => Ok(Reply::ok(
            serde_json::to_value(daemon.status.all()).expect("statuses serialize"),
        )),
        Some(name) => {
            let target = daemon.resolve(&name).await?;
            let address = target.address();
            Ok(Reply::ok(serde_json::json!({
                "session": address,
                "status": daemon.status.get(&address),
            })))
        }
    }
}
