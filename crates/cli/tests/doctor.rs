use std::path::{Path, PathBuf};
use std::process::Command;

fn state_home(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("den-doctor-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("den")).unwrap();
    dir
}

fn journal_file(state: &Path) -> PathBuf {
    state.join("den").join("journal.log")
}

fn run(state: &Path, args: &[&str]) -> (String, String, i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_den"))
        .args(args)
        .env("XDG_STATE_HOME", state)
        .env_remove("DEN_SESSION")
        .env_remove("DEN_WORKSPACE")
        .env_remove("DEN_ROUTE")
        .env_remove("DEN_CLIENT")
        .env_remove("ZMX_SESSION")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code().expect("den exited on a signal"),
    )
}

const HEADER: &str = "{\"type\":\"journal_header\",\"version\":1}\n";

fn entry(seq: u64, kind: &str) -> String {
    format!(
        "{{\"seq\":{seq},\"boot\":\"abc123\",\"at\":1700000000000,\"type\":\"{kind}\",\"session\":\"abcd1234-den\"}}\n"
    )
}

#[test]
fn a_missing_journal_is_reported_gracefully() {
    let state = state_home("missing");
    let (stdout, stderr, code) = run(&state, &["doctor"]);
    assert_eq!(code, 0, "got stderr {stderr}");
    assert!(stdout.contains("no journal yet"), "got {stdout}");
    assert!(stderr.is_empty(), "got {stderr}");

    let (stdout, stderr, code) = run(&state, &["doctor", "--json"]);
    assert_eq!(code, 0, "got stderr {stderr}");
    let dump: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(dump["journal"], serde_json::json!([]));
    assert_eq!(dump["seq_last"], 0);
    assert_eq!(dump["present"], false);
    assert_eq!(dump["observations"], serde_json::json!({}));
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn an_empty_journal_file_is_reported_gracefully() {
    let state = state_home("empty");
    std::fs::write(journal_file(&state), b"").unwrap();
    let (stdout, stderr, code) = run(&state, &["doctor"]);
    assert_eq!(code, 0, "got stderr {stderr}");
    assert!(stdout.contains("entries: none"), "got {stdout}");

    let (stdout, _, code) = run(&state, &["doctor", "--json"]);
    assert_eq!(code, 0);
    let dump: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(dump["journal"], serde_json::json!([]));
    assert_eq!(dump["present"], true);
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn a_valid_journal_is_summarized_and_dumped() {
    let state = state_home("valid");
    std::fs::write(
        journal_file(&state),
        format!(
            "{HEADER}{}{}",
            entry(1, "launch_registered"),
            entry(2, "screen_bound")
        ),
    )
    .unwrap();
    let (stdout, stderr, code) = run(&state, &["doctor"]);
    assert_eq!(code, 0, "got stderr {stderr}");
    assert!(
        stdout.contains("entries: 2 (last seq 2, boot abc123)"),
        "got {stdout}"
    );
    assert!(stdout.contains("journal.log"), "got {stdout}");

    let (stdout, _, code) = run(&state, &["doctor", "--json"]);
    assert_eq!(code, 0);
    let dump: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(dump["seq_last"], 2);
    assert_eq!(dump["version"], 1);
    assert_eq!(dump["torn_tail"], false);
    assert_eq!(dump["present"], true);
    let entries = dump["journal"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["type"].as_str(), Some("launch_registered"));
    assert_eq!(entries[0]["seq"], 1);
    assert_eq!(entries[1]["type"].as_str(), Some("screen_bound"));
    assert_eq!(entries[1]["session"].as_str(), Some("abcd1234-den"));
    assert!(dump["path"].as_str().unwrap().ends_with("journal.log"));
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn a_torn_tail_is_skipped_with_a_note() {
    let state = state_home("torn");
    std::fs::write(
        journal_file(&state),
        format!("{HEADER}{}{{\"seq\":2,\"bo", entry(1, "launch_registered")),
    )
    .unwrap();
    let (stdout, stderr, code) = run(&state, &["doctor"]);
    assert_eq!(code, 0, "got stderr {stderr}");
    assert!(stdout.contains("torn tail"), "got {stdout}");
    assert!(stdout.contains("entries: 1"), "got {stdout}");
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn a_corrupt_journal_exits_nonzero() {
    let state = state_home("corrupt");
    std::fs::write(
        journal_file(&state),
        format!(
            "{HEADER}{}garbage\n{}",
            entry(1, "launch_registered"),
            entry(2, "screen_bound")
        ),
    )
    .unwrap();
    let (stdout, stderr, code) = run(&state, &["doctor"]);
    assert_ne!(code, 0, "got stdout {stdout}");
    assert!(stderr.contains("corrupt"), "got {stderr}");

    let (_, stderr, code) = run(&state, &["doctor", "--json"]);
    assert_ne!(code, 0);
    assert!(stderr.contains("corrupt"), "got {stderr}");
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn an_unknown_journal_version_exits_nonzero() {
    let state = state_home("version");
    std::fs::write(
        journal_file(&state),
        "{\"type\":\"journal_header\",\"version\":99}\n",
    )
    .unwrap();
    let (_, stderr, code) = run(&state, &["doctor"]);
    assert_ne!(code, 0);
    assert!(stderr.contains("version"), "got {stderr}");
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn observations_are_folded_from_the_journal() {
    let state = state_home("observations");
    let observation = |seq: u64, channel: &str, extra: &str| {
        format!(
            "{{\"seq\":{seq},\"boot\":\"abc123\",\"at\":1700000000000,\"type\":\"observation\",\"channel\":\"{channel}\"{extra}}}\n"
        )
    };
    std::fs::write(
        journal_file(&state),
        format!(
            "{HEADER}{}{}{}",
            observation(1, "testhost", ",\"reachable\":false,\"error\":\"boom\""),
            observation(2, "testhost", ",\"reachable\":true"),
            observation(3, "screens", ",\"diff\":7")
        ),
    )
    .unwrap();
    let (stdout, _, code) = run(&state, &["doctor", "--json"]);
    assert_eq!(code, 0, "got {stdout}");
    let dump: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        dump["observations"],
        serde_json::json!({
            "screens": { "diff": 7 },
            "testhost": { "reachable": true }
        }),
        "the latest observation per channel, read locally from the journal"
    );
    let _ = std::fs::remove_dir_all(&state);
}
