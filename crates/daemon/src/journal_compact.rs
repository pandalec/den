use crate::journal::{COMPACT_AFTER_ENTRIES, SNAPSHOT_TYPE, now_unix_ms};
use std::path::Path;

/// Runs before the writer opens the file; any read problem means "leave the
/// file alone" (`Journal::start` refuses it), never rewrite what was unread.
pub fn compact_journal(path: &Path) -> std::io::Result<bool> {
    let read = match den_protocol::journal::read_journal(path) {
        Ok(read) => read,
        Err(_) => return Ok(false),
    };
    if read.entries.len() < COMPACT_AFTER_ENTRIES {
        return Ok(false);
    }
    let mut state = crate::journal_state::JournalState::replay(&read.entries);
    state
        .pending
        .retain(|_, spec| spec.expires_at > now_unix_ms());
    let mut out: Vec<u8> = Vec::new();
    let header = serde_json::to_vec(&serde_json::json!({
        "type": den_protocol::journal::HEADER_TYPE,
        "version": den_protocol::journal::JOURNAL_VERSION,
    }))
    .map_err(std::io::Error::other)?;
    out.extend_from_slice(&header);
    out.push(b'\n');
    let snapshot = serde_json::json!({
        "seq": 1,
        "boot": format!("{:016x}", rand::random::<u64>()),
        "at": now_unix_ms(),
        "type": SNAPSHOT_TYPE,
        "entries": state.registry.snapshot_entries(),
        "routes": crate::server::snapshot_routes(&state.routes),
        "sessions": crate::server::snapshot_sessions(&state.sessions),
        "observations": crate::server::snapshot_observations(&state.observations),
        "closes": crate::server::snapshot_pending_closes(&state.pending_closes),
        "spawned": crate::server::snapshot_spawned(&state.spawned),
        "identities": crate::server::snapshot_identities(&state.identities),
        "claims": crate::server::snapshot_claims(&state.claims),
        "pending": crate::server::snapshot_pending(&state.pending),
        "restoring": crate::server::snapshot_restoring(&state.restoring),
        "opened": crate::server::snapshot_opened(&state.opened),
        "host_installs": crate::ssh::snapshot_host_installs(&state.host_installs),
    });
    out.extend_from_slice(&serde_json::to_vec(&snapshot).map_err(std::io::Error::other)?);
    out.push(b'\n');
    let mut seq = 1u64;
    for entry in read.entries.iter().filter(|e| !folds_entry(e)) {
        seq += 1;
        let mut map = entry.as_object().cloned().unwrap_or_default();
        map.insert("seq".to_string(), seq.into());
        out.extend_from_slice(
            &serde_json::to_vec(&serde_json::Value::Object(map)).map_err(std::io::Error::other)?,
        );
        out.push(b'\n');
    }
    crate::fsutil::write_atomic(path, &out)?;
    tracing::info!(
        "compacted {}: {} entries became one snapshot plus {} preserved",
        path.display(),
        read.entries.len(),
        seq - 1
    );
    Ok(true)
}

