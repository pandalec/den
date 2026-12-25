use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn attach_session_of_an_existing_session_carries_the_den_env() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let tab = naming::tab_name(&workspace, "lazygit");
    let daemon = test_daemon(
        vec![session(&workspace, 1), session(&tab, 0)],
        Box::new(|_| {}),
    )
    .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::AttachSession {
            session: tab.clone(),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session failed");
    };
    assert_eq!(value["existing"], true);
    let env: Vec<&str> = value["attach"]["env"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        env.contains(&format!("DEN_SESSION={tab}").as_str()),
        "{env:?}"
    );
    assert!(
        env.contains(&format!("DEN_WORKSPACE={workspace}").as_str()),
        "{env:?}"
    );
}

#[tokio::test]
async fn attach_session_creates_a_missing_tab_from_the_hosts_own_config() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&workspace, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master], Box::new(|_| {})).await;
    let tab = naming::tab_name(&workspace, "lazygit");
    let Reply::Ok(value) = ask(
        &daemon,
        Request::AttachSession {
            session: tab.clone(),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session failed");
    };
    assert_eq!(value["existing"], false);
    assert_eq!(value["attach"]["argv"], serde_json::json!(["lazygit"]));
    assert_eq!(value["attach"]["dir"], "/home/p/x");
    let labels = value["attach"]["labels"].to_string();
    assert!(labels.contains("kind=tab") && labels.contains(&format!("workspace={workspace}")));
}

#[tokio::test]
async fn attach_session_refuses_what_it_cannot_derive_from_a_name() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    for bad in [
        "",
        "..",
        "a/b",
        "-x",
        "a\nb",
        "nosuch",
        "abcd1234-nosuch:tool",
    ] {
        let reply = ask(
            &daemon,
            Request::AttachSession {
                session: bad.to_string(),
                route: None,
                client: None,
            },
        )
        .await;
        assert!(matches!(reply, Reply::Err(_)), "{bad:?}: {reply:?}");
    }
}

#[tokio::test]
async fn claim_closes_only_a_screen_this_machine_has() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let reply = ask(
        &daemon,
        Request::Claim {
            workspace: "abcd1234-den".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let reply = ask(
        &daemon,
        Request::Claim {
            workspace: "../x".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Err(_)), "{reply:?}");
}

#[tokio::test]
async fn attach_session_makes_the_landing_shell_of_a_host() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::AttachSession {
            session: "ssh-laptop".to_string(),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session failed");
    };
    assert_eq!(value["attach"]["labels"], serde_json::json!(["kind=ssh"]));
    assert_eq!(value["attach"]["argv"].as_array().unwrap().len(), 1);
    assert!(
        value["attach"]["argv"][0]
            .as_str()
            .unwrap()
            .starts_with('/')
    );
}

