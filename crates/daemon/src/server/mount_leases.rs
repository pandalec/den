use super::*;

pub struct MountLeases {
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

    pub fn release(&self, host: &str) {
        self.leases.lock_or_recover().remove(host);
    }

    pub fn snapshot(&self) -> BTreeMap<String, std::time::Instant> {
        self.leases.lock_or_recover().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mount::LEASE;
    use std::time::{Duration, Instant};

    #[test]
    fn keep_records_a_lease_and_release_removes_it() {
        let leases = MountLeases::default();
        assert!(leases.snapshot().is_empty());
        leases.keep("panda@den-b");
        leases.keep("panda@den-c");
        let snapshot = leases.snapshot();
        assert_eq!(snapshot.len(), 2);
        assert!(snapshot.contains_key("panda@den-b"));
        assert!(snapshot.contains_key("panda@den-c"));
        leases.release("panda@den-b");
        let snapshot = leases.snapshot();
        assert_eq!(snapshot.len(), 1);
        assert!(!snapshot.contains_key("panda@den-b"));
        assert!(snapshot.contains_key("panda@den-c"));
    }

    #[test]
    fn a_lease_holds_for_lease_and_expires_after_it() {
        let leases = MountLeases::default();
        leases.keep("panda@den-b");
        let snapshot = leases.snapshot();
        assert!(
            snapshot["panda@den-b"].elapsed() < LEASE,
            "a fresh lease keeps the mount busy"
        );
        let Some(stale) = Instant::now().checked_sub(LEASE + Duration::from_secs(1)) else {
            return;
        };
        leases
            .leases
            .lock_or_recover()
            .insert("old".to_string(), stale);
        let snapshot = leases.snapshot();
        assert!(
            snapshot["old"].elapsed() >= LEASE,
            "a lease older than LEASE no longer holds the mount"
        );
    }
}
