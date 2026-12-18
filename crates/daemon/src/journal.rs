use crate::naming::SessionIdentity;
use den_protocol::journal::{JournalRead, JournalReadError};
use std::collections::BTreeSet;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use tokio::sync::{mpsc, oneshot, watch};

const COALESCE_MILLIS: u64 = 250;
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

enum Msg {
    Entry {
        kind: String,
        payload: serde_json::Value,
        at: u64,
    },
    Batch {
        entries: Vec<(String, serde_json::Value)>,
        at: u64,
    },
    Flush(oneshot::Sender<Result<(), JournalWriteFailed>>),
    QuerySessions(oneshot::Sender<BTreeSet<String>>),
    QueryIdentities(oneshot::Sender<std::collections::BTreeMap<String, SessionIdentity>>),
    QuerySpawned {
        address: String,
        reply: oneshot::Sender<Option<u64>>,
    },
}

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
        let existing = match den_protocol::journal::read_journal(&path) {
            Ok(read) => Some(read),
            Err(JournalReadError::NotFound(_)) => None,
            Err(source) => return Err(JournalStartError::Read { path, source }),
        };
        let seq = existing.as_ref().map_or(0, |read| read.seq_last);
        let sessions = existing.as_ref().map_or_else(BTreeSet::new, |read| {
            crate::server::replay_sessions(&read.entries)
        });
        let pending_closes = existing
            .as_ref()
            .map_or_else(std::collections::BTreeMap::new, |read| {
                crate::server::replay_pending_closes(&read.entries)
            });
        let spawned = existing
            .as_ref()
            .map_or_else(std::collections::BTreeMap::new, |read| {
                crate::server::replay_spawned(&read.entries)
            });
        let identities = existing
            .as_ref()
            .map_or_else(std::collections::BTreeMap::new, |read| {
                crate::server::replay_identities(&read.entries)
            });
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
            writer_loop(
                file,
                boot,
                seq,
                rx,
                fail_writes,
                durable_tx,
                Folded {
                    sessions,
                    spawned,
                    identities,
                },
            )
            .await;
            writer_dead.store(true, std::sync::atomic::Ordering::Relaxed);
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
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!("the journal queue is full; a batch of {count} entries is dropped");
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
    let path = state_dir.join(den_protocol::journal::JOURNAL_FILE);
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

