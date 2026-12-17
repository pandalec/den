//! One tab at a time: two concurrent `ghostty +new-tab` calls race and one tab
//! is lost, and a name must not be created twice.

use crate::sync::{self, Marked};

pub struct TabLauncher {
    /// Held across one launch, and only around the launch itself.
    launch: tokio::sync::Mutex<()>,
    /// Names whose tab is being created right now.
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
    /// Waits for the launch slot, which serializes the terminal's own call.
    pub async fn slot(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.launch.lock().await
    }

    /// Marks `name` as being created, or `None` when it already is.
    pub fn tabs_in_flight(&self, name: &str) -> Option<Marked<'_>> {
        sync::mark(&self.tabs_in_flight, name)
    }
}
