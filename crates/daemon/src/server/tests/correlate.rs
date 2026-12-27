use crate::server::*;
use crate::testutil::*;
use std::path::Path;
use std::sync::Arc;

const SESSION: &str = "abcd1234-den";

fn screen_with(pid: i32, id: u64) -> Arc<FakeScreen> {
    Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![crate::registry::ScreenInfo {
            id: ScreenId(id),
            title: "proj".to_string(),
            app_id: Some("ghostty".to_string()),
            compositor_workspace: None,
            focused: false,
            pid: Some(pid),
        }]),
        on_focus: Box::new(|_| {}),
    })
}

async fn daemon_in(
    dir: &Path,
    screen: Arc<dyn crate::screen::Screen>,
) -> (Arc<Daemon<FakeSessions>>, crate::journal::Journal) {
    daemon_in_listed(dir, screen, vec![]).await
}

async fn daemon_in_listed(
    dir: &Path,
    screen: Arc<dyn crate::screen::Screen>,
    table: Vec<ZmxSession>,
) -> (Arc<Daemon<FakeSessions>>, crate::journal::Journal) {
    std::fs::create_dir_all(dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .expect("the journal starts");
    let registry = RegistryActor::start(journal.clone(), EventBus::default()).await;
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(Daemon::new(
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
    ));
    (daemon, journal)
}

fn marker(root: &Path, pid: u32, ppid: u32, token: &crate::token::Token) {
    proc_tree_entry(
        root,
        pid,
        ppid,
        &["zmx", "attach", SESSION],
        &[&format!("DEN_LAUNCH={token}")],
    );
}

struct RemovingScreen {
    daemon: Mutex<Option<Arc<Daemon<FakeSessions>>>>,
    snapshots: Mutex<usize>,
}

impl RemovingScreen {
    fn new() -> Self {
        Self {
            daemon: Mutex::new(None),
            snapshots: Mutex::new(0),
        }
    }

    fn info() -> crate::registry::ScreenInfo {
        crate::registry::ScreenInfo {
            id: ScreenId(7),
            title: "proj".to_string(),
            app_id: Some("ghostty".to_string()),
            compositor_workspace: None,
            focused: false,
            pid: Some(100),
        }
    }
}

#[async_trait::async_trait]
impl crate::screen::Screen for RemovingScreen {
    fn backend(&self) -> &'static str {
        "fake"
    }

    async fn snapshot(
        &self,
    ) -> Result<Vec<crate::registry::ScreenInfo>, crate::screen::ScreenError> {
        let daemon = {
            let mut snapshots = self.snapshots.lock().unwrap();
            *snapshots += 1;
            if *snapshots != 2 {
                return Ok(vec![Self::info()]);
            }
            self.daemon.lock().unwrap().clone().unwrap()
        };
        daemon.set_table(vec![]).await;
        Ok(vec![Self::info()])
    }

    async fn focus(&self, _id: ScreenId) -> Result<(), crate::screen::ScreenError> {
        Ok(())
    }

    async fn event_loop(
        &self,
        _tx: tokio::sync::mpsc::Sender<ScreenEvent>,
    ) -> Result<(), crate::screen::ScreenError> {
        Err(crate::screen::ScreenError::Unavailable(
            "fake screen has no event loop".into(),
        ))
    }
}

#[tokio::test]
async fn marker_and_pid_bridge_binds_a_plain_title() {
    let dir = crate::testutil::unique_dir("correlate");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let screen = screen_with(100, 7);
    let (daemon, journal) = daemon_in_listed(&dir, screen, vec![session(SESSION, 1)]).await;
    let token = daemon.registry.launch(SESSION).await.unwrap();
    proc_tree_entry(&proc, 100, 1, &["ghostty"], &[]);
    proc_tree_entry(&proc, 101, 100, &["fish"], &[]);
    marker(&proc, 102, 101, &token);

    let bound = daemon.correlate_launches_in(&proc).await;
    assert_eq!(bound, 1, "the marker walks up to the window's pid");
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::FocusScreen(ScreenId(7)),
        "the plain title played no part in the binding"
    );
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    assert!(
        read.entries
            .iter()
            .any(|e| e["type"].as_str() == Some("screen_bound") && e["screen"].as_u64() == Some(7)),
        "the bind reached the journal: {read:?}"
    );
}

