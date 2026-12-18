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
    // A reply means the accept loop runs, so the chmod after bind is done.
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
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
