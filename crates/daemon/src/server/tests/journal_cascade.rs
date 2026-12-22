use crate::server::*;
use crate::testutil::*;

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

fn close_log() -> Arc<CloseLog> {
    Arc::new(CloseLog {
        inner: Arc::new(FakeScreen {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(|_| {}),
        }),
        closes: Mutex::new(vec![]),
    })
}

async fn build(
    dir: &std::path::Path,
    journal: crate::journal::Journal,
    screen: Arc<CloseLog>,
    table: Vec<ZmxSession>,
) -> Arc<Daemon<FakeSessions>> {
    build_with_config(dir, journal, screen, table, Config::default()).await
}

async fn build_with_config(
    dir: &std::path::Path,
    journal: crate::journal::Journal,
    screen: Arc<CloseLog>,
    table: Vec<ZmxSession>,
    config: Config,
) -> Arc<Daemon<FakeSessions>> {
    let registry = RegistryActor::start(journal.clone(), EventBus::default()).await;
    let spawner = Arc::new(HeldSpawner {
        calls: Mutex::new(vec![]),
    });
    let tracker = StatusTracker::new(EventBus::default(), spawner);
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Daemon::new(
        screen,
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
            fail_launch_once: Mutex::new(false),
            gone_after_kill: Mutex::new(false),
        }),
        registry,
        ConfigSource {
            config,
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
    .with_journal(journal)
    .with_test_timeouts();
    Arc::new(daemon)
}

async fn launch_bound(daemon: &Daemon<FakeSessions>) {
    let token = daemon.registry.launch(SESSION).await.unwrap();
    daemon
        .registry
        .bind_launch(token, SESSION, ScreenId(5))
        .await;
    daemon.bind_route(SESSION, ROUTE.to_string()).await;
}

async fn rig() -> Rig {
    let dir = crate::testutil::unique_dir("cascade");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .expect("the journal starts");
    let screen = close_log();
    let daemon = build(
        &dir,
        journal.clone(),
        screen.clone(),
        vec![tab_session(SESSION)],
    )
    .await;
    launch_bound(&daemon).await;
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
    den_journal::read_journal(journal.path()).unwrap().entries
}

fn kinds(journal: &crate::journal::Journal) -> Vec<String> {
    entries(journal)
        .iter()
        .map(|e| e["type"].as_str().unwrap_or("").to_string())
        .collect()
}

fn client_attach() -> crate::server::remote_driven::ClientAttach {
    crate::server::remote_driven::ClientAttach {
        route: ROUTE.to_string(),
        client: Some("laptop".to_string()),
        pid: Some(4242),
        since: std::time::Instant::now(),
        start: None,
    }
}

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
async fn a_tab_end_does_not_close_a_screen_shared_with_a_live_tab() {
    let dir = crate::testutil::unique_dir("cascade-shared-screen");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .unwrap();
    let screen = close_log();
    let sibling = "abcd1234-den:neovim";
    let daemon = build(
        &dir,
        journal.clone(),
        screen.clone(),
        vec![tab_session(SESSION), tab_session(sibling)],
    )
    .await;
    for session in [SESSION, sibling] {
        let token = daemon.registry.launch(session).await.unwrap();
        daemon
            .registry
            .bind_launch(token, session, ScreenId(5))
            .await;
    }
    daemon.refresh_local().await.unwrap();

    daemon.set_table(vec![tab_session(sibling)]).await;
    daemon.registry.count().await;
    journal.flush().await.unwrap();

    assert!(
        screen.closes.lock().unwrap().is_empty(),
        "ending one tab must not close the screen used by its live sibling"
    );
    assert_eq!(
        daemon.registry.focus_query(sibling).await.unwrap(),
        FocusDecision::FocusScreen(ScreenId(5)),
        "the surviving tab keeps its screen binding"
    );
    let replayed = crate::journal_state::JournalState::replay(&entries(&journal));
    assert!(
        !replayed.pending_closes.contains_key(&5),
        "a shared screen must not be closed by startup replay: {:?}",
        replayed.pending_closes
    );

    daemon.set_table(vec![]).await;
    daemon.registry.count().await;
    journal.flush().await.unwrap();
    assert_eq!(
        screen.closes.lock().unwrap().as_slice(),
        &[ScreenId(5)],
        "the last tab still closes the orphaned screen"
    );
}

