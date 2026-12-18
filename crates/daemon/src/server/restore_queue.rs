//! Automatic restores: they run on one worker, never two at a time, and a
//! workspace is not restored again while its restore is in flight.

use super::*;
use crate::sync::{self, Marked};

/// How long a session counts as just spawned. The session table lags by up to
/// a poll interval, so a tab that was just created still looks detached and a
/// restore would open it a second time.
pub const SPAWN_GRACE: Duration = Duration::from_secs(5);

pub struct RestoreQueue {
    tx: tokio::sync::mpsc::UnboundedSender<Target>,
    /// The worker's end, taken once by `take_worker`. Inside the unit, so a
    /// half-built `Daemon` is not a state anything else can observe.
    worker: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<Target>>>,
    /// Workspace addresses with a member restore in flight.
    restoring: std::sync::Mutex<std::collections::HashSet<String>>,
    /// When a screen or tab was last created, by session address.
    spawned_at: tokio::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
}

impl Default for RestoreQueue {
    fn default() -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            tx,
            worker: std::sync::Mutex::new(Some(rx)),
            restoring: std::sync::Mutex::new(std::collections::HashSet::new()),
            spawned_at: tokio::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }
}

impl RestoreQueue {
    /// Queues a workspace for the restore worker.
    pub fn queue(&self, target: Target) {
        let _ = self.tx.send(target);
    }

    /// The worker's end: `None` once the worker has started.
    pub fn take_worker(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<Target>> {
        self.worker.lock_or_recover().take()
    }

    /// Marks a workspace as being restored, or `None` when it already is.
    pub fn mark(&self, project: &str) -> Option<Marked<'_>> {
        sync::mark(&self.restoring, project)
    }

    pub async fn mark_spawned(&self, address: &str) {
        self.spawned_at
            .lock()
            .await
            .insert(address.to_string(), std::time::Instant::now());
    }

    /// Whether a screen or tab for that address was created less than `ttl`
    /// ago.
    pub async fn spawned_within(&self, address: &str, ttl: Duration) -> bool {
        self.spawned_at
            .lock()
            .await
            .get(address)
            .is_some_and(|at| at.elapsed() < ttl)
    }
}
