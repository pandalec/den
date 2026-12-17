use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn focus_remote_session_reattaches_here_over_ssh() {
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
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    assert_eq!(argv[0], "ghostty");
    let ssh_idx = argv.iter().position(|a| a == "ssh").unwrap();
    assert_eq!(argv[ssh_idx + 1], "-t", "the tab needs a tty, got {argv:?}");
    assert!(argv.contains(&"testhost".to_string()));
    let command = argv.last().unwrap();
    assert!(
        command.contains("attach-session abcd1234-den"),
        "the tab attaches through the host's den, got {command}"
    );
}

#[tokio::test]
async fn focus_on_live_window_focuses_via_coupler_and_verifies() {
    let dir = crate::testutil::unique_dir("focus");
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("registry.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, EventBus::default()).await;
    let reg_for_cb = registry.clone();
    let coupler = Arc::new(FakeCoupler {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus: Box::new(move |id| {
            let reg = reg_for_cb.clone();
            tokio::spawn(async move {
                reg.wm_event(WmEvent::FocusChanged { id: Some(id) }).await;
            });
        }),
    });
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(Daemon::new(
        coupler.clone(),
        Arc::new(FakeSessions {
            table: vec![session("abcd1234-den", 1)],
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            surface: Mutex::new(std::collections::HashMap::new()),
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
    let title = crate::token::title_for(&token, "den");
    daemon
        .registry
        .wm_event(WmEvent::Opened(crate::registry::Window {
            id: WindowId(42),
            title,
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
    assert!(matches!(reply, Reply::Ok(_)));
    let focused = coupler.focused.lock().unwrap();
    assert_eq!(*focused, vec![WindowId(42)]);
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(launches.is_empty(), "live window must not spawn a new one");
}

#[tokio::test]
async fn silent_noop_focus_action_is_a_typed_error_not_a_respawn() {
    let daemon = test_daemon(vec![session("abcd1234-den", 1)], Box::new(|_| {})).await;
    let token = daemon.registry.launch("abcd1234-den").await.unwrap();
    let title = crate::token::title_for(&token, "den");
    daemon
        .registry
        .wm_event(WmEvent::Opened(crate::registry::Window {
            id: WindowId(7),
            title,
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
    let Reply::Err(error) = reply else {
        panic!("expected error");
    };
    assert_eq!(error.code, ErrorCode::FocusUnverified);
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(launches.is_empty(), "live window must not be duplicated");
}

#[tokio::test]
async fn focus_verification_falls_back_to_compositor_snapshot() {
    let dir = crate::testutil::unique_dir("snap");
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("registry.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, EventBus::default()).await;
    let coupler = Arc::new(FakeCoupler {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![crate::registry::Window {
            id: WindowId(7),
            title: String::new(),
            app_id: None,
            workspace: None,
            focused: true,
        }]),
        on_focus: Box::new(|_| {}),
    });
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(Daemon::new(
        coupler.clone(),
        Arc::new(FakeSessions {
            table: vec![session("abcd1234-den", 1)],
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            surface: Mutex::new(std::collections::HashMap::new()),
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
    let title = crate::token::title_for(&token, "den");
    daemon
        .registry
        .wm_event(WmEvent::Opened(crate::registry::Window {
            id: WindowId(7),
            title,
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
    assert_eq!(*coupler.focused.lock().unwrap(), vec![WindowId(7)]);
}

#[tokio::test]
async fn focus_with_no_window_reopens_via_ghostty() {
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
    assert_eq!(launches[0][1], "+new-window");
    assert!(!launches[0].iter().any(|a| a.starts_with("--title")));
    assert_eq!(launches[0][2], "-e");
    assert_eq!(launches[0][3], "env");
    assert!(launches[0][4].starts_with("DEN_TITLE=den:"));
    // The token is for dend; the tab shows the plain title once it is placed.
    assert_eq!(launches[0][5], "DEN_TITLE_CLEAN=den");
    // The tool process learns its own identity (survives a restarted editor).
    assert_eq!(launches[0][6], "DEN_SESSION=abcd1234-den");
    assert_eq!(launches[0][7], "DEN_PROJECT=abcd1234-den");
    assert_eq!(launches[0][8], "DEN_KIND=tool");
    assert!(
        launches[0][9].starts_with("ZMX_TRACK_ENV=")
            && launches[0][9].contains("GHOSTTY_SURFACE_ID"),
        "the tab process must carry the track list: {}",
        launches[0][9]
    );
    assert_eq!(launches[0][10], "den");
    assert_eq!(launches[0][11], "gate");
    assert_eq!(launches[0][13], "zmx");
    assert_eq!(launches[0][15], "abcd1234-den");
}

#[tokio::test]
async fn focus_opens_a_remote_project_that_is_only_tools() {
    let daemon = remote_daemon(vec![("ping --json", ok_output(&ping_json(true)))]).await;
    daemon
        .set_host_table(
            "testhost",
            vec![host_tool("abcd1234-den:neovim", "abcd1234-den", 10)],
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
        "the project's tabs open here"
    );
}

#[tokio::test]
async fn focus_tailed_but_detached_tool_reattaches_as_a_tab() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:shell");
    let table = vec![session(&project, 1), session(&tool, 1)];
    let (daemon, spawner) = tailed_daemon(table, &project).await;
    // The first listing spawns the tail; the next one sees it as the
    // tool's only client.
    for _ in 0..2 {
        daemon
            .set_table(vec![session(&project, 1), session(&tool, 1)])
            .await;
    }
    assert!(
        spawner.calls.lock().unwrap().contains(&tool),
        "tail spawned for the tool"
    );
    let reply = ask(
        &daemon,
        Request::Focus {
            session: tool.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "reattach launch");
    assert_eq!(
        launches[0][1], "+new-tab",
        "a tail-only client is not a live tab - must reattach"
    );
}

#[tokio::test]
async fn focus_attached_tool_focuses_the_project_window_not_a_new_window() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:shell");
    let table = vec![session(&project, 1), session(&tool, 2)];
    let sdir = crate::testutil::unique_dir("tool-focus");
    std::fs::create_dir_all(&sdir).unwrap();
    let state = sdir.join("registry.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, EventBus::default()).await;
    let reg_for_cb = registry.clone();
    let coupler = Arc::new(FakeCoupler {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus: Box::new(move |id| {
            let reg = reg_for_cb.clone();
            tokio::spawn(async move {
                reg.wm_event(WmEvent::FocusChanged { id: Some(id) }).await;
            });
        }),
    });
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(Daemon::new(
        coupler.clone(),
        Arc::new(FakeSessions {
            table: table.clone(),
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            surface: Mutex::new(std::collections::HashMap::new()),
            env_var_errors: Mutex::new(vec![]),
            detach_after: Mutex::new(None),
            lists: Mutex::new(0),
            fail_kill_once: Mutex::new(false),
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
    let token = daemon.registry.launch(&project).await.unwrap();
    let title = crate::token::title_for(&token, "proj");
    daemon
        .registry
        .wm_event(WmEvent::Opened(crate::registry::Window {
            id: WindowId(42),
            title,
            app_id: None,
            workspace: None,
            focused: false,
        }))
        .await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: tool.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let focused = coupler.focused.lock().unwrap();
    assert_eq!(*focused, vec![WindowId(42)], "project window focused");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        launches.is_empty(),
        "attached tool must not spawn a new window"
    );
}

#[tokio::test]
async fn focus_detached_tool_reattaches_as_a_tab_not_a_window() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:shell");
    let daemon = tool_daemon(vec![session(&project, 1), session(&tool, 0)], &project).await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: tool.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "one reattach launch");
    let argv = &launches[0];
    assert_eq!(argv[0], "ghostty");
    assert_eq!(argv[1], "+new-tab", "reattach lands as a tab");
    assert!(argv.contains(&tool), "attach target");
}

#[tokio::test]
async fn a_focus_on_an_attached_tool_presents_its_project_not_a_new_tab() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:shell");
    let daemon = tool_daemon(vec![session(&project, 1), session(&tool, 1)], &project).await;
    let reply = ask(
        &daemon,
        Request::Focus {
            session: tool.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert_eq!(launches[0][0], "gdbus");
    assert!(
        launches[0].iter().any(|a| a.contains("0x1234")),
        "the project's own surface: {launches:?}"
    );
    assert!(!launches[0].contains(&tool), "{launches:?}");
}

#[tokio::test]
async fn focus_attached_tool_presents_its_tab() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:shell");
    let table = vec![session(&project, 1), session(&tool, 2)];
    let sdir = crate::testutil::unique_dir("present");
    std::fs::create_dir_all(&sdir).unwrap();
    let state = sdir.join("registry.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, EventBus::default()).await;
    let reg_for_cb = registry.clone();
    let coupler = Arc::new(FakeCoupler {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus: Box::new(move |id| {
            let reg = reg_for_cb.clone();
            tokio::spawn(async move {
                reg.wm_event(WmEvent::FocusChanged { id: Some(id) }).await;
            });
        }),
    });
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let mut surfaces = std::collections::HashMap::new();
    surfaces.insert(project.clone(), "0x1234".to_string());
    surfaces.insert(tool.clone(), "0xabcd".to_string());
    let daemon = Arc::new(Daemon::new(
        coupler,
        Arc::new(FakeSessions {
            table: table.clone(),
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            surface: Mutex::new(surfaces),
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
        table,
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            sdir.join("hosts.toml"),
            host_tx,
        ),
    ));
    let token = daemon.registry.launch(&project).await.unwrap();
    let title = crate::token::title_for(&token, "proj");
    daemon
        .registry
        .wm_event(WmEvent::Opened(crate::registry::Window {
            id: WindowId(42),
            title,
            app_id: None,
            workspace: None,
            focused: false,
        }))
        .await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: tool.clone(),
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
        "presents the tool tab surface"
    );
}
