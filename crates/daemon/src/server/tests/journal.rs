use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn a_binding_survives_a_restart_without_registry_json() {
    let dir = crate::testutil::unique_dir("journal-restart");
    let (daemon, journal) = journaled_daemon_in(&dir, vec![]).await;
    let token = daemon.registry.launch("abcd1234-den").await.unwrap();
    daemon
        .registry
        .bind_launch(token, "abcd1234-den", ScreenId(5))
        .await;
    daemon.registry.count().await;
    journal.flush().await.unwrap();
    drop(daemon);
    drop(journal);

    assert!(
        !dir.join("registry.json").exists(),
        "no registry.json was ever written"
    );

    let (daemon, _journal) = journaled_daemon_in(&dir, vec![]).await;
    assert_eq!(
        daemon.registry.focus_query("abcd1234-den").await.unwrap(),
        crate::registry::FocusDecision::FocusScreen(ScreenId(5)),
        "the replayed journal is the truth for screen ownership"
    );
    assert_eq!(
        daemon.registry.alive_query("abcd1234-den").await,
        Some(true)
    );
}

#[tokio::test]
async fn screen_and_route_mutations_are_shadowed_to_the_journal() {
    let (daemon, journal) = journaled_daemon(vec![]).await;
    let token = daemon.registry.launch("abcd1234-den").await.unwrap();
    daemon
        .registry
        .bind_launch(token, "abcd1234-den", ScreenId(5))
        .await;
    daemon
        .registry
        .screen_event(ScreenEvent::Closed(ScreenId(5)))
        .await;
    daemon.registry.count().await;
    daemon
        .bind_route("abcd1234-den", "/run/x/one.sock".to_string())
        .await;
    journal.flush().await.unwrap();

    let read = den_journal::read_journal(journal.path()).unwrap();
    let kinds: Vec<&str> = read
        .entries
        .iter()
        .map(|e| e["type"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        kinds,
        vec![
            "launch_registered",
            "session_opened",
            "screen_bound",
            "screen_unbound",
            "route_bound"
        ]
    );
    assert_eq!(read.entries[0]["session"].as_str(), Some("abcd1234-den"));
    assert_eq!(read.entries[1]["session"].as_str(), Some("abcd1234-den"));
    assert_eq!(read.entries[1]["origin"].as_str(), Some("den"));
    assert_eq!(read.entries[2]["session"].as_str(), Some("abcd1234-den"));
    assert_eq!(read.entries[2]["screen"], 5);
    assert_eq!(read.entries[3]["session"].as_str(), Some("abcd1234-den"));
    assert_eq!(read.entries[4]["session"].as_str(), Some("abcd1234-den"));
    assert_eq!(read.entries[4]["route"].as_str(), Some("/run/x/one.sock"));
}

#[tokio::test]
async fn host_add_and_remove_are_shadowed_to_the_journal() {
    let mut responses = host_key_responses(None);
    responses.extend([
        ("loginctl", ok_output("Linger=yes")),
        ("command -v zmx", ok_output("/usr/bin/zmx")),
        (
            "cat >>",
            ok_output("file\t~/.local/bin/den\t0\nfile\t~/.local/bin/dend\t0\n"),
        ),
    ]);
    let (daemon, journal) = remote_journaled_daemon(responses).await;
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "panda@newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,

            take_back: None,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let reply = ask(
        &daemon,
        Request::HostRemove {
            user_at_host: "panda@newhost.de".to_string(),
            keep: true,

            take_back: None,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    journal.flush().await.unwrap();

    let read = den_journal::read_journal(journal.path()).unwrap();
    let kinds: Vec<&str> = read
        .entries
        .iter()
        .map(|e| e["type"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        kinds,
        vec![
            "host_manifest_snapshot",
            "host_registered",
            "host_deregistered"
        ]
    );
    assert_eq!(read.entries[0]["host"].as_str(), Some("panda@newhost.de"));
    assert_eq!(read.entries[0]["origin"].as_str(), Some("host-add"));
    let items = read.entries[0]["items"].as_array().expect("items");
    assert!(!items.is_empty(), "provision recorded nothing: {items:?}");
    for item in items {
        assert!(item["kind"].as_str().is_some(), "{item:?}");
        assert!(item["name"].as_str().is_some(), "{item:?}");
        assert!(item["existed"].as_bool().is_some(), "{item:?}");
    }
    assert_eq!(read.entries[1]["host"].as_str(), Some("panda@newhost.de"));
    assert_eq!(read.entries[1]["origin"].as_str(), Some("host-add"));
    assert_eq!(read.entries[2]["host"].as_str(), Some("panda@newhost.de"));
    assert_eq!(read.entries[2]["origin"].as_str(), Some("host-remove"));
}

#[tokio::test]
async fn a_spawn_is_recorded_in_the_journal_and_queried_back() {
    let (daemon, journal) = journaled_daemon(vec![]).await;
    daemon.mark_spawned("abcd1234-den:vibe").await;
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    assert!(
        read.entries.iter().any(|e| {
            e["type"].as_str() == Some("tab_spawned")
                && e["session"].as_str() == Some("abcd1234-den:vibe")
        }),
        "the spawn site emits a tab_spawned entry: {:?}",
        read.entries
    );
    assert!(
        daemon
            .spawned_within("abcd1234-den:vibe", Duration::from_secs(60))
            .await,
        "the grace query reads the journal"
    );
    assert!(daemon.is_recent_spawn("abcd1234-den:vibe").await);
    assert!(
        !daemon
            .spawned_within("abcd1234-den:vibe", Duration::ZERO)
            .await,
        "a zero grace is already past"
    );
    assert!(
        !daemon
            .spawned_within("nobody", Duration::from_secs(60))
            .await,
        "an address with no spawn is not recent"
    );
}

#[tokio::test]
async fn an_already_open_detached_workspace_is_not_recorded_as_a_new_spawn() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let (daemon, journal) = journaled_daemon(vec![session(&workspace, 1)]).await;
    let (existing, opened, errors) = daemon
        .open_detached_workspace(&workspace, std::path::Path::new("/home/p/x"), &[], false)
        .await
        .unwrap();
    assert!(existing);
    assert_eq!(opened, vec![workspace.clone()]);
    assert!(errors.is_empty());
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    assert!(
        !read
            .entries
            .iter()
            .any(|entry| entry["type"].as_str() == Some("tab_spawned")),
        "{:?}",
        read.entries
    );
}

#[tokio::test]
async fn a_spawn_survives_a_restart() {
    let dir = crate::testutil::unique_dir("journal-spawn-restart");
    let (daemon, journal) = journaled_daemon_in(&dir, vec![]).await;
    daemon.mark_spawned("abcd1234-den:vibe").await;
    journal.flush().await.unwrap();
    drop(daemon);
    drop(journal);

    let (daemon, _journal) = journaled_daemon_in(&dir, vec![]).await;
    assert!(
        daemon
            .spawned_within("abcd1234-den:vibe", Duration::from_secs(60))
            .await,
        "the replayed journal carries the spawn timestamp"
    );
}

#[tokio::test]
async fn settle_local_waits_for_the_listing_to_agree() {
    let dir = crate::testutil::unique_dir("settle-table");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .expect("the journal starts");
    let bus = EventBus::default();
    let registry = RegistryActor::start(journal.clone(), bus.clone()).await;
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus: Box::new(|_| {}),
    });
    // zmx lists the session; the daemon's polled table has not caught up.
    let sessions = Arc::new(FakeSessions {
        table: vec![session("abcd1234-den", 1)],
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
    });
    let (host_tx, _host_rx) = tokio::sync::watch::channel(Vec::<String>::new());
    let daemon = Arc::new(
        Daemon::new(
            screen,
            sessions,
            registry,
            ConfigSource {
                config: Config::default(),
                path: crate::testutil::unique_dir("config").join("den.toml"),
            },
            vec![],
            bus,
            HostRegistry::new(
                SshTransport::with_runner(Arc::new(FakeRunner)),
                tokio::sync::RwLock::new(Hosts::default()),
                dir.join("hosts.toml"),
                host_tx,
            ),
        )
        .with_journal(journal.clone()),
    );
    daemon.registry.launch("abcd1234-den").await.unwrap();
    assert!(
        daemon
            .settle_local(&[("abcd1234-den".to_string(), true)])
            .await,
        "settle_local refreshes until the table lists the session"
    );
    assert!(
        daemon.exists("abcd1234-den").await,
        "the table now shows the session"
    );
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    assert!(
        read.entries.iter().any(|e| {
            e["type"].as_str() == Some("session_opened")
                && e["session"].as_str() == Some("abcd1234-den")
        }),
        "the intent is on disk: {:?}",
        read.entries
    );
    assert!(
        !daemon
            .settle_local(&[("abcd1234-den".to_string(), false)])
            .await,
        "a listed session does not settle as gone"
    );
    assert!(
        daemon.settle_local(&[("nobody".to_string(), false)]).await,
        "a session no listing shows settles as gone"
    );
}

#[tokio::test]
async fn a_tab_spawn_emits_session_opened_before_settle() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    let reply = ask(
        &daemon,
        Request::Tab {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            workspace: None,
            argv: vec!["sh".to_string()],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let journal = daemon.journal.clone().expect("tab_daemon is journaled");
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    let tab = format!("{workspace}:lazygit");
    assert!(
        read.entries.iter().any(|e| {
            e["type"].as_str() == Some("session_opened")
                && e["session"].as_str() == Some(tab.as_str())
                && e["origin"].as_str() == Some("den")
        }),
        "the tab spawn records the session as den-opened: {:?}",
        read.entries
    );
    assert!(
        read.entries.iter().any(|e| {
            e["type"].as_str() == Some("tab_spawned") && e["session"].as_str() == Some(tab.as_str())
        }),
        "the tab spawn records its timestamp: {:?}",
        read.entries
    );
}

#[tokio::test]
async fn a_claim_survives_a_restart() {
    let dir = crate::testutil::unique_dir("journal-claim-restart");
    let (daemon, journal) = journaled_daemon_in(&dir, vec![]).await;
    daemon.session_routes.mark_claimed("abcd1234-den").await;
    journal.flush().await.unwrap();
    drop(daemon);
    drop(journal);

    let (daemon, journal) = journaled_daemon_in(&dir, vec![]).await;
    assert!(
        daemon.session_routes.is_claimed("abcd1234-den").await,
        "the claim is rebuilt from the journal, not lost on the restart"
    );
    assert!(daemon.session_routes.lift_claim("abcd1234-den").await);
    journal.flush().await.unwrap();
    drop(daemon);
    drop(journal);

    let (daemon, _journal) = journaled_daemon_in(&dir, vec![]).await;
    assert!(
        !daemon.session_routes.is_claimed("abcd1234-den").await,
        "the lifted claim stays lifted across a restart"
    );
}

#[tokio::test]
async fn a_pending_next_attach_survives_a_restart() {
    let dir = crate::testutil::unique_dir("journal-pending-restart");
    std::fs::create_dir_all(&dir).unwrap();
    let expires_at = crate::journal::now_unix_ms() + 600_000;
    std::fs::write(
        dir.join("journal.log"),
        format!(
            "{{\"type\":\"journal_header\",\"version\":1}}\n{{\"seq\":1,\"boot\":\"aa\",\"at\":1,\"type\":\"next_attach_recorded\",\"session\":\"abcd1234-den:vibe\",\"dir\":\"/home/p/x\",\"argv\":[\"lazygit\"],\"labels\":[\"kind=tab\"],\"env\":[[\"DEN_WORKSPACE\",\"abcd1234-den\"]],\"expires_at\":{expires_at}}}\n"
        ),
    )
    .unwrap();
    let (daemon, _journal) = journaled_daemon_in(&dir, vec![]).await;
    let reply = daemon
        .attach_session("abcd1234-den:vibe", None, None, None)
        .await
        .expect("the attach is answered");
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(
        value["existing"],
        serde_json::json!(false),
        "the rebuilt pending attach answers the attach-session"
    );
    assert_eq!(value["attach"]["argv"], serde_json::json!(["lazygit"]));
    assert_eq!(value["attach"]["dir"], serde_json::json!("/home/p/x"));
}

#[tokio::test]
async fn a_crash_mid_restore_is_cleared_at_startup() {
    let dir = crate::testutil::unique_dir("journal-restore-crash");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("journal.log"),
        "{\"type\":\"journal_header\",\"version\":1}\n{\"seq\":1,\"boot\":\"aa\",\"at\":1,\"type\":\"restore_started\",\"workspace\":\"abcd1234-den\"}\n",
    )
    .unwrap();
    let (daemon, journal) = journaled_daemon_in(&dir, vec![]).await;
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    let finished: Vec<&serde_json::Value> = read
        .entries
        .iter()
        .filter(|e| e["type"].as_str() == Some("restore_finished"))
        .collect();
    assert_eq!(
        finished.len(),
        1,
        "the dangling mark is cleared with an entry: {:?}",
        read.entries
    );
    assert_eq!(finished[0]["workspace"].as_str(), Some("abcd1234-den"));
    assert_eq!(finished[0]["origin"].as_str(), Some("startup"));
    assert!(
        daemon.mark_restoring("abcd1234-den").is_some(),
        "the cleared workspace can be restored again"
    );
}

#[tokio::test]
async fn a_finished_restore_leaves_nothing_to_clear() {
    let dir = crate::testutil::unique_dir("journal-restore-finished");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("journal.log"),
        "{\"type\":\"journal_header\",\"version\":1}\n{\"seq\":1,\"boot\":\"aa\",\"at\":1,\"type\":\"restore_started\",\"workspace\":\"abcd1234-den\"}\n{\"seq\":2,\"boot\":\"aa\",\"at\":2,\"type\":\"restore_finished\",\"workspace\":\"abcd1234-den\"}\n",
    )
    .unwrap();
    let (_daemon, journal) = journaled_daemon_in(&dir, vec![]).await;
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    assert_eq!(
        read.entries
            .iter()
            .filter(|e| e["type"].as_str() == Some("restore_finished"))
            .count(),
        1,
        "a finished restore is not cleared again: {:?}",
        read.entries
    );
}

#[tokio::test]
async fn restore_marks_are_journaled() {
    let (daemon, journal) = journaled_daemon(vec![]).await;
    {
        let _guard = daemon.mark_restoring("abcd1234-den").expect("free");
        assert!(
            daemon.mark_restoring("abcd1234-den").is_none(),
            "one restore per workspace in flight"
        );
    }
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    let kinds: Vec<&str> = read
        .entries
        .iter()
        .filter(|e| {
            e["type"]
                .as_str()
                .is_some_and(|t| t.starts_with("restore_"))
        })
        .map(|e| e["type"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(kinds, vec!["restore_started", "restore_finished"]);
    assert_eq!(read.entries[0]["workspace"].as_str(), Some("abcd1234-den"));
}
