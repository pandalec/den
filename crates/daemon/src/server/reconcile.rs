use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub const LOCAL_CHANNEL: &str = "local";

#[derive(Default)]
pub struct Reconciler {
    last_applied: HashMap<String, std::time::Instant>,
    discarded: u64,
}

impl Reconciler {
    fn accept(&mut self, channel: &str, listed_at: std::time::Instant) -> bool {
        if let Some(last) = self.last_applied.get(channel)
            && listed_at < *last
        {
            self.discarded += 1;
            return false;
        }
        self.last_applied.insert(channel.to_string(), listed_at);
        true
    }
}

pub enum Applied {
    Discarded,
    Unchanged,
    Changed(Vec<ZmxSession>),
}

impl<S: Sessions + 'static> Daemon<S> {
    pub(super) async fn apply_listing(
        &self,
        host: Option<&str>,
        listed_at: std::time::Instant,
        listed: &[ZmxSession],
    ) -> Applied {
        let channel = match host {
            Some(host) => host.to_string(),
            None => LOCAL_CHANNEL.to_string(),
        };
        // Lock order is reconciler, then table, then cascade; the guard gates
        // the whole application so an older listing changes nothing at all.
        let mut reconciler = self.reconciler.lock().await;
        if !reconciler.accept(&channel, listed_at) {
            tracing::debug!("discarding an out-of-order observation of {channel}");
            return Applied::Discarded;
        }
        let old = match host {
            Some(host) => self.table.replace_host(host, listed.to_vec()).await,
            None => self.table.replace_local(listed.to_vec()).await,
        };
        let Some(old) = old else {
            self.reconcile_journal(host, listed).await;
            return Applied::Unchanged;
        };
        self.publish_listing_updated(host, &old, listed);
        self.reconcile_journal(host, listed).await;
        self.auto_restore_attached(host, &old, listed);
        Applied::Changed(old)
    }

    async fn reconcile_journal(&self, host: Option<&str>, listed: &[ZmxSession]) {
        let Some(journal) = &self.journal else {
            return;
        };
        let _cascade = self.cascade.lock().await;
        let expected = match journal.query_sessions().await {
            Ok(expected) => expected,
            Err(e) => {
                tracing::warn!("the journal session query failed: {e}");
                return;
            }
        };
        for address in ended_names(host, &expected, listed) {
            // A launch still inside its screen grace can still bind via the
            // DEN_LAUNCH marker; ending now would drop it and orphan the window.
            if self.can_draw() && self.registry.launch_pending(&address).await {
                continue;
            }
            self.end_session_locked(&address, "observed-gone", Some(&expected))
                .await;
        }
        let opened = opened_entries(host, &expected, listed);
        if !opened.is_empty() {
            journal.append_batch(opened);
        }
    }

    fn publish_listing_updated(&self, host: Option<&str>, old: &[ZmxSession], new: &[ZmxSession]) {
        let address = |name: &str| match host {
            Some(host) => format!("{host}/{name}"),
            None => name.to_string(),
        };
        let old_by_name: HashMap<&str, &ZmxSession> =
            old.iter().map(|s| (s.name.as_str(), s)).collect();
        for session in new {
            if old_by_name.get(session.name.as_str()) != Some(&session) {
                self.bus.publish(|seq| Event::SessionUpdated {
                    seq,
                    session: address(&session.name),
                });
            }
        }
    }

    /// The single append path for every session end (reconciler and `den kill`),
    /// so a kill racing a poll never appends two `session_ended`.
    pub(super) async fn end_session(&self, address: &str, origin: &str) {
        let _cascade = self.cascade.lock().await;
        let expected = match &self.journal {
            Some(journal) => journal.query_sessions().await.ok(),
            None => None,
        };
        self.end_session_locked(address, origin, expected.as_ref())
            .await;
    }

    /// Caller holds the cascade lock. One seq-contiguous batch, then the in-memory
    /// removal, then - only once durable - the close and tail stop.
    async fn end_session_locked(
        &self,
        address: &str,
        origin: &str,
        expected: Option<&BTreeSet<String>>,
    ) {
        let focus = self
            .registry
            .focus_query(address)
            .await
            .unwrap_or(FocusDecision::Unknown);
        let (route, viewer) = self.session_routes.take_end_state(address).await;
        let screen = match focus {
            FocusDecision::FocusScreen(id) => Some(id),
            _ => None,
        };
        let known = expected.is_some_and(|set| set.contains(address))
            || !matches!(focus, FocusDecision::Unknown)
            || route.is_some()
            || viewer.is_some();
        if !known {
            return;
        }
        self.bus.publish(|seq| Event::SessionEnded {
            seq,
            session: address.to_string(),
        });
        if let Some(journal) = &self.journal {
            let mut batch = vec![crate::journal_entry::JournalEntry::SessionEnded {
                session: address.to_string(),
                origin: origin.to_string(),
            }];
            if let Some(id) = screen {
                batch.push(crate::journal_entry::JournalEntry::ScreenUnbound {
                    session: address.to_string(),
                    screen: Some(id.0),
                });
            }
            if let Some(route) = &route {
                batch.push(crate::journal_entry::JournalEntry::RouteDropped {
                    session: address.to_string(),
                    route: route.clone(),
                });
            }
            if let Some(viewer) = &viewer {
                batch.push(crate::journal_entry::JournalEntry::ViewerDetached {
                    session: address.to_string(),
                    client: viewer.client.clone(),
                    route: viewer.route.clone(),
                    pid: viewer.pid,
                });
            }
            journal.append_entry_batch(&batch);
        }
        self.registry.drop_session(address).await;
        if let Some(journal) = &self.journal
            && let Err(e) = journal.flush().await
        {
            tracing::warn!(
                "the cascade for {address} is not durable ({e}); the close waits for the next start"
            );
            return;
        }
        #[cfg(test)]
        let crashed = self
            .crash_before_close
            .load(std::sync::atomic::Ordering::Relaxed);
        #[cfg(not(test))]
        let crashed = false;
        if !crashed
            && self.can_draw()
            && let Some(id) = screen
        {
            match self.screen.close(id).await {
                Ok(()) => tracing::info!("closed the orphaned screen of {address}"),
                Err(e) => tracing::warn!("cannot close the screen of {address}: {e}"),
            }
        }
        self.status.end(address);
    }

    pub async fn reclose_ended_screens(&self) {
        let Some(journal) = &self.journal else {
            return;
        };
        if !self.can_draw() {
            return;
        }
        for (id, session) in journal.pending_closes() {
            match self.screen.close(ScreenId(*id)).await {
                Ok(()) => tracing::info!("re-closed the orphaned screen of {session}"),
                Err(e) => {
                    tracing::debug!("the orphaned screen of {session} is already gone: {e}")
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) async fn discarded_observations(&self) -> u64 {
        self.reconciler.lock().await.discarded
    }

    pub(super) fn mark_restoring(&self, workspace: &str) -> Option<Restoring<'_>> {
        {
            let mut set = self.restoring.lock_or_recover();
            if !set.insert(workspace.to_string()) {
                return None;
            }
        }
        if let Some(journal) = &self.journal {
            journal.append_entry(&crate::journal_entry::JournalEntry::RestoreStarted {
                workspace: workspace.to_string(),
            });
        }
        Some(Restoring {
            set: &self.restoring,
            journal: self.journal.as_ref(),
            workspace: workspace.to_string(),
        })
    }

    pub(super) fn start_restore_worker(self: &Arc<Self>) {
        let Some(mut rx) = self.restore_rx.lock_or_recover().take() else {
            return;
        };
        let daemon = Arc::clone(self);
        let mut stopping = self.shutdown.stopping();
        tokio::spawn(async move {
            loop {
                let first = tokio::select! {
                    first = rx.recv() => first,
                    _ = stopping.wait() => return,
                };
                let Some(first) = first else {
                    return;
                };
                let mut batch = vec![first];
                while let Ok(more) = rx.try_recv() {
                    if !batch.contains(&more) {
                        batch.push(more);
                    }
                }
                for target in batch {
                    let address = target.address();
                    tracing::info!("auto-restoring members of {address}");
                    let (_, errors) = daemon
                        .restore_members(target.host.as_deref(), &target.session)
                        .await;
                    for error in errors {
                        tracing::warn!("auto-restore {address}: {error}");
                    }
                }
            }
        });
    }

    pub(super) fn auto_restore_attached(
        &self,
        host: Option<&str>,
        old: &[ZmxSession],
        new: &[ZmxSession],
    ) {
        let mut queued = 0;
        for session in new {
            if naming::classify(&session.name, &session.labels, &session.cmd)
                != SessionKind::Workspace
            {
                continue;
            }
            if !self.is_attached(session) {
                continue;
            }
            let was_attached = old
                .iter()
                .find(|s| s.name == session.name)
                .is_some_and(|s| self.is_attached(s));
            if was_attached {
                continue;
            }
            if queued >= MAX_AUTO_RESTORES_PER_POLL {
                tracing::warn!(
                    "auto-restore: more than {MAX_AUTO_RESTORES_PER_POLL} newly attached workspaces at once; skipping the rest"
                );
                break;
            }
            queued += 1;
            self.queue_restore(Target {
                host: host.map(str::to_string),
                session: session.name.clone(),
            });
        }
    }
}

pub fn ended_names(
    host: Option<&str>,
    expected: &BTreeSet<String>,
    listed: &[ZmxSession],
) -> Vec<String> {
    let address = |name: &str| match host {
        Some(host) => format!("{host}/{name}"),
        None => name.to_string(),
    };
    let expected_names: HashSet<&str> = expected
        .iter()
        .filter_map(|member| member_name(member, host))
        .collect();
    let listed_names: HashSet<&str> = listed.iter().map(|s| s.name.as_str()).collect();
    let mut ended: Vec<&str> = expected_names.difference(&listed_names).copied().collect();
    ended.sort_unstable();
    ended.iter().map(|name| address(name)).collect()
}

pub fn opened_entries(
    host: Option<&str>,
    expected: &BTreeSet<String>,
    listed: &[ZmxSession],
) -> Vec<(&'static str, serde_json::Value)> {
    let address = |name: &str| match host {
        Some(host) => format!("{host}/{name}"),
        None => name.to_string(),
    };
    let expected_names: HashSet<&str> = expected
        .iter()
        .filter_map(|member| member_name(member, host))
        .collect();
    let mut opened: Vec<&ZmxSession> = listed
        .iter()
        .filter(|s| !expected_names.contains(s.name.as_str()))
        .collect();
    opened.sort_by(|a, b| a.name.cmp(&b.name));
    opened
        .iter()
        .map(|session| {
            let mut payload = serde_json::json!({
                "session": address(&session.name),
                "origin": "observed",
                "kind": naming::classify(&session.name, &session.labels, &session.cmd).as_str(),
                "labels": session.labels,
                "display": naming::observed_display(&session.name, &session.labels, &session.cmd),
            });
            if let Some(host) = host {
                payload["host"] = host.into();
            }
            if let Some(mode) = session.labels.get("mode") {
                payload["mode"] = mode.clone().into();
            }
            ("session_opened", payload)
        })
        .collect()
}

fn member_name<'a>(address: &'a str, host: Option<&str>) -> Option<&'a str> {
    match host {
        Some(host) => address
            .strip_prefix(host)
            .and_then(|rest| rest.strip_prefix('/')),
        None => (!address.contains('/')).then_some(address),
    }
}