#[tokio::test]
async fn a_marker_waits_for_a_listing_before_binding() {
    let dir = crate::testutil::unique_dir("correlate-unlisted-marker");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let screen = screen_with(100, 7);
    let (daemon, journal) = daemon_in_listed(&dir, screen, vec![]).await;
    let token = daemon.registry.launch(SESSION).await.unwrap();
    proc_tree_entry(&proc, 100, 1, &["ghostty"], &[]);
    marker(&proc, 101, 100, &token);

    let bound = daemon.correlate_launches_in(&proc).await;
    daemon.set_table(vec![]).await;
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    assert_eq!(bound, 0, "an unlisted marker must not bind the screen");
    assert!(
        !read
            .entries
            .iter()
            .any(|e| e["type"].as_str() == Some("session_ended")),
        "the stale empty listing must not end the pending launch: {read:?}"
    );
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::Reattach
    );

    daemon.set_table(vec![session(SESSION, 1)]).await;
    assert_eq!(daemon.correlate_launches_in(&proc).await, 1);
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::FocusScreen(ScreenId(7))
    );
}

#[tokio::test]
async fn a_listing_removed_during_the_scan_cannot_bind() {
    let dir = crate::testutil::unique_dir("correlate-listing-removed");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let screen = Arc::new(RemovingScreen::new());
    let (daemon, journal) = daemon_in_listed(&dir, screen.clone(), vec![session(SESSION, 1)]).await;
    *screen.daemon.lock().unwrap() = Some(daemon.clone());
    let token = daemon.registry.launch(SESSION).await.unwrap();
    proc_tree_entry(&proc, 100, 1, &["ghostty"], &[]);
    marker(&proc, 101, 100, &token);

    assert_eq!(daemon.correlate_launches_in(&proc).await, 0);
    assert_eq!(*screen.snapshots.lock().unwrap(), 2);
    assert!(daemon.table.with(|table| table.local.is_empty()).await);
    daemon.set_table(vec![]).await;
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    assert!(
        !read
            .entries
            .iter()
            .any(|e| e["type"].as_str() == Some("session_ended")),
        "the launch must remain pending after the listing disappears: {read:?}"
    );
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::Reattach
    );
}

#[tokio::test]
async fn a_process_without_the_marker_is_never_bound() {
    let dir = crate::testutil::unique_dir("correlate");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let screen = screen_with(100, 7);
    let (daemon, _journal) = daemon_in_listed(&dir, screen, vec![session(SESSION, 1)]).await;
    daemon.registry.launch(SESSION).await.unwrap();
    proc_tree_entry(&proc, 100, 1, &["ghostty"], &[]);
    proc_tree_entry(&proc, 101, 100, &["zmx"], &["DEN_SESSION=abcd1234-den"]);

    assert_eq!(daemon.correlate_launches_in(&proc).await, 0);
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::Reattach
    );
}

#[tokio::test]
async fn a_relaunch_supersedes_the_abandoned_marker() {
    let dir = crate::testutil::unique_dir("correlate");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let screen = screen_with(100, 7);
    let (daemon, _journal) = daemon_in_listed(&dir, screen, vec![session(SESSION, 1)]).await;
    let stale = daemon.registry.launch(SESSION).await.unwrap();
    let fresh = daemon.registry.launch(SESSION).await.unwrap();
    proc_tree_entry(&proc, 100, 1, &["ghostty"], &[]);
    marker(&proc, 101, 100, &stale);

    assert_eq!(
        daemon.correlate_launches_in(&proc).await,
        0,
        "the abandoned launch's marker must not bind"
    );
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::Reattach
    );

    marker(&proc, 102, 100, &fresh);
    assert_eq!(daemon.correlate_launches_in(&proc).await, 1);
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::FocusScreen(ScreenId(7))
    );
    assert_eq!(
        daemon.correlate_launches_in(&proc).await,
        0,
        "a bound launch leaves the wanted set"
    );
}

#[tokio::test]
async fn a_restart_re_correlates_from_the_marker() {
    let dir = crate::testutil::unique_dir("correlate-restart");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let screen = screen_with(100, 7);
    let (daemon, journal) = daemon_in_listed(&dir, screen.clone(), vec![session(SESSION, 1)]).await;
    let token = daemon.registry.launch(SESSION).await.unwrap();
    proc_tree_entry(&proc, 100, 1, &["ghostty"], &[]);
    marker(&proc, 101, 100, &token);
    journal.flush().await.unwrap();
    drop(daemon);
    drop(journal);

    let (daemon, _journal) = daemon_in_listed(&dir, screen, vec![session(SESSION, 1)]).await;
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::Reattach,
        "no screen_bound was journaled before the restart"
    );
    assert_eq!(
        daemon.correlate_launches_in(&proc).await,
        1,
        "the replayed launch re-binds from the marker scan"
    );
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::FocusScreen(ScreenId(7))
    );
}

