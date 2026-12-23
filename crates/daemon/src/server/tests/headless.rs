use super::*;
use crate::server::*;
use crate::testutil::*;

fn drawn_nothing(reply: Reply) -> ApiError {
    match reply {
        Reply::Err(error) => error,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn assert_nothing_to_answer_with(error: &ApiError) {
    assert_eq!(error.code, ErrorCode::UnreachableHost, "{error:?}");
    assert_eq!(
        error.message,
        "the screen that shows this session did not answer; nothing was changed"
    );
    assert_eq!(error.exit_code(), 2);
}

#[tokio::test]
async fn a_headless_daemon_opens_a_detached_workspace() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let daemon = headless_daemon(vec![]).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("/home/p/x".to_string()),
            cmd: vec!["sh".to_string(), "-c".to_string(), "sleep 30".to_string()],
            attach: false,
            mode: None,
            reopen: false,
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
    assert!(launches[0].iter().any(|arg| arg == "kind=workspace"));
    assert!(!launches[0].iter().any(|arg| arg == "ghostty"));
}

#[tokio::test]
async fn a_headless_daemon_reuses_an_existing_workspace() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&workspace, 0);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = headless_daemon(vec![master]).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("/home/p/x".to_string()),
            cmd: vec![],
            attach: false,
            mode: None,
            reopen: false,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected the existing workspace, got {reply:?}");
    };
    assert_eq!(value["existing"], true);
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_headless_daemon_creates_a_detached_tab() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&workspace, 0);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = headless_daemon(vec![master]).await;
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
    let Reply::Ok(value) = reply else {
        panic!("expected a detached tab, got {reply:?}");
    };
    assert_eq!(value["existing"], false);
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0][0], "detached");
    assert_eq!(launches[0][1], format!("{workspace}:lazygit"));
    assert!(launches[0].iter().any(|arg| arg == "kind=tab"));
    assert!(
        launches[0]
            .iter()
            .any(|arg| arg == &format!("workspace={workspace}"))
    );
    assert!(!launches[0].iter().any(|arg| arg == "ghostty"));
}

#[tokio::test]
async fn a_headless_daemon_reuses_an_existing_tab() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let master = session(&workspace, 0);
    let tab = session(&format!("{workspace}:lazygit"), 0);
    let daemon = headless_daemon(vec![master, tab]).await;
    let reply = ask(
        &daemon,
        Request::Tab {
            name: "lazygit".to_string(),
            dir: Some("/home/p/x".to_string()),
            workspace: None,
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected the existing tab, got {reply:?}");
    };
    assert_eq!(value["existing"], true);
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_headless_daemon_still_refuses_focus_attach_and_restore() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let daemon = headless_daemon(vec![session(&workspace, 0)]).await;
    let error = drawn_nothing(
        ask(
            &daemon,
            Request::Focus {
                session: workspace.clone(),
            },
        )
        .await,
    );
    assert_nothing_to_answer_with(&error);
    let error = drawn_nothing(
        ask(
            &daemon,
            Request::Attach {
                session: workspace.clone(),
            },
        )
        .await,
    );
    assert_nothing_to_answer_with(&error);
    let error = drawn_nothing(
        ask(
            &daemon,
            Request::Restore {
                workspace: Some(workspace),
            },
        )
        .await,
    );
    assert_nothing_to_answer_with(&error);
}

#[tokio::test]
async fn a_headless_daemon_still_answers_attach_session_and_remote_argv() {
    let _scan = WRAPPER_SCAN.lock().await;
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&workspace, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let mut tab = host_session(&format!("{workspace}:lazygit"), 20, 0);
    tab.labels
        .insert("workspace".to_string(), workspace.clone());
    let daemon = headless_daemon(vec![master]).await;
    put_host_table(&daemon, vec![tab]).await;

    let Reply::Ok(attach) = ask(
        &daemon,
        Request::AttachSession {
            session: format!("{workspace}:lazygit"),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session failed on a headless daemon");
    };
    assert_eq!(attach["attach"]["argv"], serde_json::json!(["lazygit"]));

    let Reply::Ok(argv) = ask(
        &daemon,
        Request::RemoteArgv {
            host: "testhost".to_string(),
            session: format!("{workspace}:lazygit"),
            screen: Some("0x77".to_string()),
            pid: None,
        },
    )
    .await
    else {
        panic!("remote-argv failed on a headless daemon");
    };
    let argv: Vec<&str> = argv["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(argv[0], "env");
    assert_eq!(argv[3], "ssh");
    assert!(
        argv.last()
            .unwrap()
            .contains(&format!("attach-session {workspace}:lazygit"))
    );
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_headless_daemon_reports_every_screen_as_unknown() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&workspace, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = headless_daemon(vec![master, session(&format!("{workspace}:yazi"), 0)]).await;

    let Reply::Ok(value) = ask(
        &daemon,
        Request::List {
            kind: None,
            host: None,
        },
    )
    .await
    else {
        panic!("list failed");
    };
    let infos: Vec<SessionInfo> = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(infos.len(), 2, "{value}");
    for info in &infos {
        assert_eq!(info.screen_alive, None, "{}: {info:?}", info.name);
        assert!(
            !value.to_string().contains("screen_alive"),
            "unknown, so the key stays out of the wire: {value}"
        );
    }
}
