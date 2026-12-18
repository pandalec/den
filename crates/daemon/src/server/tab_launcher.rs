//! One tab at a time: two concurrent `ghostty +new-tab` calls race and one tab
//! is lost, and a name must not be created twice.

use crate::sync::{self, Marked};

pub struct TabLauncher {
    launch: tokio::sync::Mutex<()>,
    tabs_in_flight: std::sync::Mutex<std::collections::HashSet<String>>,
}

impl Default for TabLauncher {
    fn default() -> Self {
        Self {
            launch: tokio::sync::Mutex::new(()),
            tabs_in_flight: std::sync::Mutex::new(std::collections::HashSet::new()),
        }
    }
}

impl TabLauncher {
    pub async fn slot(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.launch.lock().await
    }

    pub fn tabs_in_flight(&self, name: &str) -> Option<Marked<'_>> {
        sync::mark(&self.tabs_in_flight, name)
    }
}