pub fn folds_session_entry(entry: &serde_json::Value) -> bool {
    matches!(
        entry["type"].as_str(),
        Some("session_opened" | "session_ended")
    )
}

pub fn replay_sessions(entries: &[serde_json::Value]) -> BTreeSet<String> {
    let mut sessions = BTreeSet::new();
    for entry in entries {
        match entry["type"].as_str() {
            Some("session_opened") => {
                if let Some(session) = entry["session"].as_str() {
                    sessions.insert(session.to_string());
                }
            }
            Some("session_ended") => {
                if let Some(session) = entry["session"].as_str() {
                    sessions.remove(session);
                }
            }
            Some("snapshot") => {
                if let Some(carried) = entry["sessions"].as_array() {
                    sessions = carried
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect();
                }
            }
            _ => {}
        }
    }
    sessions
}

pub fn snapshot_sessions(sessions: &BTreeSet<String>) -> serde_json::Value {
    serde_json::Value::Array(
        sessions
            .iter()
            .map(|s| serde_json::Value::String(s.clone()))
            .collect(),
    )
}

pub fn replay_identities(
    entries: &[serde_json::Value],
) -> BTreeMap<String, crate::naming::SessionIdentity> {
    let mut identities = BTreeMap::new();
    for entry in entries {
        match entry["type"].as_str() {
            Some("session_opened") => {
                let Some(session) = entry["session"].as_str() else {
                    continue;
                };
                let identity = identities
                    .entry(session.to_string())
                    .or_insert_with(crate::naming::SessionIdentity::default);
                if let Some(host) = entry["host"].as_str() {
                    identity.host = Some(host.to_string());
                }
                if let Some(display) = entry["display"].as_str() {
                    identity.display = Some(display.to_string());
                }
                if let Some(mode) = entry["mode"].as_str() {
                    identity.mode = Some(mode.to_string());
                }
            }
            Some("session_ended") => {
                if let Some(session) = entry["session"].as_str() {
                    identities.remove(session);
                }
            }
            Some("snapshot") => {
                if let Some(carried) = entry["identities"].as_object() {
                    identities = carried
                        .iter()
                        .map(|(session, value)| {
                            (
                                session.clone(),
                                crate::naming::SessionIdentity {
                                    host: value["host"].as_str().map(str::to_string),
                                    display: value["display"].as_str().map(str::to_string),
                                    mode: value["mode"].as_str().map(str::to_string),
                                },
                            )
                        })
                        .collect();
                }
            }
            _ => {}
        }
    }
    identities
}

