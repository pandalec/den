//! The hosts this dend was given: which ones are registered, whether they
//! answer, and what is known to run there.

use super::support::{health_entry, unix_now};
use super::*;

pub struct HostRegistry {
    pub remotes: SshTransport,
    pub hosts: RwLock<Hosts>,
    pub hosts_file: PathBuf,
    pub host_watch: watch::Sender<Vec<String>>,
    /// Poll results per registered host, and what its mount is doing.
    pub health: std::sync::Mutex<BTreeMap<String, den_protocol::HostHealth>>,
    /// Whether a registered host runs den, by host, with the time of asking.
    pub probes: tokio::sync::Mutex<
        std::collections::HashMap<String, (std::time::Instant, Option<crate::ssh::DenProbe>)>,
    >,
}

impl HostRegistry {
    pub fn new(
        remotes: SshTransport,
        hosts: RwLock<Hosts>,
        hosts_file: PathBuf,
        host_watch: watch::Sender<Vec<String>>,
    ) -> Self {
        Self {
            remotes,
            hosts,
            hosts_file,
            host_watch,
            health: std::sync::Mutex::new(BTreeMap::new()),
            probes: tokio::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// A successful poll: the host answers, so it is reachable and its last
    /// error is gone. `true` when it had been unreachable.
    pub fn poll_ok(&self, host: &str) -> bool {
        let mut health = self.health.lock_or_recover();
        let entry = health_entry(&mut health, host);
        let recovered = !entry.reachable && entry.error.is_some();
        entry.reachable = true;
        entry.last_ok_unix = Some(unix_now());
        entry.error = None;
        drop(health);
        recovered
    }

    /// A failed poll: the last known session table stays, the host does not.
    /// `true` when this is the first failure since it last answered.
    pub fn poll_failed(&self, host: &str, error: &str) -> bool {
        let mut health = self.health.lock_or_recover();
        let entry = health_entry(&mut health, host);
        let first = entry.error.is_none();
        entry.reachable = false;
        entry.error = Some(error.to_string());
        drop(health);
        first
    }

    /// Every host's health, for `daemon status`.
    pub fn health_snapshot(&self) -> Vec<den_protocol::HostHealth> {
        self.health.lock_or_recover().values().cloned().collect()
    }
}
