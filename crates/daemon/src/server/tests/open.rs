use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn open_spawns_the_autostart_tab_as_the_screens_first_tab() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(Path::new(dir));
    let mut config = Config::default();
    config.workspace.autostart = vec![crate::config::AutostartTab {
        name: "neovim".to_string(),
        cmd: "nvim --listen {runtime}/nvim/{hash}.sock".into(),
    }];
    let daemon = tab_daemon_with_config(vec![], &workspace, config).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some(dir.to_string()),
            cmd: vec![],
            attach: false,
            mode: None,
            reopen: false,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "one screen spawn");
    let argv = &launches[0];
    assert_eq!(argv[0], "ghostty");
    assert_eq!(argv[2], "+new-window");
    let session = format!("{workspace}:neovim");
    let idx = argv.iter().position(|a| *a == session).unwrap();
    assert!(argv[idx + 1..idx + 4].contains(&"den".to_string()));
    assert!(argv.contains(&"nvim".to_string()), "autostart argv exec");
    assert!(
        argv.iter()
            .any(|a| !a.contains("{runtime}") && a.ends_with(".sock")),
        "hash and runtime substituted: {argv:?}"
    );
    let labels_idx = argv.iter().position(|a| *a == "--labels").unwrap();
    let labels = &argv[labels_idx + 1];
    assert!(labels.contains("kind=tab"));
    assert!(labels.contains(&format!("workspace={workspace}")));
    for pair in labels.split(' ') {
        let (_, value) = pair.split_once('=').expect("k=v");
        assert!(
            value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')),
            "a label value outside the zmx charset: {value:?}"
        );
    }
    assert!(
        fake_zmx_label_check(labels),
        "zmx would refuse the labels: {labels}"
    );
}

#[tokio::test]
async fn open_detached_with_an_explicit_command_never_spawns_a_screen() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(Path::new(dir));
    let daemon = tab_daemon(vec![], &workspace).await;
    let reply = ask(
        &daemon,
        Request::OpenDetached {
            dir: Some(dir.to_string()),
            cmd: vec!["sh".to_string(), "-c".to_string(), "sleep 30".to_string()],
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected a detached open, got {reply:?}");
    };
    assert_eq!(value["existing"], false);
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0][0], "detached");
    assert_eq!(launches[0][1], workspace);
    assert!(launches[0].iter().any(|arg| arg == "sleep 30"));
    assert!(!launches[0].iter().any(|arg| arg == "ghostty"));
}

#[tokio::test]
async fn open_detached_with_the_default_launcher_never_spawns_a_screen() {
    let dir = "/home/p/y";
    let workspace = naming::workspace_name(Path::new(dir));
    let daemon = tab_daemon(vec![], &workspace).await;
    let reply = ask(
        &daemon,
        Request::OpenDetached {
            dir: Some(dir.to_string()),
            cmd: vec![],
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected a detached open, got {reply:?}");
    };
    assert_eq!(value["existing"], false);
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0][0], "detached");
    assert_eq!(launches[0][1], workspace);
    assert!(launches[0].iter().any(|arg| arg == "nvim"));
    assert!(!launches[0].iter().any(|arg| arg == "ghostty"));
}

#[tokio::test]
async fn open_detached_recreates_a_member_missing_from_the_fresh_listing() {
    let dir = "/home/p/stale";
    let workspace = naming::workspace_name(Path::new(dir));
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    *daemon.sessions.gone_after_kill.lock().unwrap() = true;
    let reply = ask(
        &daemon,
        Request::OpenDetached {
            dir: Some(dir.to_string()),
            cmd: vec![],
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected a detached open, got {reply:?}");
    };
    assert_eq!(value["existing"], false);
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0][0], "detached");
    assert_eq!(launches[0][1], workspace);
}

