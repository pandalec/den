//! `den host add`/`remove`: what a host needs to run den, and taking it back.

use super::super::support::check_host;
use super::super::*;
use den_protocol::reply::{HostAddReply, HostRemoveReply};

pub(super) async fn add<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    user_at_host: String,
    fingerprint: Option<String>,
    zmx: Option<String>,
) -> Result<Reply, ApiError> {
    check_host(&user_at_host)?;
    crate::fsutil::ensure_private_dir(&crate::ssh::ssh_cache_dir())?;
    let info = daemon
        .host_state
        .remotes
        .provision(&user_at_host, fingerprint.as_deref(), zmx.as_deref())
        .await?;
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
        updated.save(file)?;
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
        lingered: info.lingered,
        registered: true,
        terminfo_pushed: info.terminfo_pushed,
        den_pushed: info.den_pushed,
        den_version: info.den_version,
        service_installed: info.service_installed,
        service_started: info.service_started,
        warnings: info.warnings,
        zmx_note: info.zmx_note,
        zmx_pushed: info.zmx_pushed,
        zmx_version: info.zmx_version,
    }))
}

/// `den host remove`: undo what `add` put on the host (unless `keep` only
/// forgets it) and drop it from hosts.toml. A host that is already gone over
/// ssh is still forgotten: the registration is local, and refusing to clean it
/// would leave the user editing the file by hand.
pub(super) async fn remove<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    user_at_host: String,
    keep: bool,
) -> Result<Reply, ApiError> {
    check_host(&user_at_host)?;
    let mut undo = crate::ssh::UndoInfo::default();
    if !keep {
        match daemon.host_state.remotes.undo(&user_at_host).await {
            Ok(info) => undo = info,
            Err(e) => undo.warnings.push(format!(
                "could not undo the install on {user_at_host} ({}): only the registration was \
                 removed",
                e.message()
            )),
        }
    }
    let unregistered = deregister(daemon, &user_at_host).await?;
    if unregistered {
        daemon.unbind_client_socket(&user_at_host).await;
    }
    let mut warnings = undo.warnings;
    if !unregistered {
        warnings.push(format!("{user_at_host} was not in hosts.toml"));
    }
    Ok(Reply::ok(HostRemoveReply {
        host: user_at_host,
        unregistered,
        removed: undo.removed,
        kept: undo.kept,
        warnings,
    }))
}

/// Re-reads hosts.toml before writing (edits made since startup survive), then
/// drops `user_at_host`. False when it was not registered.
async fn deregister<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    user_at_host: &str,
) -> Result<bool, ApiError> {
    let mut hosts = daemon.host_state.hosts.write().await;
    let file = &daemon.host_state.hosts_file;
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
    let removed = updated.remove(user_at_host);
    if removed {
        updated.save(file)?;
    }
    if *hosts != updated {
        *hosts = updated;
        let list = hosts.hosts.clone();
        drop(hosts);
        let _ = daemon.host_state.host_watch.send(list);
    }
    Ok(removed)
}