pub fn snapshot_identities(
    identities: &BTreeMap<String, crate::naming::SessionIdentity>,
) -> serde_json::Value {
    let mut carried = serde_json::Map::new();
    for (session, identity) in identities {
        let mut value = serde_json::Map::new();
        if let Some(host) = &identity.host {
            value.insert("host".to_string(), host.clone().into());
        }
        if let Some(display) = &identity.display {
            value.insert("display".to_string(), display.clone().into());
        }
        if let Some(mode) = &identity.mode {
            value.insert("mode".to_string(), mode.clone().into());
        }
        carried.insert(session.clone(), serde_json::Value::Object(value));
    }
    serde_json::Value::Object(carried)
}

pub fn replay_pending_closes(entries: &[serde_json::Value]) -> BTreeMap<u64, String> {
    let mut ended: BTreeSet<String> = BTreeSet::new();
    let mut pending: BTreeMap<u64, String> = BTreeMap::new();
    for entry in entries {
        match entry["type"].as_str() {
            Some("session_opened") => {
                if let Some(session) = entry["session"].as_str() {
                    ended.remove(session);
                    pending.retain(|_, owner| owner != session);
                }
            }
            Some("session_ended") => {
                if let Some(session) = entry["session"].as_str() {
                    ended.insert(session.to_string());
                }
            }
            Some("screen_unbound") => {
                let (Some(session), Some(screen)) =
                    (entry["session"].as_str(), entry["screen"].as_u64())
                else {
                    continue;
                };
                if ended.contains(session) {
                    pending.insert(screen, session.to_string());
                }
            }
            Some("screen_bound") => {
                if let Some(screen) = entry["screen"].as_u64() {
                    pending.remove(&screen);
                }
            }
            Some("snapshot") => {
                ended.clear();
                if let Some(carried) = entry["closes"].as_array() {
                    pending = carried
                        .iter()
                        .filter_map(|close| {
                            Some((
                                close["screen"].as_u64()?,
                                close["session"].as_str()?.to_string(),
                            ))
                        })
                        .collect();
                }
            }
            _ => {}
        }
    }
    pending
}

