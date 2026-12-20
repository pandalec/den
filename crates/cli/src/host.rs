use crate::ask_yes_no;
use crate::client::{print_reply, request};
use den_protocol::reply::HostStatusReply;
use den_protocol::{DaemonStatusInfo, ErrorCode, Reply, Request};
use std::io::IsTerminal;

pub(crate) fn run_host_add(
    user_at_host: &str,
    fingerprint: Option<&str>,
    zmx: Option<&std::path::Path>,
) -> std::process::ExitCode {
    let zmx = zmx.map(|p| p.display().to_string());
    let send = |fingerprint: Option<String>| {
        request(Request::HostAdd {
            user_at_host: user_at_host.to_string(),
            fingerprint,
            zmx: zmx.clone(),
        })
    };
    let fingerprint = match fingerprint {
        Some(fingerprint) => fingerprint.to_string(),
        None => match send(None) {
            Err(down) => {
                eprintln!("den: {down}");
                return std::process::ExitCode::FAILURE;
            }
            Ok(Reply::Err(error)) if error.code == ErrorCode::Unconfirmed => {
                match confirm_host_keys(user_at_host, &error.matches) {
                    Ok(fingerprint) => fingerprint,
                    Err(message) => {
                        eprintln!("den: {message}");
                        return std::process::ExitCode::FAILURE;
                    }
                }
            }
            Ok(reply) => return print_host_add(user_at_host, &reply),
        },
    };
    match send(Some(fingerprint)) {
        Ok(reply) => print_host_add(user_at_host, &reply),
        Err(down) => {
            eprintln!("den: {down}");
            std::process::ExitCode::FAILURE
        }
    }
}

