//! Mounts kept alive without a session, so `cd $(den path host:~/x)` has
//! something to cd into: which hosts asked recently, and until when.

use super::*;

pub struct MountLeases {
    /// Host -> when it last asked. In memory only: a lease dies with the daemon.
    leases: std::sync::Mutex<BTreeMap<String, std::time::Instant>>,
}

impl Default for MountLeases {
    fn default() -> Self {
        Self {
            leases: std::sync::Mutex::new(BTreeMap::new()),
        }
    }
}

impl MountLeases {
    pub fn keep(&self, host: &str) {
        self.leases
            .lock_or_recover()
            .insert(host.to_string(), std::time::Instant::now());
    }

    /// Drops `host`'s lease: its mirror was taken out of service on purpose,
    /// so keeping it alive would only postpone the next mount.
    pub fn release(&self, host: &str) {
        self.leases.lock_or_recover().remove(host);
    }

    /// Which hosts still hold a lease, for the mount sweep.
    pub fn snapshot(&self) -> BTreeMap<String, std::time::Instant> {
        self.leases.lock_or_recover().clone()
    }
}