pub fn snapshot_pending_closes(pending: &BTreeMap<u64, String>) -> serde_json::Value {
    serde_json::Value::Array(
        pending
            .iter()
            .map(|(screen, session)| serde_json::json!({ "screen": screen, "session": session }))
            .collect(),
    )
}

pub fn folds_observation_entry(entry: &serde_json::Value) -> bool {
    entry["type"].as_str() == Some("observation")
}

pub fn replay_observations(entries: &[serde_json::Value]) -> BTreeMap<String, serde_json::Value> {
    den_protocol::journal::fold_observations(entries)
}

pub fn snapshot_observations(
    observations: &BTreeMap<String, serde_json::Value>,
) -> serde_json::Value {
    let mut carried = serde_json::Map::new();
    for (channel, payload) in observations {
        carried.insert(channel.clone(), payload.clone());
    }
    serde_json::Value::Object(carried)
}

pub fn folds_spawn_entry(entry: &serde_json::Value) -> bool {
    entry["type"].as_str() == Some("tab_spawned")
}

pub fn replay_spawned(entries: &[serde_json::Value]) -> BTreeMap<String, u64> {
    let mut spawned = BTreeMap::new();
    for entry in entries {
        match entry["type"].as_str() {
            Some("tab_spawned") => {
                let (Some(session), Some(at)) = (entry["session"].as_str(), entry["at"].as_u64())
                else {
                    continue;
                };
                spawned.insert(session.to_string(), at);
            }
            Some("snapshot") => {
                if let Some(carried) = entry["spawned"].as_object() {
                    spawned = carried
                        .iter()
                        .filter_map(|(session, at)| Some((session.clone(), at.as_u64()?)))
                        .collect();
                }
            }
            _ => {}
        }
    }
    spawned
}

pub fn snapshot_spawned(spawned: &BTreeMap<String, u64>) -> serde_json::Value {
    let mut carried = serde_json::Map::new();
    for (session, at) in spawned {
        carried.insert(session.clone(), (*at).into());
    }
    serde_json::Value::Object(carried)
}

