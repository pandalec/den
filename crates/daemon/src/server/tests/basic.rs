use super::*;
use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn send_and_capture_dispatch_to_remote() {
    let daemon = remote_daemon(vec![("--vt --screen", ok_output("remote screen dump"))]).await;
    daemon
        .set_host_table("testhost", vec![session("abcd1234-den", 1)])
        .await;
    let reply = ask(
        &daemon,
        Request::Send {
            session: "testhost/abcd1234-den".to_string(),
            text: Some("run the tests".to_string()),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let reply = ask(
        &daemon,
        Request::Capture {
            session: "testhost/abcd1234-den".to_string(),
            visible: true,
            format: CaptureFormat::Vt,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok");
    };
    assert_eq!(value["capture"], "remote screen dump");
}

#[tokio::test]
async fn config_reload_swaps_valid_config_and_keeps_it_on_errors() {
    let dir = crate::testutil::unique_dir("config-reload");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.toml");
    let daemon = Arc::try_unwrap(tab_daemon(vec![], "x").await)
        .ok()
        .expect("sole owner")
        .with_config_path(path.clone());
    std::fs::write(&path, "[launcher]\ncommand = \"helix\"\n").unwrap();
    let reply = ask(&daemon, Request::ConfigReload).await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    assert_eq!(daemon.config().launcher.command.argv(), ["helix"]);

    std::fs::write(&path, "[launcher]\ncomand = \"vim\"\n").unwrap();
    let Reply::Err(error) = ask(&daemon, Request::ConfigReload).await else {
        panic!("a broken config must be refused");
    };
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert!(error.message.contains("keeping the current config"));
    assert_eq!(daemon.config().launcher.command.argv(), ["helix"]);

    std::fs::write(&path, "[screen]\nbackend = \"niri\"\n").unwrap();
    let Reply::Ok(value) = ask(&daemon, Request::ConfigReload).await else {
        panic!("expected ok");
    };
    assert!(value["notes"][0].as_str().unwrap().contains("restart"));
}

#[tokio::test]
async fn daemon_status_reports_backend_and_counts() {
    let daemon = test_daemon(vec![session("abcd1234-den", 0)], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(&daemon, Request::DaemonStatus).await else {
        panic!("expected ok");
    };
    let status: DaemonStatusInfo = serde_json::from_value(value).unwrap();
    assert_eq!(status.backend, "fake");
    assert_eq!(status.sessions, 1);
    assert_eq!(status.protocol_version, PROTOCOL_VERSION);
}

#[tokio::test]
async fn the_daemon_status_reply_keeps_its_shape() {
    let daemon = test_daemon(vec![session("abcd1234-den", 1)], Box::new(|_| {})).await;
    {
        let mut health = daemon.host_state.health.lock().unwrap();
        let entry = health_entry(&mut health, "desk");
        entry.error = Some("no route to host".to_string());
    }
    let Reply::Ok(mut value) = ask(&daemon, Request::DaemonStatus).await else {
        panic!("expected ok");
    };
    value["uptime_secs"] = serde_json::json!(0);
    value["version"] = serde_json::json!("x");
    let json = serde_json::to_string_pretty(&value).unwrap();
    assert_eq!(
        json,
        r#"{
  "backend": "fake",
  "hosts": [
    {
      "client_socket_bound": false,
      "error": "no route to host",
      "host": "desk",
      "last_ok_unix": null,
      "mount": "absent",
      "reachable": false
    }
  ],
  "last_reconcile_unix": null,
  "protocol_version": 2,
  "registry_size": 0,
  "sessions": 1,
  "uptime_secs": 0,
  "version": "x"
}"#
    );
}

#[tokio::test]
async fn ping_reports_protocol_version_and_compositor() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(&daemon, Request::Ping).await else {
        panic!("ping failed");
    };
    assert_eq!(value["protocol_version"], PROTOCOL_VERSION);
    assert_eq!(value["protocol_min"], den_protocol::PROTOCOL_MIN);
    assert_eq!(value["compositor"], true);
    assert_eq!(value["arch"], std::env::consts::ARCH);
    let bits = value["capabilities"]
        .as_u64()
        .expect("capabilities as bits");
    let caps = den_protocol::Capabilities(u32::try_from(bits).unwrap());
    assert!(
        caps.contains(den_protocol::Capabilities::DRAW),
        "the fake backend draws, so the bit is set: {value}"
    );
    assert!(
        caps.contains(den_protocol::Capabilities::ATTACH_EXISTING),
        "the daemon supports identity-checked attach: {value}"
    );
}

#[tokio::test]
async fn every_data_bearing_reply_keeps_its_shape() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = test_daemon(vec![session("abcd1234-den", 1)], Box::new(|_| {})).await;
    let mut local = Vec::new();
    for (label, request) in [
        (
            "list",
            Request::List {
                kind: None,
                host: None,
            },
        ),
        ("status-all", Request::Status { session: None }),
        (
            "status-one",
            Request::Status {
                session: Some("abcd1234-den".to_string()),
            },
        ),
        (
            "send",
            Request::Send {
                session: "abcd1234-den".to_string(),
                text: Some("hi".to_string()),
            },
        ),
        (
            "capture",
            Request::Capture {
                session: "abcd1234-den".to_string(),
                visible: true,
                format: CaptureFormat::Vt,
            },
        ),
        (
            "env",
            Request::Env {
                session: "abcd1234-den".to_string(),
                key: "FOO".to_string(),
            },
        ),
        (
            "focus",
            Request::Focus {
                session: "abcd1234-den".to_string(),
            },
        ),
        (
            "attach",
            Request::Attach {
                session: "abcd1234-den".to_string(),
            },
        ),
        (
            "claim",
            Request::Claim {
                workspace: "abcd1234-den".to_string(),
            },
        ),
        (
            "kill",
            Request::Kill {
                sessions: vec!["abcd1234-den".to_string()],
                workspace: false,
                force: true,
            },
        ),
        (
            "restore",
            Request::Restore {
                workspace: Some("abcd1234-den".to_string()),
            },
        ),
        (
            "open-local",
            Request::Open {
                dir: Some("/tmp/proj".to_string()),
                cmd: vec![],
                attach: false,
                mode: None,
                reopen: false,
            },
        ),
        ("config-reload", Request::ConfigReload),
        (
            "remote-tab-gone",
            Request::RemoteTabGone {
                host: "testhost".to_string(),
                session: "abcd1234-den".to_string(),
                pid: None,
                start: None,
            },
        ),
        ("ping", Request::Ping),
    ] {
        local.push((label, ok_shape(label, &ask(&daemon, request).await)));
    }
    let mut responses = host_key_responses(None);
    responses.extend([
        ("loginctl", ok_output("Linger=yes")),
        ("command -v zmx", ok_output("/usr/bin/zmx")),
        ("pwd -P", ok_output("/home/p/Git/den\n/home/p\nbox\n")),
        ("ping --json", fail_output("den: not found")),
        ("--version", ok_output("den 0.8.0")),
        ("command -v den", ok_output("/usr/bin/den")),
        ("uname -m", ok_output("x86_64")),
        ("is-active", fail_output("inactive")),
        ("for p in", ok_output("0\n0\n0\n")),
        (
            "cat ~/.local/state/den/host-add",
            ok_output(HOST_MANIFEST_SHAPE),
        ),
    ]);
    let mut open_responses = responses.clone();
    open_responses.retain(|(key, _)| *key != "ping --json");
    open_responses.insert(0, ("ping --json", ok_output(&ping_json(true))));
    let open_remote = remote_daemon(open_responses).await;
    put_host_table(&open_remote, vec![host_session("abcd1234-den", 10, 1)]).await;
    let remote = remote_daemon(responses).await;
    put_host_table(&remote, vec![host_session("abcd1234-den", 10, 1)]).await;
    for (label, request) in [
        (
            "open-remote-ssh",
            Request::Open {
                dir: Some("testhost:/home/p/Git/den".to_string()),
                cmd: vec![],
                attach: false,
                mode: None,
                reopen: false,
            },
        ),
        (
            "ssh-plain-new",
            Request::Ssh {
                host: "testhost".to_string(),
                args: vec![],
                plain: true,
                attach: false,
            },
        ),
        (
            "remote-argv",
            Request::RemoteArgv {
                host: "testhost".to_string(),
                session: "abcd1234-den".to_string(),
                screen: None,
                pid: None,
            },
        ),
        (
            "open-remote-workspace",
            Request::OpenRemoteWorkspace {
                host: "testhost".to_string(),
                workspace: "abcd1234-den".to_string(),
                screen: None,
            },
        ),
        (
            "host-add",
            Request::HostAdd {
                user_at_host: "panda@newhost.de".to_string(),
                fingerprint: Some(TEST_FP.to_string()),
                zmx: None,

                take_back: None,
            },
        ),
        (
            "host-remove",
            Request::HostRemove {
                user_at_host: "panda@newhost.de".to_string(),
                keep: false,

                take_back: None,
            },
        ),
    ] {
        let reply = if label == "open-remote-ssh" {
            ask(&open_remote, request).await
        } else {
            ask(&remote, request).await
        };
        local.push((label, ok_shape(label, &reply)));
    }
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let tab = tab_daemon(vec![session(&workspace, 1)], &workspace).await;
    local.push((
        "tab",
        ok_shape(
            "tab",
            &ask(
                &tab,
                Request::Tab {
                    name: "shell".to_string(),
                    dir: Some("/home/p/x".to_string()),
                    workspace: None,
                    argv: vec![],
                    env: vec![],
                },
            )
            .await,
        ),
    ));
    let mut member = session("abcd1234-den:yazi", 1);
    member.cwd = Some("file:///home/p/x".to_string());
    let attached = test_daemon(vec![member], Box::new(|_| {})).await;
    local.push((
        "attach-session",
        ok_shape(
            "attach-session",
            &ask(
                &attached,
                Request::AttachSession {
                    session: "abcd1234-den:yazi".to_string(),
                    route: None,
                    client: None,
                },
            )
            .await,
        ),
    ));
    let mut clip_config = Config::default();
    clip_config.remote.clipboard = true;
    let clip = remote_daemon_with_deps(
        vec![],
        clip_config,
        Some(Arc::new(FakeClipboard {
            writes: Mutex::new(vec![]),
            feed: Mutex::new(None),
            broken: std::sync::atomic::AtomicBool::new(false),
        })),
    )
    .await;
    local.push((
        "clipboard",
        ok_shape(
            "clipboard",
            &ask(
                &clip,
                Request::Clipboard {
                    mime: "image/png".to_string(),
                    data: "aGk=".to_string(),
                },
            )
            .await,
        ),
    ));
    let plain_host = test_daemon(vec![session("ssh-otherhost", 0)], Box::new(|_| {})).await;
    for (label, request) in [
        (
            "ssh-attach-existing",
            Request::Ssh {
                host: "otherhost".to_string(),
                args: vec![],
                plain: false,
                attach: true,
            },
        ),
        (
            "ssh-attach-new",
            Request::Ssh {
                host: "freshhost".to_string(),
                args: vec!["uptime".to_string()],
                plain: false,
                attach: true,
            },
        ),
    ] {
        local.push((label, ok_shape(label, &ask(&plain_host, request).await)));
    }
    let mut den_responses = host_key_responses(None);
    den_responses.extend([
        ("ping --json", ok_output(&ping_json(true))),
        (
            "zmx",
            ok_output(
                "name=abcd1234-den\tclients=1\tcreated=10\tcwd=file:///home/p\tcmd=nvim\tkind=workspace\tdir=/home/p\n",
            ),
        ),
    ]);
    let den_host = remote_daemon(den_responses).await;
    local.push((
        "ssh-den-mode",
        ok_shape(
            "ssh-den-mode",
            &ask(
                &den_host,
                Request::Ssh {
                    host: "testhost".to_string(),
                    args: vec![],
                    plain: false,
                    attach: false,
                },
            )
            .await,
        ),
    ));
    assert_eq!(join_shapes(local), GOLDEN_REPLY_SHAPES);
}

#[tokio::test]
async fn the_dirs_reply_carries_one_list_of_paths() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(&daemon, Request::Dirs).await else {
        panic!("expected ok");
    };
    let object = value.as_object().expect("an object");
    assert_eq!(object.len(), 1, "{value}");
    assert!(object["dirs"].is_array(), "{value}");
}

