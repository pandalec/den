//! `den host add`: provision zmx on a host and remember it.

use super::super::support::{check_host, remote_error};
use super::super::*;
use den_protocol::reply::HostAddReply;

pub(super) async fn add<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    user_at_host: String,
    fingerprint: Option<String>,
    zmx: Option<String>,
) -> Result<Reply, ApiError> {
    check_host(&user_at_host)?;
    crate::fsutil::ensure_private_dir(&crate::remote::ssh_cache_dir())
        .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?;
    let info = daemon
        .host_state
        .remotes
        .provision(&user_at_host, fingerprint.as_deref(), zmx.as_deref())
        .await
        .map_err(remote_error)?;
    let mut hosts = daemon.host_state.hosts.write().await;
    let file = &daemon.host_state.hosts_file;
    // The file is the source of truth: re-read it so edits made
    // since startup survive, and refuse to touch a broken one.
    let mut updated = match Hosts::read(file) {
        Ok(on_disk) => on_disk,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => hosts.clone(),
        Err(e) => {
            return Err(ApiError::new(
                ErrorCode::Io,
                format!("{}: {e} (fix the file or move it away)", file.display()),
            ));
        }
    };
    if updated.add(&user_at_host) {
        updated
            .save(file)
            .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?;
    }
    if *hosts != updated {
        *hosts = updated;
        let list = hosts.hosts.clone();
        drop(hosts);
        let _ = daemon.host_state.host_watch.send(list);
    }
    daemon.client_socket(&user_at_host).await;
    Ok(Reply::ok(HostAddReply {
        host: user_at_host,
        linger: info.linger,
        registered: true,
        terminfo_pushed: info.terminfo_pushed,
        warnings: info.warnings,
        zmx_note: info.zmx_note,
        zmx_pushed: info.zmx_pushed,
        zmx_version: info.zmx_version,
    }))
}
