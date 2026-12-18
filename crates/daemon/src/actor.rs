use crate::bus::EventBus;
use crate::registry::{
    CoreEvent, FocusDecision, GRACE_SCREEN_MS, Registry, ScreenEvent, ScreenId, ScreenInfo,
};
use crate::token::Token;
use den_protocol::Event;
use std::path::PathBuf;
use tokio::sync::{mpsc, oneshot, watch};

pub enum RegistryCmd {
    Wm(ScreenEvent),
    Launch {
        session: String,
        reply: oneshot::Sender<Token>,
    },
    Sweep,
    Reconcile(Vec<ScreenInfo>),
    FocusQuery {
        session: String,
        reply: oneshot::Sender<FocusDecision>,
    },
    AliveQuery {
        session: String,
        reply: oneshot::Sender<Option<bool>>,
    },
    AliveAll {
        reply: oneshot::Sender<std::collections::HashMap<String, bool>>,
    },
    #[cfg(test)]
    Count {
        reply: oneshot::Sender<usize>,
    },
    Stats {
        reply: oneshot::Sender<RegistryStats>,
    },
    Drop {
        session: String,
    },
    Flush {
        reply: oneshot::Sender<Result<(), PersistFailed>>,
    },
}

/// How long the persister collects state changes before one write.
const PERSIST_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

enum PersistMsg {
    Save(Vec<u8>),
    Flush(oneshot::Sender<Result<(), PersistFailed>>),
}

/// A registry snapshot could not be written to the state file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("cannot write the registry state file")]
pub struct PersistFailed;

