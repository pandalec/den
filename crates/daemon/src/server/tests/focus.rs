use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn focus_remote_session_whose_host_does_not_speak_our_protocol_is_unreachable() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    daemon
        .set_host_table("testhost", vec![session("abcd1234-den", 0)])
        .await;
    let reply = ask(
        &daemon,
        Request::Focus {
            session: "testhost/abcd1234-den".to_string(),
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected an error, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::UnreachableHost, "{error:?}");
    assert_eq!(error.exit_code(), 2);
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(launches.is_empty(), "no local launch for a gone route");
}

#[tokio::test]
async fn focus_remote_session_whose_host_is_ssh_unreachable_is_unreachable() {
    let daemon = remote_daemon(vec![("ping --json", unreachable_output())]).await;
    daemon
        .set_host_table("testhost", vec![session("abcd1234-den", 0)])
        .await;
    let reply = ask(
        &daemon,
        Request::Focus {
            session: "testhost/abcd1234-den".to_string(),
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected an error, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::UnreachableHost, "{error:?}");
    assert_eq!(error.exit_code(), 2);
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(launches.is_empty(), "no local launch for a gone route");
}

#[tokio::test]
async fn focus_on_live_screen_focuses_via_screen_and_verifies() {
    let dir = crate::testutil::unique_dir("focus");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .expect("the journal starts");
    let registry = RegistryActor::start(journal, EventBus::default()).await;
    let reg_for_cb = registry.clone();
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus: Box::new(move |id| {
            let reg = reg_for_cb.clone();
            tokio::spawn(async move {
                reg.screen_event(ScreenEvent::FocusChanged { id: Some(id) })
                    .await;
            });
        }),
    });
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(Daemon::new(
        screen.clone(),
        Arc::new(FakeSessions {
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
        }),
        registry,
        ConfigSource {
            config: Config::default(),
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        vec![session("abcd1234-den", 1)],
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            crate::testutil::unique_dir("focus-hosts").join("hosts.toml"),
            host_tx,
        ),
    ));

    let token = daemon.registry.launch("abcd1234-den").await.unwrap();
    daemon
        .registry
        .bind_launch(token, "abcd1234-den", ScreenId(42))
        .await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: "abcd1234-den".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)));
    let focused = screen.focused.lock().unwrap();
    assert_eq!(*focused, vec![ScreenId(42)]);
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(launches.is_empty(), "live screen must not spawn a new one");
}

#[tokio::test]
async fn silent_noop_focus_action_is_a_typed_error_not_a_respawn() {
    let daemon = test_daemon(vec![session("abcd1234-den", 1)], Box::new(|_| {})).await;
    let token = daemon.registry.launch("abcd1234-den").await.unwrap();
    daemon
        .registry
        .bind_launch(token, "abcd1234-den", ScreenId(7))
        .await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: "abcd1234-den".to_string(),
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error");
    };
    assert_eq!(error.code, ErrorCode::FocusUnverified);
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(launches.is_empty(), "live screen must not be duplicated");
}

#[tokio::test]
async fn focus_with_unbound_launch_and_live_screen_correlates_not_respawns() {
    let name = "abcd1234-den";
    let id = ScreenId(7);
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![crate::registry::ScreenInfo {
            id,
            title: "den".to_string(),
            app_id: Some(crate::naming::screen_class(name)),
            compositor_workspace: None,
            focused: false,
            pid: None,
        }]),
        on_focus: Box::new(|_| {}),
    });
    let daemon = daemon_with_screen(vec![session(name, 1)], screen.clone()).await;
    daemon.registry.launch(name).await.unwrap();

    let reply = ask(
        &daemon,
        Request::Focus {
            session: name.to_string(),
        },
    )
    .await;

    {
        let launches = daemon.sessions.launches.lock().unwrap();
        assert!(
            launches.is_empty(),
            "a visible screen must not be duplicated: {launches:?}"
        );
    }
    let Reply::Err(error) = reply else {
        panic!("expected FocusUnverified, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::FocusUnverified);
    assert_eq!(*screen.focused.lock().unwrap(), vec![id]);
    assert_eq!(
        daemon.registry.focus_query(name).await.unwrap(),
        FocusDecision::FocusScreen(id)
    );
}

#[tokio::test]
async fn focus_verification_falls_back_to_compositor_snapshot() {
    let dir = crate::testutil::unique_dir("snap");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .expect("the journal starts");
    let registry = RegistryActor::start(journal, EventBus::default()).await;
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![crate::registry::ScreenInfo {
            id: ScreenId(7),
            title: String::new(),
            app_id: None,
            compositor_workspace: None,
            focused: true,
            pid: None,
        }]),
        on_focus: Box::new(|_| {}),
    });
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(Daemon::new(
        screen.clone(),
        Arc::new(FakeSessions {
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
        }),
        registry,
        ConfigSource {
            config: Config::default(),
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        vec![session("abcd1234-den", 1)],
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            crate::testutil::unique_dir("snap-hosts").join("hosts.toml"),
            host_tx,
        ),
    ));
    let token = daemon.registry.launch("abcd1234-den").await.unwrap();
    daemon
        .registry
        .bind_launch(token, "abcd1234-den", ScreenId(7))
        .await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: "abcd1234-den".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    assert_eq!(*screen.focused.lock().unwrap(), vec![ScreenId(7)]);
}

