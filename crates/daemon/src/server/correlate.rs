use super::*;
use crate::token::Token;
use std::collections::HashMap;
use std::path::Path;

const MARKER: &str = "DEN_LAUNCH";
const ANCESTOR_DEPTH: usize = 8;

fn marker_processes(root: &Path, wanted: &HashMap<Token, String>) -> Vec<(Token, u32)> {
    let mut found = Vec::new();
    let Ok(dir) = std::fs::read_dir(root) else {
        return found;
    };
    for entry in dir.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(raw) = std::fs::read(entry.path().join("environ")) else {
            continue;
        };
        let Some(value) = remote_driven::env_value(&raw, MARKER) else {
            continue;
        };
        let Some(token) = Token::from_hex(&value) else {
            continue;
        };
        if wanted.contains_key(&token) {
            found.push((token, pid));
        }
    }
    found
}

fn screen_of(root: &Path, pid: u32, by_pid: &HashMap<i32, ScreenId>) -> Option<ScreenId> {
    let mut current = Some(pid);
    for _ in 0..ANCESTOR_DEPTH {
        let pid = current?;
        if let Some(id) = by_pid.get(&(pid as i32)) {
            return Some(*id);
        }
        current = remote_driven::ppid_in(root, pid);
    }
    None
}

impl<S: Sessions + 'static> Daemon<S> {
    pub async fn correlate_launches(&self) -> usize {
        self.correlate_launches_in(Path::new("/proc")).await
    }

    pub(crate) async fn correlate_launches_in(&self, root: &Path) -> usize {
        if !self.can_draw() {
            return 0;
        }
        let wanted: HashMap<Token, String> =
            self.registry.unbound_launches().await.into_iter().collect();
        if wanted.is_empty() {
            return 0;
        }
        let wanted_set: std::collections::HashSet<Token> = wanted.keys().copied().collect();
        {
            let state = self.correlate_scan.lock_or_recover();
            let changed = state.2 != wanted_set;
            let level = state.1.min(3);
            let delay = if level == 0 {
                Duration::ZERO
            } else {
                Duration::from_secs(2) * (1 << (level - 1))
            };
            if !changed && state.0.elapsed() < delay {
                return 0;
            }
        }
        let scan_root = root.to_path_buf();
        let scan_wanted = wanted.clone();
        let hits = tokio::task::spawn_blocking(move || marker_processes(&scan_root, &scan_wanted))
            .await
            .unwrap_or_default();
        {
            let mut state = self.correlate_scan.lock_or_recover();
            if hits.is_empty() && state.2 == wanted_set {
                state.1 = (state.1 + 1).min(3);
            } else {
                state.1 = 0;
            }
            state.0 = std::time::Instant::now();
            state.2 = wanted_set;
        }
        if hits.is_empty() {
            return 0;
        }
        let Ok(windows) = self.screen.snapshot().await else {
            return 0;
        };
        let by_pid: HashMap<i32, ScreenId> = windows
            .iter()
            .filter_map(|w| w.pid.map(|pid| (pid, w.id)))
            .collect();
        let mut bound = 0;
        for (token, pid) in hits {
            let Some(session) = wanted.get(&token) else {
                continue;
            };
            if let Some(id) = screen_of(root, pid, &by_pid) {
                self.registry.bind_launch(token, session, id).await;
                bound += 1;
            }
        }
        bound
    }
}
