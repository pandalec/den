use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn tool_shell_execs_the_users_shell_not_the_literal_name() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "shell".to_string(),
            dir: Some(dir.to_string()),
            project: None,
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
        .position(|a| *a == format!("{project}:shell"))
        .unwrap();
    assert_eq!(
        &argv[name_idx + 1..name_idx + 4],
        &["den".to_string(), "gate".to_string(), "--".to_string()],
        "the gate wraps session commands"
    );
    assert_eq!(
        argv[name_idx + 4],
        expected,
        "shell tool must exec $SHELL, not the literal name"
    );
    assert!(attach_idx < name_idx);
}

#[tokio::test]
async fn tool_retries_through_transient_surface_env_not_found() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    daemon
        .sessions
        .env_var_errors
        .lock()
        .unwrap()
        .push("error: environment variable not found\n".to_string());
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "tab launch happens after the retry");
}

#[tokio::test]
async fn tool_restarts_when_the_argv_hash_changes() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:jitui-local");
    let mut stale = session(&tool, 1);
    stale.args = "00000000".to_string();
    let daemon = tool_daemon(vec![session(&project, 1), stale], &project).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "jitui-local".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec!["/home/p/dev/jitui".to_string()],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let kills = daemon.sessions.kills.lock().unwrap();
    assert_eq!(*kills, vec![tool.clone()], "stale-args session restarted");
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
async fn tool_with_matching_argv_hash_is_presented_not_restarted() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:jitui");
    let mut existing = session(&tool, 1);
    existing.args = naming::argv_hash(&["jitui".to_string()]);
    let daemon = tool_daemon(vec![session(&project, 1), existing], &project).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "jitui".to_string(),
            dir: Some(dir.to_string()),
            project: None,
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
        "attached tool is presented, not reattached as a new tab"
    );
}

#[tokio::test]
async fn tool_refreshes_the_stale_table_before_creating() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:lazygit");
    let mut existing = session(&tool, 1);
    existing.args = naming::argv_hash(&["lazygit".to_string()]);
    let daemon = tool_daemon(vec![session(&project, 1), existing], &project).await;
    daemon.table.retain_local(|s| s.name != tool).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            project: None,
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
async fn tool_create_in_flight_is_not_duplicated() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:lazygit");
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    let _marked = daemon
        .tab_launcher
        .tabs_in_flight(&tool)
        .expect("nothing marks it yet");
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            project: None,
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
async fn a_dropped_tool_request_does_not_leave_its_tab_marked() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    let request = || Request::Tool {
        name: "lazygit".to_string(),
        dir: Some(dir.to_string()),
        project: None,
        argv: vec!["lazygit".to_string()],
        env: vec![],
    };

    // Tab launches are serialized: holding that lock parks the request after
    // it marked the tab, and the timeout drops it like a client that hung up.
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
async fn tool_env_reaches_the_created_session() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "jitui".to_string(),
            dir: Some(dir.to_string()),
            project: None,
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
async fn tool_tab_title_respects_the_keep_mode() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let mut config = Config::default();
    config.tab_title.mode = crate::config::TabTitleMode::Keep;
    let daemon = tool_daemon_with_config(vec![session(&project, 1)], &project, config).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec![],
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
async fn tool_tab_title_uses_the_icon_map() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let mut config = Config::default();
    config.tab_title.mode = crate::config::TabTitleMode::Icon;
    config
        .tab_title
        .icons
        .insert("lazygit".to_string(), "\u{e70b}".to_string());
    let daemon = tool_daemon_with_config(vec![session(&project, 1)], &project, config).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec![],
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
async fn tool_with_explicit_argv_execs_it() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "scooter".to_string(),
            dir: Some(dir.to_string()),
            project: None,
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
        .position(|a| *a == format!("{project}:scooter"))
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
async fn a_tool_without_a_name_is_refused() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    for name in ["", "   "] {
        let Reply::Err(error) = ask(
            &daemon,
            Request::Tool {
                name: name.to_string(),
                dir: Some(dir.to_string()),
                project: None,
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
async fn tool_creates_tab_in_project_window() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    assert_eq!(argv[0], "ghostty");
    assert_eq!(argv[1], "+new-tab");
    assert_eq!(argv[2], "--surface-id=0x1234");
    assert!(
        argv.contains(&format!("{project}:lazygit")),
        "attach target"
    );
    let labels_idx = argv.iter().position(|a| a == "--labels").unwrap();
    assert!(argv[labels_idx + 1].starts_with("kind=tool"));
}

#[tokio::test]
async fn tool_without_surface_is_a_typed_error() {
    let daemon = tool_daemon(vec![session("abcd1234-den", 1)], "other-session").await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "lazygit".to_string(),
            dir: Some("/home/p/x".to_string()),
            project: None,
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error, got ok");
    };
    assert_eq!(error.code, ErrorCode::SpawnFailed);
    assert!(error.message.contains("no window"));
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn tool_with_explicit_project_uses_it_not_dir() {
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "yazi".to_string(),
            dir: Some("/home/p/x/docs".to_string()),
            project: Some(project.clone()),
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    let argv = &launches[0];
    assert!(argv.contains(&format!("{project}:yazi")), "{argv:?}");
    assert!(argv.contains(&format!("DEN_PROJECT={project}")), "{argv:?}");
    assert!(
        argv.contains(&format!("DEN_SESSION={project}:yazi")),
        "{argv:?}"
    );
    let c = argv.iter().position(|a| a == "-C").unwrap();
    assert_eq!(argv[c + 1], "/home/p/x/docs");
}

#[tokio::test]
async fn tool_with_unknown_or_hostile_project_fails_closed() {
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    for bad in ["f47a304a-docs", "../x", "a:b", "a\nb", ""] {
        let reply = ask(
            &daemon,
            Request::Tool {
                name: "yazi".to_string(),
                dir: Some("/home/p/x".to_string()),
                project: Some(bad.to_string()),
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
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    for name in ["a; rm -rf /", "/etc/passwd", "panda@den-b", "two words"] {
        let reply = ask(
            &daemon,
            Request::Tool {
                name: name.to_string(),
                dir: Some("/home/p/x".to_string()),
                project: None,
                argv: vec![],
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
    }
}

// --- remote-driven mode ---
