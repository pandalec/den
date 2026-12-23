use super::*;
use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn ssh_to_a_registered_host_that_runs_den_offers_its_workspaces() {
    let daemon = remote_daemon(vec![("ping --json", ok_output(&ping_json(true)))]).await;
    let reply = ask(
        &daemon,
        Request::Ssh {
            host: "testhost".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["mode"], "den", "{value}");
    assert_eq!(value["host"], "testhost");
}

#[tokio::test]
async fn a_host_that_says_it_has_no_zmx_is_a_plain_shell_with_a_reason() {
    use den_protocol::Capabilities;
    let caps = Capabilities::DRAW.union(Capabilities::USER_SESSION);
    let daemon = remote_daemon(vec![(
        "ping --json",
        ok_output(&ping_json_caps(true, caps)),
    )])
    .await;
    let reply = ask(
        &daemon,
        Request::Ssh {
            host: "testhost".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["session"], "ssh-testhost", "{value}");
    let hint = value["hint"].as_str().unwrap_or_default();
    assert!(hint.contains("has no zmx"), "{value}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        !launches[0].iter().any(|a| a.contains("attach-session")),
        "a host that cannot keep a session must not get one: {:?}",
        launches[0]
    );
}

#[tokio::test]
async fn an_incompatible_peer_says_which_protocols_and_what_it_can_still_do() {
    use den_protocol::Capabilities;
    let ahead = ping_json_range(3, 3, Capabilities::DRAW.union(Capabilities::ZMX));
    let daemon = remote_daemon(vec![("ping --json", ok_output(&ahead))]).await;
    let reply = ask(
        &daemon,
        Request::Ssh {
            host: "testhost".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["session"], "ssh-testhost", "{value}");
    let hint = value["hint"].as_str().unwrap_or_default();
    assert!(hint.contains("protocol 3"), "{value}");
    assert!(hint.contains("draw, zmx"), "{value}");
}

#[tokio::test]
async fn ssh_to_a_registered_host_without_den_stays_a_plain_shell() {
    let daemon = remote_daemon(vec![]).await;
    let reply = ask(
        &daemon,
        Request::Ssh {
            host: "testhost".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["session"], "ssh-testhost");
    let hint = value["hint"].as_str().unwrap_or_default();
    assert!(hint.contains("no den on testhost"), "{value}");
    assert!(hint.contains("den host add testhost"), "{value}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    assert!(argv.iter().any(|a| a == "ssh"), "{argv:?}");
    assert!(
        !argv.iter().any(|a| a.contains("attach-session")),
        "a host without den must not be asked to run den: {argv:?}"
    );
}

#[tokio::test]
async fn ssh_to_an_unreachable_registered_host_answers_instead_of_drawing() {
    let daemon = remote_daemon(vec![("ping --json", unreachable_output())]).await;
    let Reply::Err(error) = ask(
        &daemon,
        Request::Ssh {
            host: "testhost".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await
    else {
        panic!("an unreachable host must not be drawn");
    };
    assert_eq!(error.code, ErrorCode::UnreachableHost, "{error:?}");
}

#[tokio::test]
async fn ssh_creates_session_with_labels_and_env() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let reply = ask(
        &daemon,
        Request::Ssh {
            host: "pandale.de".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)));
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    assert!(argv.contains(&"zmx".to_string()));
    assert!(argv.contains(&"attach".to_string()));
    assert!(argv.contains(&"--labels".to_string()));
    let labels_idx = argv.iter().position(|a| a == "--labels").unwrap();
    assert!(argv[labels_idx + 1].starts_with("kind=ssh"));
    assert!(
        !argv[labels_idx + 1].contains("host="),
        "no host label is written any more: {}",
        argv[labels_idx + 1]
    );
    assert!(argv.contains(&"ssh-pandale.de".to_string()));
}

#[tokio::test]
async fn ssh_to_a_den_host_offers_its_workspaces_and_nothing_else() {
    let daemon = remote_daemon(vec![("ping --json", ok_output(&ping_json(true)))]).await;
    put_host_table(
        &daemon,
        vec![
            host_session("abcd1234-den", 10, 1),
            host_session("abcd1234-den:yazi", 11, 0),
            host_session("ssh-other", 5, 0),
            host_session("scratch", 6, 0),
        ],
    )
    .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::Ssh {
            host: "testhost".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await
    else {
        panic!("ssh failed");
    };
    assert_eq!(value["mode"], "den");
    let workspaces = value["workspaces"].as_array().unwrap();
    assert_eq!(workspaces.len(), 1, "{workspaces:?}");
    assert_eq!(workspaces[0]["name"], "abcd1234-den");
    assert_eq!(workspaces[0]["attached"], true);
    assert_eq!(workspaces[0]["sessions"], 2);
}

#[tokio::test]
async fn ssh_to_a_host_never_polled_still_offers_its_workspaces() {
    let daemon = remote_daemon(vec![
        ("ping --json", ok_output(&ping_json(true))),
        (
            "zmx",
            ok_output(
                "name=abcd1234-den\tclients=1\tcreated=10\tcwd=file:///home/p\tcmd=nvim\tkind=workspace\tdir=/home/p\n",
            ),
        ),
    ])
    .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::Ssh {
            host: "testhost".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await
    else {
        panic!("ssh failed");
    };
    assert_eq!(value["mode"], "den");
    let workspaces = value["workspaces"].as_array().unwrap();
    assert_eq!(workspaces.len(), 1, "{workspaces:?}");
    assert_eq!(workspaces[0]["name"], "abcd1234-den");
    assert_eq!(workspaces[0]["sessions"], 1);
}

#[tokio::test]
async fn ssh_to_an_unregistered_host_attaches_in_the_callers_terminal() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::Ssh {
            host: "otherhost".to_string(),
            args: vec![],
            plain: false,
            attach: true,
        },
    )
    .await
    else {
        panic!("ssh failed");
    };
    assert_eq!(value["session"], "ssh-otherhost");
    assert_eq!(value["existing"], false);
    assert_eq!(value["attach"]["session"], "ssh-otherhost");
    assert_eq!(
        value["attach"]["argv"],
        serde_json::json!(["ssh", "otherhost"])
    );
    let labels = value["attach"]["labels"].to_string();
    assert!(labels.contains("kind=ssh"), "{labels}");
    assert!(!labels.contains("host="), "{labels}");
    let hint = value["hint"].as_str().unwrap();
    assert!(hint.contains("den host add otherhost"), "{hint}");
    assert!(hint.contains("den open otherhost:<path>"), "{hint}");
    assert!(
        daemon.sessions.launches.lock().unwrap().is_empty(),
        "the terminal takes it, no screen"
    );
}

#[tokio::test]
async fn ssh_to_an_unregistered_host_attaches_an_existing_shell_without_a_command() {
    let daemon = test_daemon(vec![session("ssh-otherhost", 0)], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::Ssh {
            host: "otherhost".to_string(),
            args: vec![],
            plain: false,
            attach: true,
        },
    )
    .await
    else {
        panic!("ssh failed");
    };
    assert_eq!(value["existing"], true);
    assert_eq!(value["attach"]["session"], "ssh-otherhost");
    assert_eq!(value["attach"]["argv"], serde_json::json!([]));
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn ssh_to_an_unregistered_host_opens_a_screen_without_a_terminal() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::Ssh {
            host: "otherhost".to_string(),
            args: vec![],
            plain: true,
            attach: false,
        },
    )
    .await
    else {
        panic!("ssh failed");
    };
    assert!(value.get("attach").is_none(), "{value}");
    assert_eq!(daemon.sessions.launches.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn ssh_falls_back_to_the_plain_session_without_den_or_workspaces_or_when_asked() {
    let daemon = remote_daemon(vec![("ping --json", fail_output("den: not found"))]).await;
    put_host_table(&daemon, vec![host_session("abcd1234-den", 10, 1)]).await;
    let req = |plain| Request::Ssh {
        host: "testhost".to_string(),
        args: vec![],
        plain,
        attach: false,
    };
    let reply = ask(&daemon, req(false)).await;
    assert!(
        !matches!(&reply, Reply::Ok(v) if v.get("mode").is_some()),
        "{reply:?}"
    );
    let daemon = remote_daemon(vec![("ping --json", ok_output(&ping_json(true)))]).await;
    let Reply::Ok(value) = ask(&daemon, req(false)).await else {
        panic!("ssh failed");
    };
    assert_eq!(value["mode"], "den");
    assert_eq!(value["workspaces"], serde_json::json!([]));
    assert_eq!(value["shell"], "ssh-testhost");
    let daemon = remote_daemon(vec![("ping --json", ok_output(&ping_json(true)))]).await;
    put_host_table(&daemon, vec![host_session("abcd1234-den", 10, 1)]).await;
    let reply = ask(&daemon, req(true)).await;
    assert!(
        !matches!(&reply, Reply::Ok(v) if v.get("mode").is_some()),
        "{reply:?}"
    );
}

#[tokio::test]
async fn ssh_to_a_host_without_a_compositor_offers_its_workspaces() {
    let daemon = remote_daemon(vec![("ping --json", ok_output(&ping_json(false)))]).await;
    put_host_table(
        &daemon,
        vec![
            host_session("abcd1234-den", 10, 1),
            host_session("abcd1234-den:yazi", 11, 0),
        ],
    )
    .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::Ssh {
            host: "testhost".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await
    else {
        panic!("ssh failed");
    };
    assert_eq!(value["mode"], "den");
    let workspaces = value["workspaces"].as_array().unwrap();
    assert_eq!(workspaces.len(), 1, "{workspaces:?}");
    assert_eq!(workspaces[0]["name"], "abcd1234-den");
    assert_eq!(workspaces[0]["sessions"], 2);
}

#[tokio::test]
async fn ssh_on_an_unregistered_host_says_how_to_register_it() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::Ssh {
            host: "stranger.example".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await
    else {
        panic!("ssh failed");
    };
    assert!(value["hint"].as_str().unwrap().contains("den host add"));
}

#[tokio::test]
async fn host_status_reports_the_binary_someone_deleted_by_hand() {
    let facts = format!(
        "\
arch {}
linger yes
den_present 0
dend_version dend {}
dend_present 1
zmx_version zmx 0.4.0
zmx_present 1
unit_present 1
unit_active active
",
        std::env::consts::ARCH,
        env!("CARGO_PKG_VERSION")
    );
    let daemon = remote_daemon(vec![("sh -s", ok_output(&facts))]).await;
    let reply = ask(
        &daemon,
        Request::HostStatus {
            user_at_host: "testhost".to_string(),
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    let status: den_protocol::reply::HostStatusReply =
        serde_json::from_value(value).expect("host status shape");
    assert!(status.registered);
    assert_eq!(status.arch.as_deref(), Some(std::env::consts::ARCH));
    let den = status.items.iter().find(|i| i.item == "den").unwrap();
    assert_eq!(den.present, "missing");
    assert!(
        den.drift
            .as_deref()
            .unwrap_or_default()
            .contains("den host update"),
        "{den:?}"
    );
    let dend = status.items.iter().find(|i| i.item == "dend").unwrap();
    assert!(dend.drift.is_none(), "{dend:?}");
    assert_eq!(status.drift, 1, "{status:?}");
}

#[tokio::test]
async fn host_status_names_a_version_behind_ours() {
    let facts = format!(
        "\
arch {}
linger yes
den_version den 0.7.0
den_present 1
dend_version dend 0.7.0
dend_present 1
zmx_present 1
unit_present 1
unit_active active
",
        std::env::consts::ARCH
    );
    let daemon = remote_daemon(vec![("sh -s", ok_output(&facts))]).await;
    let reply = ask(
        &daemon,
        Request::HostStatus {
            user_at_host: "testhost".to_string(),
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    let status: den_protocol::reply::HostStatusReply =
        serde_json::from_value(value).expect("host status shape");
    let den = status.items.iter().find(|i| i.item == "den").unwrap();
    assert_eq!(den.version.as_deref(), Some("den 0.7.0"));
    assert!(
        den.drift.as_deref().unwrap_or_default().contains("0.7.0"),
        "{den:?}"
    );
}

#[tokio::test]
async fn host_status_of_an_unreachable_host_is_an_error_not_a_table() {
    let daemon = remote_daemon(vec![("sh -s", unreachable_output())]).await;
    let reply = ask(
        &daemon,
        Request::HostStatus {
            user_at_host: "testhost".to_string(),
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected an error, got {reply:?}");
    };
    assert_eq!(error.code, den_protocol::ErrorCode::UnreachableHost);
    assert!(error.message.contains("testhost"), "{error:?}");
}
