use crate::server::*;
use crate::testutil::*;
use std::sync::Arc;

fn entries(journal: &crate::journal::Journal) -> Vec<serde_json::Value> {
    den_journal::read_journal(journal.path()).unwrap().entries
}

fn kinds(journal: &crate::journal::Journal) -> Vec<String> {
    entries(journal)
        .iter()
        .map(|e| e["type"].as_str().unwrap_or("").to_string())
        .collect()
}

#[tokio::test]
async fn a_no_op_poll_appends_nothing() {
    let table = vec![tab_session("abcd1234-den:vibe")];
    let (daemon, journal) = journaled_daemon(table.clone()).await;
    daemon.set_table(table.clone()).await;
    journal.flush().await.unwrap();
    let after_first = entries(&journal);
    assert_eq!(
        kinds(&journal),
        vec!["session_opened"],
        "the first poll adopts the unknown name"
    );
    let opened = &after_first[0];
    assert_eq!(opened["session"].as_str(), Some("abcd1234-den:vibe"));
    assert_eq!(opened["origin"].as_str(), Some("observed"));
    assert_eq!(opened["kind"].as_str(), Some("tool"));
    assert_eq!(
        opened["labels"]["kind"].as_str(),
        Some("tool"),
        "the labels are recorded as observed"
    );

    daemon.set_table(table.clone()).await;
    daemon.set_table(table).await;
    journal.flush().await.unwrap();
    assert_eq!(
        entries(&journal).len(),
        after_first.len(),
        "a poll that changes nothing appends nothing: {:?}",
        kinds(&journal)
    );
}

#[tokio::test]
async fn a_gone_name_is_ended_and_a_returned_name_is_adopted_again() {
    let (daemon, journal) = journaled_daemon(vec![]).await;
    daemon
        .set_table(vec![tab_session("aaaa1111-den:vibe")])
        .await;
    daemon.set_table(vec![]).await;
    journal.flush().await.unwrap();
    let entries = entries(&journal);
    assert_eq!(
        kinds(&journal),
        vec!["session_opened", "session_ended"],
        "got {:?}",
        kinds(&journal)
    );
    assert_eq!(entries[1]["session"].as_str(), Some("aaaa1111-den:vibe"));
    assert_eq!(entries[1]["origin"].as_str(), Some("observed-gone"));

    daemon
        .set_table(vec![tab_session("aaaa1111-den:vibe")])
        .await;
    journal.flush().await.unwrap();
    assert_eq!(
        kinds(&journal),
        vec!["session_opened", "session_ended", "session_opened"],
        "a name the journal no longer expects is adopted again"
    );
}

#[tokio::test]
async fn an_out_of_order_observation_is_discarded() {
    let (daemon, journal) = journaled_daemon(vec![]).await;
    let older = std::time::Instant::now();
    let newer = older + std::time::Duration::from_secs(5);
    daemon
        .set_listed_table(vec![tab_session("aaaa1111-den:vibe")], newer)
        .await;
    daemon.set_listed_table(vec![], older).await;
    journal.flush().await.unwrap();
    assert_eq!(
        kinds(&journal),
        vec!["session_opened"],
        "the older empty listing must not end the session: {:?}",
        kinds(&journal)
    );
    assert_eq!(daemon.discarded_observations().await, 1);

    daemon
        .set_listed_table(vec![], newer + std::time::Duration::from_secs(5))
        .await;
    journal.flush().await.unwrap();
    assert_eq!(
        kinds(&journal),
        vec!["session_opened", "session_ended"],
        "a newer listing still ends the session"
    );
    assert_eq!(daemon.discarded_observations().await, 1);
}

#[tokio::test]
async fn an_older_listing_changes_nothing_for_the_request_paths() {
    let (daemon, journal) = journaled_daemon(vec![]).await;
    let older = std::time::Instant::now();
    let newer = older + std::time::Duration::from_secs(5);
    daemon
        .set_listed_table(vec![tab_session("aaaa1111-den:vibe")], newer)
        .await;
    daemon.set_listed_table(vec![], older).await;
    journal.flush().await.unwrap();
    assert_eq!(
        kinds(&journal),
        vec!["session_opened"],
        "the older empty listing is discarded whole: {:?}",
        kinds(&journal)
    );
    assert_eq!(daemon.discarded_observations().await, 1);
    assert!(
        daemon.exists("aaaa1111-den:vibe").await,
        "the table kept the newer listing"
    );
    let target = daemon
        .resolve("aaaa1111-den:vibe")
        .await
        .expect("the request path still resolves");
    assert_eq!(target.address(), "aaaa1111-den:vibe");
    assert_eq!(
        *daemon.sessions.lists.lock().unwrap(),
        0,
        "no listing ran for the resolve"
    );
}