pub(crate) fn run_host_remove(user_at_host: &str, keep: bool) -> std::process::ExitCode {
    let send = || {
        request(Request::HostRemove {
            user_at_host: user_at_host.to_string(),
            keep,
        })
    };
    match send() {
        Ok(reply) => print_host_remove(user_at_host, &reply),
        Err(down) => {
            eprintln!("den: {down}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn print_host_remove(user_at_host: &str, reply: &Reply) -> std::process::ExitCode {
    match reply {
        Reply::Ok(value) => {
            let Ok(reply) =
                serde_json::from_value::<den_protocol::reply::HostRemoveReply>(value.clone())
            else {
                println!("host {user_at_host} unregistered");
                return std::process::ExitCode::SUCCESS;
            };
            println!("host {} unregistered", reply.host);
            for path in &reply.removed {
                println!("  removed {path}");
            }
            for path in &reply.kept {
                println!("  kept {path} (it was there before den)");
            }
            for warning in &reply.warnings {
                eprintln!("  warning: {warning}");
            }
            std::process::ExitCode::SUCCESS
        }
        Reply::Err(error) => {
            eprintln!("den: {}", error.message);
            std::process::ExitCode::from(error.exit_code())
        }
        _ => {
            eprintln!("den: unexpected reply from daemon (version mismatch?)");
            std::process::ExitCode::FAILURE
        }
    }
}

fn print_host_add(user_at_host: &str, reply: &Reply) -> std::process::ExitCode {
    match reply {
        Reply::Ok(value) => {
            let Ok(reply) =
                serde_json::from_value::<den_protocol::reply::HostAddReply>(value.clone())
            else {
                println!("host {user_at_host} registered");
                return std::process::ExitCode::SUCCESS;
            };
            println!("host {} registered", reply.host);
            let version = reply
                .zmx_version
                .as_deref()
                .map(|v| format!(" {v}"))
                .unwrap_or_default();
            match reply.zmx_note.as_deref() {
                Some("present") => println!("  zmx present{version}"),
                Some(note) => println!("  zmx{version}: {note}"),
                None if reply.zmx_pushed => println!("  zmx binary pushed and verified{version}"),
                None => {}
            }
            let note = reply
                .den_note
                .as_deref()
                .map(|note| format!(" ({note})"))
                .unwrap_or_default();
            if let Some(version) = &reply.den_version {
                println!("  den {version} installed, ready to run there{note}");
            } else if reply.den_pushed {
                println!("  den installed, ready to run there{note}");
            }
            if reply.service_started {
                println!("  dend service enabled and running");
            } else if reply.service_installed {
                println!("  dend service installed");
            }
            for warning in &reply.warnings {
                eprintln!("  warning: {warning}");
            }
            std::process::ExitCode::SUCCESS
        }
        Reply::Err(error) => {
            eprintln!("den: {}", error.message);
            std::process::ExitCode::from(error.exit_code())
        }
        _ => {
            eprintln!("den: unexpected reply from daemon (version mismatch?)");
            std::process::ExitCode::FAILURE
        }
    }
}

pub(crate) fn run_host_status(user_at_host: Option<&str>, json: bool) -> std::process::ExitCode {
    let hosts = match user_at_host {
        Some(host) => vec![host.to_string()],
        None => match request(Request::DaemonStatus) {
            Ok(Reply::Ok(value)) => serde_json::from_value::<DaemonStatusInfo>(value)
                .map(|status| status.hosts.into_iter().map(|h| h.host).collect())
                .unwrap_or_default(),
            Ok(Reply::Err(error)) => {
                eprintln!("den: {}", error.message);
                return std::process::ExitCode::from(error.exit_code());
            }
            Ok(_) => {
                eprintln!("den: unexpected reply from daemon (version mismatch?)");
                return std::process::ExitCode::FAILURE;
            }
            Err(message) => {
                eprintln!("den: {message}");
                return std::process::ExitCode::FAILURE;
            }
        },
    };
    if hosts.is_empty() {
        eprintln!("den: no hosts registered: `den host add USER@HOST`");
        return std::process::ExitCode::FAILURE;
    }
    let mut drifted = false;
    for host in hosts {
        match request(Request::HostStatus {
            user_at_host: host.clone(),
        }) {
            Ok(reply) => {
                let Reply::Ok(value) = &reply else {
                    print_reply(&reply, json);
                    return std::process::ExitCode::FAILURE;
                };
                if json {
                    print_reply(&reply, true);
                    continue;
                }
                let Ok(status) = serde_json::from_value::<HostStatusReply>(value.clone()) else {
                    print_reply(&reply, false);
                    continue;
                };
                print_host_status(&status);
                drifted |= status.drift > 0;
            }
            Err(message) => {
                eprintln!("den: {message}");
                return std::process::ExitCode::FAILURE;
            }
        }
    }
    if drifted {
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

fn print_host_status(status: &HostStatusReply) {
    let state = if status.registered {
        ""
    } else {
        " (not registered)"
    };
    let arch = status
        .arch
        .as_deref()
        .map(|arch| format!(" [{arch}]"))
        .unwrap_or_default();
    println!("{}{arch}{state}", status.host);
    let width = status
        .items
        .iter()
        .map(|item| item.item.len())
        .max()
        .unwrap_or(0);
    for item in &status.items {
        let version = item
            .version
            .as_deref()
            .map(|v| format!(" ({v})"))
            .unwrap_or_default();
        match &item.drift {
            Some(drift) => println!(
                "  {:width$}  want {}  have {}{version}: {drift}",
                item.item,
                item.wanted,
                item.present,
                width = width
            ),
            None => println!(
                "  {:width$}  want {}  have {}{version}",
                item.item,
                item.wanted,
                item.present,
                width = width
            ),
        }
    }
    if status.drift == 0 {
        println!("  no drift");
    }
}

fn confirm_host_keys(user_at_host: &str, keys: &[String]) -> Result<String, String> {
    use den_protocol::HostKey;
    let confirmed = keys
        .iter()
        .find_map(|line| HostKey::parse(line).filter(HostKey::is_ed25519))
        .or_else(|| keys.iter().find_map(|line| HostKey::parse(line)))
        .ok_or_else(|| format!("no host keys scanned for {user_at_host}"))?
        .fingerprint;
    for line in keys {
        println!("  {line}");
    }
    if !std::io::stdin().is_terminal() {
        return Err(format!(
            "not a terminal - verify the key out of band, then re-run with \
             --fingerprint {confirmed}"
        ));
    }
    if ask_yes_no(&format!("add {user_at_host} with host key {confirmed}?"))
        .map_err(|e| e.to_string())?
    {
        Ok(confirmed)
    } else {
        Err("aborted".to_string())
    }
}