#[tokio::test]
async fn open_detached_reuses_a_member_in_the_fresh_listing() {
    let dir = "/home/p/live";
    let workspace = naming::workspace_name(Path::new(dir));
    let daemon = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    let reply = ask(
        &daemon,
        Request::OpenDetached {
            dir: Some(dir.to_string()),
            cmd: vec![],
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected a detached open, got {reply:?}");
    };
    assert_eq!(value["existing"], true);
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn open_attaches_the_first_member_in_the_callers_terminal() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(Path::new(dir));
    let tab = format!("{workspace}:neovim");
    let mut existing = session(&tab, 0);
    existing
        .labels
        .insert("tab".to_string(), "neovim".to_string());
    existing
        .labels
        .insert("workspace".to_string(), workspace.clone());
    let daemon = tab_daemon(vec![existing], &workspace).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some(dir.to_string()),
            cmd: vec![],
            attach: true,
            mode: None,
            reopen: false,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["session"].as_str().unwrap(), tab);
    assert_eq!(value["existing"], true);
    let attach = &value["attach"];
    assert_eq!(attach["session"].as_str().unwrap(), tab);
    assert!(
        attach["title"].is_null(),
        "the wire field stays but carries no token: {attach}"
    );
    let env = attach["env"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e.as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    assert!(
        env.iter()
            .any(|e| e.starts_with("DEN_LAUNCH=") && e.len() == "DEN_LAUNCH=".len() + 32),
        "the attach env carries the launch marker: {env:?}"
    );
    let labels = attach["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap_or_default())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(labels.contains("kind=tab"));
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        launches.is_empty(),
        "no screen spawn for an in-terminal attach: {launches:?}"
    );
}

#[tokio::test]
async fn restoring_an_empty_workspace_without_a_directory_is_an_error_not_a_guess() {
    let workspace = naming::workspace_name(Path::new("/home/p/x"));
    let daemon = tab_daemon_with_config(vec![], &workspace, two_autostart_tabs()).await;
    let result = daemon.restore_workspace(&workspace, None).await;
    let Err(error) = result else {
        panic!("expected an error");
    };
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert!(error.message.contains("den open"), "{}", error.message);
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn open_in_a_terminal_hands_back_only_the_first_autostart_tab() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(Path::new(dir));
    let daemon = tab_daemon_with_config(vec![], &workspace, two_autostart_tabs()).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some(dir.to_string()),
            cmd: vec![],
            attach: true,
            mode: None,
            reopen: false,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(
        value["attach"]["session"].as_str().unwrap(),
        format!("{workspace}:editor")
    );
    assert!(
        daemon.sessions.launches.lock().unwrap().is_empty(),
        "the client hosts the first tab itself; the others are not started"
    );
}

#[tokio::test]
async fn open_never_hands_a_workspace_to_another_machine() {
    let daemon = remote_daemon(vec![]).await;
    let name = naming::workspace_name(Path::new("/home/panda/git/den"));
    daemon
        .set_host_table("testhost", vec![session(&name, 1)])
        .await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("/home/panda/git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: None,
            reopen: false,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(
        value["session"],
        name.as_str(),
        "a local session, not the host's"
    );
    assert_eq!(value["host"], serde_json::Value::Null);
    assert_eq!(value["existing"], false);
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "the local screen was opened");
    assert_eq!(launches[0][0], "ghostty");
}

#[tokio::test]
async fn open_rejects_relative_dirs_and_normalizes_absolute_ones() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some(".".to_string()),
            cmd: vec![],
            attach: true,
            mode: None,
            reopen: false,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("relative dir must be refused, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::NotFound);

    let session_of = |reply: Reply| match reply {
        Reply::Ok(value) => value["session"].as_str().unwrap().to_string(),
        Reply::Err(e) => panic!("expected ok, got {e:?}"),
        _ => panic!("expected Ok variant"),
    };
    let open = |dir: &str| Request::Open {
        dir: Some(dir.to_string()),
        cmd: vec![],
        attach: true,
        mode: None,
        reopen: false,
    };
    let plain = session_of(ask(&daemon, open("/home/p/den")).await);
    assert_eq!(plain, naming::workspace_name(Path::new("/home/p/den")));
    assert_eq!(session_of(ask(&daemon, open("/home/p/den/")).await), plain);
    assert_eq!(session_of(ask(&daemon, open("/home/p/./den")).await), plain);
}

#[tokio::test]
async fn open_with_host_path_creates_remote_workspace() {
    let command: &'static str =
        Box::leak(crate::ssh::remote_path_command("~/Git/den").into_boxed_str());
    let daemon = remote_daemon(vec![
        (
            command,
            ok_output("/home/panda/Git/den\n/home/panda\n\nhostbox\n"),
        ),
        ("ping --json", ok_output(&ping_json(true))),
    ])
    .await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("testhost:~/Git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: None,
            reopen: false,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["existing"], false);
    let expected = naming::workspace_name_in(
        Path::new("/home/panda/Git/den"),
        Some(Path::new("/home/panda")),
        Some("hostbox"),
    );
    assert_eq!(
        expected,
        naming::workspace_name_in(
            Path::new("/Users/p/Git/den"),
            Some(Path::new("/Users/p")),
            Some("hostbox")
        )
    );
    assert_ne!(
        expected,
        naming::workspace_name(Path::new("/home/panda/Git/den")),
        "the local machine must never name a remote workspace"
    );
    assert_eq!(value["session"], format!("testhost/{expected}"));
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    assert!(
        launches[0]
            .iter()
            .any(|arg| arg == "DEN_REMOTE_HOST=testhost")
    );
    assert!(
        launches[0]
            .iter()
            .any(|arg| arg == &format!("DEN_REMOTE_SESSION={expected}"))
    );
    let command = launches[0].last().unwrap();
    assert!(
        command.starts_with(
            "cd /home/panda/Git/den && env \"$(command -v den || echo $HOME/.local/bin/den)\" open-detached . -- nvim >/dev/null && "
        ),
        "the tab lets the host create the workspace without drawing there, got {command}"
    );
    assert!(
        command.contains(&format!("attach-session {expected}")),
        "then attaches it through the host's den, got {command}"
    );
}

#[tokio::test]
async fn open_ssh_mode_on_an_unregistered_host_is_a_typed_error() {
    let daemon = remote_daemon(vec![]).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("other.host:~/Git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: Some(den_config::HostMode::Ssh),
            reopen: false,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error");
    };
    assert_eq!(error.code, ErrorCode::NotProvisioned);
    assert!(error.message.contains("host add"), "{}", error.message);
    assert!(error.message.contains("--mode mount"), "{}", error.message);
}

#[tokio::test]
async fn open_ssh_mode_refuses_an_incompatible_host_before_drawing() {
    let command: &'static str =
        Box::leak(crate::ssh::remote_path_command("~/Git/den").into_boxed_str());
    let daemon = remote_daemon(vec![
        (
            command,
            ok_output("/home/panda/Git/den\n/home/panda\n\nhostbox\n"),
        ),
        (
            "ping --json",
            ok_output(&ping_json_range(
                1,
                1,
                den_protocol::Capabilities::default(),
            )),
        ),
    ])
    .await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("testhost:~/Git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: Some(den_config::HostMode::Ssh),
            reopen: false,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("an incompatible host must not be reported as open, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message.contains("protocol 1"), "{}", error.message);
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn open_ssh_mode_refuses_a_host_without_zmx_before_drawing() {
    let command: &'static str =
        Box::leak(crate::ssh::remote_path_command("~/Git/den").into_boxed_str());
    let daemon = remote_daemon(vec![
        (
            command,
            ok_output("/home/panda/Git/den\n/home/panda\n\nhostbox\n"),
        ),
        (
            "ping --json",
            ok_output(&ping_json_range(2, 2, den_protocol::Capabilities::DRAW)),
        ),
    ])
    .await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("testhost:~/Git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: Some(den_config::HostMode::Ssh),
            reopen: false,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("a host without zmx must not be reported as open, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::NotProvisioned);
    assert!(error.message.contains("no zmx"), "{}", error.message);
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn open_ssh_mode_refuses_a_host_without_den_before_drawing() {
    let command: &'static str =
        Box::leak(crate::ssh::remote_path_command("~/Git/den").into_boxed_str());
    let daemon = remote_daemon(vec![(
        command,
        ok_output("/home/panda/Git/den\n/home/panda\n\nhostbox\n"),
    )])
    .await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("testhost:~/Git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: Some(den_config::HostMode::Ssh),
            reopen: false,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("a host without den must not be reported as open, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::NotProvisioned);
    assert!(error.message.contains("host add"), "{}", error.message);
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn open_an_unregistered_host_goes_for_the_mount() {
    let daemon = remote_daemon(vec![]).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("other.host:~/Git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: None,
            reopen: false,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::UnreachableHost);
    assert!(
        error.message.contains("home directory") || error.message.contains("sshfs"),
        "{}",
        error.message
    );
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn reopen_does_not_answer_already_open_and_leave_the_other_mode_there() {
    let command: &'static str =
        Box::leak(crate::ssh::remote_path_command("~/Git/den").into_boxed_str());
    let workspace = naming::workspace_name_in(
        Path::new("/home/panda/Git/den"),
        Some(Path::new("/home/panda")),
        Some("hostbox"),
    );
    let listing: &'static str = Box::leak(
        format!(
            "name={workspace}\tclients=1\tcreated=10\tcwd=file:///home/panda/Git/den\tcmd=nvim\t\
             kind=workspace\n"
        )
        .into_boxed_str(),
    );
    let daemon = remote_daemon(vec![
        (
            command,
            ok_output("/home/panda/Git/den\n/home/panda\n\nhostbox\n"),
        ),
        ("zmx", ok_output(listing)),
        ("ping --json", ok_output(&ping_json(true))),
    ])
    .await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("testhost:~/Git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: Some(den_config::HostMode::Ssh),
            reopen: true,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(
        value["existing"], false,
        "--reopen ends the workspace before it reuses it: {value}"
    );
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "a fresh screen is drawn: {launches:?}");
}

#[tokio::test]
async fn reopen_tolerates_a_kill_that_reports_a_session_already_gone() {
    let command: &'static str =
        Box::leak(crate::ssh::remote_path_command("~/Git/den").into_boxed_str());
    let workspace = naming::workspace_name_in(
        Path::new("/home/panda/Git/den"),
        Some(Path::new("/home/panda")),
        Some("hostbox"),
    );
    let local = session(&workspace, 1);
    let daemon = remote_daemon_with_sessions(
        vec![
            (
                command,
                ok_output("/home/panda/Git/den\n/home/panda\n\nhostbox\n"),
            ),
            ("zmx list", ok_output("")),
            ("ping --json", ok_output(&ping_json(true))),
        ],
        vec![local],
    )
    .await;
    *daemon.sessions.fail_kill_once.lock().unwrap() = true;
    *daemon.sessions.gone_after_kill.lock().unwrap() = true;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("testhost:~/Git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: Some(den_config::HostMode::Ssh),
            reopen: true,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("a session that ended on its own is not an error: {reply:?}");
    };
    assert_eq!(value["existing"], false, "{value}");
    let kills = daemon.sessions.kills.lock().unwrap();
    assert!(kills.contains(&workspace), "{kills:?}");
}

#[tokio::test]
async fn reopen_reports_a_kill_that_left_the_workspace_listed() {
    let command: &'static str =
        Box::leak(crate::ssh::remote_path_command("~/Git/den").into_boxed_str());
    let workspace = naming::workspace_name_in(
        Path::new("/home/panda/Git/den"),
        Some(Path::new("/home/panda")),
        Some("hostbox"),
    );
    let local = session(&workspace, 1);
    let daemon = remote_daemon_with_sessions(
        vec![
            (
                command,
                ok_output("/home/panda/Git/den\n/home/panda\n\nhostbox\n"),
            ),
            ("zmx list", ok_output("")),
            ("ping --json", ok_output(&ping_json(true))),
        ],
        vec![local],
    )
    .await;
    *daemon.sessions.fail_kill_once.lock().unwrap() = true;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("testhost:~/Git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: Some(den_config::HostMode::Ssh),
            reopen: true,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("a workspace that is still listed must not be reported as ended: {reply:?}");
    };
    assert!(error.message.contains("could not end"), "{error:?}");
}

fn assert_labels_clean(argv: &[String]) {
    let Some(at) = argv.iter().position(|a| a == "--labels") else {
        return;
    };
    let labels = &argv[at + 1];
    for pair in labels.split(' ') {
        let (_, value) = pair.split_once('=').expect("k=v");
        assert!(
            value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')),
            "a label value outside the zmx charset: {value:?} in {labels:?}"
        );
    }
    assert!(
        fake_zmx_label_check(labels),
        "zmx would refuse the labels: {labels}"
    );
}

#[tokio::test]
async fn no_label_writer_emits_user_text() {
    let dir = "/home/p/x y";
    let workspace = naming::workspace_name(Path::new(dir));
    let mut config = Config::default();
    config.workspace.autostart = vec![crate::config::AutostartTab {
        name: "my tool@x".to_string(),
        cmd: "nvim --listen {runtime}/nvim/{hash}.sock".into(),
    }];

    let daemon = tab_daemon_with_config(vec![], &workspace, config.clone()).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some(dir.to_string()),
            cmd: vec![],
            attach: false,
            mode: None,
            reopen: false,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    for argv in daemon.sessions.launches.lock().unwrap().iter() {
        assert_labels_clean(argv);
    }

    let tab_session = naming::tab_name(&workspace, "my tool@x");
    let argv = vec![
        "nvim".to_string(),
        "--listen".to_string(),
        "/tmp/x y.sock".to_string(),
    ];
    daemon
        .spawn_workspace_screen(
            &workspace,
            &WorkspaceSpawn {
                session: &tab_session,
                tab_name: Some("my tool@x"),
                icon: None,
                dir: Some(Path::new(dir)),
                argv: &argv,
                extra: &TabExtras::default(),
                host: Some("panda@den-b"),
                mode: Some("mount"),
            },
        )
        .await
        .expect("the spawn succeeds");
    for argv in daemon.sessions.launches.lock().unwrap().iter() {
        assert_labels_clean(argv);
    }

    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let reply = ask(
        &daemon,
        Request::Ssh {
            host: "panda@den-b".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    for argv in daemon.sessions.launches.lock().unwrap().iter() {
        assert_labels_clean(argv);
    }

    let (daemon, journal) = journaled_daemon_with_config(vec![], config).await;
    daemon.plan_new_workspace(&workspace, Path::new(dir), &[]);
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    let recorded: Vec<&serde_json::Value> = read
        .entries
        .iter()
        .filter(|e| e["type"].as_str() == Some("next_attach_recorded"))
        .collect();
    assert!(!recorded.is_empty(), "the pending plan is journaled");
    for entry in recorded {
        for label in entry["labels"].as_array().unwrap() {
            let label = label.as_str().unwrap();
            let (_, value) = label.split_once('=').expect("k=v");
            assert!(
                value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')),
                "a pending label outside the zmx charset: {label:?}"
            );
            assert!(fake_zmx_label_check(label), "zmx would refuse: {label}");
        }
    }

    let mut master = session(&workspace, 1);
    master.cwd = Some(format!("file://{dir}"));
    let (daemon, _journal) = journaled_daemon(vec![master]).await;
    let hostile = format!("{workspace}:my tool@x");
    let reply = ask(
        &daemon,
        Request::AttachSession {
            session: hostile.clone(),
            route: None,
            client: None,
        },
    )
    .await;
    assert!(
        matches!(&reply, Reply::Err(e) if e.code == ErrorCode::InvalidArgument),
        "a session name outside the plain charset is refused at the socket: {reply:?}"
    );
    let reply = ask(
        &daemon,
        Request::AttachSession {
            session: format!("{workspace}:notes"),
            route: None,
            client: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    let labels = value["attach"]["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap_or_default())
        .collect::<Vec<_>>()
        .join(" ");
    for pair in labels.split(' ') {
        let (_, value) = pair.split_once('=').expect("k=v");
        assert!(
            value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')),
            "an attach label outside the zmx charset: {value:?}"
        );
    }
    assert!(fake_zmx_label_check(&labels), "zmx would refuse: {labels}");
}