pub fn folds_restore_entry(entry: &serde_json::Value) -> bool {
    matches!(
        entry["type"].as_str(),
        Some("restore_started" | "restore_finished")
    )
}

pub fn replay_restoring(entries: &[serde_json::Value]) -> HashSet<String> {
    let mut restoring = HashSet::new();
    for entry in entries {
        match entry["type"].as_str() {
            Some("restore_started") => {
                if let Some(workspace) = entry["workspace"].as_str() {
                    restoring.insert(workspace.to_string());
                }
            }
            Some("restore_finished") => {
                if let Some(workspace) = entry["workspace"].as_str() {
                    restoring.remove(workspace);
                }
            }
            Some("snapshot") => {
                if let Some(carried) = entry["restoring"].as_array() {
                    restoring = carried
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect();
                }
            }
            _ => {}
        }
    }
    restoring
}

pub fn snapshot_restoring(restoring: &HashSet<String>) -> serde_json::Value {
    let mut sorted: Vec<&String> = restoring.iter().collect();
    sorted.sort();
    serde_json::Value::Array(
        sorted
            .into_iter()
            .map(|w| serde_json::Value::String(w.clone()))
            .collect(),
    )
}

/// Held for the length of a restore: the drop unmarks the workspace and records
/// the finish, so a dropped restore future never leaves its workspace marked.
pub(super) struct Restoring<'a> {
    set: &'a std::sync::Mutex<HashSet<String>>,
    journal: Option<&'a crate::journal::Journal>,
    workspace: String,
}

