use crate::bus::EventBus;
use crate::registry::{
    CoreEvent, FocusDecision, GRACE_WINDOW_MS, Registry, Window, WindowId, WmEvent,
};
use crate::token::Token;
use den_protocol::Event;
use std::path::PathBuf;
use tokio::sync::{mpsc, oneshot, watch};

pub enum RegistryCmd {
    Wm(WmEvent),
    Launch {
        session: String,
        display: String,
        reply: oneshot::Sender<Token>,
    },
    Sweep,
    Reconcile(Vec<Window>),
    FocusQuery {
        session: String,
        reply: oneshot::Sender<FocusDecision>,
    },
    AliveQuery {
        session: String,
        reply: oneshot::Sender<Option<bool>>,
    },
    Count {
        reply: oneshot::Sender<usize>,
    },
    Drop {
        session: String,
    },
}

#[derive(Clone)]
pub struct RegistryActor {
    cmd: mpsc::Sender<RegistryCmd>,
    focus_watch: watch::Receiver<Option<WindowId>>,
}

impl RegistryActor {
    pub async fn spawn(state_path: PathBuf, bus: EventBus) -> Self {
        let (cmd_tx, mut cmd_rx) = mpsc::channel(64);
        let (focus_tx, focus_rx) = watch::channel(None);
        let mut registry = Registry::load(&state_path).unwrap_or_default();
        let actor = Self {
            cmd: cmd_tx,
            focus_watch: focus_rx,
        };
        let mut clock = now_unix_ms();
        tokio::spawn(async move {
            let mut ticker =
                tokio::time::interval(std::time::Duration::from_millis(GRACE_WINDOW_MS / 2));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                let cmd = tokio::select! {
                    _ = ticker.tick() => Some(RegistryCmd::Sweep),
                    cmd = cmd_rx.recv() => cmd,
                };
                let mut persist = false;
                match cmd {
                    Some(RegistryCmd::Wm(event)) => {
                        clock += 1;
                        if let WmEvent::FocusChanged { id } = &event {
                            let _ = focus_tx.send(*id);
                        }
                        for core in registry.on_event(&event, clock) {
                            match core {
                                CoreEvent::WindowOpened { session, .. } => {
                                    bus.publish(|seq| Event::WindowOpened {
                                        seq,
                                        session: session.clone(),
                                    });
                                }
                                CoreEvent::WindowClosed { session } => {
                                    bus.publish(|seq| Event::WindowClosed {
                                        seq,
                                        session: session.clone(),
                                    });
                                }
                                CoreEvent::FocusChanged { id: Some(id) } => {
                                    if let Some(session) = registry.session_by_window(id) {
                                        bus.publish(|seq| Event::FocusChanged {
                                            seq,
                                            session: Some(session.to_string()),
                                        });
                                    }
                                }
                                CoreEvent::FocusChanged { id: None }
                                | CoreEvent::PendingExpired { .. } => {}
                            }
                        }
                        persist = true;
                    }
                    Some(RegistryCmd::Launch {
                        session,
                        display,
                        reply,
                    }) => {
                        clock += 1;
                        let token = Token::generate();
                        registry.register_launch(&session, token, &display, clock);
                        let _ = reply.send(token);
                        persist = true;
                    }
                    Some(RegistryCmd::Sweep) => {
                        clock += 1;
                        if !registry.sweep_expired(clock).is_empty() {
                            persist = true;
                        }
                    }
                    Some(RegistryCmd::Reconcile(windows)) => {
                        registry.reconcile(&windows);
                        persist = true;
                    }
                    Some(RegistryCmd::FocusQuery { session, reply }) => {
                        let _ = reply.send(registry.focus(&session));
                    }
                    Some(RegistryCmd::AliveQuery { session, reply }) => {
                        let _ = reply.send(registry.entry(&session).map(|e| e.window.is_some()));
                    }
                    Some(RegistryCmd::Count { reply }) => {
                        let _ = reply.send(registry.entries().count());
                    }
                    Some(RegistryCmd::Drop { session }) => {
                        registry.retain_sessions(&|name| name != session);
                        persist = true;
                    }
                    None => {
                        let _ = registry.save(&state_path);
                        break;
                    }
                }
                if persist {
                    let _ = registry.save(&state_path);
                }
            }
        });
        actor
    }

    pub fn focus_watch(&self) -> watch::Receiver<Option<WindowId>> {
        self.focus_watch.clone()
    }

    pub async fn wm_event(&self, event: WmEvent) {
        let _ = self.cmd.send(RegistryCmd::Wm(event)).await;
    }

    pub async fn launch(&self, session: &str, display: &str) -> Token {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd
            .send(RegistryCmd::Launch {
                session: session.to_string(),
                display: display.to_string(),
                reply: reply_tx,
            })
            .await
            .expect("registry actor alive");
        reply_rx.await.expect("registry actor replied")
    }

    pub async fn reconcile(&self, windows: Vec<Window>) {
        let _ = self.cmd.send(RegistryCmd::Reconcile(windows)).await;
    }

    pub async fn sweep(&self) {
        let _ = self.cmd.send(RegistryCmd::Sweep).await;
    }

    pub async fn focus_query(&self, session: &str) -> FocusDecision {
        query(&self.cmd, |reply| RegistryCmd::FocusQuery {
            session: session.to_string(),
            reply,
        })
        .await
    }

    pub async fn alive_query(&self, session: &str) -> Option<bool> {
        query(&self.cmd, |reply| RegistryCmd::AliveQuery {
            session: session.to_string(),
            reply,
        })
        .await
    }

    pub async fn count(&self) -> usize {
        query(&self.cmd, |reply| RegistryCmd::Count { reply }).await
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

async fn query<T>(
    cmd: &mpsc::Sender<RegistryCmd>,
    make: impl FnOnce(oneshot::Sender<T>) -> RegistryCmd,
) -> T {
    let (reply_tx, reply_rx) = oneshot::channel();
    let _ = cmd.send(make(reply_tx)).await;
    reply_rx.await.expect("registry actor replied")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token::title_for;
    use std::time::Duration;

    async fn actor_with(state: &std::path::Path) -> RegistryActor {
        RegistryActor::spawn(state.to_path_buf(), EventBus::default()).await
    }

    #[tokio::test]
    async fn launch_then_open_correlates_and_persists() {
        let dir = std::env::temp_dir().join(format!("den-actor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("launch.json");
        std::fs::remove_file(&state).ok();

        let actor = actor_with(&state).await;
        let token = actor.launch("abcd1234-den", "den").await;
        let title = title_for(&token, "den");
        actor
            .wm_event(WmEvent::Opened(Window {
                id: WindowId(5),
                title,
                app_id: None,
                workspace: None,
                focused: false,
            }))
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;

        assert_eq!(
            actor.focus_query("abcd1234-den").await,
            FocusDecision::FocusWindow(WindowId(5))
        );
        assert_eq!(actor.alive_query("abcd1234-den").await, Some(true));

        let raw = std::fs::read_to_string(&state).unwrap();
        assert!(raw.contains("abcd1234-den"));
        assert!(raw.contains(&token.to_string()));
    }

    #[tokio::test]
    async fn wm_events_publish_window_and_focus_events() {
        let dir = std::env::temp_dir().join(format!("den-actor-bus-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("bus.json");
        std::fs::remove_file(&state).ok();

        let bus = EventBus::default();
        let actor = RegistryActor::spawn(state, bus.clone()).await;
        let token = actor.launch("abcd1234-den", "den").await;
        let title = title_for(&token, "den");
        actor
            .wm_event(WmEvent::Opened(Window {
                id: WindowId(11),
                title,
                app_id: None,
                workspace: None,
                focused: false,
            }))
            .await;
        actor
            .wm_event(WmEvent::FocusChanged {
                id: Some(WindowId(11)),
            })
            .await;
        actor.wm_event(WmEvent::Closed(WindowId(11))).await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let events = bus.subscribe(None);
        let names: Vec<String> = events
            .replay
            .iter()
            .map(|e| match e {
                Event::WindowOpened { session, .. }
                | Event::WindowClosed { session, .. }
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
        assert!(matches!(events.replay[0], Event::WindowOpened { .. }));
        assert!(matches!(events.replay[1], Event::FocusChanged { .. }));
        assert!(matches!(events.replay[2], Event::WindowClosed { .. }));
    }

    #[tokio::test]
    async fn focus_watch_tracks_focus_events() {
        let dir = std::env::temp_dir().join(format!("den-actor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("watch.json");
        std::fs::remove_file(&state).ok();

        let actor = actor_with(&state).await;
        let mut watch = actor.focus_watch();
        actor
            .wm_event(WmEvent::FocusChanged {
                id: Some(WindowId(9)),
            })
            .await;
        loop {
            watch.changed().await.unwrap();
            if *watch.borrow() == Some(WindowId(9)) {
                break;
            }
        }
        actor.wm_event(WmEvent::FocusChanged { id: None }).await;
        loop {
            watch.changed().await.unwrap();
            if watch.borrow().is_none() {
                break;
            }
        }
    }

    #[tokio::test]
    async fn state_reloads_across_actor_restarts() {
        let dir = std::env::temp_dir().join(format!("den-actor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("reload.json");
        std::fs::remove_file(&state).ok();

        let actor = actor_with(&state).await;
        let token = actor.launch("abcd1234-den", "den").await;
        let title = title_for(&token, "den");
        actor
            .wm_event(WmEvent::Opened(Window {
                id: WindowId(3),
                title,
                app_id: None,
                workspace: None,
                focused: false,
            }))
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;

        let actor2 = actor_with(&state).await;
        assert_eq!(
            actor2.focus_query("abcd1234-den").await,
            FocusDecision::FocusWindow(WindowId(3))
        );
    }

    #[tokio::test]
    async fn closed_window_reconciles_via_snapshot() {
        let dir = std::env::temp_dir().join(format!("den-actor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("reconcile.json");
        std::fs::remove_file(&state).ok();

        let actor = actor_with(&state).await;
        let token = actor.launch("abcd1234-den", "den").await;
        let title = title_for(&token, "den");
        actor
            .wm_event(WmEvent::Opened(Window {
                id: WindowId(1),
                title,
                app_id: None,
                workspace: None,
                focused: false,
            }))
            .await;
        actor.reconcile(vec![]).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(actor.alive_query("abcd1234-den").await, Some(false));
        assert_eq!(
            actor.focus_query("abcd1234-den").await,
            FocusDecision::Reattach
        );
    }

    #[tokio::test]
    async fn sweep_after_grace_and_drop_session() {
        let dir = std::env::temp_dir().join(format!("den-actor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("sweep.json");
        std::fs::remove_file(&state).ok();

        let actor = actor_with(&state).await;
        actor.launch("abcd1234-den", "den").await;
        actor.sweep().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            actor.focus_query("abcd1234-den").await,
            FocusDecision::Reattach
        );

        actor.drop_session("abcd1234-den").await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(actor.count().await, 0);
        let _ = GRACE_WINDOW_MS;
    }
}
