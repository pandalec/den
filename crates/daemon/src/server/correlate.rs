use super::*;
use crate::token::Token;
use std::collections::HashMap;
use std::path::Path;

const MARKER: &str = "DEN_LAUNCH";
const ANCESTOR_DEPTH: usize = 8;

pub(super) struct ScanBackoff {
    last_scan: std::time::Instant,
    level: u32,
    wanted: std::collections::HashSet<Token>,
}

impl ScanBackoff {
    pub(super) fn new() -> Self {
        Self {
            last_scan: std::time::Instant::now() - Duration::from_secs(3600),
            level: 0,
            wanted: std::collections::HashSet::new(),
        }
    }

    fn should_scan(&self, wanted: &std::collections::HashSet<Token>) -> bool {
        let changed = self.wanted != *wanted;
        let level = self.level.min(3);
        let delay = if level == 0 {
            Duration::ZERO
        } else {
            Duration::from_secs(2) * (1 << (level - 1))
        };
        changed || self.last_scan.elapsed() >= delay
    }

    fn record(&mut self, hits_empty: bool, wanted: std::collections::HashSet<Token>) {
        if hits_empty && self.wanted == wanted {
            self.level = (self.level + 1).min(3);
        } else {
            self.level = 0;
        }
        self.last_scan = std::time::Instant::now();
        self.wanted = wanted;
    }
}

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
        let listed = self.listed_sessions().await;
        let mut wanted: HashMap<Token, String> = self
            .registry
            .unbound_launches()
            .await
            .into_iter()
            .filter(|(_, session)| listed.contains(session))
            .collect();
        if wanted.is_empty() {
            return 0;
        }
        let appid_bound = self.correlate_by_app_id(&wanted).await;
        if appid_bound > 0 {
            let listed = self.listed_sessions().await;
            wanted = self
                .registry
                .unbound_launches()
                .await
                .into_iter()
                .filter(|(_, session)| listed.contains(session))
                .collect();
            if wanted.is_empty() {
                return appid_bound;
            }
        }
        let wanted_set: std::collections::HashSet<Token> = wanted.keys().copied().collect();
        {
            let state = self.correlate_scan.lock_or_recover();
            if !state.should_scan(&wanted_set) {
                return appid_bound;
            }
        }
        let scan_root = root.to_path_buf();
        let scan_wanted = wanted.clone();
        let hits = tokio::task::spawn_blocking(move || marker_processes(&scan_root, &scan_wanted))
            .await
            .unwrap_or_default();
        {
            let mut state = self.correlate_scan.lock_or_recover();
            state.record(hits.is_empty(), wanted_set);
        }
        if hits.is_empty() {
            return appid_bound;
        }
        let Ok(screens) = self.screen.snapshot().await else {
            return appid_bound;
        };
        let by_pid: HashMap<i32, ScreenId> = screens
            .iter()
            .filter_map(|w| w.pid.map(|pid| (pid, w.id)))
            .collect();
        let mut bound = appid_bound;
        for (token, pid) in hits {
            let Some(session) = wanted.get(&token) else {
                continue;
            };
            if let Some(id) = screen_of(root, pid, &by_pid)
                && self.bind_launch_if_listed(token, session, id).await
            {
                bound += 1;
            }
        }
        bound
    }

    async fn listed_sessions(&self) -> std::collections::HashSet<String> {
        self.table
            .with(|table| {
                let mut names: std::collections::HashSet<String> =
                    table.local.iter().map(|s| s.name.clone()).collect();
                for (host, sessions) in &table.hosts {
                    for s in sessions {
                        names.insert(format!("{host}/{}", s.name));
                    }
                }
                names
            })
            .await
    }

    async fn bind_launch_if_listed(&self, token: Token, session: &str, screen: ScreenId) -> bool {
        let _listing = self.reconciler.lock().await;
        if !self.listed_sessions().await.contains(session) {
            return false;
        }
        self.registry.bind_launch(token, session, screen).await;
        true
    }

    async fn correlate_by_app_id(&self, wanted: &HashMap<Token, String>) -> usize {
        let Ok(screens) = self.screen.snapshot().await else {
            return 0;
        };
        let mut by_class: HashMap<&str, Vec<ScreenId>> = HashMap::new();
        for w in &screens {
            if let Some(app_id) = w.app_id.as_deref() {
                by_class.entry(app_id).or_default().push(w.id);
            }
        }
        let mut bound = 0;
        for (token, session) in wanted {
            let class = crate::naming::screen_class(session);
            let Some(ids) = by_class.get(class.as_str()) else {
                continue;
            };
            if ids.len() != 1 {
                continue;
            }
            if self.bind_launch_if_listed(*token, session, ids[0]).await {
                bound += 1;
            }
        }
        bound
    }
}
