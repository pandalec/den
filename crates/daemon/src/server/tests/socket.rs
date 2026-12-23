use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn events_stream_replays_then_tails_over_socket() {
    let dir = crate::testutil::unique_dir("sock-events");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.sock");
    std::fs::remove_file(&path).ok();
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    daemon.bus.publish(|seq| Event::SessionUpdated {
        seq,
        session: "abcd1234-den".to_string(),
    });
    let server = tokio::spawn(serve(path.clone(), daemon.clone()));
    drop(crate::testutil::connect(&path).await);

    let mut stream = crate::testutil::connect(&path).await;
    let request = serde_json::to_string(&Request::Events { since: Some(0) }).unwrap();
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let mut lines = BufReader::new(stream).lines();
    let first: Event = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(
        first,
        Event::SessionUpdated {
            seq: 1,
            session: "abcd1234-den".to_string()
        }
    );
    let second: Event = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert!(matches!(second, Event::DaemonStarted { .. }));

    daemon.bus.publish(|seq| Event::SessionEnded {
        seq,
        session: "abcd1234-den".to_string(),
    });
    let third: Event = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(third.seq(), 3);
    server.abort();
}

#[tokio::test]
async fn events_gap_on_ring_overflow_over_socket() {
    let dir = crate::testutil::unique_dir("sock-gap");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.sock");
    std::fs::remove_file(&path).ok();
    let bus = crate::bus::EventBus::new(2, 64);
    let dir2 = crate::testutil::unique_dir("gap-actor");
    std::fs::create_dir_all(&dir2).unwrap();
    let journal = crate::journal::Journal::start(dir2.join("journal.log"))
        .await
        .expect("the journal starts");
    let registry = RegistryActor::start(journal, bus.clone()).await;
    let daemon = Arc::new(Daemon::new(
        Arc::new(FakeScreen {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(|_| {}),
        }),
        Arc::new(FakeSessions {
            table: vec![],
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
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        vec![],
        bus,
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            dir2.join("hosts.toml"),
            watch::channel(Vec::<String>::new()).0,
        ),
    ));
    let server = tokio::spawn(serve(path.clone(), daemon.clone()));
    drop(crate::testutil::connect(&path).await);

    for i in 0..3 {
        daemon.bus.publish(|seq| Event::StatusChanged {
            seq,
            session: format!("abcd1234-den-{i}"),
            status: "ok".to_string(),
        });
    }

    let mut stream = crate::testutil::connect(&path).await;
    let request = serde_json::to_string(&Request::Events { since: Some(0) }).unwrap();
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let mut lines = BufReader::new(stream).lines();
    let first: Event = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(
        first,
        Event::Gap {
            seq: 1,
            last_contiguous: 0
        }
    );
    let seqs: Vec<u64> = [
        lines.next_line().await.unwrap().unwrap(),
        lines.next_line().await.unwrap().unwrap(),
    ]
    .iter()
    .map(|l| serde_json::from_str::<Event>(l).unwrap().seq())
    .collect();
    assert_eq!(seqs, vec![3, 4]);
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn socket_round_trip_and_permissions() {
    let dir = crate::testutil::unique_dir("sock");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.sock");
    std::fs::remove_file(&path).ok();
    let daemon = test_daemon(vec![session("abcd1234-den", 0)], Box::new(|_| {})).await;
    let server = tokio::spawn(serve(path.clone(), daemon.clone()));

    let mut stream = crate::testutil::connect(&path).await;
    let request = serde_json::to_string(&Request::DaemonStatus).unwrap();
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let reply_line = BufReader::new(stream)
        .lines()
        .next_line()
        .await
        .unwrap()
        .unwrap();
    let reply: Reply = serde_json::from_str(&reply_line).unwrap();
    assert!(matches!(reply, Reply::Ok(_)));
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_existing_socket_records_the_peer_pid() {
    let dir = crate::testutil::unique_dir("sock-attach-existing");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.sock");
    std::fs::remove_file(&path).ok();
    let tab = "abcd1234-den:lazygit";
    let mut listed = session(tab, 0);
    listed.created = 42;
    listed.pid = Some(1234);
    let daemon = test_daemon(vec![listed], Box::new(|_| {})).await;
    let (route, _seen) = fake_route("route-socket-existing").await;
    let server = tokio::spawn(serve(path.clone(), daemon.clone()));

    let mut stream = crate::testutil::connect(&path).await;
    let request = serde_json::to_string(&Request::AttachExisting {
        session: tab.to_string(),
        created: 42,
        pid: 1234,
        route: Some(route),
        client: Some("android".to_string()),
    })
    .unwrap();
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let reply_line = BufReader::new(stream)
        .lines()
        .next_line()
        .await
        .unwrap()
        .unwrap();
    let reply: Reply = serde_json::from_str(&reply_line).unwrap();
    let Reply::Ok(value) = reply else {
        panic!("attach-existing socket failed: {reply:?}");
    };
    assert_eq!(value["existing"], true);
    let viewer = daemon.session_routes.viewer(tab).await.unwrap();
    assert_eq!(viewer.pid, Some(std::process::id()));
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_malformed_request_line_is_answered_and_the_connection_stays_up() {
    let dir = crate::testutil::unique_dir("sock-malformed");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.sock");
    std::fs::remove_file(&path).ok();
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let server = tokio::spawn(serve(path.clone(), daemon.clone()));

    let stream = crate::testutil::connect(&path).await;
    let (rd, mut wr) = stream.into_split();
    let mut lines = BufReader::new(rd).lines();
    wr.write_all(b"this is not json\n").await.unwrap();
    let line = lines.next_line().await.unwrap().unwrap();
    let reply: Reply = serde_json::from_str(&line).unwrap();
    let Reply::Err(error) = reply else {
        panic!("expected an error reply, got {reply:?}");
    };
    assert!(
        error.message.contains("malformed request"),
        "{}",
        error.message
    );

    let request = serde_json::to_string(&Request::Ping).unwrap();
    wr.write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let line = lines.next_line().await.unwrap().unwrap();
    let reply: Reply = serde_json::from_str(&line).unwrap();
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_line_over_the_cap_is_refused_without_a_reply() {
    let dir = crate::testutil::unique_dir("sock-toolong");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.sock");
    std::fs::remove_file(&path).ok();
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let server = tokio::spawn(serve(path.clone(), daemon.clone()));

    let mut stream = crate::testutil::connect(&path).await;
    let huge = vec![b'x'; (24 << 20) + 1];
    let _ = stream.write_all(&huge).await;
    let mut lines = BufReader::new(stream).lines();
    let reply = lines.next_line().await;
    assert!(
        !matches!(reply, Ok(Some(_))),
        "an over-long line must be refused without a reply, got {reply:?}"
    );

    let mut stream = crate::testutil::connect(&path).await;
    let request = serde_json::to_string(&Request::Ping).unwrap();
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let line = BufReader::new(stream)
        .lines()
        .next_line()
        .await
        .unwrap()
        .unwrap();
    let reply: Reply = serde_json::from_str(&line).unwrap();
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invalid_utf8_line_drops_the_connection_without_a_reply() {
    let dir = crate::testutil::unique_dir("sock-utf8");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.sock");
    std::fs::remove_file(&path).ok();
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let server = tokio::spawn(serve(path.clone(), daemon.clone()));

    let mut stream = crate::testutil::connect(&path).await;
    stream.write_all(b"\xff\xfe\xfd\n").await.unwrap();
    let mut lines = BufReader::new(stream).lines();
    let reply = lines.next_line().await;
    assert!(
        !matches!(reply, Ok(Some(_))),
        "invalid utf-8 must drop the connection silently, got {reply:?}"
    );

    let mut stream = crate::testutil::connect(&path).await;
    let request = serde_json::to_string(&Request::Ping).unwrap();
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let line = BufReader::new(stream)
        .lines()
        .next_line()
        .await
        .unwrap()
        .unwrap();
    let reply: Reply = serde_json::from_str(&line).unwrap();
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn second_daemon_refuses_to_claim() {
    let dir = crate::testutil::unique_dir("claim");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.sock");
    std::fs::remove_file(&path).ok();
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let server = tokio::spawn(serve(path.clone(), daemon.clone()));
    drop(crate::testutil::connect(&path).await);

    let daemon2 = test_daemon(vec![], Box::new(|_| {})).await;
    let result = serve(path.clone(), daemon2).await;
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("refusing to claim it")
    );
    server.abort();
}
