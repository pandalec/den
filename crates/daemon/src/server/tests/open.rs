use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn open_spawns_the_autostart_tab_as_the_screens_first_tab() {
    let dir = "/home/p/x";
    let project = naming::project_name(Path::new(dir));
    let mut config = Config::default();
    config.workspace.autostart = vec![crate::config::AutostartTab {
        name: "neovim".to_string(),
        cmd: "nvim --listen {runtime}/nvim/{hash}.sock".into(),
    }];
    let daemon = tab_daemon_with_config(vec![], &project, config).await;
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
    assert_eq!(argv[1], "+new-window");
    let session = format!("{project}:neovim");
    let idx = argv.iter().position(|a| *a == session).unwrap();
    assert!(argv[idx + 1..idx + 4].contains(&"den".to_string()));
    assert!(argv.contains(&"nvim".to_string()), "autostart argv exec");
    assert!(
        argv.iter()
            .any(|a| !a.contains("{runtime}") && a.ends_with(".sock")),
        "hash and runtime substituted: {argv:?}"
    );
    let labels_idx = argv.iter().position(|a| *a == "--labels").unwrap();
    assert!(argv[labels_idx + 1].contains("tool=neovim"));
    assert!(argv[labels_idx + 1].contains(&format!("project={project}")));
}

#[tokio::test]
async fn open_attaches_the_first_member_in_the_callers_terminal() {
    let dir = "/home/p/x";
    let project = naming::project_name(Path::new(dir));
    let tool = format!("{project}:neovim");
    let mut existing = session(&tool, 0);
    existing
        .labels
        .insert("tool".to_string(), "neovim".to_string());
    existing
        .labels
        .insert("project".to_string(), project.clone());
    let daemon = tab_daemon(vec![existing], &project).await;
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
    assert_eq!(value["session"].as_str().unwrap(), tool);
    assert_eq!(value["existing"], true);
    let attach = &value["attach"];
    assert_eq!(attach["session"].as_str().unwrap(), tool);
    assert!(attach["title"].as_str().unwrap().starts_with("den:"));
    let labels = attach["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap_or_default())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(labels.contains("kind=tool"));
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        launches.is_empty(),
        "no screen spawn for an in-terminal attach: {launches:?}"
    );
}

#[tokio::test]
async fn restoring_an_empty_workspace_without_a_directory_is_an_error_not_a_guess() {
    // Without members and without a directory, the autostart placeholders
    // {dir} and {hash} cannot be filled in correctly; the workspace name must
    // not stand in for the directory.
    let project = naming::project_name(Path::new("/home/p/x"));
    let daemon = tab_daemon_with_config(vec![], &project, two_autostart_tabs()).await;
    let result = daemon.restore_project(&project, None).await;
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
    let project = naming::project_name(Path::new(dir));
    let daemon = tab_daemon_with_config(vec![], &project, two_autostart_tabs()).await;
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
        format!("{project}:editor")
    );
    assert!(
        daemon.sessions.launches.lock().unwrap().is_empty(),
        "the client hosts the first tab itself; the others are not started"
    );
}

#[tokio::test]
async fn open_never_hands_a_workspace_to_another_machine() {
    let daemon = remote_daemon(vec![]).await;
    let name = naming::project_name(Path::new("/home/panda/git/den"));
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
    };
    let open = |dir: &str| Request::Open {
        dir: Some(dir.to_string()),
        cmd: vec![],
        attach: true,
        mode: None,
        reopen: false,
    };
    let plain = session_of(ask(&daemon, open("/home/p/den")).await);
    assert_eq!(plain, naming::project_name(Path::new("/home/p/den")));
    assert_eq!(session_of(ask(&daemon, open("/home/p/den/")).await), plain);
    assert_eq!(session_of(ask(&daemon, open("/home/p/./den")).await), plain);
}