async fn daemon_with_fake_table(
    fake_table: Vec<ZmxSession>,
    daemon_table: Vec<ZmxSession>,
) -> Arc<Daemon<FakeSessions>> {
    let dir = crate::testutil::unique_dir("attach-race");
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
    let sessions = Arc::new(FakeSessions {
        table: fake_table,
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
    Arc::new(
        Daemon::new(
            screen,
            sessions,
            registry,
            ConfigSource {
                config: Config::default(),
                path: crate::testutil::unique_dir("config").join("den.toml"),
            },
            daemon_table,
            bus,
            HostRegistry::new(
                SshTransport::with_runner(Arc::new(FakeRunner)),
                tokio::sync::RwLock::new(Hosts::default()),
                dir.join("hosts.toml"),
                host_tx,
            ),
        )
        .with_journal(journal),
    )
}

#[tokio::test]
async fn attach_session_waits_for_a_journaled_session_to_be_listed() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    // zmx already lists the session; the daemon's polled table has not caught up.
    let daemon = daemon_with_fake_table(vec![session(&workspace, 1)], vec![]).await;
    daemon.registry.launch(&workspace).await.unwrap();
    let reply = ask(
        &daemon,
        Request::AttachSession {
            session: workspace.clone(),
            route: None,
            client: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("attach-session should have refreshed and found the session, got {reply:?}");
    };
    assert_eq!(
        value["existing"], true,
        "the session was found after the refresh"
    );
    assert_eq!(value["session"], workspace, "the reply names the session");
}

#[tokio::test]
async fn attach_session_refuses_a_session_the_journal_never_expected() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let Reply::Err(error) = ask(
        &daemon,
        Request::AttachSession {
            session: "nosuch".to_string(),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("expected NoSession for a session that does not exist");
    };
    assert_eq!(error.code, ErrorCode::NoSession);
}

#[tokio::test]
async fn attach_session_refuses_a_journaled_session_zmx_does_not_list() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    // The journal expects the session but zmx never lists it: the launch
    // stays pending through the bounded wait and the attach fails with NoSession.
    let daemon = daemon_with_fake_table(vec![], vec![]).await;
    daemon.registry.launch(&workspace).await.unwrap();
    let Reply::Err(error) = ask(
        &daemon,
        Request::AttachSession {
            session: workspace.clone(),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("expected NoSession after the bounded wait");
    };
    assert_eq!(error.code, ErrorCode::NoSession);
}

#[tokio::test]
async fn tab_shell_execs_the_users_shell_not_the_literal_name() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    let reply = ask(
        &daemon,
        Request::Tab {
            name: "shell".to_string(),
            dir: Some(dir.to_string()),
            workspace: None,
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    let argv = &launches[0];
    let attach_idx = argv.iter().position(|a| a == "attach").unwrap();
    let expected = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
    let name_idx = argv
        .iter()
        .position(|a| *a == format!("{workspace}:shell"))
        .unwrap();
    assert_eq!(
        &argv[name_idx + 1..name_idx + 4],
        &["den".to_string(), "gate".to_string(), "--".to_string()],
        "the gate wraps session commands"
    );
    assert_eq!(
        argv[name_idx + 4],
        expected,
        "shell tab must exec $SHELL, not the literal name"
    );
    assert!(attach_idx < name_idx);
}

#[tokio::test]
async fn tab_retries_through_transient_screen_env_not_found() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    daemon
        .sessions
        .env_var_errors
        .lock()
        .unwrap()
        .push("error: environment variable not found\n".to_string());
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
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "tab launch happens after the retry");
}

#[tokio::test]
async fn tab_restarts_when_the_argv_hash_changes() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let tab = format!("{workspace}:jitui-local");
    let mut stale = session(&tab, 1);
    stale.args = "00000000".to_string();
    let daemon = tab_daemon(vec![session(&workspace, 1), stale], &workspace).await;
    let reply = ask(
        &daemon,
        Request::Tab {
            name: "jitui-local".to_string(),
            dir: Some(dir.to_string()),
            workspace: None,
            argv: vec!["/home/p/dev/jitui".to_string()],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let kills = daemon.sessions.kills.lock().unwrap();
    assert_eq!(*kills, vec![tab.clone()], "stale-args session restarted");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    let labels_idx = argv.iter().position(|a| a == "--labels").unwrap();
    assert!(
        argv[labels_idx + 1].contains(&format!(
            "args={}",
            naming::argv_hash(&["/home/p/dev/jitui".to_string()])
        )),
        "creation pins the args hash: {}",
        argv[labels_idx + 1]
    );
}

#[tokio::test]
async fn tab_with_matching_argv_hash_is_presented_not_restarted() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let tab = format!("{workspace}:jitui");
    let mut existing = session(&tab, 1);
    existing.args = naming::argv_hash(&["jitui".to_string()]);
    let daemon = tab_daemon(vec![session(&workspace, 1), existing], &workspace).await;
    let reply = ask(
        &daemon,
        Request::Tab {
            name: "jitui".to_string(),
            dir: Some(dir.to_string()),
            workspace: None,
            argv: vec!["jitui".to_string()],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let kills = daemon.sessions.kills.lock().unwrap();
    assert!(kills.is_empty(), "same argv must not restart: {kills:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        !launches
            .iter()
            .any(|argv| argv.contains(&"+new-tab".to_string())),
        "attached tab is presented, not reattached as a new tab"
    );
}

#[tokio::test]
async fn a_live_session_the_journal_knows_is_not_killed_or_duplicated() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let tab = format!("{workspace}:lazygit");
    let mut existing = session(&tab, 1);
    existing.args = naming::argv_hash(&["lazygit".to_string()]);
    let daemon = tab_daemon(vec![session(&workspace, 1), existing], &workspace).await;
    daemon.refresh_local().await.unwrap();
    daemon.table.retain_local(|s| s.name != tab).await;
    let reply = ask(
        &daemon,
        Request::Tab {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            workspace: None,
            argv: vec!["lazygit".to_string()],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let kills = daemon.sessions.kills.lock().unwrap();
    assert!(
        kills.is_empty(),
        "a session alive in zmx must not be killed or duplicated: {kills:?}"
    );
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        !launches
            .iter()
            .any(|argv| argv.contains(&"ghostty".to_string())),
        "an attached live session is focused, not respawned: {launches:?}"
    );
}

#[tokio::test]
async fn tab_create_in_flight_is_not_duplicated() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let tab = format!("{workspace}:lazygit");
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    let _marked = daemon
        .tab_launcher
        .tabs_in_flight(&tab)
        .expect("nothing marks it yet");
    let reply = ask(
        &daemon,
        Request::Tab {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            workspace: None,
            argv: vec!["lazygit".to_string()],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        launches.is_empty(),
        "a create already in flight must not spawn a second tab: {launches:?}"
    );
}

#[tokio::test]
async fn a_dropped_tab_request_does_not_leave_its_tab_marked() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    let request = || Request::Tab {
        name: "lazygit".to_string(),
        dir: Some(dir.to_string()),
        workspace: None,
        argv: vec!["lazygit".to_string()],
        env: vec![],
    };

    let stalled = daemon.tab_launcher.slot().await;
    let dropped = tokio::time::timeout(
        std::time::Duration::from_millis(100),
        ask(&daemon, request()),
    )
    .await;
    assert!(
        dropped.is_err(),
        "the launch is parked behind the held lock"
    );
    drop(stalled);

    let reply = ask(&daemon, request()).await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    assert_eq!(
        daemon.sessions.launches.lock().unwrap().len(),
        1,
        "a request dropped mid-flight must not answer a later one as already created"
    );
}

#[tokio::test]
async fn tab_env_reaches_the_created_session() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    let reply = ask(
        &daemon,
        Request::Tab {
            name: "jitui".to_string(),
            dir: Some(dir.to_string()),
            workspace: None,
            argv: vec!["jitui".to_string()],
            env: vec!["NVIM=/run/user/1000/nvim/abcd.sock".to_string()],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    let env_idx = argv.iter().position(|a| a == "env").expect("env wrapper");
    let c_idx = argv
        .iter()
        .position(|a| a == "-C")
        .expect("cwd wrapper: ghostty tabs do not inherit the CLI cwd");
    assert_eq!(argv[c_idx + 1], dir);
    assert!(argv.contains(&"NVIM=/run/user/1000/nvim/abcd.sock".to_string()));
    let zmx_idx = argv.iter().position(|a| a == "zmx").expect("zmx after env");
    assert!(
        env_idx < zmx_idx,
        "env vars travel inside the tab command line, not the spawning process"
    );
}

#[tokio::test]
async fn tab_tab_title_respects_the_keep_mode() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let mut config = Config::default();
    config.tab_title.mode = crate::config::TabTitleMode::Keep;
    let daemon = tab_daemon_with_config(vec![session(&workspace, 1)], &workspace, config).await;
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
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        !launches[0].iter().any(|a| a.starts_with("--title")),
        "keep mode must not pin a tab title"
    );
}

#[tokio::test]
async fn tab_tab_title_uses_the_icon_map() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let mut config = Config::default();
    config.tab_title.mode = crate::config::TabTitleMode::Icon;
    config
        .tab_title
        .icons
        .insert("lazygit".to_string(), "\u{e70b}".to_string());
    let daemon = tab_daemon_with_config(vec![session(&workspace, 1)], &workspace, config).await;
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
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        launches[0]
            .iter()
            .any(|a| *a == "--title=\u{e70b}  lazygit"),
        "icon mode prefixes the mapped glyph"
    );
}

