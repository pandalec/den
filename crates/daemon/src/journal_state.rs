use crate::journal_entry::JournalEntry;
use crate::naming::SessionIdentity;
use crate::registry::{Entry, Registry, ScreenId};
use crate::server::NextAttach;
use crate::ssh::ManifestEntry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

#[derive(Default)]
pub struct JournalState {
    pub registry: Registry,
    pub sessions: BTreeSet<String>,
    pub identities: BTreeMap<String, SessionIdentity>,
    pub routes: HashMap<String, String>,
    pub claims: HashSet<String>,
    pub pending: HashMap<String, NextAttach>,
    pub opened: HashSet<(String, String)>,
    pub observations: BTreeMap<String, serde_json::Value>,
    pub spawned: BTreeMap<String, u64>,
    pub restoring: HashSet<String>,
    pub ended: BTreeSet<String>,
    pub pending_closes: BTreeMap<u64, String>,
    pub host_installs: BTreeMap<String, Vec<ManifestEntry>>,
}

impl JournalState {
    pub fn replay(entries: &[serde_json::Value]) -> Self {
        let mut state = Self::default();
        for line in entries {
            if line["type"].as_str() == Some("snapshot") {
                state.apply_snapshot(line);
                continue;
            }
            if line["type"].as_str() == Some("observation") {
                state.apply_observation_raw(line);
                continue;
            }
            let at = line["at"].as_u64();
            let Ok(entry) = serde_json::from_value::<JournalEntry>(line.clone()) else {
                continue;
            };
            state.apply(&entry, at);
        }
        state
    }

    pub fn apply(&mut self, entry: &JournalEntry, at: Option<u64>) {
        match entry {
            JournalEntry::LaunchRegistered { session, token, .. } => {
                let screen = self.registry.entries.get(session).and_then(|e| e.screen);
                self.registry.entries.insert(
                    session.clone(),
                    Entry {
                        session: session.clone(),
                        token: *token,
                        screen,
                    },
                );
            }
            JournalEntry::ScreenBound {
                session,
                screen,
                token,
                ..
            } => {
                match self.registry.entries.get_mut(session) {
                    Some(e) => e.screen = Some(ScreenId(*screen)),
                    None => {
                        if let Some(token) = token {
                            self.registry.entries.insert(
                                session.clone(),
                                Entry {
                                    session: session.clone(),
                                    token: *token,
                                    screen: Some(ScreenId(*screen)),
                                },
                            );
                        }
                    }
                }
                self.pending_closes.remove(screen);
            }
            JournalEntry::ScreenUnbound { session, screen } => {
                if let Some(e) = self.registry.entries.get_mut(session) {
                    e.screen = None;
                }
                if let Some(screen) = screen
                    && self.ended.contains(session)
                    && !self.registry.entries.values().any(|entry| {
                        entry.session.as_str() != session.as_str()
                            && entry.screen == Some(ScreenId(*screen))
                            && self.sessions.contains(&entry.session)
                    })
                {
                    self.pending_closes.insert(*screen, session.clone());
                }
            }
            JournalEntry::SessionOpened {
                session,
                host,
                display,
                mode,
                ..
            } => {
                self.sessions.insert(session.clone());
                let identity = self.identities.entry(session.clone()).or_default();
                if let Some(host) = host {
                    identity.host = Some(host.clone());
                }
                if let Some(display) = display {
                    identity.display = Some(display.clone());
                }
                if let Some(mode) = mode {
                    identity.mode = Some(mode.clone());
                }
                self.ended.remove(session);
                self.pending_closes.retain(|_, owner| owner != session);
            }
            JournalEntry::SessionEnded { session, .. } => {
                self.sessions.remove(session);
                self.identities.remove(session);
                self.registry.entries.remove(session);
                self.ended.insert(session.clone());
            }
            JournalEntry::RouteBound { session, route, .. } => {
                self.routes.insert(session.clone(), route.clone());
            }
            JournalEntry::RouteDropped { session, route } => {
                if self.routes.get(session).map(String::as_str) == Some(route.as_str()) {
                    self.routes.remove(session);
                }
            }
            JournalEntry::ClaimPlaced { workspace } => {
                self.claims.insert(workspace.clone());
            }
            JournalEntry::ClaimLifted { workspace } => {
                self.claims.remove(workspace);
            }
            JournalEntry::NextAttachRecorded {
                session,
                dir,
                argv,
                labels,
                env,
                expires_at,
            } => {
                self.pending.insert(
                    session.clone(),
                    NextAttach {
                        dir: dir.as_ref().map(PathBuf::from),
                        argv: argv.clone(),
                        labels: labels.clone(),
                        env: env.clone(),
                        expires_at: *expires_at,
                    },
                );
            }
            JournalEntry::NextAttachTaken { session } => {
                self.pending.remove(session);
            }
            JournalEntry::WorkspaceOpened { host, workspace } => {
                self.opened.insert((host.clone(), workspace.clone()));
            }
            JournalEntry::WorkspaceForgotten { host, workspace } => {
                self.opened.remove(&(host.clone(), workspace.clone()));
            }
            JournalEntry::TabSpawned { session } => {
                if let Some(at) = at {
                    self.spawned.insert(session.clone(), at);
                }
            }
            JournalEntry::RestoreStarted { workspace } => {
                self.restoring.insert(workspace.clone());
            }
            JournalEntry::RestoreFinished { workspace, .. } => {
                self.restoring.remove(workspace);
            }
            JournalEntry::HostAddInstalled { host, items, .. } => {
                self.host_installs
                    .entry(host.clone())
                    .or_default()
                    .extend(items.iter().cloned());
            }
            JournalEntry::HostManifestSnapshot { host, items, .. } => {
                self.host_installs.insert(host.clone(), items.clone());
            }
            JournalEntry::HostRegistered { .. }
            | JournalEntry::HostDeregistered { .. }
            | JournalEntry::Migrated { .. }
            | JournalEntry::ViewerDetached { .. }
            | JournalEntry::Observation { .. } => {}
        }
    }

