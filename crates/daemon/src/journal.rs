use den_protocol::journal::{JournalRead, JournalReadError};
use std::path::{Path, PathBuf};
use tokio::sync::{mpsc, oneshot};

const COALESCE_MILLIS: u64 = 250;
const QUEUE: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum JournalStartError {
    #[error("{0}")]
    Read(#[from] JournalReadError),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the journal writer stopped")]
pub struct JournalStopped;

enum Msg {
    Entry {
        kind: String,
        payload: serde_json::Value,
        at: u64,
    },
    Flush(oneshot::Sender<()>),
}

#[derive(Clone)]
pub struct Journal {
    tx: mpsc::Sender<Msg>,
    boot: String,
    path: PathBuf,
}

impl Journal {
    pub async fn start(path: PathBuf) -> Result<Self, JournalStartError> {
        let existing = match den_protocol::journal::read_journal(&path) {
            Ok(read) => Some(read),
            Err(JournalReadError::NotFound(_)) => None,
            Err(e) => return Err(JournalStartError::Read(e)),
        };
        let seq = existing.as_ref().map_or(0, |read| read.seq_last);
        let boot = format!("{:016x}", rand::random::<u64>());
        let prepare_path = path.clone();
        let file = tokio::task::spawn_blocking(move || {
            prepare(&prepare_path, existing.as_ref())?;
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&prepare_path)
        })
        .await
        .map_err(|e| {
            JournalStartError::Io(std::io::Error::other(format!(
                "the journal prepare task failed: {e}"
            )))
        })??;
        let (tx, rx) = mpsc::channel(QUEUE);
        tokio::spawn(writer_loop(file, boot.clone(), seq, rx));
        Ok(Self { tx, boot, path })
    }

    pub fn boot(&self) -> &str {
        &self.boot
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn append(&self, kind: &str, payload: serde_json::Value) {
        let msg = Msg::Entry {
            kind: kind.to_string(),
            payload,
            at: now_unix_ms(),
        };
        match self.tx.try_send(msg) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!("the journal queue is full; a {kind} entry is dropped");
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                tracing::warn!("the journal writer is gone; a {kind} entry is dropped");
            }
        }
    }

    pub async fn flush(&self) -> Result<(), JournalStopped> {
        let (reply, wait) = oneshot::channel();
        self.tx
            .send(Msg::Flush(reply))
            .await
            .map_err(|_| JournalStopped)?;
        wait.await.map_err(|_| JournalStopped)
    }
}

fn prepare(path: &Path, existing: Option<&JournalRead>) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        crate::fsutil::ensure_private_dir(parent)?;
    }
    match existing {
        None => {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)?;
            write_header(&mut file)
        }
        Some(read) if !read.header => {
            let mut file = std::fs::OpenOptions::new().write(true).open(path)?;
            write_header(&mut file)
        }
        Some(read) => {
            if read.ends_with_newline {
                return Ok(());
            }
            if read.torn_tail {
                // A crash can leave a half-written last line; appending after it would glue
                // the next entry onto the torn bytes, so the tail is cut back to the last newline.
                let file = std::fs::OpenOptions::new().write(true).open(path)?;
                file.set_len(read.tail_offset)?;
                file.sync_all()
            } else {
                use std::io::Write;
                let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
                file.write_all(b"\n")?;
                file.sync_all()
            }
        }
    }
}

fn write_header(file: &mut std::fs::File) -> std::io::Result<()> {
    use std::io::Write;
    let header = serde_json::to_vec(&serde_json::json!({
        "type": den_protocol::journal::HEADER_TYPE,
        "version": den_protocol::journal::JOURNAL_VERSION,
    }))
    .map_err(std::io::Error::other)?;
    file.write_all(&header)?;
    file.write_all(b"\n")?;
    file.sync_all()
}

