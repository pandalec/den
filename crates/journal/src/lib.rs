use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const JOURNAL_VERSION: u64 = 1;
pub const JOURNAL_FILE: &str = "journal.log";
pub const HEADER_TYPE: &str = "journal_header";

pub fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_default();
    base.join("den")
}

pub fn journal_path() -> PathBuf {
    state_dir().join(JOURNAL_FILE)
}

#[derive(Debug, thiserror::Error)]
pub enum JournalReadError {
    #[error("no journal file at {0}")]
    NotFound(PathBuf),
    #[error("cannot read the journal: {0}")]
    Io(#[from] std::io::Error),
    #[error("the first line is not a journal header: {0}")]
    BadHeader(String),
    #[error("the journal is version {found}, this den reads version {supported}")]
    UnknownVersion { found: u64, supported: u64 },
    #[error("the journal is corrupt at line {line}: {detail}")]
    Corrupt { line: usize, detail: String },
}

#[derive(Debug, Clone)]
pub struct JournalRead {
    pub version: u64,
    pub header: bool,
    pub entries: Vec<Value>,
    pub seq_last: u64,
    pub torn_tail: bool,
    pub ends_with_newline: bool,
    pub tail_offset: u64,
}

pub fn read_journal(path: &Path) -> Result<JournalRead, JournalReadError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(JournalReadError::NotFound(path.to_path_buf()));
        }
        Err(e) => return Err(JournalReadError::Io(e)),
    };
    let mut read = JournalRead {
        version: JOURNAL_VERSION,
        header: false,
        entries: Vec::new(),
        seq_last: 0,
        torn_tail: false,
        ends_with_newline: bytes.last() == Some(&b'\n'),
        tail_offset: bytes.len() as u64,
    };
    if bytes.is_empty() {
        read.ends_with_newline = true;
        return Ok(read);
    }
    let mut offset = 0usize;
    let mut line_no = 0usize;
    while offset < bytes.len() {
        line_no += 1;
        let start = offset;
        let newline = bytes[start..].iter().position(|b| *b == b'\n');
        let (line, complete) = match newline {
            Some(relative) => (&bytes[start..start + relative], true),
            None => (&bytes[start..], false),
        };
        offset = start + line.len() + usize::from(complete);
        if !complete {
            read.tail_offset = start as u64;
        }
        let entry = parse_entry(line);
        if line_no == 1 {
            let value = entry.map_err(JournalReadError::BadHeader)?;
            if value["type"].as_str() != Some(HEADER_TYPE) {
                return Err(JournalReadError::BadHeader(
                    "the first line is not a journal_header".to_string(),
                ));
            }
            let version = value["version"].as_u64().ok_or_else(|| {
                JournalReadError::BadHeader("the header carries no version".to_string())
            })?;
            if version != JOURNAL_VERSION {
                return Err(JournalReadError::UnknownVersion {
                    found: version,
                    supported: JOURNAL_VERSION,
                });
            }
            read.header = true;
            read.version = version;
            continue;
        }
        match entry {
            Ok(value) => {
                read.seq_last = read.seq_last.max(value["seq"].as_u64().unwrap_or(0));
                read.entries.push(value);
            }
            Err(detail) => {
                if complete {
                    return Err(JournalReadError::Corrupt {
                        line: line_no,
                        detail,
                    });
                }
                read.torn_tail = true;
            }
        }
    }
    read.entries.sort_by_key(|e| e["seq"].as_u64().unwrap_or(0));
    Ok(read)
}

fn parse_entry(line: &[u8]) -> Result<Value, String> {
    let value: Value = serde_json::from_slice(line).map_err(|e| e.to_string())?;
    if !value.is_object() {
        return Err("not a journal entry object".to_string());
    }
    if value["type"].as_str().is_none() {
        return Err("the entry carries no type".to_string());
    }
    Ok(value)
}

