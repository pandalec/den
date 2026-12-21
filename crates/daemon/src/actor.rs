use crate::bus::EventBus;
use crate::registry::{
    CoreEvent, FocusDecision, GRACE_SCREEN_MS, Registry, ScreenEvent, ScreenId, ScreenInfo,
};
use crate::token::Token;
use den_protocol::Event;
use std::collections::HashMap;
use tokio::sync::{mpsc, oneshot, watch};

pub enum RegistryCmd {
    Screen(ScreenEvent),
    Launch {
        session: String,
        reply: oneshot::Sender<Token>,
    },
    RegisterLaunch {
        session: String,
        token: Token,
    },
    BindLaunch {
        token: Token,
        session: String,
        screen: ScreenId,
    },
    UnboundLaunches {
        reply: oneshot::Sender<Vec<(Token, String)>>,
    },
    Sweep,
    Reconcile(Vec<ScreenInfo>),
    FocusQuery {
        session: String,
        reply: oneshot::Sender<FocusDecision>,
    },
    ScreenUsers {
        screen: ScreenId,
        reply: oneshot::Sender<Vec<String>>,
    },
    AliveQuery {
        session: String,
        reply: oneshot::Sender<Option<bool>>,
    },
    AliveAll {
        reply: oneshot::Sender<std::collections::HashMap<String, bool>>,
    },
    LaunchPending {
        session: String,
        reply: oneshot::Sender<bool>,
    },
    #[cfg(test)]
    Count {
        reply: oneshot::Sender<usize>,
    },
    #[cfg(test)]
    SweepAt {
        now: u64,
    },
    Stats {
        reply: oneshot::Sender<RegistryStats>,
    },
    Drop {
        session: String,
        reply: oneshot::Sender<()>,
    },
    Flush {
        reply: oneshot::Sender<Result<(), PersistFailed>>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the journal could not be flushed to disk")]
pub struct PersistFailed;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistryStats {
    pub entries: usize,
    pub last_reconcile_unix: Option<u64>,
}

#[derive(Clone)]
pub struct RegistryActor {
    cmd: mpsc::Sender<RegistryCmd>,
    focus_watch: watch::Receiver<Option<ScreenId>>,
    stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

pub(crate) struct StoppedOnDrop(pub(crate) std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for StoppedOnDrop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl RegistryActor {
    pub async fn start(journal: crate::journal::Journal, bus: EventBus) -> Self {
        let registry = match den_journal::read_journal(journal.path()) {
            Ok(read) => Registry::replay(&read.entries),
            Err(e) => {
                tracing::warn!("the journal could not be replayed ({e}); starting empty");
                Registry::default()
            }
        };
        Self::start_inner(registry, bus, journal).await
    }

    async fn start_inner(
        registry: Registry,
        bus: EventBus,
        journal: crate::journal::Journal,
    ) -> Self {
        let (cmd_tx, mut cmd_rx) = mpsc::channel(64);
        let (focus_tx, focus_rx) = watch::channel(None);
        let actor = Self {
            cmd: cmd_tx,
            focus_watch: focus_rx,
            stopped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let stopped = actor.stopped.clone();
        let mut registry = registry;
        let mut last_reconcile: Option<u64> = None;
        tokio::spawn(async move {
            let _stopped_guard = StoppedOnDrop(stopped);
            let mut ticker =
                tokio::time::interval(std::time::Duration::from_millis(GRACE_SCREEN_MS / 2));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                let cmd = tokio::select! {
                    _ = ticker.tick() => Some(RegistryCmd::Sweep),
                    cmd = cmd_rx.recv() => cmd,
                };
                match cmd {
                    Some(RegistryCmd::Screen(event)) => {
                        let before = match event {
                            ScreenEvent::Snapshot(_) => Some(bindings(&registry)),
                            _ => None,
                        };
                        let cores = registry.on_event(&event);
                        if let Some(before) = before {
                            emit_binding_diff(&journal, &before, &registry);
                        }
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
                            emit_core(&journal, &bus, &registry, core);
                        }
                    }
                    Some(RegistryCmd::Launch { session, reply }) => {
                        let token = Token::generate();
                        register_launch(&journal, &mut registry, &session, token);
                        let _ = reply.send(token);
                    }
                    Some(RegistryCmd::RegisterLaunch { session, token }) => {
                        register_launch(&journal, &mut registry, &session, token);
                    }
                    Some(RegistryCmd::BindLaunch {
                        token,
                        session,
                        screen,
                    }) => {
                        if let Some(bound) = registry.bind_launch(token, &session, screen) {
                            emit_core(
                                &journal,
                                &bus,
                                &registry,
                                CoreEvent::ScreenOpened {
                                    session: bound,
                                    id: screen,
                                },
                            );
                        }
                    }
                    Some(RegistryCmd::UnboundLaunches { reply }) => {
                        let _ = reply.send(registry.unbound_launches());
                    }
                    Some(RegistryCmd::Sweep) => {
                        registry.sweep_expired(now_unix_ms());
                    }
                    Some(RegistryCmd::Reconcile(screens)) => {
                        let before = bindings(&registry);
                        registry.reconcile(&screens);
                        emit_binding_diff(&journal, &before, &registry);
                        last_reconcile = Some(now_unix_ms() / 1000);
                    }
                    Some(RegistryCmd::FocusQuery { session, reply }) => {
                        let _ = reply.send(registry.focus_decision_for(&session));
                    }
                    Some(RegistryCmd::ScreenUsers { screen, reply }) => {
                        let _ = reply.send(
                            registry
                                .entries()
                                .filter(|entry| entry.screen == Some(screen))
                                .map(|entry| entry.session.clone())
                                .collect(),
                        );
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
                    Some(RegistryCmd::LaunchPending { session, reply }) => {
                        let _ = reply.send(registry.launch_pending(&session, now_unix_ms()));
                    }
                    #[cfg(test)]
                    Some(RegistryCmd::Count { reply }) => {
                        let _ = reply.send(registry.entries().count());
                    }
                    #[cfg(test)]
                    Some(RegistryCmd::SweepAt { now }) => {
                        registry.sweep_expired(now);
                    }
                    Some(RegistryCmd::Stats { reply }) => {
                        let _ = reply.send(RegistryStats {
                            entries: registry.entries().count(),
                            last_reconcile_unix: last_reconcile,
                        });
                    }
                    Some(RegistryCmd::Drop { session, reply }) => {
                        // The cascade owns the session_ended entry; a drop
                        // here must never append a second one.
                        registry.retain_sessions(&|name| name != session);
                        let _ = reply.send(());
                    }
                    Some(RegistryCmd::Flush { reply }) => {
                        let result = journal.flush().await.map_err(|_| PersistFailed);
                        let _ = reply.send(result);
                    }
                    None => break,
                }
            }
        });
        actor
    }

    pub fn focus_watch(&self) -> watch::Receiver<Option<ScreenId>> {
        self.focus_watch.clone()
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(std::sync::atomic::Ordering::Relaxed)
    }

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
        if self.cmd.send(RegistryCmd::Screen(event)).await.is_err() {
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

    pub async fn register_launch(&self, session: &str, token: Token) {
        if self
            .cmd
            .send(RegistryCmd::RegisterLaunch {
                session: session.to_string(),
                token,
            })
            .await
            .is_err()
        {
            self.report_stopped("a launch registration");
        }
    }

    pub async fn bind_launch(&self, token: Token, session: &str, screen: ScreenId) {
        if self
            .cmd
            .send(RegistryCmd::BindLaunch {
                token,
                session: session.to_string(),
                screen,
            })
            .await
            .is_err()
        {
            self.report_stopped("a launch binding");
        }
    }

    pub async fn unbound_launches(&self) -> Vec<(Token, String)> {
        query(&self.cmd, |reply| RegistryCmd::UnboundLaunches { reply })
            .await
            .unwrap_or_default()
    }

    pub async fn reconcile(&self, screens: Vec<ScreenInfo>) {
        if self
            .cmd
            .send(RegistryCmd::Reconcile(screens))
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

    #[cfg(test)]
    pub async fn sweep_at(&self, now: u64) {
        if self.cmd.send(RegistryCmd::SweepAt { now }).await.is_err() {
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

    pub async fn screen_users(&self, screen: ScreenId) -> Option<Vec<String>> {
        query(&self.cmd, |reply| RegistryCmd::ScreenUsers {
            screen,
            reply,
        })
        .await
        .ok()
    }

    pub async fn alive_query(&self, session: &str) -> Option<bool> {
        query(&self.cmd, |reply| RegistryCmd::AliveQuery {
            session: session.to_string(),
            reply,
        })
        .await
        .ok()
        .flatten()
    }

    pub async fn alive_all(&self) -> std::collections::HashMap<String, bool> {
        query(&self.cmd, |reply| RegistryCmd::AliveAll { reply })
            .await
            .unwrap_or_default()
    }

    pub async fn launch_pending(&self, session: &str) -> bool {
        query(&self.cmd, |reply| RegistryCmd::LaunchPending {
            session: session.to_string(),
            reply,
        })
        .await
        .unwrap_or(false)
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

    pub async fn flush(&self) -> Result<(), PersistFailed> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd
            .send(RegistryCmd::Flush { reply: reply_tx })
            .await
            .map_err(|_| PersistFailed)?;
        reply_rx.await.map_err(|_| PersistFailed)?
    }

    pub async fn drop_session(&self, session: &str) -> bool {
        let (reply, wait) = oneshot::channel();
        if self
            .cmd
            .send(RegistryCmd::Drop {
                session: session.to_string(),
                reply,
            })
            .await
            .is_err()
        {
            self.report_stopped("a session drop");
            return false;
        }
        wait.await.is_ok()
    }
}

fn register_launch(
    journal: &crate::journal::Journal,
    registry: &mut Registry,
    session: &str,
    token: Token,
) {
    registry.register_launch(session, token, now_unix_ms());
    let host = session
        .split_once('/')
        .map(|(host, _)| host)
        .filter(|host| !host.is_empty())
        .map(str::to_string);
    journal.append_entry_batch(&[
        crate::journal_entry::JournalEntry::LaunchRegistered {
            session: session.to_string(),
            token,
            origin: None,
        },
        crate::journal_entry::JournalEntry::SessionOpened {
            session: session.to_string(),
            origin: "den".to_string(),
            host,
            display: None,
            mode: None,
        },
    ]);
}

fn emit_core(
    journal: &crate::journal::Journal,
    bus: &EventBus,
    registry: &Registry,
    core: CoreEvent,
) {
    match core {
        CoreEvent::ScreenOpened { session, id } => {
            let token = registry.entry(&session).map(|e| e.token);
            journal.append_entry(&crate::journal_entry::JournalEntry::ScreenBound {
                session: session.clone(),
                screen: id.0,
                token,
                origin: None,
            });
            bus.publish(|seq| Event::ScreenOpened {
                seq,
                session: session.clone(),
            });
        }
        CoreEvent::ScreenClosed { session } => {
            journal.append_entry(&crate::journal_entry::JournalEntry::ScreenUnbound {
                session: session.clone(),
                screen: None,
            });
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

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn bindings(registry: &Registry) -> HashMap<String, Option<ScreenId>> {
    registry
        .entries()
        .map(|e| (e.session.clone(), e.screen))
        .collect()
}

/// Reconcile and snapshot change bindings with no CoreEvent; without this
/// diff the journal would miss them now that it is the truth.
fn emit_binding_diff(
    journal: &crate::journal::Journal,
    before: &HashMap<String, Option<ScreenId>>,
    registry: &Registry,
) {
    for entry in registry.entries() {
        let old = before.get(&entry.session).copied().flatten();
        if old == entry.screen {
            continue;
        }
        match entry.screen {
            Some(id) => journal.append_entry(&crate::journal_entry::JournalEntry::ScreenBound {
                session: entry.session.clone(),
                screen: id.0,
                token: Some(entry.token),
                origin: None,
            }),
            None => journal.append_entry(&crate::journal_entry::JournalEntry::ScreenUnbound {
                session: entry.session.clone(),
                screen: None,
            }),
        }
    }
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

    async fn actor_with(dir: &std::path::Path) -> (RegistryActor, crate::journal::Journal) {
        let journal = crate::journal::Journal::start(dir.join("journal.log"))
            .await
            .expect("the journal starts");
        let actor = RegistryActor::start(journal.clone(), EventBus::default()).await;
        (actor, journal)
    }

    #[tokio::test]
    async fn launch_then_bind_reaches_the_journal() {
        let dir = crate::testutil::unique_dir("actor");
        let (actor, journal) = actor_with(&dir).await;
        let token = actor.launch("abcd1234-den").await.unwrap();
        actor.bind_launch(token, "abcd1234-den", ScreenId(5)).await;

        assert_eq!(
            actor.focus_query("abcd1234-den").await.unwrap(),
            FocusDecision::FocusScreen(ScreenId(5))
        );
        assert_eq!(actor.alive_query("abcd1234-den").await, Some(true));

        actor.flush().await.unwrap();
        let read = den_journal::read_journal(journal.path()).unwrap();
        let kinds: Vec<&str> = read
            .entries
            .iter()
            .map(|e| e["type"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(
            kinds,
            vec!["launch_registered", "session_opened", "screen_bound"]
        );
        let token_hex = token.to_string();
        assert_eq!(read.entries[0]["session"].as_str(), Some("abcd1234-den"));
        assert_eq!(read.entries[0]["token"].as_str(), Some(token_hex.as_str()));
        assert_eq!(read.entries[1]["session"].as_str(), Some("abcd1234-den"));
        assert_eq!(read.entries[1]["origin"].as_str(), Some("den"));
        assert_eq!(read.entries[2]["screen"], 5);
        assert!(
            !dir.join("registry.json").exists(),
            "the journal replaced the registry.json write target"
        );
    }

    #[tokio::test]
    async fn screen_events_publish_screen_and_focus_events() {
        let dir = crate::testutil::unique_dir("actor-bus");
        let bus = EventBus::default();
        let journal = crate::journal::Journal::start(dir.join("journal.log"))
            .await
            .expect("the journal starts");
        let actor = RegistryActor::start(journal, bus.clone()).await;
        let token = actor.launch("abcd1234-den").await.unwrap();
        actor.bind_launch(token, "abcd1234-den", ScreenId(11)).await;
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
        let (actor, _journal) = actor_with(&dir).await;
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
    async fn state_replays_across_actor_restarts() {
        let dir = crate::testutil::unique_dir("actor");
        let (actor, journal) = actor_with(&dir).await;
        let token = actor.launch("abcd1234-den").await.unwrap();
        actor.bind_launch(token, "abcd1234-den", ScreenId(3)).await;
        actor.flush().await.unwrap();
        drop(actor);
        drop(journal);

        let (actor2, _journal2) = actor_with(&dir).await;
        assert_eq!(
            actor2.focus_query("abcd1234-den").await.unwrap(),
            FocusDecision::FocusScreen(ScreenId(3)),
            "the journal is the truth across a restart, with no registry.json"
        );
        assert!(!dir.join("registry.json").exists());
    }

    #[tokio::test]
    async fn stats_report_the_last_reconcile() {
        let dir = crate::testutil::unique_dir("actor");
        let (actor, _journal) = actor_with(&dir).await;
        assert_eq!(actor.stats().await.unwrap().last_reconcile_unix, None);
        actor.screen_event(ScreenEvent::Snapshot(vec![])).await;
        let stats = actor.stats().await.unwrap();
        assert_eq!(stats.entries, 0);
        assert!(stats.last_reconcile_unix.is_some_and(|t| t > 1_700_000_000));
    }

    #[tokio::test]
    async fn only_real_state_changes_reach_the_journal() {
        let dir = crate::testutil::unique_dir("actor");
        let (actor, journal) = actor_with(&dir).await;
        let token = actor.launch("abcd1234-den").await.unwrap();
        actor.bind_launch(token, "abcd1234-den", ScreenId(3)).await;
        actor.flush().await.unwrap();
        let before = den_journal::read_journal(journal.path())
            .unwrap()
            .entries
            .len();
        for i in 0..50 {
            actor
                .screen_event(ScreenEvent::Opened(ScreenInfo {
                    id: ScreenId(3),
                    title: format!("spinner {i}"),
                    app_id: None,
                    compositor_workspace: None,
                    focused: false,
                    pid: None,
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
            den_journal::read_journal(journal.path())
                .unwrap()
                .entries
                .len(),
            before,
            "title and focus changes are not journaled state"
        );
        actor.screen_event(ScreenEvent::Closed(ScreenId(3))).await;
        actor.flush().await.unwrap();
        let read = den_journal::read_journal(journal.path()).unwrap();
        assert_eq!(read.entries.len(), before + 1);
        assert_eq!(
            read.entries.last().unwrap()["type"].as_str(),
            Some("screen_unbound")
        );
    }

    #[tokio::test]
    async fn a_failed_write_is_retried_by_the_next_flush() {
        let dir = crate::testutil::unique_dir("actor-retry");
        let (actor, journal) = actor_with(&dir).await;
        journal.set_fail_writes(true);

        actor.launch("abcd1234-den").await.unwrap();
        let _ = actor.flush().await;

        journal.set_fail_writes(false);
        actor.flush().await.unwrap();
        let read = den_journal::read_journal(journal.path()).unwrap();
        assert!(
            read.entries
                .iter()
                .any(|e| e["type"].as_str() == Some("launch_registered")),
            "the entry a failed write dropped is retried by the next flush"
        );
    }

    #[tokio::test]
    async fn flush_reports_a_write_that_could_not_land() {
        let dir = crate::testutil::unique_dir("actor-flush");
        let (actor, journal) = actor_with(&dir).await;
        journal.set_fail_writes(true);

        actor.launch("abcd1234-den").await.unwrap();
        assert_eq!(
            actor.flush().await,
            Err(PersistFailed),
            "a flush after a failed write must not report the state as saved"
        );

        journal.set_fail_writes(false);
        assert_eq!(actor.flush().await, Ok(()));
    }

    #[tokio::test]
    async fn closed_screen_reconciles_via_snapshot() {
        let dir = crate::testutil::unique_dir("actor");
        let (actor, _journal) = actor_with(&dir).await;
        let token = actor.launch("abcd1234-den").await.unwrap();
        actor.bind_launch(token, "abcd1234-den", ScreenId(1)).await;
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
        let (actor, _journal) = actor_with(&dir).await;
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
