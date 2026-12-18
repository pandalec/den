//! `den host add`/`remove`: what a host needs to run den, and taking it back.

use super::super::support::check_host;
use super::super::*;
use den_protocol::reply::{HostAddReply, HostItem, HostRemoveReply, HostStatusReply};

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
    daemon.journal_append(
        "host_add_installed",
        host_install_payload(&user_at_host, &info.items, "host-add"),
    );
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
        daemon.journal_append(
            "host_registered",
            serde_json::json!({ "host": user_at_host.as_str(), "origin": "host-add" }),
        );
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
        den_note: info.den_note,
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
    import_host_installs(daemon, &user_at_host, &undo.manifest).await;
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
        daemon.journal_append(
            "host_deregistered",
            serde_json::json!({ "host": user_at_host, "origin": "host-remove" }),
        );
    }
    if *hosts != updated {
        *hosts = updated;
        let list = hosts.hosts.clone();
        drop(hosts);
        let _ = daemon.host_state.host_watch.send(list);
    }
    Ok(removed)
}

/// `den host status`: what the host has against what `add` would put there.
/// One ssh round trip carries every fact, so a host of a dozen items is one
/// connection and a plan the user can read.
pub(super) async fn status<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    user_at_host: String,
) -> Result<Reply, ApiError> {
    check_host(&user_at_host)?;
    let registered = daemon.host_state.hosts.read().await.contains(&user_at_host);
    let terminfo = crate::terminal::current().terminfo();
    let facts = daemon
        .host_state
        .remotes
        .facts(&user_at_host, terminfo)
        .await
        .map_err(|e| {
            ApiError::new(
                ErrorCode::UnreachableHost,
                format!("{user_at_host} does not answer over ssh: {}", e.message()),
            )
        })?;
    let manifest_item = if registered {
        manifest_drift_item(daemon, &user_at_host, facts.manifest.as_deref()).await
    } else {
        None
    };
    let local_version = env!("CARGO_PKG_VERSION");
    let mut items = Vec::new();
    items.push(binary_item(
        "den",
        local_version,
        facts.den_present,
        facts.den_version.as_deref(),
        &user_at_host,
    ));
    items.push(binary_item(
        "dend",
        local_version,
        facts.dend_present,
        facts.dend_version.as_deref(),
        &user_at_host,
    ));
    items.push(HostItem {
        item: "zmx".to_string(),
        wanted: "installed".to_string(),
        present: if facts.zmx_present {
            "installed"
        } else {
            "missing"
        }
        .to_string(),
        version: facts.zmx_version.clone(),
        drift: (!facts.zmx_present)
            .then(|| format!("`den host add {user_at_host}` fetches it there")),
    });
    if let Some(name) = terminfo {
        items.push(HostItem {
            item: "terminfo".to_string(),
            wanted: name.to_string(),
            present: match facts.terminfo {
                Some(true) => "there".to_string(),
                Some(false) => "missing".to_string(),
                None => "unknown".to_string(),
            },
            version: None,
            drift: (facts.terminfo == Some(false))
                .then(|| format!("`den host add {user_at_host}` writes it")),
        });
    }
    items.push(HostItem {
        item: "unit".to_string(),
        wanted: "den.service".to_string(),
        present: match (facts.unit_present, facts.unit_active) {
            (false, _) => "missing",
            (true, Some(true)) => "active",
            (true, Some(false)) => "inactive",
            (true, None) => "installed",
        }
        .to_string(),
        version: None,
        drift: match (facts.unit_present, facts.unit_active, facts.graphical) {
            (false, _, _) => Some(format!(
                "nothing starts dend there: `den host add {user_at_host}`"
            )),
            // A host that runs a compositor keeps its unit installed and
            // stopped on purpose: dend there needs that session's environment.
            (true, Some(false), Some(true)) => None,
            (true, Some(false), _) => Some(format!(
                "installed but not running: `systemctl --user start den.service` on {user_at_host}, \
                 or `den host update {user_at_host}`"
            )),
            _ => None,
        },
    });
    items.push(HostItem {
        item: "linger".to_string(),
        wanted: "on".to_string(),
        present: match facts.linger {
            Some(true) => "on",
            Some(false) => "off",
            None => "unknown",
        }
        .to_string(),
        version: None,
        drift: (facts.linger == Some(false))
            .then(|| format!("dend dies with your last logout: `den host add {user_at_host}`")),
    });
    let local_arch = std::env::consts::ARCH.to_string();
    let arch = facts.arch.clone();
    items.push(HostItem {
        item: "arch".to_string(),
        wanted: local_arch.clone(),
        present: arch.clone().unwrap_or_else(|| "unknown".to_string()),
        version: None,
        drift: match &arch {
            Some(arch) if arch != &local_arch => Some(format!(
                "{arch} there, {local_arch} here: this machine's binaries cannot run there"
            )),
            _ => None,
        },
    });
    if let Some(item) = manifest_item {
        items.push(item);
    }
    let drift = items.iter().filter(|item| item.drift.is_some()).count();
    Ok(Reply::ok(HostStatusReply {
        host: user_at_host,
        registered,
        arch,
        items,
        drift,
    }))
}