pub fn fold_observations(entries: &[Value]) -> BTreeMap<String, Value> {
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

fn observation_payload(entry: &Value) -> Value {
    let mut map = entry.as_object().cloned().unwrap_or_default();
    for key in ["seq", "boot", "at", "type", "channel"] {
        map.remove(key);
    }
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("den-protocol-journal-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("journal.log")
    }

    const HEADER: &str = "{\"type\":\"journal_header\",\"version\":1}\n";

    fn entry(seq: u64, kind: &str) -> String {
        format!("{{\"seq\":{seq},\"boot\":\"aa\",\"at\":1,\"type\":\"{kind}\"}}\n")
    }

    #[test]
    fn a_missing_file_is_not_found() {
        let path = temp_file("missing");
        assert!(matches!(
            read_journal(&path),
            Err(JournalReadError::NotFound(_))
        ));
    }

    #[test]
    fn an_empty_file_is_an_empty_journal() {
        let path = temp_file("empty");
        std::fs::write(&path, b"").unwrap();
        let read = read_journal(&path).unwrap();
        assert!(!read.header);
        assert!(read.entries.is_empty());
        assert_eq!(read.seq_last, 0);
        assert!(!read.torn_tail);
    }

    #[test]
    fn a_header_only_file_has_no_entries() {
        let path = temp_file("header-only");
        std::fs::write(&path, HEADER).unwrap();
        let read = read_journal(&path).unwrap();
        assert!(read.header);
        assert_eq!(read.version, JOURNAL_VERSION);
        assert!(read.entries.is_empty());
        assert_eq!(read.seq_last, 0);
    }

    #[test]
    fn entries_replay_in_seq_order() {
        let path = temp_file("seq-order");
        std::fs::write(&path, format!("{HEADER}{}{}", entry(2, "b"), entry(1, "a"))).unwrap();
        let read = read_journal(&path).unwrap();
        assert_eq!(read.entries.len(), 2);
        assert_eq!(read.entries[0]["seq"], 1);
        assert_eq!(read.entries[1]["seq"], 2);
        assert_eq!(read.seq_last, 2);
    }

    #[test]
    fn a_torn_tail_line_is_skipped() {
        let path = temp_file("torn");
        let partial = "{\"seq\":2,\"bo";
        std::fs::write(&path, format!("{HEADER}{}{partial}", entry(1, "a"))).unwrap();
        let read = read_journal(&path).unwrap();
        assert!(read.torn_tail);
        assert!(!read.ends_with_newline);
        assert_eq!(read.entries.len(), 1);
        assert_eq!(
            read.tail_offset,
            (HEADER.len() + entry(1, "a").len()) as u64
        );
    }

    #[test]
    fn an_unterminated_but_complete_last_line_is_kept() {
        let path = temp_file("unterminated");
        let last = "{\"seq\":2,\"boot\":\"aa\",\"at\":1,\"type\":\"b\"}";
        std::fs::write(&path, format!("{HEADER}{}{last}", entry(1, "a"))).unwrap();
        let read = read_journal(&path).unwrap();
        assert!(!read.torn_tail);
        assert!(!read.ends_with_newline);
        assert_eq!(read.entries.len(), 2);
        assert_eq!(read.seq_last, 2);
    }

    #[test]
    fn garbage_mid_file_is_corrupt() {
        let path = temp_file("corrupt-mid");
        std::fs::write(
            &path,
            format!("{HEADER}{}garbage\n{}", entry(1, "a"), entry(2, "b")),
        )
        .unwrap();
        match read_journal(&path) {
            Err(JournalReadError::Corrupt { line, .. }) => assert_eq!(line, 3),
            other => panic!("expected Corrupt, got {other:?}"),
        }
    }

    #[test]
    fn a_terminated_garbage_tail_is_corrupt_not_torn() {
        let path = temp_file("corrupt-tail");
        std::fs::write(&path, format!("{HEADER}{}garbage\n", entry(1, "a"))).unwrap();
        assert!(matches!(
            read_journal(&path),
            Err(JournalReadError::Corrupt { line: 3, .. })
        ));
    }

    #[test]
    fn an_unknown_version_is_refused() {
        let path = temp_file("unknown-version");
        std::fs::write(&path, "{\"type\":\"journal_header\",\"version\":99}\n").unwrap();
        match read_journal(&path) {
            Err(JournalReadError::UnknownVersion { found, supported }) => {
                assert_eq!(found, 99);
                assert_eq!(supported, JOURNAL_VERSION);
            }
            other => panic!("expected UnknownVersion, got {other:?}"),
        }
    }

    #[test]
    fn the_first_line_must_be_the_header() {
        let path = temp_file("bad-header");
        std::fs::write(&path, entry(1, "a")).unwrap();
        assert!(matches!(
            read_journal(&path),
            Err(JournalReadError::BadHeader(_))
        ));
    }

    #[test]
    fn observations_fold_to_the_latest_per_channel() {
        let entries = vec![
            serde_json::json!({"type": "observation", "channel": "testhost", "reachable": false, "error": "boom", "seq": 1, "boot": "aa", "at": 1}),
            serde_json::json!({"type": "observation", "channel": "testhost", "reachable": true, "seq": 2, "boot": "aa", "at": 2}),
            serde_json::json!({"type": "observation", "channel": "other", "reachable": false, "seq": 3, "boot": "aa", "at": 3}),
            serde_json::json!({"type": "session_opened", "session": "x", "seq": 4, "boot": "aa", "at": 4}),
        ];
        let folded = fold_observations(&entries);
        assert_eq!(
            folded,
            BTreeMap::from([
                ("other".to_string(), serde_json::json!({"reachable": false})),
                (
                    "testhost".to_string(),
                    serde_json::json!({"reachable": true})
                ),
            ])
        );
        let snapshot = serde_json::json!({
            "type": "snapshot",
            "observations": { "carried": { "reachable": true } }
        });
        let mut compacted = vec![snapshot];
        compacted.push(entries[2].clone());
        let folded = fold_observations(&compacted);
        assert_eq!(
            folded.get("carried"),
            Some(&serde_json::json!({"reachable": true})),
            "the snapshot carries its channels"
        );
        assert_eq!(
            folded.get("other"),
            Some(&serde_json::json!({"reachable": false})),
            "a later observation supersedes the snapshot's"
        );
    }
}
