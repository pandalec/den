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

impl<S: Sessions> Daemon<S> {
    pub(super) async fn reconcile_observation(
        &self,
        host: Option<&str>,
        listed_at: std::time::Instant,
        listed: &[ZmxSession],
    ) {
        let Some(journal) = &self.journal else {
            return;
        };
        let channel = match host {
            Some(host) => host.to_string(),
            None => LOCAL_CHANNEL.to_string(),
        };
        let mut reconciler = self.reconciler.lock().await;
        if !reconciler.accept(&channel, listed_at) {
            tracing::debug!("discarding an out-of-order observation of {channel}");
            return;
        }
        let expected = match journal.query_sessions().await {
            Ok(expected) => expected,
            Err(e) => {
                tracing::warn!("the journal session query failed: {e}");
                return;
            }
        };
        let entries = diff_listing(host, &expected, listed);
        if !entries.is_empty() {
            journal.append_batch(entries);
        }
    }

    #[cfg(test)]
    pub(super) async fn discarded_observations(&self) -> u64 {
        self.reconciler.lock().await.discarded
    }
}

pub fn diff_listing(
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
    let listed_names: HashSet<&str> = listed.iter().map(|s| s.name.as_str()).collect();
    let mut entries: Vec<(&'static str, serde_json::Value)> = Vec::new();
    let mut ended: Vec<&str> = expected_names.difference(&listed_names).copied().collect();
    ended.sort_unstable();
    for name in ended {
        entries.push((
            "session_ended",
            serde_json::json!({ "session": address(name), "origin": "observed-gone" }),
        ));
    }
    let mut opened: Vec<&ZmxSession> = listed
        .iter()
        .filter(|s| !expected_names.contains(s.name.as_str()))
        .collect();
    opened.sort_by(|a, b| a.name.cmp(&b.name));
    for session in opened {
        entries.push((
            "session_opened",
            serde_json::json!({
                "session": address(&session.name),
                "origin": "observed",
                "kind": naming::classify(&session.name, &session.labels, &session.cmd).as_str(),
                "labels": session.labels,
            }),
        ));
    }
    entries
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
        let local = diff_listing(None, &expected, &listed);
        let kinds: Vec<&str> = local.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(
            kinds,
            vec!["session_ended", "session_opened", "session_opened"]
        );
        assert_eq!(local[0].1["session"].as_str(), Some("aaaa1111-den"));
        assert_eq!(local[0].1["origin"].as_str(), Some("observed-gone"));
        assert_eq!(local[1].1["session"].as_str(), Some("aaaa1111-den:vibe"));
        assert_eq!(local[1].1["origin"].as_str(), Some("observed"));
        assert_eq!(local[1].1["kind"].as_str(), Some("tool"));
        assert_eq!(local[2].1["session"].as_str(), Some("dddd4444-den"));

        let host = diff_listing(Some("testhost"), &expected, &listed);
        let kinds: Vec<&str> = host.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(
            kinds,
            vec![
                "session_ended",
                "session_ended",
                "session_opened",
                "session_opened"
            ]
        );
        assert_eq!(host[0].1["session"].as_str(), Some("testhost/bbbb2222-den"));
        assert_eq!(host[1].1["session"].as_str(), Some("testhost/cccc3333-den"));
        assert_eq!(
            host[2].1["session"].as_str(),
            Some("testhost/aaaa1111-den:vibe")
        );
        assert_eq!(host[3].1["session"].as_str(), Some("testhost/dddd4444-den"));

        let same = vec![crate::testutil::session("aaaa1111-den", 1)];
        let expected = BTreeSet::from(["aaaa1111-den".to_string()]);
        assert!(diff_listing(None, &expected, &same).is_empty());
        let host_expected = BTreeSet::from(["testhost/aaaa1111-den".to_string()]);
        assert!(diff_listing(Some("testhost"), &host_expected, &same).is_empty());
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
}
