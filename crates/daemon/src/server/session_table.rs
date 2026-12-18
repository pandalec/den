use super::*;

pub struct SessionTable {
    tables: RwLock<Tables>,
}

impl SessionTable {
    pub fn new(local: Vec<ZmxSession>) -> Self {
        Self {
            tables: RwLock::new(Tables {
                local,
                hosts: BTreeMap::new(),
            }),
        }
    }

    /// The closure must not await: no request holds the listing while it
    /// waits on a session, a socket or a host.
    pub async fn with<T>(&self, read: impl FnOnce(&Tables) -> T) -> T {
        let tables = self.tables.read().await;
        read(&tables)
    }

    pub async fn copy(&self) -> Tables {
        self.tables.read().await.clone()
    }

    pub async fn replace_local(&self, local: Vec<ZmxSession>) -> Option<Vec<ZmxSession>> {
        let mut current = self.tables.write().await;
        if current.local == local {
            return None;
        }
        let old = std::mem::replace(&mut current.local, local);
        drop(current);
        Some(old)
    }

    pub async fn replace_host(
        &self,
        host: &str,
        sessions: Vec<ZmxSession>,
    ) -> Option<Vec<ZmxSession>> {
        let mut current = self.tables.write().await;
        let slot = current.hosts.entry(host.to_string()).or_default();
        if *slot == sessions {
            return None;
        }
        let old = std::mem::replace(slot, sessions);
        drop(current);
        Some(old)
    }

    #[cfg(test)]
    pub async fn retain_local(&self, keep: impl FnMut(&ZmxSession) -> bool) {
        self.tables.write().await.local.retain(keep);
    }
}