#[tokio::test]
async fn focus_with_no_screen_reopens_via_ghostty() {
    let daemon = test_daemon(vec![session("abcd1234-den", 0)], Box::new(|_| {})).await;
    let reply = ask(
        &daemon,
        Request::Focus {
            session: "abcd1234-den".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)));
    let sessions = daemon.sessions.clone();
    let launches = sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0][0], "ghostty");
    assert_eq!(launches[0][2], "+new-window");
    assert_eq!(launches[0][3], "--title=den");
    assert!(
        !launches[0].iter().any(|a| a.starts_with("den:")),
        "no title carries a token: {launches:?}"
    );
    assert_eq!(launches[0][4], "-e");
    assert_eq!(launches[0][5], "env");
    let marker = launches[0][6].strip_prefix("DEN_LAUNCH=").unwrap();
    assert_eq!(marker.len(), 32, "the launch token: {}", launches[0][6]);
    assert!(marker.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(launches[0][7], "DEN_SESSION=abcd1234-den");
    assert_eq!(launches[0][8], "DEN_WORKSPACE=abcd1234-den");
    assert_eq!(launches[0][9], "DEN_KIND=tab");
    assert!(
        launches[0][10].starts_with("ZMX_TRACK_ENV=")
            && launches[0][10].contains("GHOSTTY_SURFACE_ID")
            && launches[0][10].contains("DEN_LAUNCH"),
        "the tab process must carry the track list: {}",
        launches[0][10]
    );
    assert_eq!(launches[0][11], "den");
    assert_eq!(launches[0][12], "gate");
    assert_eq!(launches[0][14], "zmx");
    assert_eq!(launches[0][16], "abcd1234-den");
}

#[tokio::test]
async fn focus_opens_a_remote_workspace_that_is_only_tabs() {
    let daemon = remote_daemon(vec![("ping --json", ok_output(&ping_json(true)))]).await;
    daemon
        .set_host_table(
            "testhost",
            vec![host_tab("abcd1234-den:neovim", "abcd1234-den", 10)],
        )
        .await;
    let reply = ask(
        &daemon,
        Request::Focus {
            session: "testhost/abcd1234-den".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    assert!(
        !daemon.sessions.launches.lock().unwrap().is_empty(),
        "the workspace's tabs open here"
    );
}

#[tokio::test]
async fn focus_tailed_but_detached_tab_reattaches_as_a_tab() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let tab = format!("{workspace}:shell");
    let table = vec![session(&workspace, 1), session(&tab, 1)];
    let (daemon, spawner) = tailed_daemon(table, &workspace).await;
    for _ in 0..2 {
        daemon
            .set_table(vec![session(&workspace, 1), session(&tab, 1)])
            .await;
    }
    assert!(
        spawner.calls.lock().unwrap().contains(&tab),
        "tail spawned for the tab"
    );
    let reply = ask(
        &daemon,
        Request::Focus {
            session: tab.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "reattach launch");
    assert_eq!(
        launches[0][2], "+new-tab",
        "a tail-only client is not a live tab - must reattach"
    );
}

#[tokio::test]
async fn focus_attached_tab_focuses_the_workspace_screen_not_a_new_screen() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let tab = format!("{workspace}:shell");
    let table = vec![session(&workspace, 1), session(&tab, 2)];
    let sdir = crate::testutil::unique_dir("tab-focus");
    std::fs::create_dir_all(&sdir).unwrap();
    let journal = crate::journal::Journal::start(sdir.join("journal.log"))
        .await
        .expect("the journal starts");
    let registry = RegistryActor::start(journal, EventBus::default()).await;
    let reg_for_cb = registry.clone();
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus: Box::new(move |id| {
            let reg = reg_for_cb.clone();
            tokio::spawn(async move {
                reg.screen_event(ScreenEvent::FocusChanged { id: Some(id) })
                    .await;
            });
        }),
    });
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(Daemon::new(
        screen.clone(),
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
            fail_launch_once: Mutex::new(false),
            gone_after_kill: Mutex::new(false),
        }),
        registry.clone(),
        ConfigSource {
            config: Config::default(),
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        table,
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            sdir.join("hosts.toml"),
            host_tx,
        ),
    ));
    let token = daemon.registry.launch(&workspace).await.unwrap();
    daemon
        .registry
        .bind_launch(token, &workspace, ScreenId(42))
        .await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: tab.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let focused = screen.focused.lock().unwrap();
    assert_eq!(*focused, vec![ScreenId(42)], "workspace screen focused");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        launches.is_empty(),
        "attached tab must not spawn a new screen"
    );
}

#[tokio::test]
async fn focus_detached_tab_reattaches_as_a_tab_not_a_screen() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let tab = format!("{workspace}:shell");
    let daemon = tab_daemon(vec![session(&workspace, 1), session(&tab, 0)], &workspace).await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: tab.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "one reattach launch");
    let argv = &launches[0];
    assert_eq!(argv[0], "ghostty");
    assert_eq!(argv[2], "+new-tab", "reattach lands as a tab");
    assert!(argv.contains(&tab), "attach target");
}

