use crate::journal::JournalWriteFailed;
use crate::naming::SessionIdentity;
use std::collections::BTreeSet;
use tokio::sync::{mpsc, oneshot, watch};

const COALESCE_MILLIS: u64 = 250;

pub(crate) enum Msg {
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

enum Absorbed {
    More,
    Flush,
    Closed,
}

fn absorb(
    msg: Option<Msg>,
    seq: &mut u64,
    boot: &str,
    pending: &mut Vec<u8>,
    flushes: &mut Vec<oneshot::Sender<Result<(), JournalWriteFailed>>>,
    folded: &mut crate::journal_state::JournalState,
) -> Absorbed {
    match msg {
        Some(Msg::Entry { kind, payload, at }) => {
            *seq += 1;
            apply_folded(folded, &kind, &payload, at);
            pending.extend_from_slice(&render(*seq, boot, at, &kind, payload));
            Absorbed::More
        }
        Some(Msg::Batch { entries, at }) => {
            for (kind, payload) in entries {
                *seq += 1;
                apply_folded(folded, &kind, &payload, at);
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

fn apply_folded(
    folded: &mut crate::journal_state::JournalState,
    kind: &str,
    payload: &serde_json::Value,
    at: u64,
) {
    let mut value = payload.clone();
    value["type"] = serde_json::Value::String(kind.to_string());
    let Ok(entry) = serde_json::from_value::<crate::journal_entry::JournalEntry>(value) else {
        return;
    };
    folded.apply(&entry, Some(at));
}

pub(crate) async fn writer_loop(
    mut file: std::fs::File,
    boot: String,
    mut seq: u64,
    mut rx: mpsc::Receiver<Msg>,
    fail_writes: std::sync::Arc<std::sync::atomic::AtomicBool>,
    durable: watch::Sender<u64>,
    mut folded: crate::journal_state::JournalState,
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