#[tokio::test]
async fn a_host_poll_failure_appends_an_observation_only_on_transition() {
    let (daemon, journal) = journaled_daemon(vec![]).await;
    daemon
        .host_poll_ok(
            "testhost",
            vec![session("abcd1234-den", 1)],
            std::time::Instant::now(),
        )
        .await;
    journal.flush().await.unwrap();
    assert_eq!(
        kinds(&journal),
        vec!["session_opened"],
        "the first healthy poll adopts the host session and records no observation: {:?}",
        kinds(&journal)
    );
    assert_eq!(
        entries(&journal)[0]["session"].as_str(),
        Some("testhost/abcd1234-den"),
        "host sessions are addressed host/name"
    );

    daemon.host_poll_failed("testhost", "connection timed out");
    daemon.host_poll_failed("testhost", "connection timed out");
    journal.flush().await.unwrap();
    let observations: Vec<serde_json::Value> = entries(&journal)
        .into_iter()
        .filter(|e| e["type"].as_str() == Some("observation"))
        .collect();
    assert_eq!(
        observations.len(),
        1,
        "the transition is recorded once, not every poll: {observations:?}"
    );
    assert_eq!(observations[0]["channel"].as_str(), Some("testhost"));
    assert_eq!(observations[0]["reachable"].as_bool(), Some(false));
    assert_eq!(
        observations[0]["error"].as_str(),
        Some("connection timed out")
    );
    assert_eq!(
        daemon
            .table
            .with(|t| t.host_table("testhost").map(Vec::len))
            .await,
        Some(1),
        "the last-known table survives the failed polls"
    );

    daemon
        .host_poll_ok(
            "testhost",
            vec![session("abcd1234-den", 1)],
            std::time::Instant::now(),
        )
        .await;
    daemon.host_poll_failed("testhost", "gone again");
    journal.flush().await.unwrap();
    let observations: Vec<serde_json::Value> = entries(&journal)
        .into_iter()
        .filter(|e| e["type"].as_str() == Some("observation"))
        .collect();
    assert_eq!(observations.len(), 3, "got {observations:?}");
    assert_eq!(observations[1]["reachable"].as_bool(), Some(true));
    assert_eq!(observations[2]["reachable"].as_bool(), Some(false));
    assert_eq!(
        kinds(&journal)
            .iter()
            .filter(|k| k.as_str() == "session_opened")
            .count(),
        1,
        "the unchanged host listing is not adopted twice: {:?}",
        kinds(&journal)
    );
}

#[tokio::test]
async fn a_restart_replays_the_expected_sessions_instead_of_readopting() {
    let dir = crate::testutil::unique_dir("reconcile-restart");
    let table = vec![tab_session("abcd1234-den:vibe")];
    let (daemon, journal) = journaled_daemon_in(&dir, table.clone()).await;
    daemon.set_table(table.clone()).await;
    journal.flush().await.unwrap();
    drop(daemon);
    drop(journal);

    let (daemon, journal) = journaled_daemon_in(&dir, table.clone()).await;
    daemon.set_table(table.clone()).await;
    journal.flush().await.unwrap();
    assert_eq!(
        kinds(&journal),
        vec!["session_opened"],
        "the replayed session set already expects the listed name: {:?}",
        kinds(&journal)
    );

    daemon.set_table(vec![]).await;
    journal.flush().await.unwrap();
    assert_eq!(
        kinds(&journal),
        vec!["session_opened", "session_ended"],
        "a name the journal expects but the listing lacks is ended: {:?}",
        kinds(&journal)
    );
}

