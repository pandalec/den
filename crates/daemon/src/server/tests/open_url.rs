use crate::server::*;
use crate::testutil::*;

fn url() -> String {
    "https://example.com/a?b=c".to_string()
}

#[tokio::test]
async fn an_open_url_nobody_views_reports_zero_opened() {
    let daemon = remote_daemon(vec![]).await;
    let reply = ask(&daemon, Request::OpenUrl { url: url() }).await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["opened"], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_url_reaches_every_route_that_views_a_session() {
    let daemon = remote_daemon(vec![]).await;
    let (first, first_seen) = fake_route("open-url-1").await;
    let (second, second_seen) = fake_route("open-url-2").await;
    daemon.bind_route("abcd1234-den:vibe", first).await;
    daemon.bind_route("abcd1234-den", second).await;
    let reply = ask(&daemon, Request::OpenUrl { url: url() }).await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["opened"], 2);
    for seen in [first_seen, second_seen] {
        let lines = seen.lock().unwrap().clone();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&lines[0]).unwrap(),
            serde_json::json!({"op": "open-url", "url": url()})
        );
        let request: den_protocol::ClientRequest = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(request, den_protocol::ClientRequest::OpenUrl { url: url() });
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_url_counts_only_the_routes_that_answer() {
    let daemon = remote_daemon(vec![]).await;
    let (live, live_seen) = fake_route("open-url-live").await;
    let (dead, _dead_seen) = fake_route("open-url-dead").await;
    daemon.bind_route("abcd1234-den:vibe", live).await;
    daemon.bind_route("abcd1234-den", dead.clone()).await;
    std::fs::remove_file(&dead).unwrap();
    let reply = ask(&daemon, Request::OpenUrl { url: url() }).await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["opened"], 1);
    assert_eq!(live_seen.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invalid_url_is_refused_before_any_route_is_asked() {
    let daemon = remote_daemon(vec![]).await;
    let (route, seen) = fake_route("open-url-invalid").await;
    daemon.bind_route("abcd1234-den:vibe", route).await;
    let bad_urls = vec![
        "javascript:alert(1)".to_string(),
        "file:///etc/passwd".to_string(),
        "example.com/no-scheme".to_string(),
        "https://example.com/\u{7}".to_string(),
        format!("https://example.com/{}", "a".repeat(3000)),
    ];
    for bad in bad_urls {
        let reply = ask(&daemon, Request::OpenUrl { url: bad.clone() }).await;
        let Reply::Err(error) = reply else {
            panic!("{bad:?} was accepted: {reply:?}");
        };
        assert_eq!(
            error.code,
            den_protocol::ErrorCode::InvalidArgument,
            "{bad:?}"
        );
    }
    assert!(seen.lock().unwrap().is_empty(), "a bad url was sent out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_viewing_client_opens_the_url_here() {
    let daemon = remote_daemon(vec![]).await;
    let opener = Arc::new(RecordingOpener::default());
    let daemon = Arc::new(
        Arc::try_unwrap(daemon)
            .ok()
            .expect("the daemon is not shared yet")
            .with_opener(opener.clone()),
    );
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::OpenUrl { url: url() },
        )
        .await;
    let Ok(Reply::Ok(value)) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["op"], "open-url");
    crate::testutil::eventually("the url is opened", || {
        !opener.opened.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(opener.opened.lock().unwrap().as_slice(), [url()]);
}

#[tokio::test]
async fn a_viewing_client_refuses_an_invalid_url() {
    let daemon = remote_daemon(vec![]).await;
    let opener = Arc::new(RecordingOpener::default());
    let daemon = Arc::new(
        Arc::try_unwrap(daemon)
            .ok()
            .expect("the daemon is not shared yet")
            .with_opener(opener.clone()),
    );
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::OpenUrl {
                url: "file:///etc/passwd".to_string(),
            },
        )
        .await;
    let Err(error) = reply else {
        panic!("expected an error, got {reply:?}");
    };
    assert_eq!(error.code, den_protocol::ErrorCode::InvalidArgument);
    assert!(opener.opened.lock().unwrap().is_empty());
}