#[tokio::test]
async fn the_tools_reply_is_a_sorted_array_of_configured_names() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(&daemon, Request::Tools).await else {
        panic!("expected ok");
    };
    assert_eq!(value, serde_json::json!([]), "no tools configured: {value}");
    let mut config = Config::default();
    config.tools = ["zeta", "alpha", "mid"]
        .iter()
        .map(|name| crate::config::AutostartTab {
            name: (*name).to_string(),
            cmd: (*name).into(),
        })
        .collect();
    daemon.replace_config(config);
    let Reply::Ok(value) = ask(&daemon, Request::Tools).await else {
        panic!("expected ok");
    };
    assert_eq!(
        value,
        serde_json::json!(["alpha", "mid", "zeta"]),
        "names come back sorted: {value}"
    );
}

#[tokio::test]
async fn env_on_a_remote_session_is_unsupported() {
    let daemon = remote_daemon(vec![]).await;
    daemon
        .set_host_table("testhost", vec![session("abcd1234-den", 1)])
        .await;
    let reply = ask(
        &daemon,
        Request::Env {
            session: "testhost/abcd1234-den".to_string(),
            key: "FOO".to_string(),
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected an error, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.message.contains("remote env reads"),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn events_is_not_a_normal_request() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let reply = ask(&daemon, Request::Events { since: None }).await;
    let Reply::Err(error) = reply else {
        panic!("expected an error, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.message.contains("dedicated connection"),
        "{}",
        error.message
    );
}
