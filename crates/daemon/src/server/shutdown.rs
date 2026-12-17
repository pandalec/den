use super::*;

/// One signal for everything this daemon started. A task selects on it and
/// returns, which is what lets its children (`kill_on_drop`) be killed: an
/// exit that leaves the runtime no chance to drop them is what the orphan
/// sweep in `clipboard.rs` used to clean up after.
#[derive(Clone, Default)]
pub struct Shutdown {
    signal: Arc<tokio::sync::watch::Sender<bool>>,
}

/// Waits for this daemon to stop. Put it in a `select!` beside the real work.
pub struct Stopping {
    signal: tokio::sync::watch::Receiver<bool>,
}

impl Shutdown {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stop(&self) {
        // Nothing to do when nobody listens any more.
        let _ = self.signal.send(true);
    }

    pub fn stopped(&self) -> bool {
        *self.signal.borrow()
    }

    pub fn stopping(&self) -> Stopping {
        Stopping {
            signal: self.signal.subscribe(),
        }
    }
}

impl Stopping {
    /// Resolves, once, when the daemon stops.
    pub async fn wait(&mut self) {
        let _ = self.signal.wait_for(|stopping| *stopping).await;
    }
}
