use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use den_protocol::{ApiError, ErrorCode};

use super::Daemon;
use crate::sessions::Sessions;
use crate::ssh::ssh_opts;

pub fn local_port(name: &str) -> u16 {
    let mut hash: u32 = 0x811c9dc5;
    for byte in name.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x01000193);
    }
    20000 + (hash % 20000) as u16
}

fn spec(local: u16, remote: u16) -> String {
    format!("127.0.0.1:{local}:127.0.0.1:{remote}")
}

fn with_opts(tail: &[&str]) -> Vec<String> {
    let mut argv = vec!["ssh".to_string()];
    argv.extend(ssh_opts());
    argv.extend(tail.iter().map(|s| s.to_string()));
    argv
}

pub fn check_argv(host: &str) -> Vec<String> {
    with_opts(&["-O", "check", host])
}

pub fn forward_argv(host: &str, local: u16, remote: u16) -> Vec<String> {
    with_opts(&["-O", "forward", "-L", &spec(local, remote), host])
}

pub fn fallback_argv(host: &str, local: u16, remote: u16) -> Vec<String> {
    with_opts(&["-L", &spec(local, remote), "-N", "-f", host])
}

pub fn cancel_argv(host: &str, local: u16, remote: u16) -> Vec<String> {
    with_opts(&["-O", "cancel", "-L", &spec(local, remote), host])
}

#[derive(Clone)]
pub struct Claim {
    pub host: String,
    pub remote: u16,
    pub local: u16,
    pub sessions: BTreeSet<String>,
    pub last_keep: std::time::Instant,
}

pub struct ClaimOutcome {
    pub local: u16,
    pub create: bool,
}

const PRUNE_GRACE: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Default)]
pub struct PortForwards {
    claims: Mutex<BTreeMap<String, Claim>>,
}

impl PortForwards {
    pub fn claim(&self, name: &str, host: &str, remote: u16, session: &str) -> ClaimOutcome {
        let mut claims = self.claims.lock().unwrap();
        let local = local_port(name);
        match claims.get_mut(name) {
            Some(claim) => {
                claim.sessions.insert(session.to_string());
                claim.last_keep = std::time::Instant::now();
                ClaimOutcome {
                    local,
                    create: false,
                }
            }
            None => {
                claims.insert(
                    name.to_string(),
                    Claim {
                        host: host.to_string(),
                        remote,
                        local,
                        sessions: [session.to_string()].into_iter().collect(),
                        last_keep: std::time::Instant::now(),
                    },
                );
                ClaimOutcome {
                    local,
                    create: true,
                }
            }
        }
    }

    pub fn rollback(&self, name: &str, session: &str) {
        let mut claims = self.claims.lock().unwrap();
        let mut empty = false;
        if let Some(claim) = claims.get_mut(name) {
            claim.sessions.remove(session);
            empty = claim.sessions.is_empty();
        }
        if empty {
            claims.remove(name);
        }
    }

    pub fn release(&self, session: &str) -> Vec<Vec<String>> {
        let mut claims = self.claims.lock().unwrap();
        let mut cancels = Vec::new();
        let mut emptied = Vec::new();
        for (name, claim) in claims.iter_mut() {
            if claim.sessions.remove(session) && claim.sessions.is_empty() {
                cancels.push(cancel_argv(&claim.host, claim.local, claim.remote));
                emptied.push(name.clone());
            }
        }
        for name in emptied {
            claims.remove(&name);
        }
        cancels
    }

    pub fn retain(&self, live: &BTreeSet<String>, now: std::time::Instant) -> Vec<Vec<String>> {
        let mut claims = self.claims.lock().unwrap();
        let mut cancels = Vec::new();
        let mut emptied = Vec::new();
        for (name, claim) in claims.iter_mut() {
            if claim.sessions.iter().any(|s| live.contains(s)) {
                claim.last_keep = now;
                continue;
            }
            // A just-launched session may not be listed yet: only prune a claim
            // whose sessions have been absent past the grace period.
            if now.duration_since(claim.last_keep) > PRUNE_GRACE {
                cancels.push(cancel_argv(&claim.host, claim.local, claim.remote));
                emptied.push(name.clone());
            }
        }
        for name in emptied {
            claims.remove(&name);
        }
        cancels
    }

    pub fn snapshot(&self) -> Vec<(String, Claim)> {
        self.claims
            .lock()
            .unwrap()
            .iter()
            .map(|(name, claim)| (name.clone(), claim.clone()))
            .collect()
    }

    #[cfg(test)]
    pub fn claim_count(&self) -> usize {
        self.claims.lock().unwrap().len()
    }
}

pub fn port_listening(local: u16) -> bool {
    // Bind succeeds when nothing listens: a free port means the forward is down.
    std::net::TcpListener::bind(("127.0.0.1", local)).is_err()
}

