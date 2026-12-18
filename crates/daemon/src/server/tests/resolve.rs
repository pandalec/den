use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn resolution_local_wins_then_remote_suffix() {
    let daemon = test_daemon(vec![session("aaaa1111-lazygit", 0)], Box::new(|_| {})).await;
    daemon
        .set_host_table("testhost", vec![session("bbbb2222-lazygit", 0)])
        .await;
    let reply = daemon
        .handle(Request::Focus {
            session: "lazygit".to_string(),
        })
        .await;
    let Reply::Ok(value) = reply else {
        panic!("expected local win, got {reply:?}");
    };
    assert_eq!(value["session"], "aaaa1111-lazygit");

    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    daemon
        .set_host_table("testhost", vec![session("bbbb2222-lazygit", 0)])
        .await;
    let reply = daemon
        .handle(Request::Focus {
            session: "lazygit".to_string(),
        })
        .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["session"], "testhost/bbbb2222-lazygit");
}

#[tokio::test]
async fn ambiguous_suffix_is_exit_three_error_with_matches() {
    let daemon = test_daemon(
        vec![
            session("aaaa1111-lazygit", 0),
            session("bbbb2222-lazygit", 0),
        ],
        Box::new(|_| {}),
    )
    .await;
    let reply = ask(
        &daemon,
        Request::Focus {
            session: "lazygit".to_string(),
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error");
    };
    assert_eq!(error.code, ErrorCode::Ambiguous);
    assert_eq!(error.matches.len(), 2);
    assert!(error.message.contains("aaaa1111-lazygit"));
    assert!(error.message.contains("bbbb2222-lazygit"));
}

/// A mount session runs here but belongs to the host, so `host/name` finds it
/// even though the host was never registered.
#[tokio::test]
async fn a_mount_session_is_addressed_by_its_host() {
    let daemon = test_daemon(
        vec![mount_session("abcd1234-proj", "fremd.example")],
        Box::new(|_| {}),
    )
    .await;
    for address in ["fremd.example/abcd1234-proj", "fremd.example/proj"] {
        let reply = ask(
            &daemon,
            Request::Focus {
                session: address.to_string(),
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "{address}: {reply:?}");
    }
}

#[tokio::test]
async fn an_unknown_mount_workspace_names_the_unregistered_host() {
    let daemon = test_daemon(
        vec![mount_session("abcd1234-proj", "fremd.example")],
        Box::new(|_| {}),
    )
    .await;
    let Reply::Err(error) = ask(
        &daemon,
        Request::Focus {
            session: "fremd.example/otherproj".to_string(),
        },
    )
    .await
    else {
        panic!("expected an error");
    };
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(
        error.message.contains("not registered"),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn a_filesystem_path_is_not_read_as_a_host_address() {
    let daemon = test_daemon(
        vec![mount_session("abcd1234-proj", "fremd.example")],
        Box::new(|_| {}),
    )
    .await;
    for wanted in ["/tmp/d1x", "/tmp/d1x/sub"] {
        let Reply::Err(error) = ask(
            &daemon,
            Request::Focus {
                session: wanted.to_string(),
            },
        )
        .await
        else {
            panic!("expected an error for {wanted}");
        };
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(error.message, format!("no session matches {wanted}"));
    }
}

#[tokio::test]
async fn resolve_refreshes_the_table_when_the_session_is_unknown() {
    let sdir = crate::testutil::unique_dir("resolve");
    std::fs::create_dir_all(&sdir).unwrap();
    let journal = crate::journal::Journal::start(sdir.join("journal.log"))
        .await
        .expect("the journal starts");
    let registry = RegistryActor::start(journal, EventBus::default()).await;
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(Daemon::new(
        Arc::new(FakeScreen {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(|_| {}),
        }),
        Arc::new(FakeSessions {
            table: vec![session("abcd1234-den", 0)],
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
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            sdir.join("hosts.toml"),
            host_tx,
        ),
    ));
    let reply = ask(
        &daemon,
        Request::Focus {
            session: "abcd1234-den".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "reattach after the refresh");
    assert_eq!(launches[0][0], "ghostty");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_listing_that_never_answers_does_not_block_resolve() {
    let bus = EventBus::new(64, 64);
    let hosts = Hosts::default();
    let (host_tx, _host_rx) = tokio::sync::watch::channel(hosts.hosts.clone());
    let journal = crate::journal::Journal::start(
        crate::testutil::unique_dir("hung-registry").join("journal.log"),
    )
    .await
    .expect("the journal starts");
    let daemon = Arc::new(Daemon::new(
        Arc::new(FakeScreen {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(|_| {}),
        }),
        Arc::new(HungListSessions),
        RegistryActor::start(journal, bus.clone()).await,
        ConfigSource {
            config: Config::default(),
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        vec![],
        bus,
        HostRegistry::new(
            SshTransport::new(),
            tokio::sync::RwLock::new(hosts),
            crate::testutil::unique_dir("hung-hosts").join("hosts.toml"),
            host_tx,
        ),
    ));
    // A listing that never answers holds the refresh latch.
    let hung = {
        let daemon = daemon.clone();
        tokio::spawn(async move { daemon.refresh_local().await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;

    let asked = tokio::time::timeout(Duration::from_secs(5), daemon.resolve("nosuch")).await;
    assert!(asked.is_ok(), "resolve must not sit behind a listing");
    assert!(asked.unwrap().is_err(), "there is no such session");
    hung.abort();
}