impl Drop for Restoring<'_> {
    fn drop(&mut self) {
        self.set.lock_or_recover().remove(&self.workspace);
        if let Some(journal) = self.journal {
            journal.append_entry(&crate::journal_entry::JournalEntry::RestoreFinished {
                workspace: self.workspace.clone(),
                origin: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(session: &str) -> serde_json::Value {
        serde_json::json!({"type": "session_opened", "session": session, "origin": "observed"})
    }

    fn ended(session: &str) -> serde_json::Value {
        serde_json::json!({"type": "session_ended", "session": session, "origin": "observed-gone"})
    }

    #[test]
    fn replay_folds_opens_ends_and_snapshots() {
        let entries = vec![
            opened("aaaa1111-den"),
            opened("testhost/bbbb2222-den"),
            ended("aaaa1111-den"),
        ];
        let sessions = replay_sessions(&entries);
        assert_eq!(
            sessions,
            BTreeSet::from(["testhost/bbbb2222-den".to_string()])
        );

        let snapshot = serde_json::json!({
            "type": "snapshot",
            "sessions": ["cccc3333-den", "testhost/dddd4444-den"]
        });
        let mut with_snapshot = vec![snapshot];
        with_snapshot.extend(entries.iter().cloned());
        with_snapshot.push(opened("eeee5555-den"));
        let sessions = replay_sessions(&with_snapshot);
        assert_eq!(
            sessions,
            BTreeSet::from([
                "cccc3333-den".to_string(),
                "eeee5555-den".to_string(),
                "testhost/dddd4444-den".to_string(),
                "testhost/bbbb2222-den".to_string(),
            ])
        );

        let slice2_snapshot = serde_json::json!({"type": "snapshot", "entries": []});
        let sessions = replay_sessions(&[slice2_snapshot, opened("aaaa1111-den")]);
        assert_eq!(sessions, BTreeSet::from(["aaaa1111-den".to_string()]));
    }

    #[test]
    fn the_session_snapshot_round_trips() {
        let entries = vec![
            opened("bbbb2222-den"),
            opened("aaaa1111-den"),
            ended("bbbb2222-den"),
            opened("testhost/cccc3333-den"),
        ];
        let sessions = replay_sessions(&entries);
        let carried = snapshot_sessions(&sessions);
        assert_eq!(
            carried,
            serde_json::json!(["aaaa1111-den", "testhost/cccc3333-den"])
        );
        let snapshot = serde_json::json!({
            "type": "snapshot",
            "entries": [],
            "sessions": carried
        });
        assert_eq!(replay_sessions(&[snapshot]), sessions);
        assert!(folds_session_entry(&opened("x")));
        assert!(folds_session_entry(&ended("x")));
        assert!(!folds_session_entry(
            &serde_json::json!({"type": "observation"})
        ));
        assert!(!folds_session_entry(
            &serde_json::json!({"type": "snapshot"})
        ));
    }

    #[test]
    fn pending_closes_fold_cascades_reopens_and_snapshots() {
        let cascade = |session: &str, screen: u64| {
            vec![
                serde_json::json!({"type": "session_ended", "session": session, "origin": "observed-gone"}),
                serde_json::json!({"type": "screen_unbound", "session": session, "screen": screen}),
            ]
        };
        let mut entries = vec![
            serde_json::json!({"type": "session_opened", "session": "aaaa1111-den", "origin": "den"}),
            serde_json::json!({"type": "screen_bound", "session": "aaaa1111-den", "screen": 5}),
        ];
        entries.extend(cascade("aaaa1111-den", 5));
        entries.extend(cascade("bbbb2222-den", 6));
        entries.push(serde_json::json!({"type": "screen_unbound", "session": "bbbb2222-den"}));
        entries.push(serde_json::json!({"type": "session_opened", "session": "bbbb2222-den", "origin": "den"}));
        entries.push(
            serde_json::json!({"type": "screen_bound", "session": "bbbb2222-den", "screen": 6}),
        );
        entries.extend(cascade("cccc3333-den", 7));
        entries.push(
            serde_json::json!({"type": "screen_bound", "session": "dddd4444-den", "screen": 7}),
        );
        let pending = replay_pending_closes(&entries);
        assert_eq!(
            pending,
            BTreeMap::from([(5u64, "aaaa1111-den".to_string())]),
            "a reopen and an id-reusing bound clear their closes; an unbind without a screen never pends: {pending:?}"
        );

        let carried = snapshot_pending_closes(&pending);
        let snapshot = serde_json::json!({
            "type": "snapshot",
            "entries": [],
            "closes": carried
        });
        let mut compacted = vec![snapshot];
        compacted.extend(cascade("eeee5555-den", 8));
        assert_eq!(
            replay_pending_closes(&compacted),
            BTreeMap::from([
                (5u64, "aaaa1111-den".to_string()),
                (8u64, "eeee5555-den".to_string()),
            ]),
            "the snapshot carries the pending closes and later cascades add to them"
        );

        let slice2_snapshot = serde_json::json!({"type": "snapshot", "entries": []});
        let mut old = vec![slice2_snapshot];
        old.extend(cascade("eeee5555-den", 8));
        assert_eq!(
            replay_pending_closes(&old),
            BTreeMap::from([(8u64, "eeee5555-den".to_string())]),
            "a snapshot without closes leaves the fold to the entries after it"
        );
    }

    #[test]
    fn observations_fold_to_the_latest_per_channel() {
        let entries = vec![
            serde_json::json!({"type": "observation", "channel": "testhost", "reachable": false, "error": "boom", "seq": 1, "boot": "aa", "at": 1}),
            serde_json::json!({"type": "observation", "channel": "testhost", "reachable": true, "seq": 2, "boot": "aa", "at": 2}),
            serde_json::json!({"type": "observation", "channel": "other", "reachable": false, "seq": 3, "boot": "aa", "at": 3}),
        ];
        let observations = replay_observations(&entries);
        assert_eq!(
            observations,
            BTreeMap::from([
                ("other".to_string(), serde_json::json!({"reachable": false})),
                (
                    "testhost".to_string(),
                    serde_json::json!({"reachable": true})
                ),
            ])
        );

        let carried = snapshot_observations(&observations);
        let snapshot = serde_json::json!({
            "type": "snapshot",
            "entries": [],
            "observations": carried
        });
        let mut compacted = vec![snapshot];
        compacted.push(
            serde_json::json!({"type": "observation", "channel": "other", "reachable": true}),
        );
        let after = replay_observations(&compacted);
        assert_eq!(
            after.get("testhost"),
            Some(&serde_json::json!({"reachable": true})),
            "the snapshot carries the folded channels"
        );
        assert_eq!(
            after.get("other"),
            Some(&serde_json::json!({"reachable": true})),
            "a later observation supersedes the snapshot's"
        );

        let slice2_snapshot = serde_json::json!({"type": "snapshot", "entries": []});
        let after = replay_observations(&[slice2_snapshot, entries[0].clone()]);
        assert_eq!(after.len(), 1);
        assert!(folds_observation_entry(&entries[0]));
        assert!(!folds_observation_entry(&opened("x")));
    }

    #[test]
    fn the_diff_addresses_local_and_host_names() {
        let expected = BTreeSet::from([
            "aaaa1111-den".to_string(),
            "testhost/bbbb2222-den".to_string(),
            "testhost/cccc3333-den".to_string(),
        ]);
        let listed = vec![
            crate::testutil::tab_session("aaaa1111-den:vibe"),
            crate::testutil::session("dddd4444-den", 1),
        ];
        let ended = ended_names(None, &expected, &listed);
        assert_eq!(ended, vec!["aaaa1111-den".to_string()]);
        let opened = opened_entries(None, &expected, &listed);
        let kinds: Vec<&str> = opened.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(kinds, vec!["session_opened", "session_opened"]);
        assert_eq!(opened[0].1["session"].as_str(), Some("aaaa1111-den:vibe"));
        assert_eq!(opened[0].1["origin"].as_str(), Some("observed"));
        assert_eq!(opened[0].1["kind"].as_str(), Some("tool"));
        assert_eq!(opened[1].1["session"].as_str(), Some("dddd4444-den"));

        let ended = ended_names(Some("testhost"), &expected, &listed);
        assert_eq!(
            ended,
            vec![
                "testhost/bbbb2222-den".to_string(),
                "testhost/cccc3333-den".to_string()
            ]
        );
        let opened = opened_entries(Some("testhost"), &expected, &listed);
        assert_eq!(opened.len(), 2);
        assert_eq!(
            opened[0].1["session"].as_str(),
            Some("testhost/aaaa1111-den:vibe")
        );
        assert_eq!(
            opened[1].1["session"].as_str(),
            Some("testhost/dddd4444-den")
        );

        let same = vec![crate::testutil::session("aaaa1111-den", 1)];
        let expected = BTreeSet::from(["aaaa1111-den".to_string()]);
        assert!(ended_names(None, &expected, &same).is_empty());
        assert!(opened_entries(None, &expected, &same).is_empty());
        let host_expected = BTreeSet::from(["testhost/aaaa1111-den".to_string()]);
        assert!(ended_names(Some("testhost"), &host_expected, &same).is_empty());
        assert!(opened_entries(Some("testhost"), &host_expected, &same).is_empty());
    }

    #[test]
    fn the_guard_discards_older_observations_per_channel() {
        let mut reconciler = Reconciler::default();
        let older = std::time::Instant::now();
        let newer = older + std::time::Duration::from_secs(5);
        assert!(reconciler.accept(LOCAL_CHANNEL, newer));
        assert!(!reconciler.accept(LOCAL_CHANNEL, older));
        assert_eq!(reconciler.discarded, 1);
        assert!(
            reconciler.accept("testhost", older),
            "another channel has its own last-applied"
        );
        assert!(reconciler.accept(LOCAL_CHANNEL, newer));
        assert_eq!(reconciler.discarded, 1);
    }

    #[test]
    fn restoring_folds_and_round_trips() {
        let entries = vec![
            serde_json::json!({"type": "restore_started", "workspace": "aaaa1111-den"}),
            serde_json::json!({"type": "restore_started", "workspace": "testhost/bbbb2222-den"}),
            serde_json::json!({"type": "restore_finished", "workspace": "aaaa1111-den"}),
            serde_json::json!({"type": "restore_finished", "workspace": "cccc3333-den"}),
        ];
        let restoring = replay_restoring(&entries);
        assert_eq!(
            restoring,
            HashSet::from(["testhost/bbbb2222-den".to_string()])
        );

        let carried = snapshot_restoring(&restoring);
        assert_eq!(carried, serde_json::json!(["testhost/bbbb2222-den"]));
        let snapshot = serde_json::json!({
            "type": "snapshot",
            "entries": [],
            "restoring": carried
        });
        let mut compacted = vec![snapshot];
        compacted.push(serde_json::json!({"type": "restore_started", "workspace": "dddd4444-den"}));
        compacted.push(
            serde_json::json!({"type": "restore_finished", "workspace": "testhost/bbbb2222-den"}),
        );
        assert_eq!(
            replay_restoring(&compacted),
            HashSet::from(["dddd4444-den".to_string()]),
            "the snapshot carries the folded set and later entries apply on top"
        );

        let slice2_snapshot = serde_json::json!({"type": "snapshot", "entries": []});
        assert_eq!(
            replay_restoring(&[slice2_snapshot, entries[0].clone()]),
            HashSet::from(["aaaa1111-den".to_string()]),
            "a snapshot without restoring leaves the fold to the entries after it"
        );
        assert!(folds_restore_entry(&entries[0]));
        assert!(folds_restore_entry(&entries[2]));
        assert!(!folds_restore_entry(
            &serde_json::json!({"type": "observation"})
        ));
        assert!(!folds_restore_entry(
            &serde_json::json!({"type": "snapshot"})
        ));
    }

    #[test]
    fn identities_fold_opens_ends_and_snapshots() {
        let entries = vec![
            serde_json::json!({"type": "session_opened", "session": "abcd1234-proj", "origin": "den", "host": "panda@den-b", "display": "proj", "mode": "mount"}),
            serde_json::json!({"type": "session_opened", "session": "abcd1234-proj:vibe", "origin": "den", "display": "vibe"}),
            serde_json::json!({"type": "session_opened", "session": "testhost/bbbb2222-den", "origin": "observed", "host": "testhost"}),
            serde_json::json!({"type": "session_ended", "session": "abcd1234-proj:vibe", "origin": "observed-gone"}),
        ];
        let identities = replay_identities(&entries);
        assert_eq!(identities.len(), 2);
        let mount = &identities["abcd1234-proj"];
        assert_eq!(mount.host.as_deref(), Some("panda@den-b"));
        assert_eq!(mount.display.as_deref(), Some("proj"));
        assert_eq!(mount.mode.as_deref(), Some("mount"));
        assert_eq!(
            identities["testhost/bbbb2222-den"].host.as_deref(),
            Some("testhost")
        );
        assert!(
            !identities.contains_key("abcd1234-proj:vibe"),
            "an ended session loses its identity"
        );

        let carried = snapshot_identities(&identities);
        let snapshot = serde_json::json!({"type": "snapshot", "identities": carried});
        let mut compacted = vec![snapshot];
        compacted.push(serde_json::json!({"type": "session_opened", "session": "eeee5555-den", "origin": "den", "display": "den"}));
        let after = replay_identities(&compacted);
        assert_eq!(after.len(), 3);
        assert_eq!(after["abcd1234-proj"].host.as_deref(), Some("panda@den-b"));
        assert_eq!(after["eeee5555-den"].display.as_deref(), Some("den"));

        let bare = serde_json::json!({"type": "snapshot", "entries": []});
        assert!(
            replay_identities(&[bare]).is_empty(),
            "a snapshot without identities leaves the fold empty"
        );
    }

    #[test]
    fn a_later_open_merges_identity_fields_without_wiping_them() {
        let entries = vec![
            serde_json::json!({"type": "session_opened", "session": "abcd1234-proj", "origin": "den", "host": "panda@den-b", "mode": "mount"}),
            serde_json::json!({"type": "session_opened", "session": "abcd1234-proj", "origin": "den"}),
            serde_json::json!({"type": "session_opened", "session": "abcd1234-proj", "origin": "den", "display": "proj"}),
        ];
        let identities = replay_identities(&entries);
        let identity = &identities["abcd1234-proj"];
        assert_eq!(identity.host.as_deref(), Some("panda@den-b"));
        assert_eq!(identity.mode.as_deref(), Some("mount"));
        assert_eq!(identity.display.as_deref(), Some("proj"));
    }

    #[test]
    fn spawns_fold_to_the_latest_per_address_and_round_trip() {
        let entries = vec![
            serde_json::json!({"type": "tab_spawned", "session": "aaaa1111-den:vibe", "at": 100}),
            serde_json::json!({"type": "tab_spawned", "session": "aaaa1111-den:vibe", "at": 200}),
            serde_json::json!({"type": "tab_spawned", "session": "testhost/bbbb2222-den", "at": 150}),
        ];
        let spawned = replay_spawned(&entries);
        assert_eq!(
            spawned,
            BTreeMap::from([
                ("aaaa1111-den:vibe".to_string(), 200),
                ("testhost/bbbb2222-den".to_string(), 150),
            ])
        );
        let carried = snapshot_spawned(&spawned);
        let snapshot = serde_json::json!({"type": "snapshot", "spawned": carried});
        let mut compacted = vec![snapshot];
        compacted.push(
            serde_json::json!({"type": "tab_spawned", "session": "aaaa1111-den:vibe", "at": 300}),
        );
        assert_eq!(
            replay_spawned(&compacted),
            BTreeMap::from([
                ("aaaa1111-den:vibe".to_string(), 300),
                ("testhost/bbbb2222-den".to_string(), 150),
            ]),
            "the snapshot carries the folded spawns and a later spawn supersedes"
        );
        let slice2_snapshot = serde_json::json!({"type": "snapshot", "entries": []});
        assert_eq!(
            replay_spawned(&[slice2_snapshot, entries[0].clone()]),
            BTreeMap::from([("aaaa1111-den:vibe".to_string(), 100)]),
            "a snapshot without spawns leaves the fold to the entries after it"
        );
        assert!(folds_spawn_entry(&entries[0]));
        assert!(!folds_spawn_entry(&opened("x")));
        assert!(!folds_spawn_entry(&serde_json::json!({"type": "snapshot"})));
    }
}
