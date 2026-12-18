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

    /// The single append path for every session end (reconciler and `den
    /// kill`), so a kill racing a poll never appends two session_ended.
    pub(super) async fn end_session(&self, address: &str, origin: &str) {
        let _cascade = self.cascade.lock().await;
        let expected = match &self.journal {
            Some(journal) => journal.query_sessions().await.ok(),
            None => None,
        };
        self.end_session_locked(address, origin, expected.as_ref())
            .await;
    }

    /// Caller holds the cascade lock. One seq-contiguous batch, then the
    /// in-memory removal, then - only once durable - the close and tail
    /// stop; a session nothing knows is left alone (the race dedupe).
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
            let mut batch: Vec<(&str, serde_json::Value)> = vec![(
                "session_ended",
                serde_json::json!({ "session": address, "origin": origin }),
            )];
            if let Some(id) = screen {
                batch.push((
                    "screen_unbound",
                    serde_json::json!({ "session": address, "screen": id }),
                ));
            }
            if let Some(route) = &route {
                batch.push((
                    "route_dropped",
                    serde_json::json!({ "session": address, "route": route }),
                ));
            }
            if let Some(viewer) = &viewer {
                batch.push((
                    "viewer_detached",
                    serde_json::json!({
                        "session": address,
                        "client": viewer.client,
                        "route": viewer.route,
                        "pid": viewer.pid,
                    }),
                ));
            }
            journal.append_batch(batch);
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

    /// Startup re-close for screens a crash left orphaned between the batch
    /// and the close; re-issuing is safe (a closed screen is a no-op or a
    /// typed error).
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
}

/// The addresses a listing ends: journal-expected but no longer listed.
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

/// The entries a listing opens: listed but not journal-expected.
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
            (
                "session_opened",
                serde_json::json!({
                    "session": address(&session.name),
                    "origin": "observed",
                    "kind": naming::classify(&session.name, &session.labels, &session.cmd).as_str(),
                    "labels": session.labels,
                }),
            )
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

/// The screens a crash may have left open (a cascade batch whose close
/// never ran); a reopen or an id-reusing screen_bound clears each.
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
    let mut observations = BTreeMap::new();
    for entry in entries {
        match entry["type"].as_str() {
            Some("observation") => {
                let Some(channel) = entry["channel"].as_str() else {
                    continue;
                };
                observations.insert(channel.to_string(), observation_payload(entry));
            }
            Some("snapshot") => {
                if let Some(carried) = entry["observations"].as_object() {
                    observations = carried
                        .iter()
                        .map(|(channel, payload)| (channel.clone(), payload.clone()))
                        .collect();
                }
            }
            _ => {}
        }
    }
    observations
}

fn observation_payload(entry: &serde_json::Value) -> serde_json::Value {
    let mut map = entry.as_object().cloned().unwrap_or_default();
    for key in ["seq", "boot", "at", "type", "channel"] {
        map.remove(key);
    }
    serde_json::Value::Object(map)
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