fn folds_entry(entry: &serde_json::Value) -> bool {
    crate::registry::Registry::folds_entry(entry)
        || crate::server::folds_route_entry(entry)
        || crate::server::folds_session_entry(entry)
        || crate::server::folds_observation_entry(entry)
        || crate::server::folds_spawn_entry(entry)
        || crate::server::folds_claim_entry(entry)
        || crate::server::folds_pending_entry(entry)
        || crate::server::folds_restore_entry(entry)
        || crate::server::folds_opened_entry(entry)
        || crate::ssh::folds_host_install_entry(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::Journal;
    use crate::registry::{FocusDecision, Registry, ScreenId};
    use crate::token::Token;

    #[tokio::test]
    async fn compaction_carries_claims_pending_and_restoring() {
        let dir = crate::testutil::unique_dir("journal-compact-claims");
        let path = dir.join("journal.log");
        let now = now_unix_ms();
        let mut lines = String::from("{\"type\":\"journal_header\",\"version\":1}\n");
        let mut seq = 0u64;
        let mut push = |line: String| {
            seq += 1;
            lines.push_str(&line.replace("\"seq\":0", &format!("\"seq\":{seq}")));
            lines.push('\n');
        };
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"claim_placed\",\"workspace\":\"aaaa1111-den\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"claim_placed\",\"workspace\":\"bbbb2222-den\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"claim_lifted\",\"workspace\":\"aaaa1111-den\"}".to_string());
        push(format!(
            "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"next_attach_recorded\",\"session\":\"bbbb2222-den:vibe\",\"dir\":\"/home/p/x\",\"argv\":[\"lazygit\"],\"labels\":[\"kind=tool\"],\"env\":[],\"expires_at\":{}}}",
            now + 600_000
        ));
        push(format!(
            "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"next_attach_recorded\",\"session\":\"cccc3333-den:vibe\",\"dir\":null,\"argv\":[],\"labels\":[],\"env\":[],\"expires_at\":{}}}",
            now.saturating_sub(1000)
        ));
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"restore_started\",\"workspace\":\"dddd4444-den\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"restore_started\",\"workspace\":\"eeee5555-den\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"restore_finished\",\"workspace\":\"dddd4444-den\"}".to_string());
        for i in 0..(COMPACT_AFTER_ENTRIES + 10) {
            push(format!(
                "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"observation\",\"channel\":\"c\",\"i\":{i}}}"
            ));
        }
        std::fs::write(&path, &lines).unwrap();

        let before = den_protocol::journal::read_journal(&path).unwrap();
        let claims_before = crate::server::replay_claims(&before.entries);
        let pending_before = crate::server::replay_pending(&before.entries, now);
        let restoring_before = crate::server::replay_restoring(&before.entries);
        assert!(before.entries.len() > COMPACT_AFTER_ENTRIES);
        assert_eq!(pending_before.len(), 1, "the expired attach is already out");

        assert!(compact_journal(&path).unwrap());

        let after = den_protocol::journal::read_journal(&path).unwrap();
        assert_eq!(after.entries.len(), 1);
        assert_eq!(
            after.entries[0]["claims"],
            serde_json::json!(["bbbb2222-den"]),
            "the snapshot carries the folded claims"
        );
        assert_eq!(
            after.entries[0]["restoring"],
            serde_json::json!(["eeee5555-den"]),
            "the snapshot carries the folded restoring set"
        );
        let carried = after.entries[0]["pending"].as_object().unwrap();
        assert_eq!(
            carried.len(),
            1,
            "the snapshot carries only the live pending attach"
        );
        assert!(carried.contains_key("bbbb2222-den:vibe"));
        assert_eq!(
            crate::server::replay_claims(&after.entries),
            claims_before,
            "the compacted journal replays to the same claims"
        );
        assert_eq!(
            crate::server::replay_restoring(&after.entries),
            restoring_before,
            "the compacted journal replays to the same restoring set"
        );
        let pending_after = crate::server::replay_pending(&after.entries, now);
        assert_eq!(pending_after.len(), pending_before.len());
        assert_eq!(
            pending_after.get("bbbb2222-den:vibe").map(|s| s.expires_at),
            pending_before
                .get("bbbb2222-den:vibe")
                .map(|s| s.expires_at),
            "the compacted journal replays to the same pending attaches"
        );
    }

    #[tokio::test]
    async fn compaction_carries_opened_workspaces_and_host_installs() {
        let dir = crate::testutil::unique_dir("journal-compact-opened");
        let path = dir.join("journal.log");
        let mut lines = String::from("{\"type\":\"journal_header\",\"version\":1}\n");
        let mut seq = 0u64;
        let mut push = |line: String| {
            seq += 1;
            lines.push_str(&line.replace("\"seq\":0", &format!("\"seq\":{seq}")));
            lines.push('\n');
        };
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"workspace_opened\",\"host\":\"h\",\"workspace\":\"aaaa1111-den\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"workspace_opened\",\"host\":\"h\",\"workspace\":\"bbbb2222-den\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"workspace_forgotten\",\"host\":\"h\",\"workspace\":\"bbbb2222-den\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"host_add_installed\",\"host\":\"panda@server\",\"origin\":\"host-add\",\"items\":[{\"kind\":\"file\",\"name\":\"~/.local/bin/den\",\"existed\":false},{\"kind\":\"linger\",\"name\":\"user\",\"existed\":false}]}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"host_add_installed\",\"host\":\"panda@server\",\"origin\":\"host-add\",\"items\":[{\"kind\":\"file\",\"name\":\"~/.local/bin/dend\",\"existed\":true}]}".to_string());
        for i in 0..(COMPACT_AFTER_ENTRIES + 10) {
            push(format!(
                "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"observation\",\"channel\":\"c\",\"i\":{i}}}"
            ));
        }
        std::fs::write(&path, &lines).unwrap();

        let before = den_protocol::journal::read_journal(&path).unwrap();
        let opened_before = crate::server::replay_opened(&before.entries);
        let installs_before = crate::ssh::replay_host_installs(&before.entries);
        assert!(before.entries.len() > COMPACT_AFTER_ENTRIES);
        assert_eq!(installs_before["panda@server"].len(), 3);

        assert!(compact_journal(&path).unwrap());

        let after = den_protocol::journal::read_journal(&path).unwrap();
        assert_eq!(after.entries.len(), 1);
        assert_eq!(
            after.entries[0]["opened"],
            serde_json::json!([{ "host": "h", "workspace": "aaaa1111-den" }]),
            "the snapshot carries the folded opened set: {}",
            after.entries[0]
        );
        assert_eq!(
            after.entries[0]["host_installs"]["panda@server"],
            serde_json::json!([
                { "kind": "file", "name": "~/.local/bin/den", "existed": false },
                { "kind": "linger", "name": "user", "existed": false },
                { "kind": "file", "name": "~/.local/bin/dend", "existed": true }
            ]),
            "the snapshot carries the install record in entry order: {}",
            after.entries[0]
        );
        assert_eq!(
            crate::server::replay_opened(&after.entries),
            opened_before,
            "the compacted journal replays to the same opened set"
        );
        assert_eq!(
            crate::ssh::replay_host_installs(&after.entries),
            installs_before,
            "the compacted journal replays to the same install records"
        );
    }

    #[tokio::test]
    async fn compaction_carries_the_spawn_timestamps() {
        let dir = crate::testutil::unique_dir("journal-compact-spawned");
        let path = dir.join("journal.log");
        let mut lines = String::from("{\"type\":\"journal_header\",\"version\":1}\n");
        let mut seq = 0u64;
        let mut push = |line: String| {
            seq += 1;
            lines.push_str(&line.replace("\"seq\":0", &format!("\"seq\":{seq}")));
            lines.push('\n');
        };
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":100,\"type\":\"tab_spawned\",\"session\":\"aaaa1111-den:vibe\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":200,\"type\":\"tab_spawned\",\"session\":\"aaaa1111-den:vibe\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":150,\"type\":\"tab_spawned\",\"session\":\"testhost/bbbb2222-den\"}".to_string());
        for i in 0..(COMPACT_AFTER_ENTRIES + 10) {
            push(format!(
                "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"observation\",\"channel\":\"c\",\"i\":{i}}}"
            ));
        }
        std::fs::write(&path, &lines).unwrap();

        let before = den_protocol::journal::read_journal(&path).unwrap();
        let spawned_before = crate::server::replay_spawned(&before.entries);
        assert!(before.entries.len() > COMPACT_AFTER_ENTRIES);

        assert!(compact_journal(&path).unwrap());

        let after = den_protocol::journal::read_journal(&path).unwrap();
        assert_eq!(after.entries.len(), 1);
        assert_eq!(
            after.entries[0]["spawned"],
            serde_json::json!({"aaaa1111-den:vibe": 200, "testhost/bbbb2222-den": 150}),
            "the snapshot carries the latest spawn per address"
        );
        assert_eq!(
            crate::server::replay_spawned(&after.entries),
            spawned_before,
            "the compacted journal replays to the same spawns"
        );
    }

    #[tokio::test]
    async fn compaction_carries_session_identities() {
        let dir = crate::testutil::unique_dir("journal-compact-identities");
        let path = dir.join("journal.log");
        let mut lines = String::from("{\"type\":\"journal_header\",\"version\":1}\n");
        let mut seq = 0u64;
        let mut push = |line: String| {
            seq += 1;
            lines.push_str(&line.replace("\"seq\":0", &format!("\"seq\":{seq}")));
            lines.push('\n');
        };
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"session_opened\",\"session\":\"abcd1234-proj\",\"origin\":\"den\",\"host\":\"panda@den-b\",\"display\":\"proj\",\"mode\":\"mount\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"session_opened\",\"session\":\"abcd1234-proj:vibe\",\"origin\":\"den\",\"display\":\"vibe\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"session_ended\",\"session\":\"abcd1234-proj:vibe\",\"origin\":\"observed-gone\"}".to_string());
        for i in 0..(COMPACT_AFTER_ENTRIES + 10) {
            push(format!(
                "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"observation\",\"channel\":\"c\",\"i\":{i}}}"
            ));
        }
        std::fs::write(&path, &lines).unwrap();

        let before = den_protocol::journal::read_journal(&path).unwrap();
        let identities_before = crate::server::replay_identities(&before.entries);
        assert_eq!(identities_before.len(), 1);
        assert!(before.entries.len() > COMPACT_AFTER_ENTRIES);

        assert!(compact_journal(&path).unwrap());

        let after = den_protocol::journal::read_journal(&path).unwrap();
        assert_eq!(after.entries.len(), 1);
        assert_eq!(
            after.entries[0]["identities"]["abcd1234-proj"]["host"].as_str(),
            Some("panda@den-b"),
            "the snapshot carries the journaled host: {}",
            after.entries[0]
        );
        assert_eq!(
            crate::server::replay_identities(&after.entries),
            identities_before,
            "the compacted journal replays to the same identities"
        );

        let restarted = Journal::start(path.clone()).await.unwrap();
        assert_eq!(
            restarted.query_identities().await.unwrap(),
            identities_before,
            "a restart seeds the identities from the compacted journal"
        );
    }

    #[tokio::test]
    async fn compaction_preserves_the_replayed_state_exactly() {
        let dir = crate::testutil::unique_dir("journal-compact");
        let path = dir.join("journal.log");
        let token = Token::generate();
        let mut lines = String::from("{\"type\":\"journal_header\",\"version\":1}\n");
        let mut seq = 0u64;
        let mut push = |line: String| {
            seq += 1;
            lines.push_str(&line.replace("\"seq\":0", &format!("\"seq\":{seq}")));
            lines.push('\n');
        };
        push(format!(
            "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"launch_registered\",\"session\":\"aaaa1111-one\",\"token\":\"{token}\"}}"
        ));
        push(format!(
            "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"screen_bound\",\"session\":\"aaaa1111-one\",\"screen\":5,\"token\":\"{token}\"}}"
        ));
        push(format!(
            "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"launch_registered\",\"session\":\"bbbb2222-two\",\"token\":\"{token}\"}}"
        ));
        push(format!(
            "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"screen_bound\",\"session\":\"bbbb2222-two\",\"screen\":6,\"token\":\"{token}\"}}"
        ));
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"screen_unbound\",\"session\":\"bbbb2222-two\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"route_bound\",\"session\":\"aaaa1111-one\",\"route\":\"/run/x/one.sock\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"route_bound\",\"session\":\"bbbb2222-two\",\"route\":\"/run/x/two.sock\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"route_dropped\",\"session\":\"bbbb2222-two\",\"route\":\"/run/x/two.sock\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"route_bound\",\"session\":\"cccc3333-three\",\"route\":\"/run/x/old.sock\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"route_bound\",\"session\":\"cccc3333-three\",\"route\":\"/run/x/new.sock\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"session_opened\",\"session\":\"aaaa1111-one\",\"origin\":\"observed\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"session_opened\",\"session\":\"eeee4444-five\",\"origin\":\"observed\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"session_ended\",\"session\":\"eeee4444-five\",\"origin\":\"observed-gone\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"session_opened\",\"session\":\"testhost/ffff6666-six\",\"origin\":\"observed\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"observation\",\"channel\":\"screens\",\"diff\":7}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"observation\",\"channel\":\"testhost\",\"reachable\":false,\"error\":\"boom\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"observation\",\"channel\":\"screens\",\"diff\":9}".to_string());
        for i in 0..(COMPACT_AFTER_ENTRIES + 10) {
            push(format!(
                "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"screen_bound\",\"session\":\"ddd{i}\",\"screen\":{i}}}"
            ));
            push(format!(
                "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"screen_unbound\",\"session\":\"ddd{i}\"}}"
            ));
        }
        std::fs::write(&path, &lines).unwrap();

        let before = den_protocol::journal::read_journal(&path).unwrap();
        let state_before = Registry::replay(&before.entries);
        let routes_before = crate::server::replay_routes(&before.entries);
        let sessions_before = crate::server::replay_sessions(&before.entries);
        let observations_before = crate::server::replay_observations(&before.entries);
        assert!(before.entries.len() > COMPACT_AFTER_ENTRIES);
        assert_eq!(routes_before.len(), 2);
        assert_eq!(
            sessions_before,
            std::collections::BTreeSet::from([
                "aaaa1111-one".to_string(),
                "testhost/ffff6666-six".to_string()
            ])
        );
        assert_eq!(observations_before.len(), 2);

        assert!(compact_journal(&path).unwrap());

        let raw = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            raw.lines().count(),
            2,
            "header and one snapshot that folds everything: got {raw}"
        );
        let after = den_protocol::journal::read_journal(&path).unwrap();
        assert_eq!(after.entries.len(), 1);
        assert_eq!(after.entries[0]["type"].as_str(), Some(SNAPSHOT_TYPE));
        assert_eq!(after.entries[0]["seq"], 1);
        assert_eq!(
            after.entries[0]["routes"],
            serde_json::json!({
                "aaaa1111-one": "/run/x/one.sock",
                "cccc3333-three": "/run/x/new.sock"
            }),
            "a dropped route and a superseded binding fold away"
        );
        assert_eq!(
            after.entries[0]["sessions"],
            serde_json::json!(["aaaa1111-one", "testhost/ffff6666-six"]),
            "the opened set folds, the ended session drops out"
        );
        assert_eq!(
            after.entries[0]["observations"],
            serde_json::json!({
                "screens": { "diff": 9 },
                "testhost": { "reachable": false, "error": "boom" }
            }),
            "only the latest observation per channel survives"
        );

        let state_after = Registry::replay(&after.entries);
        let routes_after = crate::server::replay_routes(&after.entries);
        assert_eq!(routes_after, routes_before);
        assert_eq!(
            crate::server::replay_sessions(&after.entries),
            sessions_before,
            "the compacted journal replays to the same session set"
        );
        assert_eq!(
            crate::server::replay_observations(&after.entries),
            observations_before,
            "the compacted journal replays to the same observations"
        );
        let bindings_of = |r: &Registry| {
            let mut out: Vec<_> = r
                .entries()
                .map(|e| (e.session.clone(), e.token, e.screen))
                .collect();
            out.sort_by(|a, b| a.0.cmp(&b.0));
            out
        };
        assert_eq!(bindings_of(&state_after), bindings_of(&state_before));
        assert_eq!(
            state_after.focus_decision_for("aaaa1111-one"),
            FocusDecision::FocusScreen(ScreenId(5))
        );
        assert_eq!(
            state_after.focus_decision_for("bbbb2222-two"),
            FocusDecision::Reattach
        );

        let journal = Journal::start(path.clone()).await.unwrap();
        journal.append(
            "observation",
            serde_json::json!({ "channel": "screens", "after": "compaction" }),
        );
        journal.flush().await.unwrap();
        let read = den_protocol::journal::read_journal(&path).unwrap();
        assert_eq!(read.entries.last().unwrap()["seq"], 2);
        assert_eq!(
            Registry::replay(&read.entries).entries().count(),
            state_before.entries().count()
        );
        assert_eq!(
            crate::server::replay_routes(&read.entries),
            routes_before,
            "appending after a compaction keeps the folded routes"
        );
        assert_eq!(
            crate::server::replay_sessions(&read.entries),
            sessions_before,
            "appending after a compaction keeps the folded sessions"
        );
        let observations_after = crate::server::replay_observations(&read.entries);
        assert_eq!(
            observations_after.get("screens"),
            Some(&serde_json::json!({ "after": "compaction" })),
            "a new observation supersedes the folded one for its channel"
        );
        assert_eq!(
            observations_after.get("testhost"),
            observations_before.get("testhost"),
            "other channels keep their folded observation"
        );
    }

    #[tokio::test]
    async fn compaction_carries_the_closes_a_crash_may_have_skipped() {
        let dir = crate::testutil::unique_dir("journal-compact-closes");
        let path = dir.join("journal.log");
        let token = Token::generate();
        let mut lines = String::from("{\"type\":\"journal_header\",\"version\":1}\n");
        let mut seq = 0u64;
        let mut push = |line: String| {
            seq += 1;
            lines.push_str(&line.replace("\"seq\":0", &format!("\"seq\":{seq}")));
            lines.push('\n');
        };
        push(format!(
            "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"launch_registered\",\"session\":\"aaaa1111-one\",\"token\":\"{token}\"}}"
        ));
        push(format!(
            "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"screen_bound\",\"session\":\"aaaa1111-one\",\"screen\":5,\"token\":\"{token}\"}}"
        ));
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"session_opened\",\"session\":\"aaaa1111-one\",\"origin\":\"den\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"session_ended\",\"session\":\"aaaa1111-one\",\"origin\":\"observed-gone\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"screen_unbound\",\"session\":\"aaaa1111-one\",\"screen\":5}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"route_bound\",\"session\":\"aaaa1111-one\",\"route\":\"/run/x/one.sock\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"route_dropped\",\"session\":\"aaaa1111-one\",\"route\":\"/run/x/one.sock\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"session_opened\",\"session\":\"bbbb2222-two\",\"origin\":\"observed\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"session_ended\",\"session\":\"bbbb2222-two\",\"origin\":\"observed-gone\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"screen_unbound\",\"session\":\"bbbb2222-two\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"session_opened\",\"session\":\"cccc3333-three\",\"origin\":\"den\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"session_ended\",\"session\":\"cccc3333-three\",\"origin\":\"den-kill\"}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"screen_unbound\",\"session\":\"cccc3333-three\",\"screen\":7}".to_string());
        push("{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"session_opened\",\"session\":\"cccc3333-three\",\"origin\":\"den\"}".to_string());
        push(format!(
            "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"screen_bound\",\"session\":\"cccc3333-three\",\"screen\":7,\"token\":\"{token}\"}}"
        ));
        for i in 0..(COMPACT_AFTER_ENTRIES + 10) {
            push(format!(
                "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"screen_bound\",\"session\":\"ddd{i}\",\"screen\":{}}}",
                100_000 + i
            ));
            push(format!(
                "{{\"seq\":0,\"boot\":\"aa\",\"at\":1,\"type\":\"screen_unbound\",\"session\":\"ddd{i}\"}}"
            ));
        }
        std::fs::write(&path, &lines).unwrap();

        let before = den_protocol::journal::read_journal(&path).unwrap();
        let pending_before = crate::server::replay_pending_closes(&before.entries);
        assert_eq!(
            pending_before,
            std::collections::BTreeMap::from([(5u64, "aaaa1111-one".to_string())]),
            "only the cascade-shaped unbind of an ended session is pending: {pending_before:?}"
        );

        assert!(compact_journal(&path).unwrap());

        let raw = std::fs::read_to_string(&path).unwrap();
        assert_eq!(raw.lines().count(), 2, "got {raw}");
        let after = den_protocol::journal::read_journal(&path).unwrap();
        assert_eq!(after.entries.len(), 1);
        assert_eq!(
            after.entries[0]["closes"],
            serde_json::json!([{ "screen": 5, "session": "aaaa1111-one" }]),
            "the snapshot carries the pending close: {}",
            after.entries[0]
        );
        assert_eq!(
            after.entries[0]["sessions"],
            serde_json::json!(["cccc3333-three"]),
            "den-origin opens and ends fold into the snapshot session set"
        );
        assert_eq!(
            crate::server::replay_pending_closes(&after.entries),
            pending_before,
            "the compacted journal replays to the same pending closes"
        );

        let journal = Journal::start(path.clone()).await.unwrap();
        assert_eq!(
            journal.pending_closes(),
            &std::collections::BTreeMap::from([(5u64, "aaaa1111-one".to_string())]),
            "a started journal hands the startup re-close its screens"
        );
    }

    #[tokio::test]
    async fn compaction_leaves_a_small_journal_alone() {
        let dir = crate::testutil::unique_dir("journal-compact-small");
        let path = dir.join("journal.log");
        let journal = Journal::start(path.clone()).await.unwrap();
        journal.append("observation", serde_json::json!({ "i": 1 }));
        journal.flush().await.unwrap();
        let before = std::fs::read(&path).unwrap();
        assert!(!compact_journal(&path).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[tokio::test]
    async fn compaction_leaves_an_unreadable_journal_alone() {
        let dir = crate::testutil::unique_dir("journal-compact-bad");
        let path = dir.join("journal.log");
        std::fs::write(&path, "{\"type\":\"journal_header\",\"version\":99}\n").unwrap();
        assert!(!compact_journal(&path).unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\"type\":\"journal_header\",\"version\":99}\n"
        );
    }
}
