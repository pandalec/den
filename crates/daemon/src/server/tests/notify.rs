use crate::server::*;
use crate::testutil::*;

/// A daemon that is a *client* screen: a host's notification for a session it
/// draws must show here, not on the host.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_notification_from_the_host_shows_on_this_screen() {
    let daemon = remote_daemon(vec![]).await;
    let notifier = Arc::new(RecordingNotifier::default());
    let daemon = Arc::new(
        Arc::try_unwrap(daemon)
            .ok()
            .expect("the daemon is not shared yet")
            .with_notifier(notifier.clone()),
    );
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::Notify {
                session: "abcd1234-den:vibe".to_string(),
                body: "build finished".to_string(),
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    crate::testutil::eventually("the notification is shown", || {
        !notifier.shown.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(
        notifier.shown.lock().unwrap().as_slice(),
        ["build finished".to_string()]
    );
}

/// A body a host could abuse: control characters are dropped and the text is
/// bounded before it reaches this machine's notifier.
#[tokio::test]
async fn a_relayed_notification_is_cleaned_before_it_is_shown() {
    let daemon = remote_daemon(vec![]).await;
    let notifier = Arc::new(RecordingNotifier::default());
    let daemon = Arc::new(
        Arc::try_unwrap(daemon)
            .ok()
            .expect("the daemon is not shared yet")
            .with_notifier(notifier.clone()),
    );
    let body = format!("a\u{7}b\u{1b}[31m {}", "x".repeat(400));
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::Notify {
                session: "abcd1234-den:vibe".to_string(),
                body,
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    crate::testutil::eventually("the notification is shown", || {
        !notifier.shown.lock().unwrap().is_empty()
    })
    .await;
    let shown = notifier.shown.lock().unwrap()[0].clone();
    assert!(!shown.chars().any(char::is_control), "{shown:?}");
    assert!(
        shown.chars().count() <= 256,
        "{} chars",
        shown.chars().count()
    );
    assert!(shown.starts_with("ab[31m"), "{shown:?}");
}

#[tokio::test]
async fn an_empty_notification_is_refused() {
    let daemon = remote_daemon(vec![]).await;
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::Notify {
                session: "abcd1234-den:vibe".to_string(),
                body: "  \u{7} ".to_string(),
            },
        )
        .await;
    assert!(reply.is_err(), "a body of control characters is no body");
}

/// A tool on the host asking for attention reaches the screen that draws its
/// session, in the shape the client understands.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_notification_of_a_viewed_session_reaches_the_screen_that_draws_it() {
    let tool = "abcd1234-den:vibe";
    let daemon = tool_daemon(
        vec![session("abcd1234-den", 1), session(tool, 1)],
        "abcd1234-den",
    )
    .await;
    let (route, seen) = fake_route("route-notify").await;
    daemon.bind_route(tool, route).await;
    Daemon::spawn_status_relay(daemon.clone());
    daemon.bus.publish(|seq| Event::Notification {
        seq,
        session: tool.to_string(),
        body: "build finished".to_string(),
    });
    crate::testutil::eventually("the notification is relayed", || {
        !seen.lock().unwrap().is_empty()
    })
    .await;
    let line = seen.lock().unwrap()[0].clone();
    let sent: den_protocol::ClientRequest = serde_json::from_str(&line).unwrap();
    assert_eq!(
        sent,
        den_protocol::ClientRequest::Notify {
            session: tool.to_string(),
            body: "build finished".to_string(),
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_notification_nobody_draws_is_dropped_quietly() {
    let tool = "abcd1234-den:vibe";
    let daemon = tool_daemon(
        vec![session("abcd1234-den", 1), session(tool, 1)],
        "abcd1234-den",
    )
    .await;
    Daemon::spawn_status_relay(daemon.clone());
    daemon.bus.publish(|seq| Event::Notification {
        seq,
        session: tool.to_string(),
        body: "build finished".to_string(),
    });
    // The relay is still alive afterwards: a later status still arrives.
    let (route, seen) = fake_route("route-notify-none").await;
    daemon.bind_route(tool, route).await;
    daemon.bus.publish(|seq| Event::StatusChanged {
        seq,
        session: tool.to_string(),
        status: "blocked".to_string(),
    });
    crate::testutil::eventually("the relay still works", || !seen.lock().unwrap().is_empty()).await;
}