#[tokio::test]
async fn den_kill_preserves_a_screen_shared_with_a_live_tab() {
    let dir = crate::testutil::unique_dir("cascade-shared-screen-kill");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .unwrap();
    let screen = close_log();
    let sibling = "abcd1234-den:neovim";
    let daemon = build(
        &dir,
        journal.clone(),
        screen.clone(),
        vec![tab_session(SESSION), tab_session(sibling)],
    )
    .await;
    for session in [SESSION, sibling] {
        let token = daemon.registry.launch(session).await.unwrap();
        daemon
            .registry
            .bind_launch(token, session, ScreenId(5))
            .await;
    }
    daemon.refresh_local().await.unwrap();

    let reply = ask(
        &daemon,
        Request::Kill {
            sessions: vec![SESSION.to_string()],
            workspace: false,
            force: true,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    journal.flush().await.unwrap();

    assert!(
        screen.closes.lock().unwrap().is_empty(),
        "den kill must not close the screen used by its live sibling"
    );
    assert_eq!(
        daemon.registry.focus_query(sibling).await.unwrap(),
        FocusDecision::FocusScreen(ScreenId(5)),
        "the surviving tab keeps its screen binding after den kill"
    );
}

#[tokio::test]
async fn simultaneous_tab_ends_close_a_shared_screen_once() {
    let dir = crate::testutil::unique_dir("cascade-shared-screen-simultaneous");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .unwrap();
    let screen = close_log();
    let sibling = "abcd1234-den:neovim";
    let daemon = build(
        &dir,
        journal.clone(),
        screen.clone(),
        vec![tab_session(SESSION), tab_session(sibling)],
    )
    .await;
    for session in [SESSION, sibling] {
        let token = daemon.registry.launch(session).await.unwrap();
        daemon
            .registry
            .bind_launch(token, session, ScreenId(5))
            .await;
    }
    daemon.refresh_local().await.unwrap();

    daemon.set_table(vec![]).await;
    daemon.registry.count().await;
    journal.flush().await.unwrap();

    assert_eq!(
        screen.closes.lock().unwrap().as_slice(),
        &[ScreenId(5)],
        "two tabs leaving together close their orphaned screen once"
    );
    assert_eq!(
        daemon.registry.count().await,
        0,
        "neither ended tab leaves a stale registry entry"
    );
    assert_eq!(
        entries(&journal)
            .iter()
            .filter(|entry| entry["type"].as_str() == Some("session_ended"))
            .count(),
        2,
        "both simultaneous exits are journaled"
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

#[tokio::test]
async fn the_cascade_appends_one_seq_contiguous_batch() {
    let rig = rig().await;
    rig.daemon
        .session_routes
        .add_viewer(SESSION, client_attach())
        .await;
    hand_kill(&rig).await;
    let all = entries(&rig.journal);
    let start = all
        .iter()
        .position(|e| {
            e["type"].as_str() == Some("session_ended") && e["session"].as_str() == Some(SESSION)
        })
        .expect("the cascade batch is in the journal");
    let batch = all
        .get(start..start + 4)
        .expect("the whole cascade batch is in the journal");
    let batch_kinds: Vec<&str> = batch
        .iter()
        .map(|e| e["type"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        batch_kinds,
        vec![
            "session_ended",
            "screen_unbound",
            "route_dropped",
            "viewer_detached"
        ],
        "one batch, ended first: {:?}",
        kinds(&rig.journal)
    );
    let first_seq = batch[0]["seq"].as_u64().unwrap();
    for (i, entry) in batch.iter().enumerate() {
        assert_eq!(
            entry["seq"].as_u64(),
            Some(first_seq + i as u64),
            "the batch is seq-contiguous (one write)"
        );
    }
    assert_eq!(batch[0]["origin"].as_str(), Some("observed-gone"));
    assert_eq!(batch[1]["screen"], 5);
    assert_eq!(batch[2]["route"].as_str(), Some(ROUTE));
    assert_eq!(batch[3]["client"].as_str(), Some("laptop"));
    assert_eq!(batch[3]["route"].as_str(), Some(ROUTE));
    assert_eq!(batch[3]["pid"], 4242);
}

#[tokio::test]
async fn a_crash_between_the_batch_and_the_close_is_reclosed_at_startup() {
    let dir = crate::testutil::unique_dir("cascade-crash");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .unwrap();
    let screen = close_log();
    let daemon = build(
        &dir,
        journal.clone(),
        screen.clone(),
        vec![tab_session(SESSION)],
    )
    .await;
    launch_bound(&daemon).await;
    daemon.refresh_local().await.unwrap();
    daemon.set_crash_before_close(true);
    *daemon.sessions.gone_after_kill.lock().unwrap() = true;
    daemon.refresh_local().await.unwrap();
    journal.flush().await.unwrap();
    assert!(
        screen.closes.lock().unwrap().is_empty(),
        "the crash window skipped the close"
    );
    assert!(
        entries(&journal).iter().any(|e| {
            e["type"].as_str() == Some("screen_unbound") && e["screen"].as_u64() == Some(5)
        }),
        "the batch itself landed: {:?}",
        kinds(&journal)
    );
    drop(daemon);
    drop(journal);

    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .unwrap();
    let screen = close_log();
    let daemon = build(&dir, journal.clone(), screen.clone(), vec![]).await;
    daemon.reclose_ended_screens().await;
    assert_eq!(
        screen.closes.lock().unwrap().as_slice(),
        &[ScreenId(5)],
        "startup re-issues the close the crash skipped"
    );
}

#[tokio::test]
async fn den_kill_appends_the_same_cascade_with_origin_den_kill() {
    let dir = crate::testutil::unique_dir("cascade-kill");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .unwrap();
    let screen = close_log();
    let daemon = build(
        &dir,
        journal.clone(),
        screen.clone(),
        vec![tab_session(SESSION)],
    )
    .await;
    launch_bound(&daemon).await;
    daemon.refresh_local().await.unwrap();

    let reply = ask(
        &daemon,
        Request::Kill {
            sessions: vec![SESSION.to_string()],
            workspace: false,
            force: true,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(
        value["killed"],
        serde_json::json!([SESSION]),
        "the user-visible reply is unchanged"
    );
    journal.flush().await.unwrap();

    let all = entries(&journal);
    let start = all
        .iter()
        .position(|e| {
            e["type"].as_str() == Some("session_ended") && e["session"].as_str() == Some(SESSION)
        })
        .expect("den kill cascades through the journal");
    let batch = all
        .get(start..start + 3)
        .expect("the whole cascade batch is in the journal");
    let batch_kinds: Vec<&str> = batch
        .iter()
        .map(|e| e["type"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        batch_kinds,
        vec!["session_ended", "screen_unbound", "route_dropped"],
        "the same cascade shape as the reconciler: {:?}",
        kinds(&journal)
    );
    assert_eq!(batch[0]["origin"].as_str(), Some("den-kill"));
    assert_eq!(batch[1]["screen"], 5);
    assert_eq!(batch[2]["route"].as_str(), Some(ROUTE));
    assert_eq!(
        screen.closes.lock().unwrap().as_slice(),
        &[ScreenId(5)],
        "den kill issues the close after the batch is durable"
    );
    assert_ne!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::FocusScreen(ScreenId(5)),
        "no screen binding remains"
    );
    assert_eq!(
        daemon.session_routes.route(SESSION).await,
        None,
        "no route remains"
    );
}

#[tokio::test]
async fn a_kill_racing_a_reconcile_appends_one_session_ended() {
    let rig = rig().await;
    *rig.daemon.sessions.gone_after_kill.lock().unwrap() = true;
    let killer = {
        let daemon = rig.daemon.clone();
        tokio::spawn(async move {
            ask(
                &daemon,
                Request::Kill {
                    sessions: vec![SESSION.to_string()],
                    workspace: false,
                    force: true,
                },
            )
            .await
        })
    };
    eventually("the kill is past resolve and reached zmx", || {
        !rig.daemon.sessions.kills.lock().unwrap().is_empty()
    })
    .await;
    let poller = {
        let daemon = rig.daemon.clone();
        tokio::spawn(async move { daemon.refresh_local().await })
    };
    let (reply, polled) = tokio::join!(killer, poller);
    assert!(matches!(reply.unwrap(), Reply::Ok(_)));
    polled.unwrap().unwrap();
    rig.journal.flush().await.unwrap();
    let all = entries(&rig.journal);
    let ended: Vec<&serde_json::Value> = all
        .iter()
        .filter(|e| {
            e["type"].as_str() == Some("session_ended") && e["session"].as_str() == Some(SESSION)
        })
        .collect();
    assert_eq!(
        ended.len(),
        1,
        "exactly one session_ended however the race lands: {:?}",
        kinds(&rig.journal)
    );
}

#[tokio::test]
async fn a_restart_replays_a_den_launched_session_as_expected() {
    let dir = crate::testutil::unique_dir("cascade-launch-replay");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .unwrap();
    let screen = close_log();
    let daemon = build(&dir, journal.clone(), screen.clone(), vec![]).await;
    daemon.registry.launch(SESSION).await.unwrap();
    journal.flush().await.unwrap();
    drop(daemon);
    drop(journal);

    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .unwrap();
    assert_eq!(
        journal.query_sessions().await.unwrap(),
        std::collections::BTreeSet::from([SESSION.to_string()]),
        "the replayed den launch is journal-expected, so a hand kill after the restart still gets a session_ended"
    );
}

#[tokio::test]
async fn a_den_launched_session_survives_a_poll_before_zmx_lists_it() {
    let dir = crate::testutil::unique_dir("cascade-launch-gap");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .unwrap();
    let screen = close_log();
    let daemon = build(&dir, journal.clone(), screen.clone(), vec![]).await;
    let token = daemon.registry.launch(SESSION).await.unwrap();
    daemon.set_table(vec![]).await;
    journal.flush().await.unwrap();
    let all = entries(&journal);
    assert!(
        all.iter().any(|e| {
            e["type"].as_str() == Some("session_opened")
                && e["session"].as_str() == Some(SESSION)
                && e["origin"].as_str() == Some("den")
        }),
        "the launch registers the session as den-opened: {:?}",
        kinds(&journal)
    );
    assert!(
        !all.iter().any(|e| {
            e["type"].as_str() == Some("session_ended") && e["session"].as_str() == Some(SESSION)
        }),
        "the poll before zmx lists the session must not end it while its launch is in flight: {:?}",
        kinds(&journal)
    );
    assert_eq!(
        daemon.registry.count().await,
        1,
        "the launch entry survives the poll"
    );
    daemon
        .registry
        .bind_launch(token, SESSION, ScreenId(5))
        .await;
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::FocusScreen(ScreenId(5)),
        "the correlator can still bind the launch after the poll"
    );
    daemon.set_table(vec![tab_session(SESSION)]).await;
    journal.flush().await.unwrap();
    assert!(
        !entries(&journal).iter().any(|e| {
            e["type"].as_str() == Some("session_ended") && e["session"].as_str() == Some(SESSION)
        }),
        "once zmx lists the session nothing ends it: {:?}",
        kinds(&journal)
    );
}

#[tokio::test]
async fn a_hand_killed_drawn_session_is_ended_on_the_next_poll() {
    let dir = crate::testutil::unique_dir("cascade-hand-kill");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .unwrap();
    let screen = close_log();
    let daemon = build(
        &dir,
        journal.clone(),
        screen.clone(),
        vec![tab_session(SESSION)],
    )
    .await;
    let token = daemon.registry.launch(SESSION).await.unwrap();
    daemon
        .registry
        .bind_launch(token, SESSION, ScreenId(5))
        .await;
    daemon.refresh_local().await.unwrap();
    *daemon.sessions.gone_after_kill.lock().unwrap() = true;
    daemon.refresh_local().await.unwrap();
    journal.flush().await.unwrap();
    assert!(
        entries(&journal).iter().any(|e| {
            e["type"].as_str() == Some("session_ended") && e["session"].as_str() == Some(SESSION)
        }),
        "the hand-killed drawn session is ended on the next poll; its launch is no longer pending: {:?}",
        kinds(&journal)
    );
    assert_eq!(
        screen.closes.lock().unwrap().as_slice(),
        &[ScreenId(5)],
        "the cascade still closes the orphaned screen"
    );
}

#[tokio::test]
async fn a_session_whose_launch_expired_without_binding_is_ended() {
    let dir = crate::testutil::unique_dir("cascade-launch-expired");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .unwrap();
    let screen = close_log();
    let daemon = build(&dir, journal.clone(), screen.clone(), vec![]).await;
    daemon.registry.launch(SESSION).await.unwrap();
    daemon.set_table(vec![]).await;
    journal.flush().await.unwrap();
    assert!(
        !entries(&journal).iter().any(|e| {
            e["type"].as_str() == Some("session_ended") && e["session"].as_str() == Some(SESSION)
        }),
        "the launch is still in flight, so the poll does not end the session: {:?}",
        kinds(&journal)
    );
    daemon
        .registry
        .sweep_at(crate::journal::now_unix_ms() + crate::registry::GRACE_SCREEN_MS + 1)
        .await;
    daemon.set_table(vec![]).await;
    journal.flush().await.unwrap();
    assert!(
        entries(&journal).iter().any(|e| {
            e["type"].as_str() == Some("session_ended") && e["session"].as_str() == Some(SESSION)
        }),
        "once the launch grace passed without a binding, the next poll ends the session: {:?}",
        kinds(&journal)
    );
}

const AUTOSTART_DIR: &str = "/home/p/x";

fn autostart_config() -> Config {
    let mut config = Config::default();
    config.workspace.autostart = vec![crate::config::AutostartTab {
        name: "editor".to_string(),
        cmd: "sh -c 'sleep 300'".into(),
    }];
    config
}

async fn autostart_rig() -> (Rig, String, String) {
    let dir = crate::testutil::unique_dir("cascade-autostart");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .unwrap();
    let screen = close_log();
    let daemon = build_with_config(
        &dir,
        journal.clone(),
        screen.clone(),
        vec![],
        autostart_config(),
    )
    .await;
    let workspace = naming::workspace_name(std::path::Path::new(AUTOSTART_DIR));
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some(AUTOSTART_DIR.to_string()),
            cmd: vec![],
            attach: false,
            mode: None,
            reopen: false,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let tab = format!("{workspace}:editor");
    (
        Rig {
            daemon,
            journal,
            screen,
        },
        workspace,
        tab,
    )
}

fn launched_token(journal: &crate::journal::Journal, session: &str) -> crate::token::Token {
    entries(journal)
        .iter()
        .find(|e| {
            e["type"].as_str() == Some("launch_registered")
                && e["session"].as_str() == Some(session)
        })
        .and_then(|e| e["token"].as_str())
        .and_then(crate::token::Token::from_hex)
        .unwrap_or_else(|| panic!("no launch_registered for {session}: {:?}", kinds(journal)))
}

#[tokio::test]
async fn an_autostart_open_registers_the_launch_under_the_tab_session() {
    let (rig, workspace, tab) = autostart_rig().await;
    rig.journal.flush().await.unwrap();
    let all = entries(&rig.journal);
    let named = |kind: &str, name: &str| {
        all.iter()
            .any(|e| e["type"].as_str() == Some(kind) && e["session"].as_str() == Some(name))
    };
    assert!(
        named("launch_registered", &tab),
        "the launch is registered under the tab session: {:?}",
        kinds(&rig.journal)
    );
    assert!(
        named("session_opened", &tab),
        "the tab session is journaled opened: {:?}",
        kinds(&rig.journal)
    );
    assert!(
        !named("launch_registered", &workspace),
        "no launch is registered under the workspace name: {:?}",
        kinds(&rig.journal)
    );
    assert!(
        !named("session_opened", &workspace),
        "no phantom workspace session is journaled: {:?}",
        kinds(&rig.journal)
    );
    assert_eq!(
        rig.daemon
            .journal
            .as_ref()
            .unwrap()
            .query_sessions()
            .await
            .unwrap(),
        std::collections::BTreeSet::from([tab.clone()]),
        "only the tab session is journal-expected"
    );
    assert!(
        rig.daemon.registry.launch_pending(&tab).await,
        "the tab launch is still inside its grace"
    );
    assert!(!rig.daemon.registry.launch_pending(&workspace).await);
}

#[tokio::test]
async fn an_autostart_tab_survives_the_poll_before_zmx_lists_it() {
    let (rig, _workspace, tab) = autostart_rig().await;
    rig.daemon.set_table(vec![]).await;
    rig.journal.flush().await.unwrap();
    assert!(
        !entries(&rig.journal).iter().any(|e| {
            e["type"].as_str() == Some("session_ended")
                && e["session"].as_str() == Some(tab.as_str())
        }),
        "the poll before zmx lists the tab must not end it while its launch is in flight: {:?}",
        kinds(&rig.journal)
    );
    rig.daemon.set_table(vec![tab_session(&tab)]).await;
    rig.journal.flush().await.unwrap();
    assert!(
        !entries(&rig.journal)
            .iter()
            .any(|e| e["type"].as_str() == Some("session_ended")),
        "once zmx lists the tab nothing ends it: {:?}",
        kinds(&rig.journal)
    );
}

#[tokio::test]
async fn a_bound_autostart_tab_keeps_its_screen_and_is_not_ended() {
    let (rig, workspace, tab) = autostart_rig().await;
    rig.journal.flush().await.unwrap();
    let token = launched_token(&rig.journal, &tab);
    let wanted = rig.daemon.registry.unbound_launches().await;
    assert!(
        wanted.iter().any(|(t, s)| *t == token && *s == tab),
        "the correlator offers the tab session for the marker: {wanted:?}"
    );
    rig.daemon
        .registry
        .bind_launch(token, &tab, ScreenId(7))
        .await;
    assert_eq!(
        rig.daemon.registry.focus_query(&tab).await.unwrap(),
        FocusDecision::FocusScreen(ScreenId(7)),
        "the correlator binds the window to the tab session"
    );
    rig.daemon.set_table(vec![tab_session(&tab)]).await;
    rig.journal.flush().await.unwrap();
    assert!(
        !entries(&rig.journal).iter().any(|e| {
            e["type"].as_str() == Some("session_ended")
                && (e["session"].as_str() == Some(tab.as_str())
                    || e["session"].as_str() == Some(workspace.as_str()))
        }),
        "neither the tab nor a phantom workspace session is ended after the binding: {:?}",
        kinds(&rig.journal)
    );
    assert!(
        rig.screen.closes.lock().unwrap().is_empty(),
        "the cascade never closes the drawn window: {:?}",
        rig.screen.closes.lock().unwrap()
    );
}

#[tokio::test]
async fn a_hand_killed_autostart_tab_is_ended_and_its_screen_closed() {
    let (rig, _workspace, tab) = autostart_rig().await;
    rig.journal.flush().await.unwrap();
    let token = launched_token(&rig.journal, &tab);
    rig.daemon
        .registry
        .bind_launch(token, &tab, ScreenId(7))
        .await;
    rig.daemon.set_table(vec![tab_session(&tab)]).await;
    *rig.daemon.sessions.gone_after_kill.lock().unwrap() = true;
    rig.daemon.refresh_local().await.unwrap();
    rig.journal.flush().await.unwrap();
    assert!(
        entries(&rig.journal).iter().any(|e| {
            e["type"].as_str() == Some("session_ended")
                && e["session"].as_str() == Some(tab.as_str())
        }),
        "the hand-killed tab is ended on the next poll: {:?}",
        kinds(&rig.journal)
    );
    assert_eq!(
        rig.screen.closes.lock().unwrap().as_slice(),
        &[ScreenId(7)],
        "the cascade still closes the orphaned screen"
    );
}
