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
    screen: Arc<FakeScreen>,
) -> (Arc<Daemon<FakeSessions>>, crate::journal::Journal) {
    daemon_in_listed(dir, screen, vec![]).await
}

async fn daemon_in_listed(
    dir: &Path,
    screen: Arc<FakeScreen>,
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

#[tokio::test]
async fn marker_and_pid_bridge_binds_a_plain_title() {
    let dir = crate::testutil::unique_dir("correlate");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let screen = screen_with(100, 7);
    let (daemon, journal) = daemon_in(&dir, screen).await;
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
    let read = den_protocol::journal::read_journal(journal.path()).unwrap();
    assert!(
        read.entries
            .iter()
            .any(|e| e["type"].as_str() == Some("screen_bound") && e["screen"].as_u64() == Some(7)),
        "the bind reached the journal: {read:?}"
    );
}

#[tokio::test]
async fn a_process_without_the_marker_is_never_bound() {
    let dir = crate::testutil::unique_dir("correlate");
    let proc = dir.join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let screen = screen_with(100, 7);
    let (daemon, _journal) = daemon_in(&dir, screen).await;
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
    let (daemon, _journal) = daemon_in(&dir, screen).await;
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
    let (daemon, journal) = daemon_in(&dir, screen.clone()).await;
    let token = daemon.registry.launch(SESSION).await.unwrap();
    proc_tree_entry(&proc, 100, 1, &["ghostty"], &[]);
    marker(&proc, 101, 100, &token);
    journal.flush().await.unwrap();
    drop(daemon);
    drop(journal);

    let (daemon, _journal) = daemon_in(&dir, screen).await;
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
    let (daemon, _journal) = daemon_in(&dir, screen).await;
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
    let read = den_protocol::journal::read_journal(journal.path()).unwrap();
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
async fn two_workspaces_sharing_one_pid_bind_to_their_own_windows() {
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