/// The `migrated` marker entry is the exactly-once guarantee; the legacy file
/// is moved aside only after the entries are fsynced, so a failed flush retries.
pub async fn import_legacy_registry(
    journal: &Journal,
    legacy_path: &Path,
) -> Result<bool, ImportError> {
    let read = match den_protocol::journal::read_journal(journal.path()) {
        Ok(read) => read,
        Err(JournalReadError::NotFound(_)) => return Ok(false),
        Err(e) => return Err(ImportError::Read(e)),
    };
    if read.entries.iter().any(|e| {
        e["type"].as_str() == Some(MIGRATED_TYPE) && e["origin"].as_str() == Some(IMPORT_ORIGIN)
    }) {
        return Ok(false);
    }
    if !legacy_path.exists() {
        return Ok(false);
    }
    let registry = match crate::registry::Registry::load(legacy_path) {
        Ok(registry) => registry,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => {
            match crate::fsutil::quarantine(legacy_path) {
                Ok(moved) => tracing::warn!(
                    "registry {} unreadable ({e}); moved to {} without importing it",
                    legacy_path.display(),
                    moved.display()
                ),
                Err(move_err) => tracing::warn!(
                    "registry {} unreadable ({e}) and could not be moved aside ({move_err})",
                    legacy_path.display()
                ),
            }
            return Ok(false);
        }
    };
    let mut imported = 0usize;
    for entry in registry.entries() {
        journal
            .append_entry_wait(&crate::journal_entry::JournalEntry::LaunchRegistered {
                session: entry.session.clone(),
                token: entry.token,
                origin: Some(IMPORT_ORIGIN.to_string()),
            })
            .await
            .map_err(|_| ImportError::Flush)?;
        if let Some(screen) = entry.screen {
            journal
                .append_entry_wait(&crate::journal_entry::JournalEntry::ScreenBound {
                    session: entry.session.clone(),
                    screen: screen.0,
                    token: Some(entry.token),
                    origin: Some(IMPORT_ORIGIN.to_string()),
                })
                .await
                .map_err(|_| ImportError::Flush)?;
        }
        imported += 1;
    }
    journal
        .append_entry_wait(&crate::journal_entry::JournalEntry::Migrated {
            origin: IMPORT_ORIGIN.to_string(),
            source: LEGACY_REGISTRY_FILE.to_string(),
            imported: imported as u64,
        })
        .await
        .map_err(|_| ImportError::Flush)?;
    journal.flush().await.map_err(|_| ImportError::Flush)?;
    match crate::fsutil::quarantine(legacy_path) {
        Ok(moved) => tracing::info!(
            "imported {imported} entries from {} into the journal; moved it to {}",
            legacy_path.display(),
            moved.display()
        ),
        Err(e) => tracing::warn!(
            "imported {imported} entries from {} but could not move it aside: {e}",
            legacy_path.display()
        ),
    }
    Ok(true)
}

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
    let registry = crate::registry::Registry::replay(&read.entries);
    let routes = crate::server::replay_routes(&read.entries);
    let sessions = crate::server::replay_sessions(&read.entries);
    let observations = crate::server::replay_observations(&read.entries);
    let pending_closes = crate::server::replay_pending_closes(&read.entries);
    let spawned = crate::server::replay_spawned(&read.entries);
    let identities = crate::server::replay_identities(&read.entries);
    let claims = crate::server::replay_claims(&read.entries);
    let pending = crate::server::replay_pending(&read.entries, now_unix_ms());
    let restoring = crate::server::replay_restoring(&read.entries);
    let opened = crate::server::replay_opened(&read.entries);
    let host_installs = crate::ssh::replay_host_installs(&read.entries);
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
        "entries": registry.snapshot_entries(),
        "routes": crate::server::snapshot_routes(&routes),
        "sessions": crate::server::snapshot_sessions(&sessions),
        "observations": crate::server::snapshot_observations(&observations),
        "closes": crate::server::snapshot_pending_closes(&pending_closes),
        "spawned": crate::server::snapshot_spawned(&spawned),
        "identities": crate::server::snapshot_identities(&identities),
        "claims": crate::server::snapshot_claims(&claims),
        "pending": crate::server::snapshot_pending(&pending),
        "restoring": crate::server::snapshot_restoring(&restoring),
        "opened": crate::server::snapshot_opened(&opened),
        "host_installs": crate::ssh::snapshot_host_installs(&host_installs),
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

enum Absorbed {
    More,
    Flush,
    Closed,
}

struct Folded {
    sessions: BTreeSet<String>,
    spawned: std::collections::BTreeMap<String, u64>,
    identities: std::collections::BTreeMap<String, SessionIdentity>,
}

fn absorb(
    msg: Option<Msg>,
    seq: &mut u64,
    boot: &str,
    pending: &mut Vec<u8>,
    flushes: &mut Vec<oneshot::Sender<Result<(), JournalWriteFailed>>>,
    folded: &mut Folded,
) -> Absorbed {
    match msg {
        Some(Msg::Entry { kind, payload, at }) => {
            *seq += 1;
            fold_session(
                &mut folded.sessions,
                &mut folded.identities,
                &kind,
                &payload,
            );
            fold_spawned(&mut folded.spawned, &kind, &payload, at);
            pending.extend_from_slice(&render(*seq, boot, at, &kind, payload));
            Absorbed::More
        }
        Some(Msg::Batch { entries, at }) => {
            for (kind, payload) in entries {
                *seq += 1;
                fold_session(
                    &mut folded.sessions,
                    &mut folded.identities,
                    &kind,
                    &payload,
                );
                fold_spawned(&mut folded.spawned, &kind, &payload, at);
                pending.extend_from_slice(&render(*seq, boot, at, &kind, payload));
            }
            Absorbed::More
        }
        Some(Msg::Flush(reply)) => {
            flushes.push(reply);
            Absorbed::Flush
        }
        Some(Msg::QuerySessions(reply)) => {
            let _ = reply.send(folded.sessions.clone());
            Absorbed::More
        }
        Some(Msg::QuerySpawned { address, reply }) => {
            let _ = reply.send(folded.spawned.get(&address).copied());
            Absorbed::More
        }
        Some(Msg::QueryIdentities(reply)) => {
            let _ = reply.send(folded.identities.clone());
            Absorbed::More
        }
        None => Absorbed::Closed,
    }
}