#[tokio::test]
async fn tab_tab_title_format_renders_placeholders() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let workspace_display = naming::workspace_display(&workspace);
    let mut config = Config::default();
    config.tab_title.format = Some("{icon} {tool_name} ({session_name})".to_string());
    config
        .tab_title
        .icons
        .insert("lazygit".to_string(), "\u{e70b}".to_string());
    let daemon = tab_daemon_with_config(vec![session(&workspace, 1)], &workspace, config).await;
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
    let launches = daemon.sessions.launches.lock().unwrap();
    let expected = format!("--title=\u{e70b} lazygit ({workspace_display})");
    assert!(
        launches[0].contains(&expected),
        "format mode renders all placeholders, expected {expected:?}"
    );
}

#[tokio::test]
async fn tab_with_explicit_argv_execs_it() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    let reply = ask(
        &daemon,
        Request::Tab {
            name: "scooter".to_string(),
            dir: Some(dir.to_string()),
            workspace: None,
            argv: vec![
                "scooter".to_string(),
                "--hidden".to_string(),
                "--files-to-exclude=build/**".to_string(),
            ],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    let name_idx = argv
        .iter()
        .position(|a| *a == format!("{workspace}:scooter"))
        .unwrap();
    assert_eq!(argv[name_idx + 1], "den", "gate wraps exec argv");
    assert_eq!(argv[name_idx + 3], "--", "gate separator");
    assert_eq!(argv[name_idx + 4], "scooter", "exec argv[0]");
    assert_eq!(argv[name_idx + 5], "--hidden", "exec argv[1]");
    assert!(
        argv.contains(&"--files-to-exclude=build/**".to_string()),
        "exec argv[2]"
    );
}

#[tokio::test]
async fn tab_without_argv_uses_the_configured_tool_command() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let hash = naming::dir_hash(std::path::Path::new(dir));
    let mut config = Config::default();
    config.tools = vec![crate::config::AutostartTab {
        name: "lazygit".to_string(),
        cmd: crate::config::CommandLine::Argv(vec![
            "sh".to_string(),
            "-c".to_string(),
            "echo {hash} {dir}".to_string(),
        ]),
    }];
    let daemon = tab_daemon_with_config(vec![session(&workspace, 1)], &workspace, config).await;
    let reply = ask(
        &daemon,
        Request::Tab {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            workspace: None,
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    let name_idx = argv
        .iter()
        .position(|a| *a == format!("{workspace}:lazygit"))
        .unwrap();
    assert_eq!(
        &argv[name_idx + 1..name_idx + 4],
        &["den".to_string(), "gate".to_string(), "--".to_string()],
        "the gate wraps session commands"
    );
    assert_eq!(
        &argv[name_idx + 4..name_idx + 7],
        &[
            "sh".to_string(),
            "-c".to_string(),
            format!("echo {hash} {dir}")
        ],
        "the configured command runs with placeholders filled"
    );
}

#[tokio::test]
async fn tab_with_explicit_argv_ignores_the_configured_tool() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let mut config = Config::default();
    config.tools = vec![crate::config::AutostartTab {
        name: "scooter".to_string(),
        cmd: crate::config::CommandLine::Argv(vec![
            "sh".to_string(),
            "-c".to_string(),
            "echo from-config".to_string(),
        ]),
    }];
    let daemon = tab_daemon_with_config(vec![session(&workspace, 1)], &workspace, config).await;
    let reply = ask(
        &daemon,
        Request::Tab {
            name: "scooter".to_string(),
            dir: Some(dir.to_string()),
            workspace: None,
            argv: vec![
                "sh".to_string(),
                "-c".to_string(),
                "echo explicit".to_string(),
            ],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    assert!(argv.contains(&"echo explicit".to_string()), "{argv:?}");
    assert!(!argv.contains(&"echo from-config".to_string()), "{argv:?}");
}

#[tokio::test]
async fn tab_without_argv_falls_back_to_the_name_when_no_tool_matches() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let mut config = Config::default();
    config.tools = vec![crate::config::AutostartTab {
        name: "yazi".to_string(),
        cmd: "yazi".into(),
    }];
    let daemon = tab_daemon_with_config(vec![session(&workspace, 1)], &workspace, config).await;
    let reply = ask(
        &daemon,
        Request::Tab {
            name: "sh".to_string(),
            dir: Some(dir.to_string()),
            workspace: None,
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    let name_idx = argv
        .iter()
        .position(|a| *a == format!("{workspace}:sh"))
        .unwrap();
    assert_eq!(
        argv[name_idx + 4],
        "sh",
        "the tab name stays the command when no tool matches"
    );
}

#[tokio::test]
async fn attach_session_prefers_tools_over_autostart_and_keeps_the_fallback() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&workspace, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master], Box::new(|_| {})).await;
    let mut config = Config::default();
    config.tools = vec![crate::config::AutostartTab {
        name: "lazygit".to_string(),
        cmd: crate::config::CommandLine::Argv(vec![
            "lazygit".to_string(),
            "--from-tools".to_string(),
        ]),
    }];
    config.workspace.autostart = vec![
        crate::config::AutostartTab {
            name: "lazygit".to_string(),
            cmd: crate::config::CommandLine::Argv(vec![
                "lazygit".to_string(),
                "--from-autostart".to_string(),
            ]),
        },
        crate::config::AutostartTab {
            name: "yazi".to_string(),
            cmd: crate::config::CommandLine::Argv(vec![
                "yazi".to_string(),
                "--from-autostart".to_string(),
            ]),
        },
    ];
    daemon.replace_config(config);
    let lazygit = naming::tab_name(&workspace, "lazygit");
    let Reply::Ok(value) = ask(
        &daemon,
        Request::AttachSession {
            session: lazygit,
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session failed for lazygit");
    };
    assert_eq!(
        value["attach"]["argv"],
        serde_json::json!(["lazygit", "--from-tools"]),
        "tools win over autostart for the same name"
    );
    let yazi = naming::tab_name(&workspace, "yazi");
    let Reply::Ok(value) = ask(
        &daemon,
        Request::AttachSession {
            session: yazi,
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session failed for yazi");
    };
    assert_eq!(
        value["attach"]["argv"],
        serde_json::json!(["yazi", "--from-autostart"]),
        "autostart stays the fallback when no tool matches"
    );
}

#[tokio::test]
async fn a_tab_without_a_name_is_refused() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    for name in ["", "   "] {
        let Reply::Err(error) = ask(
            &daemon,
            Request::Tab {
                name: name.to_string(),
                dir: Some(dir.to_string()),
                workspace: None,
                argv: vec![],
                env: vec![],
            },
        )
        .await
        else {
            panic!("expected an error for {name:?}");
        };
        assert_eq!(error.code, ErrorCode::InvalidArgument, "{name:?}");
        assert!(error.message.contains("needs a name"), "{}", error.message);
    }
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn tab_creates_tab_in_workspace_screen() {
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
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    assert_eq!(argv[0], "ghostty");
    assert_eq!(argv[2], "+new-tab");
    assert_eq!(argv[3], "--surface-id=0x1234");
    assert!(
        argv.contains(&format!("{workspace}:lazygit")),
        "attach target"
    );
    let labels_idx = argv.iter().position(|a| a == "--labels").unwrap();
    assert!(argv[labels_idx + 1].starts_with("kind=tab"));
}

#[tokio::test]
async fn a_failed_tab_spawn_is_not_registered_and_can_be_retried() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    let request = || Request::Tab {
        name: "lazygit".to_string(),
        dir: Some("/home/p/x".to_string()),
        workspace: None,
        argv: vec!["sh".to_string()],
        env: vec![],
    };
    *daemon.sessions.fail_launch_once.lock().unwrap() = true;
    let Reply::Err(error) = ask(&daemon, request()).await else {
        panic!("the injected spawn failure succeeded");
    };
    assert_eq!(error.code, ErrorCode::SpawnFailed);
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    assert_eq!(daemon.registry.count().await, 0);

    let reply = ask(&daemon, request()).await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    assert_eq!(daemon.sessions.launches.lock().unwrap().len(), 1);
    assert_eq!(daemon.registry.count().await, 1);
}

#[tokio::test]
async fn tab_without_screen_is_a_typed_error() {
    let daemon = tab_daemon(vec![session("abcd1234-den", 1)], "other-session").await;
    let reply = ask(
        &daemon,
        Request::Tab {
            name: "lazygit".to_string(),
            dir: Some("/home/p/x".to_string()),
            workspace: None,
            argv: vec!["sh".to_string()],
            env: vec![],
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error, got ok");
    };
    assert_eq!(error.code, ErrorCode::SpawnFailed);
    assert!(error.message.contains("no screen"));
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn tab_with_explicit_workspace_uses_it_not_dir() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    let reply = ask(
        &daemon,
        Request::Tab {
            name: "yazi".to_string(),
            dir: Some("/home/p/x/docs".to_string()),
            workspace: Some(workspace.clone()),
            argv: vec!["sh".to_string()],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    let argv = &launches[0];
    assert!(argv.contains(&format!("{workspace}:yazi")), "{argv:?}");
    assert!(
        argv.contains(&format!("DEN_WORKSPACE={workspace}")),
        "{argv:?}"
    );
    assert!(
        argv.contains(&format!("DEN_SESSION={workspace}:yazi")),
        "{argv:?}"
    );
    let c = argv.iter().position(|a| a == "-C").unwrap();
    assert_eq!(argv[c + 1], "/home/p/x/docs");
}

#[tokio::test]
async fn tab_with_unknown_or_hostile_workspace_fails_closed() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    for bad in ["f47a304a-docs", "../x", "a:b", "a\nb", ""] {
        let reply = ask(
            &daemon,
            Request::Tab {
                name: "yazi".to_string(),
                dir: Some("/home/p/x".to_string()),
                workspace: Some(bad.to_string()),
                argv: vec![],
                env: vec![],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Err(_)), "{bad:?}: {reply:?}");
    }
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn every_label_den_writes_survives_zmx_validation() {
    // zmx refuses an attach whose label value has anything but [a-zA-Z0-9-_.],
    // and the tab then dies instead of drawing: no user input may reach it raw.
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    for name in ["a; rm -rf /", "/etc/passwd", "panda@den-b", "two words"] {
        let reply = ask(
            &daemon,
            Request::Tab {
                name: name.to_string(),
                dir: Some("/home/p/x".to_string()),
                workspace: None,
                argv: vec!["sh".to_string()],
                env: vec![],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "{name:?}: {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        let argv = launches.last().expect("a launch");
        let at = argv.iter().position(|a| a == "--labels").expect("labels");
        for pair in argv[at + 1].split(' ') {
            let (_, value) = pair.split_once('=').expect("k=v");
            assert!(
                value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')),
                "{name:?} left {value:?} in the labels"
            );
        }
        assert!(
            fake_zmx_label_check(&argv[at + 1]),
            "{name:?}: zmx would refuse {}",
            argv[at + 1]
        );
    }
}

#[tokio::test]
async fn a_tab_whose_derived_command_is_not_a_program_is_refused() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    for name in ["rmt15-nosuch-program", "no/such/program"] {
        let reply = ask(
            &daemon,
            Request::Tab {
                name: name.to_string(),
                dir: Some(dir.to_string()),
                workspace: None,
                argv: vec![],
                env: vec![],
            },
        )
        .await;
        let Reply::Err(error) = reply else {
            panic!("expected a refusal for {name:?}, got {reply:?}");
        };
        assert_eq!(error.code, ErrorCode::InvalidArgument, "{name:?}");
        assert!(
            error.message.contains("is not an executable program"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("pass -- <argv>"),
            "{}",
            error.message
        );
    }
    assert!(
        daemon.sessions.launches.lock().unwrap().is_empty(),
        "a tab whose command cannot run must not spawn"
    );
}

#[tokio::test]
async fn a_tab_with_explicit_argv_keeps_a_hostile_name_as_a_label() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    let reply = ask(
        &daemon,
        Request::Tab {
            name: "my tool@x".to_string(),
            dir: Some(dir.to_string()),
            workspace: None,
            argv: vec!["sh".to_string(), "-c".to_string(), "sleep 60".to_string()],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    let name_idx = argv
        .iter()
        .position(|a| *a == format!("{workspace}:my_tool_x"))
        .unwrap();
    assert_eq!(argv[name_idx + 1], "den", "gate wraps exec argv");
    assert_eq!(argv[name_idx + 4], "sh", "exec argv[0]");
    assert_eq!(argv[name_idx + 5], "-c", "exec argv[1]");
    assert_eq!(argv[name_idx + 6], "sleep 60", "exec argv[2]");
}