impl<S: Sessions + 'static> Daemon<S> {
    pub async fn port_env(&self, session: &str) -> Result<Vec<(String, String)>, ApiError> {
        let config = self.config();
        let mut env = Vec::new();
        for (name, port) in &config.port {
            let outcome = self
                .port_forwards
                .claim(name, &port.host, port.remote, session);
            if outcome.create
                && let Err(message) = self
                    .ensure_forward(&port.host, outcome.local, port.remote)
                    .await
            {
                self.port_forwards.rollback(name, session);
                return Err(ApiError::new(
                    ErrorCode::UnreachableHost,
                    format!("port {name}: host {} unreachable: {message}", port.host),
                ));
            }
            env.push((
                format!("DEN_PORT_{}", name.to_ascii_uppercase()),
                format!("127.0.0.1:{}", outcome.local),
            ));
        }
        Ok(env)
    }

    pub(crate) async fn ensure_forward(
        &self,
        host: &str,
        local: u16,
        remote: u16,
    ) -> Result<(), String> {
        let runner = &self.host_state.remotes.runner;
        let master_up = runner
            .run(&check_argv(host), None)
            .await
            .map(|output| output.status.success())
            .unwrap_or(false);
        let argv = if master_up {
            forward_argv(host, local, remote)
        } else {
            fallback_argv(host, local, remote)
        };
        let output = runner.run(&argv, None).await?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
        }
    }

    pub fn release_session_ports(&self, session: &str) {
        let cancels = self.port_forwards.release(session);
        if cancels.is_empty() {
            return;
        }
        let runner = self.host_state.remotes.runner.clone();
        tokio::spawn(async move {
            for argv in cancels {
                let _ = runner.run(&argv, None).await;
            }
        });
    }

    pub async fn reap_port_forwards(&self) {
        let live: BTreeSet<String> = self
            .table
            .copy()
            .await
            .local
            .iter()
            .map(|session| session.name.clone())
            .collect();
        for argv in self.port_forwards.retain(&live, std::time::Instant::now()) {
            let _ = self.host_state.remotes.runner.run(&argv, None).await;
        }
        for (_name, claim) in self.port_forwards.snapshot() {
            if !port_listening(claim.local) {
                let _ = self
                    .ensure_forward(&claim.host, claim.local, claim.remote)
                    .await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_port_is_deterministic_and_in_range() {
        assert_eq!(local_port("pg"), local_port("pg"));
        assert_ne!(local_port("pg"), local_port("mq"));
        for name in ["pg", "mq", "a", "zz_top", "x1"] {
            let port = local_port(name);
            assert!((20000..40000).contains(&port), "{name} -> {port}");
        }
    }

    #[test]
    fn forward_argv_binds_loopback_only() {
        let argv = forward_argv("server", 23456, 5432);
        assert!(argv.contains(&"-O".to_string()));
        assert!(argv.contains(&"forward".to_string()));
        assert!(
            argv.contains(&"127.0.0.1:23456:127.0.0.1:5432".to_string()),
            "{argv:?}"
        );
        assert_eq!(argv.last().unwrap(), "server");
        let cancel = cancel_argv("server", 23456, 5432);
        assert!(cancel.contains(&"cancel".to_string()));
        let check = check_argv("server");
        assert!(check.contains(&"check".to_string()));
        let fallback = fallback_argv("server", 23456, 5432);
        assert!(fallback.contains(&"-N".to_string()));
        assert!(fallback.contains(&"-f".to_string()));
    }

    #[test]
    fn claim_refcounts_and_releases() {
        let forwards = PortForwards::default();
        let first = forwards.claim("pg", "server", 5432, "aaaa-den");
        assert!(first.create);
        let local = first.local;
        let second = forwards.claim("pg", "server", 5432, "bbbb-den:nvim");
        assert!(!second.create);
        assert_eq!(second.local, local);
        assert_eq!(forwards.claim_count(), 1);

        assert!(forwards.release("aaaa-den").is_empty());
        assert_eq!(forwards.claim_count(), 1);
        let cancels = forwards.release("bbbb-den:nvim");
        assert_eq!(cancels.len(), 1);
        assert!(cancels[0].contains(&"cancel".to_string()));
        assert_eq!(forwards.claim_count(), 0);
    }

    #[test]
    fn rollback_removes_a_failed_claim() {
        let forwards = PortForwards::default();
        forwards.claim("pg", "server", 5432, "aaaa-den");
        forwards.rollback("pg", "aaaa-den");
        assert_eq!(forwards.claim_count(), 0);
        forwards.claim("pg", "server", 5432, "aaaa-den");
        forwards.claim("pg", "server", 5432, "bbbb-den");
        forwards.rollback("pg", "aaaa-den");
        assert_eq!(forwards.claim_count(), 1);
    }

    #[test]
    fn retain_prunes_only_past_the_grace_period() {
        use std::time::{Duration, Instant};
        let forwards = PortForwards::default();
        forwards.claim("pg", "server", 5432, "aaaa-den");
        forwards.claim("mq", "server", 5433, "bbbb-den");
        let live: BTreeSet<String> = ["aaaa-den".to_string()].into_iter().collect();
        let now = Instant::now();

        let early = forwards.retain(&live, now);
        assert!(early.is_empty());
        assert_eq!(forwards.claim_count(), 2);

        let later = forwards.retain(&live, now + Duration::from_secs(61));
        assert_eq!(later.len(), 1);
        assert_eq!(forwards.claim_count(), 1);
        let snapshot = forwards.snapshot();
        assert_eq!(snapshot[0].0, "pg");
        assert!(snapshot[0].1.sessions.contains("aaaa-den"));

        let live_empty: BTreeSet<String> = BTreeSet::new();
        let final_cancels = forwards.retain(&live_empty, now + Duration::from_secs(122));
        assert_eq!(final_cancels.len(), 1);
        assert_eq!(forwards.claim_count(), 0);
    }
}