#[tokio::test]
async fn a_focus_on_an_attached_tab_presents_its_workspace_not_a_new_tab() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let tab = format!("{workspace}:shell");
    let sdir = crate::testutil::unique_dir("focus-present");
    std::fs::create_dir_all(&sdir).unwrap();
    let journal = crate::journal::Journal::start(sdir.join("journal.log"))
        .await
        .expect("the journal starts");
    let registry = RegistryActor::start(journal.clone(), EventBus::default()).await;
    let registry_cb = registry.clone();
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![crate::registry::ScreenInfo {
            id: ScreenId(7),
            title: "x".to_string(),
            app_id: Some(naming::screen_class(&workspace)),
            compositor_workspace: None,
            focused: false,
            pid: None,
        }]),
        on_focus: Box::new(move |id| {
            let reg = registry_cb.clone();
            tokio::spawn(async move {
                reg.screen_event(ScreenEvent::FocusChanged { id: Some(id) })
                    .await;
            });
        }),
    });
    let table = vec![session(&workspace, 1), session(&tab, 1)];
    let sessions = Arc::new(FakeSessions {
        table: table.clone(),
        launches: Mutex::new(vec![]),
        launch_envs: Mutex::new(vec![]),
        kills: Mutex::new(vec![]),
        screen: Mutex::new(
            [(workspace.clone(), "0x1234".to_string())]
                .into_iter()
                .collect(),
        ),
        env_var_errors: Mutex::new(vec![]),
        detach_after: Mutex::new(None),
        lists: Mutex::new(0),
        fail_kill_once: Mutex::new(false),
        fail_launch_once: Mutex::new(false),
        gone_after_kill: Mutex::new(false),
    });
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(
        Daemon::new(
            screen,
            sessions,
            registry,
            ConfigSource {
                config: Config::default(),
                path: sdir.join("den.toml"),
            },
            table,
            EventBus::default(),
            HostRegistry::new(
                SshTransport::with_runner(Arc::new(FakeRunner)),
                RwLock::new(Hosts::default()),
                sdir.join("hosts.toml"),
                host_tx,
            ),
        )
        .with_journal(journal),
    );
    let reply = ask(
        &daemon,
        Request::Focus {
            session: tab.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert_eq!(launches[0][0], "gdbus");
    assert!(
        launches[0].iter().any(|a| a.contains("0x1234")),
        "the workspace's own screen: {launches:?}"
    );
    assert!(!launches[0].contains(&tab), "{launches:?}");
}

#[tokio::test]
async fn focus_attached_tab_presents_its_tab() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let tab = format!("{workspace}:shell");
    let table = vec![session(&workspace, 1), session(&tab, 2)];
    let sdir = crate::testutil::unique_dir("present");
    std::fs::create_dir_all(&sdir).unwrap();
    let journal = crate::journal::Journal::start(sdir.join("journal.log"))
        .await
        .expect("the journal starts");
    let registry = RegistryActor::start(journal, EventBus::default()).await;
    let reg_for_cb = registry.clone();
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus: Box::new(move |id| {
            let reg = reg_for_cb.clone();
            tokio::spawn(async move {
                reg.screen_event(ScreenEvent::FocusChanged { id: Some(id) })
                    .await;
            });
        }),
    });
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let mut screens = std::collections::HashMap::new();
    screens.insert(workspace.clone(), "0x1234".to_string());
    screens.insert(tab.clone(), "0xabcd".to_string());
    let daemon = Arc::new(Daemon::new(
        screen,
        Arc::new(FakeSessions {
            table: table.clone(),
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            screen: Mutex::new(screens),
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
        table,
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            sdir.join("hosts.toml"),
            host_tx,
        ),
    ));
    let token = daemon.registry.launch(&workspace).await.unwrap();
    daemon
        .registry
        .bind_launch(token, &workspace, ScreenId(42))
        .await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: tab.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "best-effort present-surface launch");
    let argv = &launches[0];
    assert_eq!(argv[0], "gdbus");
    assert!(argv.contains(&"present-surface".to_string()));
    assert!(
        argv.contains(&"[<uint64 0xabcd>]".to_string()),
        "presents the tab screen"
    );
}

#[tokio::test]
async fn remote_focus_preserves_the_requested_tab_through_the_panel_route() {
    let daemon = remote_daemon(vec![("ping --json", ok_output(&ping_json(true)))]).await;
    daemon
        .set_host_table(
            "testhost",
            vec![
                session("abcd1234-den", 0),
                session("abcd1234-den:lazygit", 0),
                session("abcd1234-den:vibe", 0),
            ],
        )
        .await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: "testhost/abcd1234-den:lazygit".to_string(),
        },
    )
    .await;

    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    let session = value["session"].as_str().unwrap_or("");
    assert!(
        session.contains("lazygit"),
        "the requested tab is preserved, not collapsed to the workspace root: {session}"
    );
}