/// Writes registry snapshots off the async runtime (atomic write plus
/// fsync), coalescing bursts into one write of the newest snapshot. Every
/// write goes through this one task, so writes never race each other.
async fn persist_loop(path: PathBuf, mut rx: mpsc::UnboundedReceiver<PersistMsg>) {
    // A snapshot stays pending until a write of it succeeded: dropping it
    // after a failed write (full disk, read-only mount) would lose it, since
    // the actor only reports state changes.
    let mut pending: Option<Vec<u8>> = None;
    let mut on_disk: Option<Vec<u8>> = None;
    loop {
        let mut flushes: Vec<oneshot::Sender<Result<(), PersistFailed>>> = Vec::new();
        let mut closed = match rx.recv().await {
            Some(PersistMsg::Save(bytes)) => {
                pending = Some(bytes);
                false
            }
            Some(PersistMsg::Flush(reply)) => {
                flushes.push(reply);
                false
            }
            None => true,
        };
        if !closed && flushes.is_empty() {
            let window = tokio::time::sleep(PERSIST_INTERVAL);
            tokio::pin!(window);
            loop {
                tokio::select! {
                    () = &mut window => break,
                    msg = rx.recv() => match msg {
                        Some(PersistMsg::Save(bytes)) => pending = Some(bytes),
                        Some(PersistMsg::Flush(reply)) => {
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
        let mut outcome = Ok(());
        let unsaved = pending
            .take()
            .filter(|bytes| on_disk.as_deref() != Some(bytes));
        if let Some(bytes) = unsaved {
            let path = path.clone();
            let written = tokio::task::spawn_blocking(move || {
                let result = crate::fsutil::write_atomic(&path, &bytes);
                (bytes, result)
            })
            .await;
            match written {
                Ok((bytes, Ok(()))) => on_disk = Some(bytes),
                Ok((bytes, Err(e))) => {
                    tracing::warn!("cannot persist the registry: {e}");
                    pending = Some(bytes);
                    outcome = Err(PersistFailed);
                }
                Err(e) => {
                    tracing::warn!("registry persist task failed: {e}");
                    outcome = Err(PersistFailed);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistryStats {
    pub entries: usize,
    /// Unix seconds of the last reconcile against a full screen list.
    pub last_reconcile_unix: Option<u64>,
}

#[derive(Clone)]
pub struct RegistryActor {
    cmd: mpsc::Sender<RegistryCmd>,
    focus_watch: watch::Receiver<Option<ScreenId>>,
    /// Set when the actor is gone, so the loss is reported once instead of
    /// on every event the daemon would otherwise drop in silence.
    stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl RegistryActor {
    pub async fn start(state_path: PathBuf, bus: EventBus) -> Self {
        Self::start_inner(state_path, bus, None).await
    }

    pub async fn start_with_journal(
        state_path: PathBuf,
        bus: EventBus,
        journal: crate::journal::Journal,
    ) -> Self {
        Self::start_inner(state_path, bus, Some(journal)).await
    }

    async fn start_inner(
        state_path: PathBuf,
        bus: EventBus,
        journal: Option<crate::journal::Journal>,
    ) -> Self {
        let (cmd_tx, mut cmd_rx) = mpsc::channel(64);
        let (focus_tx, focus_rx) = watch::channel(None);
        let registry = Registry::load_or_quarantine(&state_path);
        let actor = Self {
            cmd: cmd_tx,
            focus_watch: focus_rx,
            stopped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let (persist_tx, persist_rx) = mpsc::unbounded_channel();
        tokio::spawn(persist_loop(state_path, persist_rx));
        let mut registry = registry;
        let mut last_reconcile: Option<u64> = None;
        tokio::spawn(async move {
            let mut ticker =
                tokio::time::interval(std::time::Duration::from_millis(GRACE_SCREEN_MS / 2));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                let cmd = tokio::select! {
                    _ = ticker.tick() => Some(RegistryCmd::Sweep),
                    cmd = cmd_rx.recv() => cmd,
                };
                let mut maybe_changed = false;
                match cmd {
                    Some(RegistryCmd::Wm(event)) => {
                        let cores = registry.on_event(&event);
                        // Only a (re)correlation or a lost screen changes
                        // persisted state; focus and title changes do not.
                        maybe_changed = matches!(event, ScreenEvent::Snapshot(_))
                            || cores.iter().any(|c| {
                                matches!(
                                    c,
                                    CoreEvent::ScreenOpened { .. } | CoreEvent::ScreenClosed { .. }
                                )
                            });
                        if matches!(event, ScreenEvent::Snapshot(_)) {
                            last_reconcile = Some(now_unix_ms() / 1000);
                        }
                        if matches!(
                            event,
                            ScreenEvent::FocusChanged { .. } | ScreenEvent::Snapshot(_)
                        ) {
                            let _ = focus_tx.send(registry.focused());
                        }
                        for core in cores {
                            match core {
                                CoreEvent::ScreenOpened { session, id } => {
                                    if let Some(journal) = &journal {
                                        let token = registry.entry(&session).map(|e| e.token);
                                        journal.append(
                                            "screen_bound",
                                            serde_json::json!({
                                                "session": session.clone(),
                                                "screen": id,
                                                "token": token,
                                            }),
                                        );
                                    }
                                    bus.publish(|seq| Event::ScreenOpened {
                                        seq,
                                        session: session.clone(),
                                    });
                                }
                                CoreEvent::ScreenClosed { session } => {
                                    if let Some(journal) = &journal {
                                        journal.append(
                                            "screen_unbound",
                                            serde_json::json!({ "session": session.clone() }),
                                        );
                                    }
                                    bus.publish(|seq| Event::ScreenClosed {
                                        seq,
                                        session: session.clone(),
                                    });
                                }
                                CoreEvent::FocusChanged { id: Some(id) } => {
                                    if let Some(session) = registry.session_by_screen(id) {
                                        bus.publish(|seq| Event::FocusChanged {
                                            seq,
                                            session: Some(session.to_string()),
                                        });
                                    }
                                }
                                CoreEvent::FocusChanged { id: None } => {}
                            }
                        }
                    }
                    Some(RegistryCmd::Launch { session, reply }) => {
                        let token = Token::generate();
                        registry.register_launch(&session, token, now_unix_ms());
                        if let Some(journal) = &journal {
                            journal.append(
                                "launch_registered",
                                serde_json::json!({ "session": session.clone(), "token": token }),
                            );
                        }
                        let _ = reply.send(token);
                        maybe_changed = true;
                    }
                    Some(RegistryCmd::Sweep) => {
                        // Expiry only moves runtime state (pending launches).
                        registry.sweep_expired(now_unix_ms());
                    }
                    Some(RegistryCmd::Reconcile(windows)) => {
                        registry.reconcile(&windows);
                        last_reconcile = Some(now_unix_ms() / 1000);
                        maybe_changed = true;
                    }
                    Some(RegistryCmd::FocusQuery { session, reply }) => {
                        let _ = reply.send(registry.focus_decision_for(&session));
                    }
                    Some(RegistryCmd::AliveQuery { session, reply }) => {
                        let _ = reply.send(registry.entry(&session).map(|e| e.screen.is_some()));
                    }
                    Some(RegistryCmd::AliveAll { reply }) => {
                        let _ = reply.send(
                            registry
                                .entries()
                                .map(|e| (e.session.clone(), e.screen.is_some()))
                                .collect(),
                        );
                    }
                    #[cfg(test)]
                    Some(RegistryCmd::Count { reply }) => {
                        let _ = reply.send(registry.entries().count());
                    }
                    Some(RegistryCmd::Stats { reply }) => {
                        let _ = reply.send(RegistryStats {
                            entries: registry.entries().count(),
                            last_reconcile_unix: last_reconcile,
                        });
                    }
                    Some(RegistryCmd::Drop { session }) => {
                        registry.retain_sessions(&|name| name != session);
                        if let Some(journal) = &journal {
                            journal.append(
                                "session_ended",
                                serde_json::json!({ "session": session.clone() }),
                            );
                        }
                        maybe_changed = true;
                    }
                    Some(RegistryCmd::Flush { reply }) => {
                        let _ = persist_tx.send(PersistMsg::Flush(reply));
                    }
                    // Dropping persist_tx lets the persister write what is
                    // queued and stop.
                    None => break,
                }
                if maybe_changed {
                    match registry.to_json() {
                        Ok(bytes) => {
                            let _ = persist_tx.send(PersistMsg::Save(bytes));
                        }
                        Err(e) => tracing::warn!("cannot serialize the registry: {e}"),
                    }
                }
            }
        });
        actor
    }

    pub fn focus_watch(&self) -> watch::Receiver<Option<ScreenId>> {
        self.focus_watch.clone()
    }

    /// A compositor event the daemon does not wait for. A dead actor drops
    /// it, and says so once: screen state after that is stale, which the
    /// user has to know about.
    fn report_stopped(&self, what: &str) {
        if !self
            .stopped
            .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            tracing::error!(
                "the registry actor is gone: {what} is dropped from now on and screen state stays as it is"
            );
        }
    }

    pub async fn screen_event(&self, event: ScreenEvent) {
        if self.cmd.send(RegistryCmd::Wm(event)).await.is_err() {
            self.report_stopped("a compositor event");
        }
    }

    pub async fn launch(&self, session: &str) -> Result<Token, RegistryStopped> {
        query(&self.cmd, |reply| RegistryCmd::Launch {
            session: session.to_string(),
            reply,
        })
        .await
    }

    pub async fn reconcile(&self, windows: Vec<ScreenInfo>) {
        if self
            .cmd
            .send(RegistryCmd::Reconcile(windows))
            .await
            .is_err()
        {
            self.report_stopped("a reconcile");
        }
    }

    #[cfg(test)]
    pub async fn sweep(&self) {
        if self.cmd.send(RegistryCmd::Sweep).await.is_err() {
            self.report_stopped("a sweep");
        }
    }

    pub async fn focus_query(&self, session: &str) -> Result<FocusDecision, RegistryStopped> {
        query(&self.cmd, |reply| RegistryCmd::FocusQuery {
            session: session.to_string(),
            reply,
        })
        .await
    }

    /// Whether the session's screen is open; `None` when unknown (no
    /// registry entry, or the registry stopped).
    pub async fn alive_query(&self, session: &str) -> Option<bool> {
        query(&self.cmd, |reply| RegistryCmd::AliveQuery {
            session: session.to_string(),
            reply,
        })
        .await
        .ok()
        .flatten()
    }

    /// ScreenInfo liveness of every registered session in one round-trip
    /// (`alive_query` per session for listings costs one each). Empty when
    /// the registry stopped.
    pub async fn alive_all(&self) -> std::collections::HashMap<String, bool> {
        query(&self.cmd, |reply| RegistryCmd::AliveAll { reply })
            .await
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub async fn count(&self) -> usize {
        query(&self.cmd, |reply| RegistryCmd::Count { reply })
            .await
            .expect("registry actor alive")
    }

    pub async fn stats(&self) -> Result<RegistryStats, RegistryStopped> {
        query(&self.cmd, |reply| RegistryCmd::Stats { reply }).await
    }

    /// Waits until every state change so far is on disk.
    pub async fn flush(&self) -> Result<(), PersistFailed> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd
            .send(RegistryCmd::Flush { reply: reply_tx })
            .await
            .map_err(|_| PersistFailed)?;
        reply_rx.await.map_err(|_| PersistFailed)?
    }

    pub async fn drop_session(&self, session: &str) {
        let _ = self
            .cmd
            .send(RegistryCmd::Drop {
                session: session.to_string(),
            })
            .await;
    }
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// The registry actor task is gone (it panicked). Requests that need the
/// registry fail with this instead of panicking their connection task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the screen registry stopped; restart dend")]
pub struct RegistryStopped;

async fn query<T>(
    cmd: &mpsc::Sender<RegistryCmd>,
    make: impl FnOnce(oneshot::Sender<T>) -> RegistryCmd,
) -> Result<T, RegistryStopped> {
    let (reply_tx, reply_rx) = oneshot::channel();
    cmd.send(make(reply_tx))
        .await
        .map_err(|_| RegistryStopped)?;
    reply_rx.await.map_err(|_| RegistryStopped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token::title_for;

    async fn actor_with(state: &std::path::Path) -> RegistryActor {
        RegistryActor::start(state.to_path_buf(), EventBus::default()).await
    }

    #[tokio::test]
    async fn launch_then_open_correlates_and_persists() {
        let dir = crate::testutil::unique_dir("actor");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("launch.json");
        std::fs::remove_file(&state).ok();

        let actor = actor_with(&state).await;
        let token = actor.launch("abcd1234-den").await.unwrap();
        let title = title_for(&token, "den");
        actor
            .screen_event(ScreenEvent::Opened(ScreenInfo {
                id: ScreenId(5),
                title,
                app_id: None,
                workspace: None,
                focused: false,
            }))
            .await;

        assert_eq!(
            actor.focus_query("abcd1234-den").await.unwrap(),
            FocusDecision::FocusScreen(ScreenId(5))
        );
        assert_eq!(actor.alive_query("abcd1234-den").await, Some(true));

        actor.flush().await.unwrap();
        let raw = std::fs::read_to_string(&state).unwrap();
        assert!(raw.contains("abcd1234-den"));
        assert!(raw.contains(&token.to_string()));
    }

    #[tokio::test]
    async fn screen_events_publish_screen_and_focus_events() {
        let dir = crate::testutil::unique_dir("actor-bus");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("bus.json");
        std::fs::remove_file(&state).ok();

        let bus = EventBus::default();
        let actor = RegistryActor::start(state, bus.clone()).await;
        let token = actor.launch("abcd1234-den").await.unwrap();
        let title = title_for(&token, "den");
        actor
            .screen_event(ScreenEvent::Opened(ScreenInfo {
                id: ScreenId(11),
                title,
                app_id: None,
                workspace: None,
                focused: false,
            }))
            .await;
        actor
            .screen_event(ScreenEvent::FocusChanged {
                id: Some(ScreenId(11)),
            })
            .await;
        actor.screen_event(ScreenEvent::Closed(ScreenId(11))).await;
        actor.count().await; // barrier: every command above is processed

        let events = bus.subscribe(None);
        let names: Vec<String> = events
            .replay
            .iter()
            .map(|e| match e {
                Event::ScreenOpened { session, .. }
                | Event::ScreenClosed { session, .. }
                | Event::FocusChanged {
                    session: Some(session),
                    ..
                } => session.clone(),
                Event::FocusChanged { session: None, .. } => "-".to_string(),
                _ => "-".to_string(),
            })
            .collect();
        assert_eq!(
            names,
            vec![
                "abcd1234-den".to_string(),
                "abcd1234-den".to_string(),
                "abcd1234-den".to_string()
            ]
        );
        assert!(matches!(events.replay[0], Event::ScreenOpened { .. }));
        assert!(matches!(events.replay[1], Event::FocusChanged { .. }));
        assert!(matches!(events.replay[2], Event::ScreenClosed { .. }));
    }

    #[tokio::test]
    async fn focus_watch_tracks_focus_events() {
        let dir = crate::testutil::unique_dir("actor");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("watch.json");
        std::fs::remove_file(&state).ok();

        let actor = actor_with(&state).await;
        let mut watch = actor.focus_watch();
        actor
            .screen_event(ScreenEvent::FocusChanged {
                id: Some(ScreenId(9)),
            })
            .await;
        loop {
            watch.changed().await.unwrap();
            if *watch.borrow() == Some(ScreenId(9)) {
                break;
            }
        }
        actor
            .screen_event(ScreenEvent::FocusChanged { id: None })
            .await;
        loop {
            watch.changed().await.unwrap();
            if watch.borrow().is_none() {
                break;
            }
        }
    }

    #[tokio::test]
    async fn state_reloads_across_actor_restarts() {
        let dir = crate::testutil::unique_dir("actor");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("reload.json");
        std::fs::remove_file(&state).ok();

        let actor = actor_with(&state).await;
        let token = actor.launch("abcd1234-den").await.unwrap();
        let title = title_for(&token, "den");
        actor
            .screen_event(ScreenEvent::Opened(ScreenInfo {
                id: ScreenId(3),
                title,
                app_id: None,
                workspace: None,
                focused: false,
            }))
            .await;
        actor.flush().await.unwrap();

        let actor2 = actor_with(&state).await;
        assert_eq!(
            actor2.focus_query("abcd1234-den").await.unwrap(),
            FocusDecision::FocusScreen(ScreenId(3))
        );
    }

    #[tokio::test]
    async fn stats_report_the_last_reconcile() {
        let dir = crate::testutil::unique_dir("actor");
        std::fs::create_dir_all(&dir).unwrap();
        let actor = actor_with(&dir.join("stats.json")).await;
        assert_eq!(actor.stats().await.unwrap().last_reconcile_unix, None);
        actor.screen_event(ScreenEvent::Snapshot(vec![])).await;
        let stats = actor.stats().await.unwrap();
        assert_eq!(stats.entries, 0);
        assert!(stats.last_reconcile_unix.is_some_and(|t| t > 1_700_000_000));
    }

    #[tokio::test]
    async fn only_real_state_changes_are_written() {
        use std::os::unix::fs::MetadataExt;
        let dir = crate::testutil::unique_dir("actor");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("writes.json");
        let actor = actor_with(&state).await;
        let token = actor.launch("abcd1234-den").await.unwrap();
        actor
            .screen_event(ScreenEvent::Opened(ScreenInfo {
                id: ScreenId(3),
                title: title_for(&token, "den"),
                app_id: None,
                workspace: None,
                focused: false,
            }))
            .await;
        actor.flush().await.unwrap();
        // Every write replaces the file (atomic rename): a new inode.
        let inode = std::fs::metadata(&state).unwrap().ino();
        for i in 0..50 {
            actor
                .screen_event(ScreenEvent::Opened(ScreenInfo {
                    id: ScreenId(3),
                    title: format!("spinner {i}"),
                    app_id: None,
                    workspace: None,
                    focused: false,
                }))
                .await;
            actor
                .screen_event(ScreenEvent::FocusChanged {
                    id: Some(ScreenId(3)),
                })
                .await;
        }
        actor.flush().await.unwrap();
        assert_eq!(
            std::fs::metadata(&state).unwrap().ino(),
            inode,
            "title and focus changes are not persisted state"
        );
        actor.screen_event(ScreenEvent::Closed(ScreenId(3))).await;
        actor.flush().await.unwrap();
        assert_ne!(std::fs::metadata(&state).unwrap().ino(), inode);
    }

    #[tokio::test]
    async fn a_failed_write_is_retried_by_the_next_flush() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::testutil::unique_dir("actor-persist");
        let state = dir.join("locked.json");
        let actor = actor_with(&state).await;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();

        actor.launch("abcd1234-den").await.unwrap();
        let _ = actor.flush().await;
        let blocked = !state.exists();

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(blocked, "a read-only directory cannot take the write");
        actor.flush().await.unwrap();
        let raw = std::fs::read_to_string(&state).unwrap();
        assert!(
            raw.contains("abcd1234-den"),
            "the snapshot a failed write dropped is retried by the next flush"
        );
    }

    #[tokio::test]
    async fn flush_reports_a_write_that_could_not_land() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::testutil::unique_dir("actor-flush");
        let state = dir.join("locked.json");
        let actor = actor_with(&state).await;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();

        actor.launch("abcd1234-den").await.unwrap();
        assert_eq!(
            actor.flush().await,
            Err(PersistFailed),
            "a flush after a failed write must not report the state as saved"
        );

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(actor.flush().await, Ok(()));
        assert!(
            std::fs::read_to_string(&state)
                .unwrap()
                .contains("abcd1234-den")
        );
    }

    #[tokio::test]
    async fn closed_screen_reconciles_via_snapshot() {
        let dir = crate::testutil::unique_dir("actor");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("reconcile.json");
        std::fs::remove_file(&state).ok();

        let actor = actor_with(&state).await;
        let token = actor.launch("abcd1234-den").await.unwrap();
        let title = title_for(&token, "den");
        actor
            .screen_event(ScreenEvent::Opened(ScreenInfo {
                id: ScreenId(1),
                title,
                app_id: None,
                workspace: None,
                focused: false,
            }))
            .await;
        actor.reconcile(vec![]).await;
        assert_eq!(actor.alive_query("abcd1234-den").await, Some(false));
        assert_eq!(
            actor.focus_query("abcd1234-den").await.unwrap(),
            FocusDecision::Reattach
        );
    }

    #[tokio::test]
    async fn sweep_after_grace_and_drop_session() {
        let dir = crate::testutil::unique_dir("actor");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("sweep.json");
        std::fs::remove_file(&state).ok();

        let actor = actor_with(&state).await;
        actor.launch("abcd1234-den").await.unwrap();
        actor.sweep().await;
        assert_eq!(
            actor.focus_query("abcd1234-den").await.unwrap(),
            FocusDecision::Reattach
        );

        actor.drop_session("abcd1234-den").await;
        assert_eq!(actor.count().await, 0);
    }
}