#[tokio::test]
async fn headless_correlates_nothing() {
    let dir = crate::testutil::unique_dir("correlate-headless");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let daemon = headless_daemon(vec![]).await;
    let token = daemon.registry.launch(SESSION).await.unwrap();
    proc_tree_entry(&proc, 100, 1, &["ghostty"], &[]);
    marker(&proc, 101, 100, &token);

    assert_eq!(daemon.correlate_launches_in(&proc).await, 0);
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::Reattach
    );
}

#[tokio::test]
async fn empty_scans_back_off_until_the_wanted_set_changes() {
    let dir = crate::testutil::unique_dir("correlate-backoff");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let screen = screen_with(100, 7);
    let (daemon, _journal) = daemon_in_listed(
        &dir,
        screen,
        vec![session(SESSION, 1), session("abcd1234-den:other", 1)],
    )
    .await;
    let token = daemon.registry.launch(SESSION).await.unwrap();
    proc_tree_entry(&proc, 100, 1, &["ghostty"], &[]);

    assert_eq!(daemon.correlate_launches_in(&proc).await, 0);
    assert_eq!(
        daemon.correlate_launches_in(&proc).await,
        0,
        "the second empty scan starts the backoff"
    );
    marker(&proc, 101, 100, &token);
    assert_eq!(
        daemon.correlate_launches_in(&proc).await,
        0,
        "the empty scan backs off: the fresh marker is not seen yet"
    );
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::Reattach,
        "the skipped scan bound nothing"
    );

    let other = daemon.registry.launch("abcd1234-den:other").await.unwrap();
    marker(&proc, 102, 100, &other);
    assert_eq!(
        daemon.correlate_launches_in(&proc).await,
        2,
        "a changed wanted set scans at once"
    );
}

fn screen_with_class(id: u64, pid: i32, class: &str) -> Arc<FakeScreen> {
    Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![crate::registry::ScreenInfo {
            id: ScreenId(id),
            title: "proj".to_string(),
            app_id: Some(class.to_string()),
            compositor_workspace: None,
            focused: false,
            pid: Some(pid),
        }]),
        on_focus: Box::new(|_| {}),
    })
}

#[tokio::test]
async fn the_class_app_id_binds_without_any_marker() {
    let dir = crate::testutil::unique_dir("correlate-appid");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let screen = screen_with_class(9, 100, &crate::naming::screen_class(SESSION));
    let (daemon, journal) = daemon_in_listed(&dir, screen, vec![session(SESSION, 1)]).await;
    daemon.registry.launch(SESSION).await.unwrap();

    assert_eq!(
        daemon.correlate_launches_in(&proc).await,
        1,
        "the app id alone binds, no marker process exists"
    );
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::FocusScreen(ScreenId(9))
    );
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    assert!(
        read.entries
            .iter()
            .any(|e| e["type"].as_str() == Some("screen_bound") && e["screen"].as_u64() == Some(9)),
        "the bind reached the journal: {read:?}"
    );
}

#[tokio::test]
async fn a_foreign_app_id_never_binds() {
    let dir = crate::testutil::unique_dir("correlate-foreign");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let screen = screen_with(100, 7);
    let (daemon, _journal) = daemon_in_listed(&dir, screen, vec![session(SESSION, 1)]).await;
    daemon.registry.launch(SESSION).await.unwrap();

    assert_eq!(daemon.correlate_launches_in(&proc).await, 0);
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::Reattach
    );
}

#[tokio::test]
async fn two_workspaces_sharing_one_pid_bind_to_their_own_screens() {
    let dir = crate::testutil::unique_dir("correlate-shared-pid");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let other = "bbbb2222-other";
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![
            crate::registry::ScreenInfo {
                id: ScreenId(7),
                title: "a".to_string(),
                app_id: Some(crate::naming::screen_class(SESSION)),
                compositor_workspace: None,
                focused: false,
                pid: Some(100),
            },
            crate::registry::ScreenInfo {
                id: ScreenId(8),
                title: "b".to_string(),
                app_id: Some(crate::naming::screen_class(other)),
                compositor_workspace: None,
                focused: false,
                pid: Some(100),
            },
        ]),
        on_focus: Box::new(|_| {}),
    });
    let (daemon, _journal) =
        daemon_in_listed(&dir, screen, vec![session(SESSION, 1), session(other, 1)]).await;
    daemon.registry.launch(SESSION).await.unwrap();
    daemon.registry.launch(other).await.unwrap();

    assert_eq!(daemon.correlate_launches_in(&proc).await, 2);
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::FocusScreen(ScreenId(7)),
        "the first workspace keeps its own window despite the shared pid"
    );
    assert_eq!(
        daemon.registry.focus_query(other).await.unwrap(),
        FocusDecision::FocusScreen(ScreenId(8)),
        "the second workspace binds its own window, not the first one's"
    );
}

