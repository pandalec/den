//! Automatic restores: they run on one worker, never two at a time, and a
//! workspace is not restored again while its restore is in flight.

use super::*;
use crate::sync::{self, Marked};

pub struct RestoreQueue {
    tx: tokio::sync::mpsc::UnboundedSender<Target>,
    /// The worker's end, taken once by `take_worker`. Inside the unit, so a
    /// half-built `Daemon` is not a state anything else can observe.
    worker: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<Target>>>,
    /// Workspace addresses with a member restore in flight.
    restoring: std::sync::Mutex<std::collections::HashSet<String>>,
}

impl Default for RestoreQueue {
    fn default() -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            tx,
            worker: std::sync::Mutex::new(Some(rx)),
            restoring: std::sync::Mutex::new(std::collections::HashSet::new()),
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
}
