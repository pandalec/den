use super::*;

/// The sessions den knows - the local listing and one per host - and the
/// latch that keeps an older `zmx list` from overwriting a newer one.
pub struct SessionTable {
    tables: RwLock<Tables>,
    refreshing: tokio::sync::Mutex<()>,
}

impl SessionTable {
    pub fn new(local: Vec<ZmxSession>) -> Self {
        Self {
            tables: RwLock::new(Tables {
                local,
                hosts: BTreeMap::new(),
            }),
            refreshing: tokio::sync::Mutex::new(()),
        }
    }

    /// Scans the tables under the lock; the closure must not await, so no
    /// request holds the listing while it waits on a session, a socket or a
    /// host.
    pub async fn with<T>(&self, read: impl FnOnce(&Tables) -> T) -> T {
        let tables = self.tables.read().await;
        read(&tables)
    }

    /// A copy of the tables, for the scan that has to await another lock of
    /// its own in the middle (naming a session asks the host list).
    pub async fn copy(&self) -> Tables {
        self.tables.read().await.clone()
    }

    /// The old local listing, when `local` differs from it.
    pub async fn replace_local(&self, local: Vec<ZmxSession>) -> Option<Vec<ZmxSession>> {
        let mut current = self.tables.write().await;
        if current.local == local {
            return None;
        }
        let old = std::mem::replace(&mut current.local, local);
        drop(current);
        Some(old)
    }

    /// The host's old listing, when it differs from `sessions`.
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

    /// Held across `zmx list` and the table swap.
    pub async fn refreshing(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.refreshing.lock().await
    }
}