fn binary_item(
    name: &str,
    local_version: &str,
    present: bool,
    version: Option<&str>,
    host: &str,
) -> HostItem {
    let reported = version.map(|line| line.trim().to_string());
    let version_number = reported
        .as_deref()
        .and_then(|line| line.split_whitespace().last())
        .map(str::to_string);
    let drift = match (&reported, present) {
        (None, _) => Some(format!("`den host update {host}` puts it back")),
        (Some(_), _) if version_number.as_deref() == Some(local_version) => None,
        (Some(_), _) => Some(format!(
            "{} there, {local_version} here: `den host update {host}`",
            version_number.as_deref().unwrap_or("an unknown version")
        )),
    };
    HostItem {
        item: name.to_string(),
        wanted: local_version.to_string(),
        present: if present { "installed" } else { "missing" }.to_string(),
        version: reported,
        drift,
    }
}

fn host_install_payload(
    host: &str,
    items: &[crate::ssh::ManifestEntry],
    origin: &str,
) -> serde_json::Value {
    serde_json::json!({
        "host": host,
        "items": items
            .iter()
            .map(crate::ssh::ManifestEntry::to_json)
            .collect::<Vec<_>>(),
        "origin": origin,
    })
}

async fn import_host_installs<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    host: &str,
    items: &[crate::ssh::ManifestEntry],
) {
    if items.is_empty() {
        return;
    }
    let Some(journal) = &daemon.journal else {
        return;
    };
    if journal.flush().await.is_err() {
        return;
    }
    let Ok(read) = den_protocol::journal::read_journal(journal.path()) else {
        return;
    };
    let recorded = read.entries.iter().any(|entry| {
        entry["type"].as_str() == Some("host_add_installed") && entry["host"].as_str() == Some(host)
    });
    if recorded {
        return;
    }
    daemon.journal_append(
        "host_add_installed",
        host_install_payload(host, items, "migrated:host-add"),
    );
}

async fn manifest_drift_item<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    host: &str,
    observed: Option<&[String]>,
) -> Option<HostItem> {
    let Some(journal) = &daemon.journal else {
        return None;
    };
    if journal.flush().await.is_err() {
        return None;
    }
    let Ok(read) = den_protocol::journal::read_journal(journal.path()) else {
        return None;
    };
    let installs = crate::ssh::replay_host_installs(&read.entries);
    let recorded = installs.get(host);
    let observed = observed.map(|lines| crate::ssh::parse_manifest(&lines.join("\n")));
    match (recorded, observed) {
        (None, Some(items)) => {
            import_host_installs(daemon, host, &items).await;
            None
        }
        (Some(recorded), Some(observed)) if recorded != &observed => Some(HostItem {
            item: "manifest".to_string(),
            wanted: format!("{} items recorded", recorded.len()),
            present: format!("{} items on the host", observed.len()),
            version: None,
            drift: Some(format!(
                "the journal record and the on-host manifest of {host} disagree; \
                 `den host remove {host}` undo runs from the on-host manifest"
            )),
        }),
        _ => None,
    }
}