#[tokio::test]
async fn open_with_host_path_creates_remote_workspace() {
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
            mode: None,
            reopen: false,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["existing"], false);
    // Named from the host's home, path and machine key, so the host's own
    // dend would choose the same name.
    let expected = naming::project_name_in(
        Path::new("/home/panda/Git/den"),
        Some(Path::new("/home/panda")),
        Some("hostbox"),
    );
    assert_eq!(
        expected,
        naming::project_name_in(
            Path::new("/Users/p/Git/den"),
            Some(Path::new("/Users/p")),
            Some("hostbox")
        )
    );
    assert_ne!(
        expected,
        naming::project_name(Path::new("/home/panda/Git/den")),
        "the local machine must never name a remote workspace"
    );
    assert_eq!(value["session"], format!("testhost/{expected}"));
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let command = launches[0].last().unwrap();
    assert!(
        command.starts_with("cd /home/panda/Git/den && den open . -- nvim"),
        "the tab lets the host create the workspace first, got {command}"
    );
    assert!(
        command.contains(&format!("attach-session {expected}")),
        "then attaches it through the host's den, got {command}"
    );
}

/// An unregistered host may not be written to, so ssh mode is refused with a
/// typed error that names both ways forward.
#[tokio::test]
async fn open_ssh_mode_on_an_unregistered_host_is_a_typed_error() {
    let daemon = remote_daemon(vec![]).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("other.host:~/Git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: Some(den_protocol::config::HostMode::Ssh),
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

/// Without a mode an unregistered host means mount: the error then comes from
/// the mount, not from a refusal.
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
    let project = naming::project_name_in(
        Path::new("/home/panda/Git/den"),
        Some(Path::new("/home/panda")),
        Some("hostbox"),
    );
    let listing: &'static str = Box::leak(
        format!(
            "name={project}\tclients=1\tcreated=10\tcwd=file:///home/panda/Git/den\tcmd=nvim\t\
             kind=project\n"
        )
        .into_boxed_str(),
    );
    let daemon = remote_daemon(vec![
        (
            command,
            ok_output("/home/panda/Git/den\n/home/panda\n\nhostbox\n"),
        ),
        ("zmx", ok_output(listing)),
    ])
    .await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("testhost:~/Git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: Some(den_protocol::config::HostMode::Ssh),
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

/// A kill can fail because the session ended between the listing and the
/// kill. Ending a workspace is idempotent, so that is not an error; what is
/// still listed afterwards is.
#[tokio::test]
async fn reopen_tolerates_a_kill_that_reports_a_session_already_gone() {
    let command: &'static str =
        Box::leak(crate::ssh::remote_path_command("~/Git/den").into_boxed_str());
    let project = naming::project_name_in(
        Path::new("/home/panda/Git/den"),
        Some(Path::new("/home/panda")),
        Some("hostbox"),
    );
    // The mount-mode workspace is still open here, as RMT-05 leaves it before
    // the reopen.
    let mut local = session(&project, 1);
    local
        .labels
        .insert("host".to_string(), naming::label_value("testhost"));
    local.labels.insert("mode".to_string(), "mount".to_string());
    let daemon = remote_daemon_with_sessions(
        vec![
            (
                command,
                ok_output("/home/panda/Git/den\n/home/panda\n\nhostbox\n"),
            ),
            ("zmx list", ok_output("")),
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
            mode: Some(den_protocol::config::HostMode::Ssh),
            reopen: true,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("a session that ended on its own is not an error: {reply:?}");
    };
    assert_eq!(value["existing"], false, "{value}");
    let kills = daemon.sessions.kills.lock().unwrap();
    assert!(kills.contains(&project), "{kills:?}");
}

/// The same failed kill is an error when the workspace is still listed
/// afterwards: something was not ended, and the caller must hear about it.
#[tokio::test]
async fn reopen_reports_a_kill_that_left_the_workspace_listed() {
    let command: &'static str =
        Box::leak(crate::ssh::remote_path_command("~/Git/den").into_boxed_str());
    let project = naming::project_name_in(
        Path::new("/home/panda/Git/den"),
        Some(Path::new("/home/panda")),
        Some("hostbox"),
    );
    let mut local = session(&project, 1);
    local
        .labels
        .insert("host".to_string(), naming::label_value("testhost"));
    let daemon = remote_daemon_with_sessions(
        vec![
            (
                command,
                ok_output("/home/panda/Git/den\n/home/panda\n\nhostbox\n"),
            ),
            ("zmx list", ok_output("")),
        ],
        vec![local],
    )
    .await;
    // The kill fails and the session stays listed.
    *daemon.sessions.fail_kill_once.lock().unwrap() = true;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("testhost:~/Git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: Some(den_protocol::config::HostMode::Ssh),
            reopen: true,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("a workspace that is still listed must not be reported as ended: {reply:?}");
    };
    assert!(error.message.contains("could not end"), "{error:?}");
}
