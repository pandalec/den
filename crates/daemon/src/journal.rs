pub use crate::journal_compact::compact_journal;
pub use crate::journal_import::import_legacy_registry;
use crate::journal_writer::{Msg, writer_loop};
use crate::naming::SessionIdentity;
use den_journal::{JournalRead, JournalReadError};
use std::collections::BTreeSet;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use tokio::sync::{mpsc, oneshot, watch};

const QUEUE: usize = 256;

pub const LEGACY_REGISTRY_FILE: &str = "registry.json";
pub const LEGACY_ROUTES_FILE: &str = "den-routes";
pub const MIGRATED_TYPE: &str = "migrated";
pub const IMPORT_ORIGIN: &str = "migrated:registry.json";
pub const ROUTES_IMPORT_ORIGIN: &str = "migrated:den-routes";
pub const SNAPSHOT_TYPE: &str = "snapshot";
pub const COMPACT_AFTER_ENTRIES: usize = 1000;

#[derive(Debug, thiserror::Error)]
pub enum JournalStartError {
    #[error("the journal {path} cannot be read: {source}")]
    Read {
        path: PathBuf,
        source: JournalReadError,
    },
    #[error("the journal {path} cannot be opened: {source}")]
    Open {
        path: PathBuf,
        source: std::io::Error,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum StateStartError {
    #[error("{0}")]
    Journal(#[from] JournalStartError),
    #[error("{0}")]
    Import(#[from] ImportError),
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("the journal cannot be read for the registry.json import: {0}")]
    Read(#[from] JournalReadError),
    #[error("the imported entries could not be flushed to the journal")]
    Flush,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum JournalFlushError {
    #[error("the journal writer stopped")]
    Stopped,
    #[error("the journal could not be written to disk")]
    WriteFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the journal could not be written to disk")]
pub struct JournalWriteFailed;

#[derive(Clone)]
pub struct Journal {
    tx: mpsc::Sender<Msg>,
    boot: String,
    path: PathBuf,
    fail_writes: std::sync::Arc<std::sync::atomic::AtomicBool>,
    durable: watch::Receiver<u64>,
    pending_closes: std::collections::BTreeMap<u64, String>,
    writer_dead: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Journal {
    pub async fn start(path: PathBuf) -> Result<Self, JournalStartError> {
        let existing = match den_journal::read_journal(&path) {
            Ok(read) => Some(read),
            Err(JournalReadError::NotFound(_)) => None,
            Err(source) => return Err(JournalStartError::Read { path, source }),
        };
        let seq = existing.as_ref().map_or(0, |read| read.seq_last);
        let state = existing
            .as_ref()
            .map_or_else(crate::journal_state::JournalState::default, |read| {
                crate::journal_state::JournalState::replay(&read.entries)
            });
        let pending_closes = state.pending_closes.clone();
        let boot = format!("{:016x}", rand::random::<u64>());
        let prepare_path = path.clone();
        let opened = tokio::task::spawn_blocking(move || {
            prepare(&prepare_path, existing.as_ref())?;
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&prepare_path)
        })
        .await;
        let file = match opened {
            Ok(Ok(file)) => file,
            Ok(Err(source)) => return Err(JournalStartError::Open { path, source }),
            Err(e) => {
                return Err(JournalStartError::Open {
                    path,
                    source: std::io::Error::other(format!("the journal prepare task failed: {e}")),
                });
            }
        };
        let (tx, rx) = mpsc::channel(QUEUE);
        let (durable_tx, durable_rx) = watch::channel(seq);
        let journal = Self {
            tx,
            boot,
            path,
            fail_writes: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            durable: durable_rx,
            pending_closes,
            writer_dead: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let boot = journal.boot.clone();
        let fail_writes = journal.fail_writes.clone();
        let writer_dead = journal.writer_dead.clone();
        tokio::spawn(async move {
            let _stopped_guard = crate::actor::StoppedOnDrop(writer_dead);
            writer_loop(file, boot, seq, rx, fail_writes, durable_tx, state).await;
        });
        Ok(journal)
    }

    pub fn writer_dead(&self) -> bool {
        self.writer_dead.load(std::sync::atomic::Ordering::Relaxed)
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
        self.send_blocking(msg, kind);
    }

    fn send_blocking(&self, msg: Msg, kind: &str) {
        match self.tx.try_send(msg) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(msg)) => {
                if tokio::runtime::Handle::try_current().is_ok() {
                    tokio::task::block_in_place(|| {
                        if let Err(e) = self.tx.blocking_send(msg) {
                            tracing::warn!(
                                "the journal writer is gone; a {kind} entry is dropped: {e}"
                            );
                        }
                    });
                } else if let Err(e) = self.tx.blocking_send(msg) {
                    tracing::warn!("the journal writer is gone; a {kind} entry is dropped: {e}");
                }
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                tracing::warn!("the journal writer is gone; a {kind} entry is dropped");
            }
        }
    }

    /// Waits for queue capacity instead of dropping: the import must never
    /// lose an entry it then quarantines the source of.
    pub(crate) async fn append_wait(
        &self,
        kind: &str,
        payload: serde_json::Value,
    ) -> Result<(), JournalFlushError> {
        let msg = Msg::Entry {
            kind: kind.to_string(),
            payload,
            at: now_unix_ms(),
        };
        self.tx
            .send(msg)
            .await
            .map_err(|_| JournalFlushError::Stopped)
    }

    pub async fn append_entry_wait(
        &self,
        entry: &crate::journal_entry::JournalEntry,
    ) -> Result<(), JournalFlushError> {
        let (kind, payload) = entry.parts();
        self.append_wait(&kind, payload).await
    }

    pub async fn flush(&self) -> Result<(), JournalFlushError> {
        let (reply, wait) = oneshot::channel();
        self.tx
            .send(Msg::Flush(reply))
            .await
            .map_err(|_| JournalFlushError::Stopped)?;
        wait.await
            .map_err(|_| JournalFlushError::Stopped)?
            .map_err(|_| JournalFlushError::WriteFailed)
    }

    pub fn append_batch(&self, entries: Vec<(&str, serde_json::Value)>) {
        if entries.is_empty() {
            return;
        }
        let count = entries.len();
        let msg = Msg::Batch {
            entries: entries
                .into_iter()
                .map(|(kind, payload)| (kind.to_string(), payload))
                .collect(),
            at: now_unix_ms(),
        };
        match self.tx.try_send(msg) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(msg)) => {
                if tokio::runtime::Handle::try_current().is_ok() {
                    tokio::task::block_in_place(|| {
                        if let Err(e) = self.tx.blocking_send(msg) {
                            tracing::warn!(
                                "the journal writer is gone; a batch of {count} entries is dropped: {e}"
                            );
                        }
                    });
                } else if let Err(e) = self.tx.blocking_send(msg) {
                    tracing::warn!(
                        "the journal writer is gone; a batch of {count} entries is dropped: {e}"
                    );
                }
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                tracing::warn!("the journal writer is gone; a batch of {count} entries is dropped");
            }
        }
    }

    pub fn append_entry(&self, entry: &crate::journal_entry::JournalEntry) {
        let (kind, payload) = entry.parts();
        self.append(&kind, payload);
    }

    pub fn append_entry_batch(&self, entries: &[crate::journal_entry::JournalEntry]) {
        let parts: Vec<(String, serde_json::Value)> = entries.iter().map(|e| e.parts()).collect();
        let refs: Vec<(&str, serde_json::Value)> = parts
            .iter()
            .map(|(kind, payload)| (kind.as_str(), payload.clone()))
            .collect();
        self.append_batch(refs);
    }

    pub fn durable_seq(&self) -> u64 {
        *self.durable.borrow()
    }

    /// The screens whose close a crash may have skipped (replayed ended
    /// batches); startup re-issues them, which is always safe.
    pub fn pending_closes(&self) -> &std::collections::BTreeMap<u64, String> {
        &self.pending_closes
    }

    pub async fn wait_for_seq(&self, seq: u64) -> Result<(), JournalFlushError> {
        let mut durable = self.durable.clone();
        loop {
            let covered = { *durable.borrow_and_update() >= seq };
            if covered {
                return Ok(());
            }
            durable
                .changed()
                .await
                .map_err(|_| JournalFlushError::Stopped)?;
        }
    }

    /// The writer answers this, so everything queued before the query is
    /// already folded in (FIFO); any other read would race the writer.
    pub async fn query_sessions(&self) -> Result<BTreeSet<String>, JournalFlushError> {
        let (reply, wait) = oneshot::channel();
        self.tx
            .send(Msg::QuerySessions(reply))
            .await
            .map_err(|_| JournalFlushError::Stopped)?;
        wait.await.map_err(|_| JournalFlushError::Stopped)
    }

    pub async fn query_spawned(&self, address: &str) -> Result<Option<u64>, JournalFlushError> {
        let (reply, wait) = oneshot::channel();
        self.tx
            .send(Msg::QuerySpawned {
                address: address.to_string(),
                reply,
            })
            .await
            .map_err(|_| JournalFlushError::Stopped)?;
        wait.await.map_err(|_| JournalFlushError::Stopped)
    }

    pub async fn query_identities(
        &self,
    ) -> Result<std::collections::BTreeMap<String, SessionIdentity>, JournalFlushError> {
        let (reply, wait) = oneshot::channel();
        self.tx
            .send(Msg::QueryIdentities(reply))
            .await
            .map_err(|_| JournalFlushError::Stopped)?;
        wait.await.map_err(|_| JournalFlushError::Stopped)
    }

    #[cfg(test)]
    pub fn set_fail_writes(&self, fail: bool) {
        self.fail_writes
            .store(fail, std::sync::atomic::Ordering::Relaxed);
    }
}

pub async fn start_state(state_dir: &Path) -> Result<Journal, StateStartError> {
    let path = state_dir.join(den_journal::JOURNAL_FILE);
    let compact_path = path.clone();
    match tokio::task::spawn_blocking(move || compact_journal(&compact_path)).await {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => tracing::warn!("the journal could not be compacted: {e}"),
        Err(e) => tracing::warn!("the journal compaction task failed: {e}"),
    }
    let journal = Journal::start(path).await?;
    let legacy = state_dir.join(LEGACY_REGISTRY_FILE);
    import_legacy_registry(&journal, &legacy).await?;
    Ok(journal)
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
                .mode(0o600)
                .open(path)?;
            write_header(&mut file)
        }
        Some(read) if !read.header => {
            let mut file = std::fs::OpenOptions::new().write(true).open(path)?;
            tighten_permissions(&file)?;
            write_header(&mut file)
        }
        Some(read) => {
            if read.ends_with_newline {
                tighten_existing(path)?;
                return Ok(());
            }
            if read.torn_tail {
                // A crash can leave a half-written last line; appending after it would glue
                // the next entry onto the torn bytes, so the tail is cut back to the last newline.
                let file = std::fs::OpenOptions::new().write(true).open(path)?;
                tighten_permissions(&file)?;
                file.set_len(read.tail_offset)?;
                file.sync_all()
            } else {
                use std::io::Write;
                let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
                tighten_permissions(&file)?;
                file.write_all(b"\n")?;
                file.sync_all()
            }
        }
    }
}

fn tighten_permissions(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = file.metadata()?;
    if meta.permissions().mode() & 0o777 != 0o600 {
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn tighten_existing(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(path)?;
    if meta.permissions().mode() & 0o777 != 0o600 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn write_header(file: &mut std::fs::File) -> std::io::Result<()> {
    use std::io::Write;
    let header = serde_json::to_vec(&serde_json::json!({
        "type": den_journal::HEADER_TYPE,
        "version": den_journal::JOURNAL_VERSION,
    }))
    .map_err(std::io::Error::other)?;
    file.write_all(&header)?;
    file.write_all(b"\n")?;
    file.sync_all()
}

pub(crate) fn now_unix_ms() -> u64 {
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
        let read = den_journal::read_journal(&path).unwrap();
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
    async fn a_batch_appends_contiguously_and_the_durable_seq_covers_it() {
        let dir = crate::testutil::unique_dir("journal-batch");
        let path = dir.join("journal.log");
        let journal = Journal::start(path.clone()).await.unwrap();
        let base = journal.durable_seq();
        journal
            .wait_for_seq(base)
            .await
            .expect("an already durable seq is covered at once");
        journal.append_batch(vec![
            (
                "session_opened",
                serde_json::json!({ "session": "aaaa1111-den", "origin": "observed" }),
            ),
            (
                "session_opened",
                serde_json::json!({ "session": "bbbb2222-den", "origin": "observed" }),
            ),
            (
                "session_ended",
                serde_json::json!({ "session": "aaaa1111-den", "origin": "observed-gone" }),
            ),
        ]);
        journal
            .wait_for_seq(base + 3)
            .await
            .expect("the batch becomes durable");
        let read = den_journal::read_journal(&path).unwrap();
        assert_eq!(read.entries.len(), 3);
        for (i, entry) in read.entries.iter().enumerate() {
            assert_eq!(entry["seq"], base + (i as u64) + 1);
            assert_eq!(entry["boot"].as_str(), Some(journal.boot()));
        }
        let kinds: Vec<&str> = read
            .entries
            .iter()
            .map(|e| e["type"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(
            kinds,
            vec!["session_opened", "session_opened", "session_ended"]
        );
        assert_eq!(
            journal.query_sessions().await.unwrap(),
            BTreeSet::from(["bbbb2222-den".to_string()]),
            "the writer folds the batch into the session set in seq order"
        );
        journal.append_batch(vec![]);
        journal.flush().await.unwrap();
        assert_eq!(
            den_journal::read_journal(&path).unwrap().entries.len(),
            3,
            "an empty batch appends nothing"
        );
    }

    #[tokio::test]
    async fn a_spawn_is_folded_and_queried_by_the_writer() {
        let dir = crate::testutil::unique_dir("journal-spawned");
        let path = dir.join("journal.log");
        let journal = Journal::start(path.clone()).await.unwrap();
        assert_eq!(
            journal.query_spawned("abcd1234-den:vibe").await.unwrap(),
            None
        );
        journal.append(
            "tab_spawned",
            serde_json::json!({ "session": "abcd1234-den:vibe" }),
        );
        journal.append_batch(vec![(
            "tab_spawned",
            serde_json::json!({ "session": "testhost/bbbb2222-den" }),
        )]);
        journal.flush().await.unwrap();
        let first = journal
            .query_spawned("abcd1234-den:vibe")
            .await
            .unwrap()
            .expect("the spawn is folded");
        let second = journal
            .query_spawned("testhost/bbbb2222-den")
            .await
            .unwrap()
            .expect("a batch spawn is folded too");
        assert!(first > 0 && second > 0);
        journal.append(
            "tab_spawned",
            serde_json::json!({ "session": "abcd1234-den:vibe" }),
        );
        journal.flush().await.unwrap();
        let later = journal
            .query_spawned("abcd1234-den:vibe")
            .await
            .unwrap()
            .unwrap();
        assert!(later >= first, "the latest spawn wins");
        let read = den_journal::read_journal(&path).unwrap();
        assert_eq!(
            read.entries
                .iter()
                .filter(|e| e["type"].as_str() == Some("tab_spawned"))
                .count(),
            3
        );
    }

    #[tokio::test]
    async fn the_session_set_is_seeded_from_the_replayed_journal() {
        let dir = crate::testutil::unique_dir("journal-sessions-restart");
        let path = dir.join("journal.log");
        let first = Journal::start(path.clone()).await.unwrap();
        first.append_batch(vec![
            (
                "session_opened",
                serde_json::json!({ "session": "aaaa1111-den", "origin": "observed" }),
            ),
            (
                "session_opened",
                serde_json::json!({ "session": "bbbb2222-den", "origin": "observed" }),
            ),
            (
                "session_ended",
                serde_json::json!({ "session": "bbbb2222-den", "origin": "observed-gone" }),
            ),
        ]);
        first.flush().await.unwrap();
        drop(first);

        let second = Journal::start(path.clone()).await.unwrap();
        assert_eq!(
            second.query_sessions().await.unwrap(),
            BTreeSet::from(["aaaa1111-den".to_string()]),
            "the replayed journal seeds the expected session set"
        );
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

        let read = den_journal::read_journal(&path).unwrap();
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
        let read = den_journal::read_journal(&path).unwrap();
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_full_queue_blocks_until_capacity_without_dropping() {
        let dir = crate::testutil::unique_dir("journal-full");
        let path = dir.join("journal.log");
        let journal = Journal::start(path.clone()).await.unwrap();
        for i in 0..5000u64 {
            journal.append("observation", serde_json::json!({ "i": i }));
        }
        journal.flush().await.unwrap();
        let read = den_journal::read_journal(&path).unwrap();
        assert_eq!(
            read.entries.len(),
            5000,
            "no entries are dropped; the sender blocks for capacity"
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
                    match den_journal::read_journal(&path) {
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
    async fn a_failed_write_is_retried_by_the_next_flush() {
        let dir = crate::testutil::unique_dir("journal-retry");
        let path = dir.join("journal.log");
        let journal = Journal::start(path.clone()).await.unwrap();
        journal.set_fail_writes(true);
        journal.append(
            "launch_registered",
            serde_json::json!({ "session": "abcd1234-den" }),
        );
        assert_eq!(
            journal.flush().await,
            Err(JournalFlushError::WriteFailed),
            "a flush must not report a failed write as saved"
        );
        journal.set_fail_writes(false);
        journal.flush().await.unwrap();
        let read = den_journal::read_journal(&path).unwrap();
        assert_eq!(read.entries.len(), 1);
        assert_eq!(read.entries[0]["type"].as_str(), Some("launch_registered"));
        assert_eq!(read.entries[0]["seq"], 1);
    }

    #[tokio::test]
    async fn registry_mutations_are_shadowed() {
        let dir = crate::testutil::unique_dir("journal-shadow");
        let path = dir.join("journal.log");
        let journal = Journal::start(path.clone()).await.unwrap();
        let actor = RegistryActor::start(journal.clone(), EventBus::default()).await;
        let token = actor.launch("abcd1234-den").await.unwrap();
        let token_hex = token.to_string();
        actor.bind_launch(token, "abcd1234-den", ScreenId(5)).await;
        actor.screen_event(ScreenEvent::Closed(ScreenId(5))).await;
        actor.drop_session("abcd1234-den").await;
        actor.count().await;
        journal.flush().await.unwrap();

        let read = den_journal::read_journal(&path).unwrap();
        let kinds: Vec<&str> = read
            .entries
            .iter()
            .map(|e| e["type"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(
            kinds,
            vec![
                "launch_registered",
                "session_opened",
                "screen_bound",
                "screen_unbound"
            ]
        );
        assert_eq!(read.entries[0]["session"].as_str(), Some("abcd1234-den"));
        assert_eq!(read.entries[0]["token"].as_str(), Some(token_hex.as_str()));
        assert_eq!(read.entries[1]["session"].as_str(), Some("abcd1234-den"));
        assert_eq!(read.entries[1]["origin"].as_str(), Some("den"));
        assert_eq!(read.entries[2]["session"].as_str(), Some("abcd1234-den"));
        assert_eq!(read.entries[2]["screen"], 5);
        assert_eq!(read.entries[2]["token"].as_str(), Some(token_hex.as_str()));
        assert_eq!(read.entries[3]["session"].as_str(), Some("abcd1234-den"));
        assert!(
            read.entries
                .iter()
                .all(|e| e["boot"].as_str() == Some(journal.boot()))
        );
    }

    #[tokio::test]
    async fn reconcile_and_snapshot_bindings_are_shadowed() {
        let dir = crate::testutil::unique_dir("journal-reconcile-shadow");
        let path = dir.join("journal.log");
        let journal = Journal::start(path.clone()).await.unwrap();
        let actor = RegistryActor::start(journal.clone(), EventBus::default()).await;
        let token = actor.launch("abcd1234-den").await.unwrap();
        actor.bind_launch(token, "abcd1234-den", ScreenId(5)).await;
        actor.count().await;
        journal.flush().await.unwrap();
        let before = den_journal::read_journal(&path).unwrap().entries.len();

        actor
            .reconcile(vec![ScreenInfo {
                id: ScreenId(5),
                title: "den".to_string(),
                app_id: None,
                compositor_workspace: None,
                focused: false,
                pid: None,
            }])
            .await;
        actor.count().await;
        journal.flush().await.unwrap();
        let read = den_journal::read_journal(&path).unwrap();
        assert_eq!(
            read.entries.len(),
            before,
            "a reconcile that changes nothing emits nothing"
        );

        actor.reconcile(vec![]).await;
        actor.count().await;
        journal.flush().await.unwrap();
        let read = den_journal::read_journal(&path).unwrap();
        let last = read.entries.last().unwrap();
        assert_eq!(last["type"].as_str(), Some("screen_unbound"));
        assert_eq!(last["session"].as_str(), Some("abcd1234-den"));

        actor
            .screen_event(ScreenEvent::Snapshot(vec![ScreenInfo {
                id: ScreenId(5),
                title: "den".to_string(),
                app_id: None,
                compositor_workspace: None,
                focused: false,
                pid: None,
            }]))
            .await;
        actor.count().await;
        journal.flush().await.unwrap();
        let read = den_journal::read_journal(&path).unwrap();
        assert_eq!(
            read.entries.len(),
            before + 1,
            "a snapshot re-lists the screen but only the marker bind re-binds it"
        );

        actor.bind_launch(token, "abcd1234-den", ScreenId(5)).await;
        actor.count().await;
        journal.flush().await.unwrap();
        let read = den_journal::read_journal(&path).unwrap();
        let last = read.entries.last().unwrap();
        assert_eq!(last["type"].as_str(), Some("screen_bound"));
        assert_eq!(last["screen"], 5);
        assert_eq!(last["session"].as_str(), Some("abcd1234-den"));
    }

    #[tokio::test]
    async fn startup_refuses_an_unknown_version_with_a_clear_message() {
        let dir = crate::testutil::unique_dir("journal-start-version");
        std::fs::write(
            dir.join("journal.log"),
            "{\"type\":\"journal_header\",\"version\":99}\n",
        )
        .unwrap();
        let err = start_state(&dir).await.err().unwrap();
        let message = err.to_string();
        assert!(message.contains("journal.log"), "got {message}");
        assert!(message.contains("version 99"), "got {message}");
        assert!(message.contains("version 1"), "got {message}");
    }

    #[tokio::test]
    async fn startup_refuses_a_mid_file_corruption_naming_the_line() {
        let dir = crate::testutil::unique_dir("journal-start-corrupt");
        let good = "{\"seq\":1,\"boot\":\"aa\",\"at\":1,\"type\":\"launch_registered\",\"session\":\"x\"}\n";
        std::fs::write(
            dir.join("journal.log"),
            format!("{{\"type\":\"journal_header\",\"version\":1}}\n{good}garbage\n{good}"),
        )
        .unwrap();
        let err = start_state(&dir).await.err().unwrap();
        let message = err.to_string();
        assert!(message.contains("journal.log"), "got {message}");
        assert!(message.contains("line 3"), "got {message}");
    }

    #[tokio::test]
    async fn startup_skips_a_torn_tail() {
        let dir = crate::testutil::unique_dir("journal-start-torn");
        let good = "{\"seq\":1,\"boot\":\"aa\",\"at\":1,\"type\":\"launch_registered\",\"session\":\"x\"}\n";
        std::fs::write(
            dir.join("journal.log"),
            format!("{{\"type\":\"journal_header\",\"version\":1}}\n{good}{{\"seq\":2,\"bo"),
        )
        .unwrap();
        let journal = start_state(&dir).await.unwrap();
        journal.append(
            "screen_bound",
            serde_json::json!({ "session": "x", "screen": 5 }),
        );
        journal.flush().await.unwrap();
        let read = den_journal::read_journal(journal.path()).unwrap();
        assert_eq!(read.entries.len(), 2);
        assert!(!read.torn_tail);
    }

    #[tokio::test]
    async fn a_panicking_writer_task_still_sets_the_writer_dead_flag() {
        let writer_dead = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = writer_dead.clone();
        let task = tokio::spawn(async move {
            let _stopped_guard = crate::actor::StoppedOnDrop(flag);
            panic!("the writer task panics");
        });
        let err = task.await.unwrap_err();
        assert!(err.is_panic(), "the guarded task panicked");
        assert!(
            writer_dead.load(std::sync::atomic::Ordering::Relaxed),
            "the StoppedOnDrop guard sets the flag even when the guarded task panics"
        );
    }

    #[test]
    fn an_existing_journal_file_is_tightened_to_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::testutil::unique_dir("journal-permissions");
        let mode_of = |path: &Path| {
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777
        };
        let path = dir.join("journal.log");
        std::fs::write(&path, "{\"type\":\"journal_header\",\"version\":1}\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(mode_of(&path), 0o644);
        let read = den_journal::read_journal(&path).unwrap();
        prepare(&path, Some(&read)).unwrap();
        assert_eq!(
            mode_of(&path),
            0o600,
            "a loose journal file is tightened to 0o600"
        );
        let empty = dir.join("empty.log");
        std::fs::write(&empty, "").unwrap();
        std::fs::set_permissions(&empty, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(mode_of(&empty), 0o644);
        let read = den_journal::read_journal(&empty).unwrap();
        prepare(&empty, Some(&read)).unwrap();
        assert_eq!(
            mode_of(&empty),
            0o600,
            "a loose header-less journal file is tightened to 0o600 too"
        );
    }
}
