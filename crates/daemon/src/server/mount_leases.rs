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