    fn apply_observation_raw(&mut self, line: &serde_json::Value) {
        let Some(channel) = line["channel"].as_str() else {
            return;
        };
        let mut map = line.as_object().cloned().unwrap_or_default();
        for key in ["seq", "boot", "at", "type", "channel"] {
            map.remove(key);
        }
        self.observations
            .insert(channel.to_string(), serde_json::Value::Object(map));
    }

    fn apply_snapshot(&mut self, line: &serde_json::Value) {
        if let Ok(list) = serde_json::from_value::<Vec<Entry>>(line["entries"].clone()) {
            self.registry.entries = list.into_iter().map(|e| (e.session.clone(), e)).collect();
        }
        if let Some(carried) = line["routes"].as_object() {
            self.routes = carried
                .iter()
                .filter_map(|(session, route)| {
                    route
                        .as_str()
                        .map(|route| (session.clone(), route.to_string()))
                })
                .collect();
        }
        if let Some(carried) = line["sessions"].as_array() {
            self.sessions = carried
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
        }
        if let Some(carried) = line["observations"].as_object() {
            self.observations = carried
                .iter()
                .map(|(channel, payload)| (channel.clone(), payload.clone()))
                .collect();
        }
        self.ended.clear();
        if let Some(carried) = line["closes"].as_array() {
            self.pending_closes = carried
                .iter()
                .filter_map(|close| {
                    Some((
                        close["screen"].as_u64()?,
                        close["session"].as_str()?.to_string(),
                    ))
                })
                .collect();
        }
        if let Some(carried) = line["spawned"].as_object() {
            self.spawned = carried
                .iter()
                .filter_map(|(session, at)| Some((session.clone(), at.as_u64()?)))
                .collect();
        }
        if let Some(carried) = line["identities"].as_object() {
            self.identities = carried
                .iter()
                .map(|(session, value)| {
                    (
                        session.clone(),
                        SessionIdentity {
                            host: value["host"].as_str().map(str::to_string),
                            display: value["display"].as_str().map(str::to_string),
                            mode: value["mode"].as_str().map(str::to_string),
                        },
                    )
                })
                .collect();
        }
        if let Some(carried) = line["claims"].as_array() {
            self.claims = carried
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
        }
        if let Some(carried) = line["pending"].as_object() {
            self.pending = carried
                .iter()
                .filter_map(|(session, spec)| Some((session.clone(), NextAttach::from_json(spec)?)))
                .collect();
        }
        if let Some(carried) = line["restoring"].as_array() {
            self.restoring = carried
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
        }
        if let Some(carried) = line["opened"].as_array() {
            self.opened = carried
                .iter()
                .filter_map(|pair| {
                    Some((
                        pair["host"].as_str()?.to_string(),
                        pair["workspace"].as_str()?.to_string(),
                    ))
                })
                .collect();
        }
        if let Some(carried) = line["host_installs"].as_object() {
            self.host_installs = carried
                .iter()
                .filter_map(|(host, items)| {
                    let items: Vec<ManifestEntry> = items
                        .as_array()?
                        .iter()
                        .filter_map(ManifestEntry::from_json)
                        .collect();
                    Some((host.clone(), items))
                })
                .collect();
        }
    }
}
