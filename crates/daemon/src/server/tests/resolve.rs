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

#[tokio::test]
async fn a_mount_session_is_addressed_by_its_host() {
    let (daemon, _journal) = journaled_daemon(vec![mount_session("abcd1234-proj")]).await;
    seed_mount_identity(&daemon, "abcd1234-proj", "fremd.example");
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
async fn an_at_host_mount_session_is_addressed_by_its_host() {
    let (daemon, _journal) = journaled_daemon(vec![mount_session("abcd1234-proj")]).await;
    seed_mount_identity(&daemon, "abcd1234-proj", "panda@den-b");
    for address in ["panda@den-b/abcd1234-proj", "panda@den-b/proj"] {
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
    let (daemon, _journal) = journaled_daemon(vec![mount_session("abcd1234-proj")]).await;
    seed_mount_identity(&daemon, "abcd1234-proj", "fremd.example");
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
    let (daemon, _journal) = journaled_daemon(vec![mount_session("abcd1234-proj")]).await;
    seed_mount_identity(&daemon, "abcd1234-proj", "fremd.example");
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
async fn a_session_the_journal_knows_resolves_before_the_table_catches_up() {
    let daemon = tab_daemon(vec![], "abcd1234-den").await;
    let token = daemon.registry.launch("abcd1234-den").await.unwrap();
    daemon
        .registry
        .screen_event(ScreenEvent::Opened(crate::registry::ScreenInfo {
            id: ScreenId(5),
            title: crate::token::title_for(&token, "den"),
            app_id: None,
            workspace: None,
            focused: false,
        }))
        .await;
    let reply = ask(
        &daemon,
        Request::Focus {
            session: "abcd1234-den".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    assert_eq!(
        *daemon.sessions.lists.lock().unwrap(),
        0,
        "no listing ran: the journal answered the resolve, not a refresh"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_completes_while_a_listing_is_in_flight() {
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
    let hung = {
        let daemon = daemon.clone();
        tokio::spawn(async move { daemon.refresh_local().await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;

    let asked = tokio::time::timeout(Duration::from_secs(5), daemon.resolve("nosuch")).await;
    assert!(asked.is_ok(), "resolve must not sit behind a listing");
    assert!(asked.unwrap().is_err(), "there is no such session");
    assert!(
        !hung.is_finished(),
        "the listing is still in flight; the request never waited for it"
    );
    hung.abort();
}