async fn writer_loop(
    mut file: std::fs::File,
    boot: String,
    mut seq: u64,
    mut rx: mpsc::Receiver<Msg>,
) {
    let mut batch: Vec<u8> = Vec::new();
    loop {
        let mut flushes: Vec<oneshot::Sender<()>> = Vec::new();
        let mut closed = match rx.recv().await {
            Some(Msg::Entry { kind, payload, at }) => {
                seq += 1;
                batch.extend_from_slice(&render(seq, &boot, at, &kind, payload));
                false
            }
            Some(Msg::Flush(reply)) => {
                flushes.push(reply);
                false
            }
            None => true,
        };
        if !closed && flushes.is_empty() {
            let window = tokio::time::sleep(std::time::Duration::from_millis(COALESCE_MILLIS));
            tokio::pin!(window);
            loop {
                tokio::select! {
                    () = &mut window => break,
                    msg = rx.recv() => match msg {
                        Some(Msg::Entry { kind, payload, at }) => {
                            seq += 1;
                            batch.extend_from_slice(&render(seq, &boot, at, &kind, payload));
                        }
                        Some(Msg::Flush(reply)) => {
                            flushes.push(reply);
                            break;
                        }
                        None => {
                            closed = true;
                            break;
                        }
                    },
                }
            }
        }
        if !batch.is_empty() {
            let bytes = std::mem::take(&mut batch);
            let written = tokio::task::spawn_blocking(move || {
                use std::io::Write;
                let result = file.write_all(&bytes).and_then(|()| file.sync_all());
                (file, result)
            })
            .await;
            match written {
                Ok((returned, Ok(()))) => file = returned,
                Ok((returned, Err(e))) => {
                    file = returned;
                    tracing::warn!("the journal could not be written: {e}");
                }
                Err(e) => {
                    tracing::warn!("the journal writer task failed: {e}");
                    return;
                }
            }
        }
        for reply in flushes {
            let _ = reply.send(());
        }
        if closed {
            return;
        }
    }
}