#[tokio::test]
async fn a_host_listing_diff_appends_only_the_difference() {
    let (daemon, journal) = journaled_daemon(vec![]).await;
    daemon
        .host_poll_ok(
            "testhost",
            vec![session("aaaa1111-den", 1), session("bbbb2222-den", 0)],
            std::time::Instant::now(),
        )
        .await;
    daemon
        .host_poll_ok(
            "testhost",
            vec![session("bbbb2222-den", 0), session("cccc3333-den", 2)],
            std::time::Instant::now(),
        )
        .await;
    journal.flush().await.unwrap();
    let entries = entries(&journal);
    let sessions: Vec<(&str, &str)> = entries
        .iter()
        .filter(|e| {
            e["type"].as_str() == Some("session_opened")
                || e["type"].as_str() == Some("session_ended")
        })
        .map(|e| {
            (
                e["type"].as_str().unwrap_or(""),
                e["session"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(
        sessions,
        vec![
            ("session_opened", "testhost/aaaa1111-den"),
            ("session_opened", "testhost/bbbb2222-den"),
            ("session_ended", "testhost/aaaa1111-den"),
            ("session_opened", "testhost/cccc3333-den"),
        ],
        "only the difference is appended, ended before opened: {sessions:?}"
    );
    assert_eq!(
        entries
            .iter()
            .filter(|e| e["type"].as_str() == Some("session_ended"))
            .count(),
        1
    );
    assert_eq!(
        entries[2]["origin"].as_str(),
        Some("observed-gone"),
        "got {:?}",
        entries[2]
    );
}

fn den_window(id: u64, class: &str) -> crate::registry::ScreenInfo {
    crate::registry::ScreenInfo {
        id: ScreenId(id),
        title: "den".to_string(),
        app_id: Some(class.to_string()),
        compositor_workspace: None,
        focused: false,
        pid: Some(1000),
    }
}

#[tokio::test]
async fn adopt_orphaned_windows_returns_zero_on_headless() {
    let daemon = headless_daemon(vec![tab_session("abcd1234-den:vibe")]).await;
    let adopted = daemon.adopt_orphaned_windows().await;
    assert_eq!(adopted, 0, "headless cannot adopt windows");
    assert!(daemon.adopt_owner_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn adopt_orphaned_windows_returns_zero_without_den_windows() {
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![crate::registry::ScreenInfo {
            id: ScreenId(1),
            title: "terminal".to_string(),
            app_id: Some("com.mitchellh.ghostty".to_string()),
            compositor_workspace: None,
            focused: false,
            pid: Some(1000),
        }]),
        on_focus: Box::new(|_| {}),
    });
    let daemon = daemon_with_screen(vec![tab_session("abcd1234-den:vibe")], screen).await;
    let adopted = daemon.adopt_orphaned_windows().await;
    assert_eq!(adopted, 0, "no den.s* windows means nothing to adopt");
    assert!(daemon.adopt_owner_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn adopt_orphaned_windows_returns_zero_without_matching_sessions() {
    let class = crate::naming::screen_class("abcd1234-den");
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![den_window(1, &class)]),
        on_focus: Box::new(|_| {}),
    });
    let daemon = daemon_with_screen(vec![tab_session("bbbb2222-other:vibe")], screen).await;
    let adopted = daemon.adopt_orphaned_windows().await;
    assert_eq!(adopted, 0, "no session matches the window's class");
    assert!(daemon.adopt_owner_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn adopt_orphaned_windows_calls_ensure_owner_for_matching_sessions() {
    let class = crate::naming::screen_class("abcd1234-den:vibe");
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![den_window(1, &class)]),
        on_focus: Box::new(|_| {}),
    });
    let daemon = daemon_with_screen(
        vec![
            tab_session("abcd1234-den:vibe"),
            tab_session("abcd1234-den:shell"),
            tab_session("bbbb2222-other:neovim"),
        ],
        screen,
    )
    .await;
    let adopted = daemon.adopt_orphaned_windows().await;
    // FakeSessions always reports the name as owned, so no spawn happens.
    // But ensure_screen_owner must have been called for both matching sessions.
    let calls = daemon.adopt_owner_calls.lock().unwrap();
    assert_eq!(calls.len(), 2, "both tabs of the workspace share the class");
    assert!(calls.iter().all(|c| c == &class));
    assert_eq!(adopted, 0, "name already owned means no spawn");
}

#[tokio::test]
async fn adopt_orphaned_windows_ignores_non_den_windows() {
    let class = crate::naming::screen_class("abcd1234-den:vibe");
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![
            den_window(1, &class),
            crate::registry::ScreenInfo {
                id: ScreenId(2),
                title: "browser".to_string(),
                app_id: Some("librewolf".to_string()),
                compositor_workspace: None,
                focused: false,
                pid: Some(2000),
            },
            crate::registry::ScreenInfo {
                id: ScreenId(3),
                title: "terminal".to_string(),
                app_id: Some("com.mitchellh.ghostty".to_string()),
                compositor_workspace: None,
                focused: false,
                pid: Some(3000),
            },
        ]),
        on_focus: Box::new(|_| {}),
    });
    let daemon = daemon_with_screen(vec![tab_session("abcd1234-den:vibe")], screen).await;
    let _ = daemon.adopt_orphaned_windows().await;
    let calls = daemon.adopt_owner_calls.lock().unwrap();
    assert_eq!(calls.len(), 1, "only the den.s* window is considered");
    assert_eq!(calls[0], class);
}