#[tokio::test]
async fn an_app_id_bind_does_not_refresh_an_unlisted_marker() {
    let other = "bbbb2222-other";
    let dir = crate::testutil::unique_dir("correlate-mixed-listing");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![
            crate::registry::ScreenInfo {
                id: ScreenId(7),
                title: "a".to_string(),
                app_id: Some(crate::naming::screen_class(SESSION)),
                compositor_workspace: None,
                focused: false,
                pid: Some(100),
            },
            crate::registry::ScreenInfo {
                id: ScreenId(8),
                title: "b".to_string(),
                app_id: Some("ghostty".to_string()),
                compositor_workspace: None,
                focused: false,
                pid: Some(200),
            },
        ]),
        on_focus: Box::new(|_| {}),
    });
    let (daemon, _journal) = daemon_in_listed(&dir, screen, vec![session(SESSION, 1)]).await;
    daemon.registry.launch(SESSION).await.unwrap();
    let other_token = daemon.registry.launch(other).await.unwrap();
    proc_tree_entry(&proc, 100, 1, &["ghostty"], &[]);
    proc_tree_entry(&proc, 200, 1, &["ghostty"], &[]);
    proc_tree_entry(
        &proc,
        201,
        200,
        &["zmx", "attach", other],
        &[&format!("DEN_LAUNCH={other_token}")],
    );

    assert_eq!(daemon.correlate_launches_in(&proc).await, 1);
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::FocusScreen(ScreenId(7))
    );
    assert_eq!(
        daemon.registry.focus_query(other).await.unwrap(),
        FocusDecision::Reattach
    );
}

#[tokio::test]
async fn an_unlisted_session_never_binds_even_with_a_matching_app_id() {
    let dir = crate::testutil::unique_dir("correlate-unlisted");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let screen = screen_with_class(9, 100, &crate::naming::screen_class(SESSION));
    let (daemon, _journal) = daemon_in(&dir, screen).await;
    daemon.registry.launch(SESSION).await.unwrap();

    assert_eq!(
        daemon.correlate_launches_in(&proc).await,
        0,
        "the window exists but the session is not listed yet"
    );
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::Reattach
    );
}

#[tokio::test]
async fn ambiguous_app_id_matches_stay_unbound_for_the_marker_path() {
    let dir = crate::testutil::unique_dir("correlate-ambiguous-appid");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let class = crate::naming::screen_class(SESSION);
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![
            crate::registry::ScreenInfo {
                id: ScreenId(26),
                title: "a".to_string(),
                app_id: Some(class.clone()),
                compositor_workspace: None,
                focused: false,
                pid: Some(100),
            },
            crate::registry::ScreenInfo {
                id: ScreenId(27),
                title: "b".to_string(),
                app_id: Some(class.clone()),
                compositor_workspace: None,
                focused: false,
                pid: Some(101),
            },
            crate::registry::ScreenInfo {
                id: ScreenId(28),
                title: "c".to_string(),
                app_id: Some(class.clone()),
                compositor_workspace: None,
                focused: false,
                pid: Some(102),
            },
        ]),
        on_focus: Box::new(|_| {}),
    });
    let (daemon, _journal) = daemon_in_listed(&dir, screen, vec![session(SESSION, 1)]).await;
    daemon.registry.launch(SESSION).await.unwrap();

    assert_eq!(
        daemon.correlate_launches_in(&proc).await,
        0,
        "three windows share one app_id: the class is ambiguous and must not bind"
    );
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::Reattach,
        "the launch stays unbound so the DEN_LAUNCH marker path can identify the actual window"
    );
}

#[tokio::test]
async fn exactly_one_app_id_match_binds() {
    let dir = crate::testutil::unique_dir("correlate-unique-appid");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let class = crate::naming::screen_class(SESSION);
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![
            crate::registry::ScreenInfo {
                id: ScreenId(26),
                title: "a".to_string(),
                app_id: Some(class.clone()),
                compositor_workspace: None,
                focused: false,
                pid: Some(100),
            },
            crate::registry::ScreenInfo {
                id: ScreenId(27),
                title: "b".to_string(),
                app_id: Some("ghostty".to_string()),
                compositor_workspace: None,
                focused: false,
                pid: Some(101),
            },
        ]),
        on_focus: Box::new(|_| {}),
    });
    let (daemon, _journal) = daemon_in_listed(&dir, screen, vec![session(SESSION, 1)]).await;
    daemon.registry.launch(SESSION).await.unwrap();

    assert_eq!(
        daemon.correlate_launches_in(&proc).await,
        1,
        "exactly one window matches the class: the app id binds"
    );
    assert_eq!(
        daemon.registry.focus_query(SESSION).await.unwrap(),
        FocusDecision::FocusScreen(ScreenId(26))
    );
}