fn render(seq: u64, boot: &str, at: u64, kind: &str, payload: serde_json::Value) -> Vec<u8> {
    let mut map = match payload {
        serde_json::Value::Object(map) => map,
        other => {
            let mut map = serde_json::Map::new();
            map.insert("payload".to_string(), other);
            map
        }
    };
    map.insert("seq".to_string(), seq.into());
    map.insert("boot".to_string(), boot.into());
    map.insert("at".to_string(), at.into());
    map.insert("type".to_string(), kind.into());
    let mut line = serde_json::to_vec(&serde_json::Value::Object(map)).unwrap_or_default();
    line.push(b'\n');
    line
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actor::RegistryActor;
    use crate::bus::EventBus;
    use crate::registry::{ScreenEvent, ScreenId, ScreenInfo};
    use crate::token::title_for;

    #[tokio::test]
    async fn append_and_replay_round_trip() {
        let dir = crate::testutil::unique_dir("journal-roundtrip");
        let path = dir.join("journal.log");
        let journal = Journal::start(path.clone()).await.unwrap();
        journal.append(
            "launch_registered",
            serde_json::json!({ "session": "abcd1234-den" }),
        );
        journal.append(
            "screen_bound",
            serde_json::json!({ "session": "abcd1234-den", "screen": 5 }),
        );
        journal.append(
            "route_bound",
            serde_json::json!({ "session": "abcd1234-den", "route": "/run/x/one.sock" }),
        );
        journal.flush().await.unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            raw.lines().next(),
            Some("{\"type\":\"journal_header\",\"version\":1}")
        );
        let read = den_protocol::journal::read_journal(&path).unwrap();
        assert!(read.header);
        assert_eq!(read.version, 1);
        assert_eq!(read.seq_last, 3);
        assert!(!read.torn_tail);
        let kinds: Vec<&str> = read
            .entries
            .iter()
            .map(|e| e["type"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(
            kinds,
            vec!["launch_registered", "screen_bound", "route_bound"]
        );
        for (i, entry) in read.entries.iter().enumerate() {
            assert_eq!(entry["seq"], (i as u64) + 1);
            assert_eq!(entry["boot"].as_str(), Some(journal.boot()));
            assert!(entry["at"].as_u64().is_some());
        }
        assert_eq!(read.entries[1]["screen"], 5);
        assert_eq!(read.entries[2]["route"].as_str(), Some("/run/x/one.sock"));
    }

    #[tokio::test]
    async fn seq_stays_monotonic_across_boots() {
        let dir = crate::testutil::unique_dir("journal-boots");
        let path = dir.join("journal.log");
        let first = Journal::start(path.clone()).await.unwrap();
        first.append("launch_registered", serde_json::json!({ "session": "a" }));
        first.flush().await.unwrap();
        let first_boot = first.boot().to_string();
        drop(first);

        let second = Journal::start(path.clone()).await.unwrap();
        assert_ne!(second.boot(), first_boot);
        second.append("launch_registered", serde_json::json!({ "session": "b" }));
        second.flush().await.unwrap();

        let read = den_protocol::journal::read_journal(&path).unwrap();
        assert_eq!(read.seq_last, 2);
        assert_eq!(read.entries[0]["seq"], 1);
        assert_eq!(read.entries[1]["seq"], 2);
        assert_eq!(read.entries[0]["boot"].as_str(), Some(first_boot.as_str()));
        assert_eq!(read.entries[1]["boot"].as_str(), Some(second.boot()));
    }

    #[tokio::test]
    async fn a_torn_tail_is_cut_before_appending() {
        let dir = crate::testutil::unique_dir("journal-torn");
        let path = dir.join("journal.log");
        let good = "{\"seq\":1,\"boot\":\"aa\",\"at\":1,\"type\":\"launch_registered\",\"session\":\"x\"}\n";
        std::fs::write(
            &path,
            format!("{{\"type\":\"journal_header\",\"version\":1}}\n{good}{{\"seq\":2,\"bo"),
        )
        .unwrap();
        let journal = Journal::start(path.clone()).await.unwrap();
        journal.append(
            "screen_bound",
            serde_json::json!({ "session": "x", "screen": 5 }),
        );
        journal.flush().await.unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.ends_with('\n'));
        let read = den_protocol::journal::read_journal(&path).unwrap();
        assert!(!read.torn_tail);
        assert_eq!(read.entries.len(), 2);
        assert_eq!(read.entries[0]["seq"], 1);
        assert_eq!(read.entries[1]["seq"], 2);
        assert_eq!(read.entries[1]["type"].as_str(), Some("screen_bound"));
    }

    #[tokio::test]
    async fn an_unknown_version_is_refused() {
        let dir = crate::testutil::unique_dir("journal-version");
        let path = dir.join("journal.log");
        std::fs::write(&path, "{\"type\":\"journal_header\",\"version\":99}\n").unwrap();
        assert!(Journal::start(path).await.is_err());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_full_queue_drops_entries_without_blocking() {
        let dir = crate::testutil::unique_dir("journal-full");
        let path = dir.join("journal.log");
        let journal = Journal::start(path.clone()).await.unwrap();
        for i in 0..5000u64 {
            journal.append("observation", serde_json::json!({ "i": i }));
        }
        journal.flush().await.unwrap();
        let read = den_protocol::journal::read_journal(&path).unwrap();
        assert!(!read.entries.is_empty());
        assert!(
            read.entries.len() < 5000,
            "the queue is bounded, so most entries were dropped"
        );
        for (i, entry) in read.entries.iter().enumerate() {
            assert_eq!(
                entry["seq"],
                (i as u64) + 1,
                "the seqs of the written entries stay contiguous"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_concurrent_reader_never_sees_mid_file_corruption() {
        let dir = crate::testutil::unique_dir("journal-reader");
        let path = dir.join("journal.log");
        let journal = Journal::start(path.clone()).await.unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let stop = stop.clone();
            let path = path.clone();
            tokio::task::spawn_blocking(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    match den_protocol::journal::read_journal(&path) {
                        Ok(_) | Err(JournalReadError::NotFound(_)) => {}
                        Err(e) => panic!("a reader saw {e}"),
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            })
        };
        for i in 0..100u64 {
            journal.append("observation", serde_json::json!({ "i": i }));
            journal.flush().await.unwrap();
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        reader.await.unwrap();
    }

    #[tokio::test]
    async fn registry_mutations_are_shadowed() {
        let dir = crate::testutil::unique_dir("journal-shadow");
        let path = dir.join("journal.log");
        let journal = Journal::start(path.clone()).await.unwrap();
        let actor = RegistryActor::start_with_journal(
            dir.join("registry.json"),
            EventBus::default(),
            journal.clone(),
        )
        .await;
        let token = actor.launch("abcd1234-den").await.unwrap();
        let token_hex = token.to_string();
        actor
            .screen_event(ScreenEvent::Opened(ScreenInfo {
                id: ScreenId(5),
                title: title_for(&token, "den"),
                app_id: None,
                workspace: None,
                focused: false,
            }))
            .await;
        actor.screen_event(ScreenEvent::Closed(ScreenId(5))).await;
        actor.drop_session("abcd1234-den").await;
        actor.count().await;
        journal.flush().await.unwrap();

        let read = den_protocol::journal::read_journal(&path).unwrap();
        let kinds: Vec<&str> = read
            .entries
            .iter()
            .map(|e| e["type"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(
            kinds,
            vec![
                "launch_registered",
                "screen_bound",
                "screen_unbound",
                "session_ended"
            ]
        );
        assert_eq!(read.entries[0]["session"].as_str(), Some("abcd1234-den"));
        assert_eq!(read.entries[0]["token"].as_str(), Some(token_hex.as_str()));
        assert_eq!(read.entries[1]["session"].as_str(), Some("abcd1234-den"));
        assert_eq!(read.entries[1]["screen"], 5);
        assert_eq!(read.entries[1]["token"].as_str(), Some(token_hex.as_str()));
        assert_eq!(read.entries[2]["session"].as_str(), Some("abcd1234-den"));
        assert_eq!(read.entries[3]["session"].as_str(), Some("abcd1234-den"));
        assert!(
            read.entries
                .iter()
                .all(|e| e["boot"].as_str() == Some(journal.boot()))
        );
    }
}
