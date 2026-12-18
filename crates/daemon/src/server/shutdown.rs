use super::*;

/// One signal for everything this daemon started; a task that selects on it
/// and returns is what lets its children (`kill_on_drop`) be killed.
#[derive(Clone, Default)]
pub struct Shutdown {
    signal: Arc<tokio::sync::watch::Sender<bool>>,
}

pub struct Stopping {
    signal: tokio::sync::watch::Receiver<bool>,
}

impl Shutdown {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stop(&self) {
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
    pub async fn wait(&mut self) {
        let _ = self.signal.wait_for(|stopping| *stopping).await;
    }
}
