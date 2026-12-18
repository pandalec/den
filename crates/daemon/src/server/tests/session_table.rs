use crate::server::*;
use crate::testutil::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_host_poll_keeps_the_table_and_reports_the_host() {
    let daemon = remote_daemon(vec![]).await;
    daemon
        .host_poll_ok(
            "testhost",
            vec![session("abcd1234-den", 1)],
            std::time::Instant::now(),
        )
        .await;
    daemon.host_poll_failed("testhost", "connection timed out");
    daemon.host_poll_failed("testhost", "connection timed out");
    assert_eq!(
        daemon
            .table
            .with(|t| t.host_table("testhost").map(Vec::len))
            .await,
        Some(1),
        "sessions survive a failed poll"
    );
    let Reply::Ok(value) = ask(&daemon, Request::DaemonStatus).await else {
        panic!("expected ok");
    };
    let status: DaemonStatusInfo = serde_json::from_value(value).unwrap();
    let host = status
        .hosts
        .iter()
        .find(|h| h.host == "testhost")
        .expect("testhost is reported");
    assert!(!host.reachable);
    assert!(host.last_ok_unix.is_some());
    assert_eq!(host.error.as_deref(), Some("connection timed out"));
    daemon
        .host_poll_ok("testhost", vec![], std::time::Instant::now())
        .await;
    let Reply::Ok(value) = ask(&daemon, Request::DaemonStatus).await else {
        panic!("expected ok");
    };
    let status: DaemonStatusInfo = serde_json::from_value(value).unwrap();
    assert!(status.hosts[0].reachable);
    assert_eq!(status.hosts[0].error, None);
}

#[tokio::test]
async fn set_host_table_publishes_remote_address_events() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    daemon
        .set_host_table("testhost", vec![session("abcd1234-den", 1)])
        .await;
    daemon
        .set_host_table("testhost", vec![session("abcd1234-den", 2)])
        .await;
    daemon.set_host_table("testhost", vec![]).await;
    let events = daemon.bus.subscribe(Some(0));
    let sessions: Vec<String> = events
        .replay
        .iter()
        .map(|e| match e {
            Event::SessionUpdated { session, .. } | Event::SessionEnded { session, .. } => {
                session.clone()
            }
            _ => "-".to_string(),
        })
        .collect();
    assert_eq!(
        sessions,
        vec![
            "testhost/abcd1234-den".to_string(),
            "testhost/abcd1234-den".to_string(),
            "testhost/abcd1234-den".to_string()
        ]
    );
    assert!(matches!(events.replay[2], Event::SessionEnded { .. }));
}

#[tokio::test]
async fn set_table_publishes_session_lifecycle_events() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let sub = daemon.bus.subscribe(None);
    assert!(sub.replay.is_empty());

    daemon.set_table(vec![session("abcd1234-den", 0)]).await;
    daemon.set_table(vec![session("abcd1234-den", 1)]).await;
    daemon.set_table(vec![session("abcd1234-den", 1)]).await;
    daemon.set_table(vec![]).await;

    let events = daemon.bus.subscribe(Some(0));
    let kinds: Vec<&str> = events
        .replay
        .iter()
        .map(|e| match e {
            Event::SessionUpdated { session, .. } => {
                assert_eq!(session, "abcd1234-den");
                "updated"
            }
            Event::SessionEnded { session, .. } => {
                assert_eq!(session, "abcd1234-den");
                "ended"
            }
            other => panic!("unexpected event {other:?}"),
        })
        .collect();
    assert_eq!(kinds, vec!["updated", "updated", "ended"]);
    let seqs: Vec<u64> = events.replay.iter().map(Event::seq).collect();
    assert_eq!(seqs, vec![1, 2, 3]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_table_cannot_queue_unbounded_auto_restores() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let mut rx = daemon.restores.take_worker().expect("worker not started");
    let hostile: Vec<ZmxSession> = (0..50)
        .map(|i| {
            let mut s = session(&format!("abcd{i:04}-den"), 1);
            s.labels.insert("kind".to_string(), "project".to_string());
            s
        })
        .collect();
    daemon.set_host_table("box", hostile).await;
    let mut queued = 0;
    while rx.try_recv().is_ok() {
        queued += 1;
    }
    assert_eq!(queued, MAX_AUTO_RESTORES_PER_POLL);
}

#[tokio::test]
async fn set_host_table_publishes_only_real_changes() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    daemon
        .set_host_table("box", vec![session("abcd1234-den", 0)])
        .await;
    daemon
        .set_host_table("box", vec![session("abcd1234-den", 0)])
        .await;
    daemon.set_host_table("box", vec![]).await;
    let events = daemon.bus.subscribe(Some(0));
    let names: Vec<String> = events
        .replay
        .iter()
        .map(|e| match e {
            Event::SessionUpdated { session, .. } => format!("updated {session}"),
            Event::SessionEnded { session, .. } => format!("ended {session}"),
            other => panic!("unexpected event {other:?}"),
        })
        .collect();
    assert_eq!(
        names,
        vec!["updated box/abcd1234-den", "ended box/abcd1234-den"]
    );
}