fn fold_session(
    sessions: &mut BTreeSet<String>,
    identities: &mut std::collections::BTreeMap<String, SessionIdentity>,
    kind: &str,
    payload: &serde_json::Value,
) {
    let Some(session) = payload["session"].as_str() else {
        return;
    };
    if kind == "session_opened" {
        sessions.insert(session.to_string());
        let identity = identities.entry(session.to_string()).or_default();
        if let Some(host) = payload["host"].as_str() {
            identity.host = Some(host.to_string());
        }
        if let Some(display) = payload["display"].as_str() {
            identity.display = Some(display.to_string());
        }
        if let Some(mode) = payload["mode"].as_str() {
            identity.mode = Some(mode.to_string());
        }
    } else if kind == "session_ended" {
        sessions.remove(session);
        identities.remove(session);
    }
}

fn fold_spawned(
    spawned: &mut std::collections::BTreeMap<String, u64>,
    kind: &str,
    payload: &serde_json::Value,
    at: u64,
) {
    if kind != "tab_spawned" {
        return;
    }
    let Some(session) = payload["session"].as_str() else {
        return;
    };
    spawned.insert(session.to_string(), at);
}

async fn writer_loop(
    mut file: std::fs::File,
    boot: String,
    mut seq: u64,
    mut rx: mpsc::Receiver<Msg>,
    fail_writes: std::sync::Arc<std::sync::atomic::AtomicBool>,
    durable: watch::Sender<u64>,
    mut folded: Folded,
) {
    // A batch stays pending until a write of it succeeded: dropping it after
    // a failed write would lose state the journal is now the truth for.
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let mut flushes: Vec<oneshot::Sender<Result<(), JournalWriteFailed>>> = Vec::new();
        let mut closed = matches!(
            absorb(
                rx.recv().await,
                &mut seq,
                &boot,
                &mut pending,
                &mut flushes,
                &mut folded,
            ),
            Absorbed::Closed
        );
        if !closed && flushes.is_empty() {
            let window = tokio::time::sleep(std::time::Duration::from_millis(COALESCE_MILLIS));
            tokio::pin!(window);
            loop {
                tokio::select! {
                    () = &mut window => break,
                    msg = rx.recv() => match absorb(msg, &mut seq, &boot, &mut pending, &mut flushes, &mut folded) {
                        Absorbed::More => {}
                        Absorbed::Flush => break,
                        Absorbed::Closed => {
                            closed = true;
                            break;
                        }
                    },
                }
            }
        }
        let mut outcome = Ok(());
        if !pending.is_empty() {
            let bytes = std::mem::take(&mut pending);
            let fail = fail_writes.clone();
            let written = tokio::task::spawn_blocking(move || {
                use std::io::Write;
                let result = if fail.load(std::sync::atomic::Ordering::Relaxed) {
                    Err(std::io::Error::other("injected journal write failure"))
                } else {
                    file.write_all(&bytes).and_then(|()| file.sync_all())
                };
                (file, bytes, result)
            })
            .await;
            match written {
                Ok((returned, _, Ok(()))) => {
                    file = returned;
                    durable.send_replace(seq);
                }
                Ok((returned, bytes, Err(e))) => {
                    file = returned;
                    pending = bytes;
                    tracing::warn!("the journal could not be written: {e}");
                    outcome = Err(JournalWriteFailed);
                }
                Err(e) => {
                    tracing::warn!("the journal writer task failed: {e}");
                    return;
                }
            }
        }
        for reply in flushes {
            let _ = reply.send(outcome);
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
    use crate::registry::{FocusDecision, Registry, ScreenEvent, ScreenId, ScreenInfo};
    use crate::token::Token;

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
        let read = den_protocol::journal::read_journal(&path).unwrap();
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
            den_protocol::journal::read_journal(&path)
                .unwrap()
                .entries
                .len(),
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
        let read = den_protocol::journal::read_journal(&path).unwrap();
        assert_eq!(
            read.entries
                .iter()
                .filter(|e| e["type"].as_str() == Some("tab_spawned"))
                .count(),
            3
        );
    }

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
        let read = den_protocol::journal::read_journal(&path).unwrap();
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
        let before = den_protocol::journal::read_journal(&path)
            .unwrap()
            .entries
            .len();

        actor
            .reconcile(vec![ScreenInfo {
                id: ScreenId(5),
                title: "den".to_string(),
                app_id: None,
                workspace: None,
                focused: false,
                pid: None,
            }])
            .await;
        actor.count().await;
        journal.flush().await.unwrap();
        let read = den_protocol::journal::read_journal(&path).unwrap();
        assert_eq!(
            read.entries.len(),
            before,
            "a reconcile that changes nothing emits nothing"
        );

        actor.reconcile(vec![]).await;
        actor.count().await;
        journal.flush().await.unwrap();
        let read = den_protocol::journal::read_journal(&path).unwrap();
        let last = read.entries.last().unwrap();
        assert_eq!(last["type"].as_str(), Some("screen_unbound"));
        assert_eq!(last["session"].as_str(), Some("abcd1234-den"));

        actor
            .screen_event(ScreenEvent::Snapshot(vec![ScreenInfo {
                id: ScreenId(5),
                title: "den".to_string(),
                app_id: None,
                workspace: None,
                focused: false,
                pid: None,
            }]))
            .await;
        actor.count().await;
        journal.flush().await.unwrap();
        let read = den_protocol::journal::read_journal(&path).unwrap();
        assert_eq!(
            read.entries.len(),
            before + 1,
            "a snapshot re-lists the screen but only the marker bind re-binds it"
        );

        actor.bind_launch(token, "abcd1234-den", ScreenId(5)).await;
        actor.count().await;
        journal.flush().await.unwrap();
        let read = den_protocol::journal::read_journal(&path).unwrap();
        let last = read.entries.last().unwrap();
        assert_eq!(last["type"].as_str(), Some("screen_bound"));
        assert_eq!(last["screen"], 5);
        assert_eq!(last["session"].as_str(), Some("abcd1234-den"));
    }

    fn seeded_registry_json(dir: &Path) -> (PathBuf, Token) {
        let legacy = dir.join(LEGACY_REGISTRY_FILE);
        let mut registry = Registry::default();
        let token = Token::generate();
        registry.register_launch("abcd1234-den", token, 1_000);
        registry.bind_launch(token, "abcd1234-den", ScreenId(5));
        registry.register_launch("bbbb2222-two", Token::generate(), 1_000);
        std::fs::write(&legacy, serde_json::to_vec_pretty(&registry).unwrap()).unwrap();
        (legacy, token)
    }

    fn quarantined_copy(dir: &Path) -> Option<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().starts_with("registry.json.corrupt-"))
                    .unwrap_or(false)
            })
    }

    #[tokio::test]
    async fn a_legacy_registry_is_imported_exactly_once() {
        let dir = crate::testutil::unique_dir("journal-import");
        let (legacy, token) = seeded_registry_json(&dir);
        let original = std::fs::read(&legacy).unwrap();
        let journal = Journal::start(dir.join("journal.log")).await.unwrap();

        assert!(import_legacy_registry(&journal, &legacy).await.unwrap());
        let read = den_protocol::journal::read_journal(journal.path()).unwrap();
        let kinds: Vec<&str> = read
            .entries
            .iter()
            .map(|e| e["type"].as_str().unwrap_or(""))
            .collect();
        let mut sorted = kinds.clone();
        sorted.sort_unstable();
        assert_eq!(
            sorted,
            vec![
                "launch_registered",
                "launch_registered",
                "migrated",
                "screen_bound"
            ]
        );
        assert_eq!(
            kinds.last(),
            Some(&"migrated"),
            "the marker is appended last"
        );
        assert!(
            read.entries
                .iter()
                .all(|e| e["origin"].as_str() == Some(IMPORT_ORIGIN))
        );
        let token_hex = token.to_string();
        let bound = read
            .entries
            .iter()
            .find(|e| e["type"].as_str() == Some("screen_bound"))
            .expect("the screen binding was imported");
        assert_eq!(bound["session"].as_str(), Some("abcd1234-den"));
        assert_eq!(bound["token"].as_str(), Some(token_hex.as_str()));
        assert_eq!(bound["screen"], 5);
        let launched = read
            .entries
            .iter()
            .filter(|e| e["type"].as_str() == Some("launch_registered"))
            .count();
        assert_eq!(launched, 2);
        let marker = read.entries.last().unwrap();
        assert_eq!(marker["imported"], 2);

        assert!(!legacy.exists(), "registry.json is moved aside");
        let moved = quarantined_copy(&dir).expect("the quarantined copy exists");
        assert_eq!(std::fs::read(&moved).unwrap(), original);

        let replayed = Registry::replay(&read.entries);
        assert_eq!(
            replayed.focus_decision_for("abcd1234-den"),
            FocusDecision::FocusScreen(ScreenId(5))
        );
        assert_eq!(
            replayed.focus_decision_for("bbbb2222-two"),
            FocusDecision::Reattach
        );

        let entries_after_first = read.entries.len();
        assert!(
            !import_legacy_registry(&journal, &legacy).await.unwrap(),
            "a second start does not re-import"
        );
        let read = den_protocol::journal::read_journal(journal.path()).unwrap();
        assert_eq!(read.entries.len(), entries_after_first);
    }

    #[tokio::test]
    async fn a_large_import_never_drops_entries() {
        let dir = crate::testutil::unique_dir("journal-import-large");
        let legacy = dir.join(LEGACY_REGISTRY_FILE);
        let mut registry = Registry::default();
        for i in 0..300u32 {
            registry.register_launch(&format!("session-{i:04}"), Token::generate(), 1_000);
        }
        std::fs::write(&legacy, serde_json::to_vec_pretty(&registry).unwrap()).unwrap();
        let journal = Journal::start(dir.join("journal.log")).await.unwrap();

        assert!(import_legacy_registry(&journal, &legacy).await.unwrap());
        let read = den_protocol::journal::read_journal(journal.path()).unwrap();
        assert_eq!(
            read.entries.len(),
            301,
            "300 launches plus the marker, more than the writer queue holds"
        );
        assert_eq!(
            read.entries
                .iter()
                .filter(|e| e["type"].as_str() == Some(MIGRATED_TYPE))
                .count(),
            1
        );
        assert_eq!(Registry::replay(&read.entries).entries().count(), 300);
        assert!(!legacy.exists());
    }

    #[tokio::test]
    async fn an_unreadable_legacy_registry_is_quarantined_without_import() {
        let dir = crate::testutil::unique_dir("journal-import-corrupt");
        let legacy = dir.join(LEGACY_REGISTRY_FILE);
        std::fs::write(&legacy, "{ truncated").unwrap();
        let journal = Journal::start(dir.join("journal.log")).await.unwrap();

        assert!(!import_legacy_registry(&journal, &legacy).await.unwrap());
        assert!(!legacy.exists());
        let moved = quarantined_copy(&dir).expect("the quarantined copy exists");
        assert_eq!(std::fs::read_to_string(&moved).unwrap(), "{ truncated");
        let read = den_protocol::journal::read_journal(journal.path()).unwrap();
        assert!(read.entries.is_empty(), "nothing was imported");
    }

    #[tokio::test]
    async fn a_marked_journal_is_never_imported_into_again() {
        let dir = crate::testutil::unique_dir("journal-import-marker");
        let (legacy, _) = seeded_registry_json(&dir);
        let journal = Journal::start(dir.join("journal.log")).await.unwrap();
        assert!(import_legacy_registry(&journal, &legacy).await.unwrap());

        std::fs::write(&legacy, "{\"entries\":{}}").unwrap();
        assert!(
            !import_legacy_registry(&journal, &legacy).await.unwrap(),
            "the migrated marker blocks a re-import even if the file reappears"
        );
        assert!(legacy.exists(), "a skipped import leaves the file alone");
        let read = den_protocol::journal::read_journal(journal.path()).unwrap();
        assert_eq!(
            read.entries
                .iter()
                .filter(|e| e["type"].as_str() == Some(MIGRATED_TYPE))
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn an_unmarked_journal_does_not_block_the_import() {
        let dir = crate::testutil::unique_dir("journal-import-unmarked");
        let (legacy, _) = seeded_registry_json(&dir);
        let journal = Journal::start(dir.join("journal.log")).await.unwrap();
        journal.append(
            "screen_bound",
            serde_json::json!({ "session": "cccc3333-three", "screen": 9 }),
        );
        journal.flush().await.unwrap();

        assert!(
            import_legacy_registry(&journal, &legacy).await.unwrap(),
            "slice-1 journals carry entries but no marker; the legacy file is newer"
        );
        assert!(!legacy.exists());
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
        let read = den_protocol::journal::read_journal(journal.path()).unwrap();
        assert_eq!(read.entries.len(), 2);
        assert!(!read.torn_tail);
    }

    #[tokio::test]
    async fn startup_imports_a_legacy_registry() {
        let dir = crate::testutil::unique_dir("journal-start-import");
        let (legacy, _) = seeded_registry_json(&dir);
        let journal = start_state(&dir).await.unwrap();
        assert!(!legacy.exists());
        let read = den_protocol::journal::read_journal(journal.path()).unwrap();
        assert_eq!(
            read.entries
                .iter()
                .filter(|e| e["type"].as_str() == Some(MIGRATED_TYPE))
                .count(),
            1
        );
        let replayed = Registry::replay(&read.entries);
        assert_eq!(
            replayed.focus_decision_for("abcd1234-den"),
            FocusDecision::FocusScreen(ScreenId(5))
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
