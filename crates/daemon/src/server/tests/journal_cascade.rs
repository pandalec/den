use crate::server::*;
use crate::testutil::*;
use crate::token::title_for;

const SESSION: &str = "abcd1234-den:vibe";
const ROUTE: &str = "/run/x/one.sock";

struct CloseLog {
    inner: Arc<FakeScreen>,
    closes: Mutex<Vec<ScreenId>>,
}

#[async_trait]
impl Screen for CloseLog {
    fn backend(&self) -> &'static str {
        self.inner.backend()
    }

    async fn snapshot(
        &self,
    ) -> Result<Vec<crate::registry::ScreenInfo>, crate::screen::ScreenError> {
        self.inner.snapshot().await
    }

    async fn focus(&self, id: ScreenId) -> Result<(), crate::screen::ScreenError> {
        self.inner.focus(id).await
    }

    async fn close(&self, id: ScreenId) -> Result<(), crate::screen::ScreenError> {
        self.closes.lock().unwrap().push(id);
        self.inner.close(id).await
    }

    async fn event_loop(
        &self,
        tx: tokio::sync::mpsc::Sender<ScreenEvent>,
    ) -> Result<(), crate::screen::ScreenError> {
        self.inner.event_loop(tx).await
    }
}

struct Rig {
    daemon: Arc<Daemon<FakeSessions>>,
    journal: crate::journal::Journal,
    screen: Arc<CloseLog>,
}

async fn rig() -> Rig {
    let dir = crate::testutil::unique_dir("cascade");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .expect("the journal starts");
    let registry = RegistryActor::start(journal.clone(), EventBus::default()).await;
    let screen = Arc::new(CloseLog {
        inner: Arc::new(FakeScreen {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(|_| {}),
        }),
        closes: Mutex::new(vec![]),
    });
    let spawner = Arc::new(HeldSpawner {
        calls: Mutex::new(vec![]),
    });
    let tracker = StatusTracker::new(EventBus::default(), spawner);
    let table = vec![tab_session(SESSION)];
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(
        Daemon::new(
            screen.clone(),
            Arc::new(FakeSessions {
                table: table.clone(),
                launches: Mutex::new(vec![]),
                launch_envs: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                screen: Mutex::new(std::collections::HashMap::new()),
                env_var_errors: Mutex::new(vec![]),
                detach_after: Mutex::new(None),
                lists: Mutex::new(0),
                fail_kill_once: Mutex::new(false),
                gone_after_kill: Mutex::new(false),
            }),
            registry,
            ConfigSource {
                config: Config::default(),
                path: dir.join("den.toml"),
            },
            table,
            EventBus::default(),
            HostRegistry::new(
                SshTransport::with_runner(Arc::new(FakeRunner)),
                RwLock::new(Hosts::default()),
                dir.join("hosts.toml"),
                host_tx,
            ),
        )
        .with_status_tracker(tracker)
        .with_journal(journal.clone()),
    );
    let token = daemon.registry.launch(SESSION).await.unwrap();
    daemon
        .registry
        .screen_event(ScreenEvent::Opened(crate::registry::ScreenInfo {
            id: ScreenId(5),
            title: title_for(&token, "den"),
            app_id: None,
            workspace: None,
            focused: false,
        }))
        .await;
    daemon.bind_route(SESSION, ROUTE.to_string()).await;
    daemon.refresh_local().await.unwrap();
    daemon.registry.count().await;
    assert_eq!(
        daemon.status.tail_count(),
        1,
        "the status tail is up before the hand kill"
    );
    Rig {
        daemon,
        journal,
        screen,
    }
}

async fn hand_kill(rig: &Rig) {
    *rig.daemon.sessions.gone_after_kill.lock().unwrap() = true;
    rig.daemon.refresh_local().await.unwrap();
    rig.daemon.registry.count().await;
    rig.journal.flush().await.unwrap();
}

fn entries(journal: &crate::journal::Journal) -> Vec<serde_json::Value> {
    den_protocol::journal::read_journal(journal.path())
        .unwrap()
        .entries
}

fn kinds(journal: &crate::journal::Journal) -> Vec<String> {
    entries(journal)
        .iter()
        .map(|e| e["type"].as_str().unwrap_or("").to_string())
        .collect()
}

#[ignore]
#[tokio::test]
async fn hand_kill_journals_session_ended() {
    let rig = rig().await;
    hand_kill(&rig).await;
    assert!(
        entries(&rig.journal).iter().any(|e| {
            e["type"].as_str() == Some("session_ended") && e["session"].as_str() == Some(SESSION)
        }),
        "the journal marks the hand-killed session ended; entries: {:?}",
        kinds(&rig.journal)
    );
}

#[ignore]
#[tokio::test]
async fn hand_kill_unbinds_the_screen() {
    let rig = rig().await;
    hand_kill(&rig).await;
    assert!(
        entries(&rig.journal).iter().any(|e| {
            e["type"].as_str() == Some("screen_unbound") && e["session"].as_str() == Some(SESSION)
        }),
        "the journal drops the screen binding; entries: {:?}",
        kinds(&rig.journal)
    );
    assert_ne!(
        rig.daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::FocusScreen(ScreenId(5)),
        "no screen binding remains for the hand-killed session"
    );
}

#[ignore]
#[tokio::test]
async fn hand_kill_drops_the_route() {
    let rig = rig().await;
    hand_kill(&rig).await;
    assert!(
        entries(&rig.journal).iter().any(|e| {
            e["type"].as_str() == Some("route_dropped") && e["session"].as_str() == Some(SESSION)
        }),
        "the journal drops the route; entries: {:?}",
        kinds(&rig.journal)
    );
    assert_eq!(
        rig.daemon.session_routes.route(SESSION).await,
        None,
        "no route remains for the hand-killed session"
    );
}

#[ignore]
#[tokio::test]
async fn hand_kill_issues_the_screen_close() {
    let rig = rig().await;
    hand_kill(&rig).await;
    assert_eq!(
        rig.screen.closes.lock().unwrap().as_slice(),
        &[ScreenId(5)],
        "the compositor close is issued for the orphaned screen"
    );
}

#[tokio::test]
async fn hand_kill_stops_the_status_tail() {
    let rig = rig().await;
    assert_eq!(rig.daemon.status.tail_count(), 1);
    hand_kill(&rig).await;
    assert_eq!(
        rig.daemon.status.tail_count(),
        0,
        "the status tail stops for the hand-killed session"
    );
}

#[tokio::test]
async fn hand_kill_publishes_session_ended() {
    let rig = rig().await;
    hand_kill(&rig).await;
    let events = rig.daemon.bus.subscribe(Some(0));
    assert!(
        events.replay.iter().any(|e| matches!(
            e,
            Event::SessionEnded { session, .. } if session == SESSION
        )),
        "the bus hears of the ended session; replay: {:?}",
        events.replay
    );
}
