use super::*;
use crate::server::*;
use crate::testutil::*;

#[derive(Default)]
struct ProbeRunner {
    calls: Mutex<usize>,
}

#[async_trait]
impl CommandRunner for ProbeRunner {
    async fn run(
        &self,
        _argv: &[String],
        _stdin: Option<Vec<u8>>,
    ) -> Result<std::process::Output, String> {
        let mut calls = self.calls.lock().unwrap();
        *calls += 1;
        if *calls == 1 {
            return Ok(fail_output("den is being reinstalled"));
        }
        Ok(ok_output(
            r#"{"protocol_version":2,"protocol_min":2,"compositor":false,"runtime_dir":"/run/user/1000","capabilities":14,"arch":"x86_64"}"#,
        ))
    }
}

#[tokio::test]
async fn a_failed_probe_is_retried_while_a_success_is_cached() {
    let runner = Arc::new(ProbeRunner::default());
    let daemon = daemon_with_runner(vec![], Config::default(), runner.clone()).await;
    assert_eq!(daemon.probe_host("testhost").await.unwrap(), None);
    let recovered = daemon.probe_host("testhost").await.unwrap();
    assert_eq!(
        recovered
            .as_ref()
            .and_then(|probe| probe.runtime_dir.as_deref()),
        Some("/run/user/1000")
    );
    assert_eq!(daemon.probe_host("testhost").await.unwrap(), recovered);
    assert_eq!(*runner.calls.lock().unwrap(), 2);
}

async fn remote_daemon_with_local_screens(screens: &[(&str, &str)]) -> Arc<Daemon<FakeSessions>> {
    let daemon = remote_daemon_with_sessions(
        vec![],
        screens.iter().map(|(_, owner)| session(owner, 1)).collect(),
    )
    .await;
    for (screen, owner) in screens {
        daemon
            .sessions
            .screen
            .lock()
            .unwrap()
            .insert((*owner).to_string(), (*screen).to_string());
    }
    daemon
}

async fn remote_daemon_with_local_screen(screen: &str, owner: &str) -> Arc<Daemon<FakeSessions>> {
    remote_daemon_with_local_screens(&[(screen, owner)]).await
}

#[tokio::test]
async fn opening_a_remote_workspace_adds_tabs_to_the_calling_terminals_screen() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_local_screen("0xabc", "localproj").await;
    put_host_table(
        &daemon,
        vec![
            host_session("abcd1234-den:yazi", 12, 0),
            host_session("abcd1234-den", 10, 0),
            host_session("abcd1234-den:lazygit", 11, 0),
            host_session("ffff0000-other", 9, 0),
        ],
    )
    .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::OpenRemoteWorkspace {
            host: "testhost".to_string(),
            workspace: "abcd1234-den".to_string(),
            screen: Some("0xabc".to_string()),
        },
    )
    .await
    else {
        panic!("open failed");
    };
    assert_eq!(
        value["attach"]["argv"],
        serde_json::json!(["den", "host", "attach", "testhost", "abcd1234-den"])
    );
    assert_eq!(
        value["tabs"],
        serde_json::json!(["abcd1234-den:lazygit", "abcd1234-den:yazi"])
    );
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 2, "{launches:?}");
    let owner_class = naming::screen_class("localproj");
    let remote_class = naming::screen_class("testhost/abcd1234-den");
    for (argv, tab) in launches.iter().zip(["lazygit", "yazi"]) {
        assert!(argv.contains(&format!("--class={owner_class}")), "{argv:?}");
        assert!(
            !argv.contains(&format!("--class={remote_class}")),
            "{argv:?}"
        );
        assert!(argv.contains(&"--surface-id=0xabc".to_string()), "{argv:?}");
        assert!(argv.contains(&format!("abcd1234-den:{tab}")), "{argv:?}");
        assert!(argv.contains(&"attach".to_string()), "{argv:?}");
        assert!(!argv.iter().any(|a| a == "ssh"), "{argv:?}");
    }
}

#[tokio::test]
async fn opening_a_remote_workspace_twice_does_not_duplicate_tabs() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_local_screen("0xabc", "localproj").await;
    put_host_table(
        &daemon,
        vec![
            host_session("abcd1234-den:yazi", 12, 0),
            host_session("abcd1234-den", 10, 0),
            host_session("abcd1234-den:lazygit", 11, 0),
        ],
    )
    .await;
    let open = || Request::OpenRemoteWorkspace {
        host: "testhost".to_string(),
        workspace: "abcd1234-den".to_string(),
        screen: Some("0xabc".to_string()),
    };
    let first = ask(&daemon, open()).await;
    assert!(matches!(first, Reply::Ok(_)), "{first:?}");
    let second = ask(&daemon, open()).await;
    let Reply::Ok(value) = second else {
        panic!("second open failed");
    };
    assert_eq!(value["tabs"], serde_json::json!([]));
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 2, "{launches:?}");
}

#[tokio::test]
async fn opening_a_remote_workspace_without_a_screen_opens_screens_not_tabs() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    put_host_table(
        &daemon,
        vec![
            host_session("abcd1234-den", 10, 0),
            host_session("abcd1234-den:yazi", 12, 0),
        ],
    )
    .await;
    let reply = ask(
        &daemon,
        Request::OpenRemoteWorkspace {
            host: "testhost".to_string(),
            workspace: "abcd1234-den".to_string(),
            screen: None,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    assert!(!launches[0].iter().any(|a| a.starts_with("--screen-id")));
}

#[tokio::test]
async fn opening_a_remote_workspace_refuses_unknown_hosts_workspaces_and_screens() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    put_host_table(&daemon, vec![host_session("abcd1234-den", 10, 0)]).await;
    for (host, workspace, screen) in [
        ("stranger", "abcd1234-den", None),
        ("testhost", "ffff0000-none", None),
        ("testhost", "abcd1234-den", Some("0x1; rm -rf ~")),
    ] {
        let reply = ask(
            &daemon,
            Request::OpenRemoteWorkspace {
                host: host.to_string(),
                workspace: workspace.to_string(),
                screen: screen.map(str::to_string),
            },
        )
        .await;
        assert!(
            matches!(reply, Reply::Err(_)),
            "{host} {workspace}: {reply:?}"
        );
    }
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn remote_argv_registers_the_tabs_screen_and_builds_a_name_only_ssh() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    put_host_table(&daemon, vec![host_session("abcd1234-den:yazi", 12, 0)]).await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::RemoteArgv {
            host: "testhost".to_string(),
            session: "abcd1234-den:yazi".to_string(),
            screen: Some("0x77".to_string()),
            pid: None,
        },
    )
    .await
    else {
        panic!("remote-argv failed");
    };
    let argv: Vec<&str> = value["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(argv[0], "env");
    assert_eq!(argv[1], "DEN_REMOTE_HOST=testhost");
    assert_eq!(argv[2], "DEN_REMOTE_SESSION=abcd1234-den:yazi");
    assert_eq!(argv[3], "ssh");
    assert!(argv.contains(&"-t"));
    assert!(
        argv.last()
            .unwrap()
            .contains("attach-session abcd1234-den:yazi")
    );
    assert_eq!(
        daemon.remote_workspace_screen("testhost", "abcd1234-den"),
        Some("0x77".to_string())
    );
    let reply = ask(
        &daemon,
        Request::RemoteTabGone {
            host: "testhost".to_string(),
            session: "abcd1234-den:yazi".to_string(),
            pid: None,
            start: None,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)));
    assert_eq!(
        daemon.remote_workspace_screen("testhost", "abcd1234-den"),
        None
    );
}

#[tokio::test]
async fn remote_argv_without_a_surface_allows_only_the_first_live_attach() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    let session = "abcd1234-den:headless";
    let first = ask(
        &daemon,
        Request::RemoteArgv {
            host: "testhost".to_string(),
            session: session.to_string(),
            screen: None,
            pid: None,
        },
    )
    .await;
    let Reply::Ok(value) = first else {
        panic!("the first attach without a surface was refused: {first:?}");
    };
    assert_eq!(value["existing"], false);
    assert_eq!(value["argv"][0], "env");
    assert!(daemon.session_routes.has_tab("testhost", session));
    assert_eq!(daemon.remote_session_screen("testhost", session), None);
    assert_eq!(
        daemon.remote_workspace_screen("testhost", "abcd1234-den"),
        None
    );
    let _surviving = FakeWrapper::start_without_screen("testhost", session);
    let duplicate = FakeWrapper::start_without_screen("testhost", session);
    let reply = ask(
        &daemon,
        Request::RemoteArgv {
            host: "testhost".to_string(),
            session: session.to_string(),
            screen: None,
            pid: Some(duplicate.id()),
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("a second attach without a surface was not refused: {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message.contains("cannot be presented"));
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn remote_argv_claims_a_picker_registration_and_deduplicates_a_different_live_pid() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_local_screen("0x111", "localproj").await;
    let session = "abcd1234-den:nvim";
    put_host_table(&daemon, vec![host_session(session, 10, 0)]).await;
    daemon
        .register_remote_tab("testhost", session, "0x111", None)
        .await
        .unwrap();
    let first = FakeWrapper::start("testhost", session, "0x111");
    let request = |wrapper: &FakeWrapper, screen: &str| Request::RemoteArgv {
        host: "testhost".to_string(),
        session: session.to_string(),
        screen: Some(screen.to_string()),
        pid: Some(wrapper.id()),
    };
    let Reply::Ok(value) = ask(&daemon, request(&first, "0x111")).await else {
        panic!("the picker registration was not claimed");
    };
    assert_eq!(value["existing"], false);
    assert!(
        value["argv"]
            .as_array()
            .is_some_and(|argv| !argv.is_empty())
    );
    let Reply::Ok(value) = ask(&daemon, request(&first, "0x111")).await else {
        panic!("the reconnect failed");
    };
    assert_eq!(value["existing"], false);
    assert!(
        value["argv"]
            .as_array()
            .is_some_and(|argv| !argv.is_empty())
    );
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());

    let second = FakeWrapper::start("testhost", session, "0x222");
    let Reply::Ok(value) = ask(&daemon, request(&second, "0x222")).await else {
        panic!("the duplicate attach failed");
    };
    assert_eq!(value["existing"], true);
    assert_eq!(value["argv"], serde_json::json!([]));
    let registered = daemon
        .session_routes
        .tab_screen("testhost", session)
        .unwrap();
    assert_eq!(registered.pid, Some(first.id()));
    assert_eq!(registered.screen, "0x111");
    assert_eq!(
        registered.owner_class.as_deref(),
        Some(naming::screen_class("localproj").as_str())
    );
    {
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1);
        let owner_class = naming::screen_class("localproj");
        assert!(launches[0].contains(&"present-surface".to_string()));
        assert!(launches[0].contains(&owner_class));
        assert!(launches[0].contains(&format!("/{}", owner_class.replace('.', "/"))));
        assert!(!launches[0].contains(&naming::screen_class(&format!("testhost/{session}"))));
        assert!(launches[0].iter().any(|arg| arg.contains("0x111")));
    }

    *daemon.sessions.fail_launch_once.lock().unwrap() = true;
    let Reply::Ok(value) = ask(&daemon, request(&second, "0x222")).await else {
        panic!("a presentation failure rejected the existing attach");
    };
    assert_eq!(value["existing"], true);
    assert_eq!(value["argv"], serde_json::json!([]));
    assert_eq!(daemon.sessions.launches.lock().unwrap().len(), 1);
    let registered = daemon
        .session_routes
        .tab_screen("testhost", session)
        .unwrap();
    assert_eq!(registered.pid, Some(first.id()));
    assert_eq!(registered.screen, "0x111");
}

#[tokio::test]
async fn a_late_owner_class_heals_the_same_live_screen_without_a_duplicate() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_sessions(vec![], vec![session("localproj", 1)]).await;
    let session = "abcd1234-den:nvim";
    let first = FakeWrapper::start("testhost", session, "0x111");
    daemon
        .register_remote_tab("testhost", session, "0x111", Some(first.id()))
        .await
        .unwrap();
    assert_eq!(
        daemon
            .session_routes
            .tab_screen("testhost", session)
            .unwrap()
            .owner_class,
        None
    );
    daemon
        .sessions
        .screen
        .lock()
        .unwrap()
        .insert("localproj".to_string(), "0x111".to_string());
    let second = FakeWrapper::start("testhost", session, "0x111");
    let reply = ask(
        &daemon,
        Request::RemoteArgv {
            host: "testhost".to_string(),
            session: session.to_string(),
            screen: Some("0x111".to_string()),
            pid: Some(second.id()),
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("the late owner was not reused: {reply:?}");
    };
    assert_eq!(value["existing"], true);
    assert_eq!(value["argv"], serde_json::json!([]));
    let registered = daemon
        .session_routes
        .tab_screen("testhost", session)
        .unwrap();
    assert_eq!(registered.pid, Some(first.id()));
    assert_eq!(registered.screen, "0x111");
    assert_eq!(
        registered.owner_class.as_deref(),
        Some(naming::screen_class("localproj").as_str())
    );
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    assert!(launches[0].contains(&"present-surface".to_string()));
}

#[tokio::test]
async fn a_late_owner_class_for_another_screen_does_not_heal_the_live_tab() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_sessions(vec![], vec![session("otherproj", 1)]).await;
    let session = "abcd1234-den:nvim";
    let first = FakeWrapper::start("testhost", session, "0x111");
    daemon
        .register_remote_tab("testhost", session, "0x111", Some(first.id()))
        .await
        .unwrap();
    daemon
        .sessions
        .screen
        .lock()
        .unwrap()
        .insert("otherproj".to_string(), "0x222".to_string());
    let second = FakeWrapper::start("testhost", session, "0x222");
    let reply = ask(
        &daemon,
        Request::RemoteArgv {
            host: "testhost".to_string(),
            session: session.to_string(),
            screen: Some("0x222".to_string()),
            pid: Some(second.id()),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Err(_)), "{reply:?}");
    let registered = daemon
        .session_routes
        .tab_screen("testhost", session)
        .unwrap();
    assert_eq!(registered.pid, Some(first.id()));
    assert_eq!(registered.screen, "0x111");
    assert_eq!(registered.owner_class, None);
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_duplicate_attach_with_an_unknown_owner_fails_without_replacing_the_live_tab() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    let session = "abcd1234-den:nvim";
    let first = FakeWrapper::start("testhost", session, "0x111");
    daemon
        .register_remote_tab("testhost", session, "0x111", Some(first.id()))
        .await
        .unwrap();
    assert_eq!(
        daemon
            .session_routes
            .tab_screen("testhost", session)
            .unwrap()
            .owner_class,
        None
    );
    let second = FakeWrapper::start("testhost", session, "0x222");
    let reply = ask(
        &daemon,
        Request::RemoteArgv {
            host: "testhost".to_string(),
            session: session.to_string(),
            screen: Some("0x222".to_string()),
            pid: Some(second.id()),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Err(_)), "{reply:?}");
    let registered = daemon
        .session_routes
        .tab_screen("testhost", session)
        .unwrap();
    assert_eq!(registered.pid, Some(first.id()));
    assert_eq!(registered.screen, "0x111");
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn concurrent_remote_argv_keeps_only_one_live_registration() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon =
        remote_daemon_with_local_screens(&[("0x111", "localproj"), ("0x222", "otherproj")]).await;
    let session = "abcd1234-den:nvim";
    let first = FakeWrapper::start("testhost", session, "0x111");
    let second = FakeWrapper::start("testhost", session, "0x222");
    let request = |wrapper: &FakeWrapper, screen: &str| Request::RemoteArgv {
        host: "testhost".to_string(),
        session: session.to_string(),
        screen: Some(screen.to_string()),
        pid: Some(wrapper.id()),
    };
    let (first_reply, second_reply) = tokio::join!(
        ask(&daemon, request(&first, "0x111")),
        ask(&daemon, request(&second, "0x222"))
    );
    let mut winner = None;
    let mut existing = 0;
    for (index, reply) in [first_reply, second_reply].into_iter().enumerate() {
        let Reply::Ok(value) = reply else {
            panic!("remote argv failed: {reply:?}");
        };
        if value["existing"] == true {
            existing += 1;
            assert_eq!(value["argv"], serde_json::json!([]));
        } else {
            winner = Some(index);
        }
    }
    assert_eq!(existing, 1);
    let winner = winner.expect("one attach registered");
    let expected_pid = if winner == 0 { first.id() } else { second.id() };
    let expected_screen = if winner == 0 { "0x111" } else { "0x222" };
    let registered = daemon
        .session_routes
        .tab_screen("testhost", session)
        .unwrap();
    assert_eq!(registered.pid, Some(expected_pid));
    assert_eq!(registered.screen, expected_screen);
}

#[tokio::test]
async fn concurrent_remote_argv_without_screens_elects_one_winner() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    let session = "abcd1234-den:headless-race";
    let first = FakeWrapper::start_without_screen("testhost", session);
    let second = FakeWrapper::start_without_screen("testhost", session);
    let request = |wrapper: &FakeWrapper| Request::RemoteArgv {
        host: "testhost".to_string(),
        session: session.to_string(),
        screen: None,
        pid: Some(wrapper.id()),
    };
    let (first_reply, second_reply) = tokio::join!(
        ask(&daemon, request(&first)),
        ask(&daemon, request(&second))
    );
    let mut winner = None;
    let mut refused = 0;
    for (index, reply) in [first_reply, second_reply].into_iter().enumerate() {
        match reply {
            Reply::Ok(value) => {
                assert_eq!(value["existing"], false);
                assert_eq!(value["argv"][0], "env");
                winner = Some(index);
            }
            Reply::Err(error) => {
                assert_eq!(error.code, ErrorCode::Unsupported);
                refused += 1;
            }
            other => panic!("unexpected remote argv reply: {other:?}"),
        }
    }
    assert_eq!(refused, 1);
    let winner = winner.expect("one headless attach registered");
    let expected_pid = if winner == 0 { first.id() } else { second.id() };
    let registered = daemon
        .session_routes
        .tab_screen("testhost", session)
        .unwrap();
    assert_eq!(registered.pid, Some(expected_pid));
    assert_eq!(registered.screen, "");
    assert_eq!(daemon.remote_session_screen("testhost", session), None);
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_unknown_surface_owner_is_refused_without_a_new_screen() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    let member = "abcd1234-den:nvim";
    let error = daemon
        .open_remote_tab_on("testhost", member, Some("0xunknown"))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    assert!(
        !daemon
            .session_routes
            .spawning_within("testhost", member, Duration::from_secs(120))
    );
}

#[tokio::test]
async fn a_missing_surface_still_uses_one_new_owned_screen() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    let member = "abcd1234-den:nvim";
    assert!(
        daemon
            .open_remote_tab_on("testhost", member, None)
            .await
            .unwrap()
    );
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    assert!(launches[0].contains(&"+new-window".to_string()));
    assert!(!launches[0].contains(&"+new-tab".to_string()));
}

#[tokio::test]
async fn a_spawn_already_reserved_is_not_reported_as_launched() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    let member = "abcd1234-den:nvim";
    assert!(daemon.session_routes.reserve_spawn("testhost", member));
    assert!(
        !daemon
            .open_remote_tab_on("testhost", member, Some("0xabc"))
            .await
            .unwrap()
    );
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    assert_eq!(daemon.registry.count().await, 0);
}

#[tokio::test]
async fn a_live_registration_clears_a_picker_spawn_reservation() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    let session = "abcd1234-den:nvim";
    daemon
        .register_remote_tab("testhost", session, "0x111", None)
        .await
        .unwrap();
    assert!(
        daemon
            .session_routes
            .spawning_within("testhost", session, Duration::from_secs(120))
    );
    let mut wrapper = FakeWrapper::start("testhost", session, "0x111");
    daemon
        .register_remote_tab("testhost", session, "0x111", Some(wrapper.id()))
        .await
        .unwrap();
    assert!(
        !daemon
            .session_routes
            .spawning_within("testhost", session, Duration::from_secs(120))
    );
    wrapper.child_mut().kill().unwrap();
    exit_within(wrapper.child_mut(), 5);
    assert!(daemon.session_routes.reserve_spawn("testhost", session));
}

#[tokio::test]
async fn a_pending_open_recovers_a_live_replacement_after_a_late_gone() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    let workspace = "abcd1234-den";
    let session = "abcd1234-den:nvim";
    let mut first = FakeWrapper::start("testhost", session, "0x111");
    let request = |wrapper: &FakeWrapper, screen: &str| Request::RemoteArgv {
        host: "testhost".to_string(),
        session: session.to_string(),
        screen: Some(screen.to_string()),
        pid: Some(wrapper.id()),
    };
    let Reply::Ok(value) = ask(&daemon, request(&first, "0x111")).await else {
        panic!("the first wrapper did not register");
    };
    assert_eq!(value["existing"], false);
    let first_start = daemon
        .session_routes
        .tab_screen("testhost", session)
        .unwrap()
        .start;
    first.child_mut().kill().unwrap();
    exit_within(first.child_mut(), 5);

    let second = FakeWrapper::start("testhost", session, "0x222");
    let Reply::Ok(value) = ask(&daemon, request(&second, "0x222")).await else {
        panic!("the replacement wrapper did not register");
    };
    assert_eq!(value["existing"], false);
    let reply = ask(
        &daemon,
        Request::RemoteTabGone {
            host: "testhost".to_string(),
            session: session.to_string(),
            pid: Some(first.id()),
            start: first_start,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("the late gone failed: {reply:?}");
    };
    assert_eq!(value["forgot"], false);
    assert!(daemon.session_routes.has_tab("testhost", session));
    daemon.session_routes.forget_opened("testhost", workspace);

    let reply = daemon
        .handle_client(
            "testhost",
            C::OpenWorkspace {
                workspace: workspace.to_string(),
                members: vec![session.to_string()],
                from: None,
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    let registered = daemon
        .session_routes
        .tab_screen("testhost", session)
        .unwrap();
    assert_eq!(registered.pid, Some(second.id()));
    assert_eq!(registered.screen, "0x222");
    let reply = ask(
        &daemon,
        Request::RemoteTabGone {
            host: "testhost".to_string(),
            session: session.to_string(),
            pid: Some(second.id()),
            start: registered.start,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("the matching gone failed: {reply:?}");
    };
    assert_eq!(value["forgot"], true);
    assert!(!daemon.session_routes.has_tab("testhost", session));
}

#[tokio::test]
async fn an_identified_late_gone_does_not_clear_a_new_spawn_reservation() {
    let daemon = remote_daemon(vec![]).await;
    let session = "abcd1234-den:nvim";
    assert!(daemon.session_routes.reserve_spawn("testhost", session));
    let reply = ask(
        &daemon,
        Request::RemoteTabGone {
            host: "testhost".to_string(),
            session: session.to_string(),
            pid: Some(12345),
            start: Some(1),
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("the late gone failed: {reply:?}");
    };
    assert_eq!(value["forgot"], false);
    assert!(
        daemon
            .session_routes
            .spawning_within("testhost", session, Duration::from_secs(120))
    );
}

#[tokio::test]
async fn remote_argv_refuses_unregistered_hosts_and_hostile_input() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    for (host, session, screen) in [
        ("stranger", "abcd1234-den", None),
        ("testhost", "../x", None),
        ("testhost", "-oProxyCommand=x", None),
        ("testhost", "abcd1234-den", Some("$(x)")),
    ] {
        let reply = ask(
            &daemon,
            Request::RemoteArgv {
                host: host.to_string(),
                session: session.to_string(),
                screen: screen.map(str::to_string),
                pid: None,
            },
        )
        .await;
        assert!(
            matches!(reply, Reply::Err(_)),
            "{host} {session}: {reply:?}"
        );
    }
}

#[tokio::test]
async fn a_failed_remote_spawn_leaves_no_registration_or_journal_and_can_be_retried() {
    let _scan = WRAPPER_SCAN.lock().await;
    let (daemon, journal) = remote_journaled_daemon(vec![]).await;
    let member = "abcd1234-den:nvim";
    let address = format!("testhost/{member}");
    daemon.session_routes.add_tab(
        "testhost",
        member,
        crate::server::remote_driven::LocalTabScreen {
            workspace: "abcd1234-den".to_string(),
            screen: "0xabc".to_string(),
            owner_class: Some(naming::screen_class("testhost/abcd1234-den")),
            pid: None,
            start: None,
        },
    );
    *daemon.sessions.fail_launch_once.lock().unwrap() = true;
    let Err(error) = daemon
        .open_remote_tab_on("testhost", member, Some("0xabc"))
        .await
    else {
        panic!("the injected spawn failure succeeded");
    };
    assert_eq!(error.code, ErrorCode::SpawnFailed);
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    assert_eq!(daemon.registry.count().await, 0);
    assert!(
        !daemon
            .session_routes
            .spawning_within("testhost", member, Duration::from_secs(120))
    );
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    assert!(
        !read.entries.iter().any(|entry| {
            entry["type"].as_str() == Some("tab_spawned")
                && entry["session"].as_str() == Some(address.as_str())
        }),
        "{:?}",
        read.entries
    );

    assert!(
        daemon
            .open_remote_tab_on("testhost", member, Some("0xabc"))
            .await
            .unwrap()
    );
    assert_eq!(daemon.sessions.launches.lock().unwrap().len(), 1);
    assert_eq!(daemon.registry.count().await, 1);
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    assert!(read.entries.iter().any(|entry| {
        entry["type"].as_str() == Some("tab_spawned")
            && entry["session"].as_str() == Some(address.as_str())
    }));
}

#[tokio::test]
async fn client_open_workspace_makes_a_screen_and_remembers_the_workspace() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::OpenWorkspace {
                workspace: "abcd1234-den".to_string(),
                members: vec!["abcd1234-den:nvim".to_string()],
                from: None,
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert!(launches[0].contains(&"attach".to_string()));
    assert!(!launches[0].iter().any(|a| a == "ssh"));
    drop(launches);
    assert!(daemon.session_routes.is_opened("testhost", "abcd1234-den"));
}

#[tokio::test]
async fn client_open_workspace_never_duplicates_in_flight_members() {
    let _scan = WRAPPER_SCAN.lock().await;
    use den_protocol::ClientRequest as C;
    let (daemon, _journal) = remote_journaled_daemon(vec![]).await;
    let request = C::OpenWorkspace {
        workspace: "abcd1234-den".to_string(),
        members: vec!["abcd1234-den:nvim".to_string()],
        from: None,
    };
    let (first, second) = tokio::join!(
        daemon.handle_client("testhost", request.clone()),
        daemon.handle_client("testhost", request.clone())
    );
    assert!(first.is_ok(), "{first:?}");
    assert!(second.is_ok(), "{second:?}");
    let third = daemon.handle_client("testhost", request).await;
    assert!(third.is_ok(), "{third:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "{launches:?}");
}

#[tokio::test]
async fn client_open_workspace_charges_repeats_without_launching_them() {
    let _scan = WRAPPER_SCAN.lock().await;
    use den_protocol::ClientRequest as C;
    let (daemon, _journal) = remote_journaled_daemon(vec![]).await;
    for index in 0..61 {
        let reply = daemon
            .handle_client(
                "testhost",
                C::OpenWorkspace {
                    workspace: "abcd1234-den".to_string(),
                    members: vec!["abcd1234-den:nvim".to_string()],
                    from: None,
                },
            )
            .await;
        if index == 60 {
            let error = reply.expect_err("request 61 must exceed the member-screen budget");
            assert!(error.message.contains("too many"), "{error:?}");
        } else {
            assert!(reply.is_ok(), "request {index}: {reply:?}");
        }
    }
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "{launches:?}");
}

#[tokio::test]
async fn client_open_workspace_reopens_after_close() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let (daemon, _journal) = remote_journaled_daemon(vec![]).await;
    let open = || C::OpenWorkspace {
        workspace: "abcd1234-den".to_string(),
        members: vec!["abcd1234-den:nvim".to_string()],
        from: None,
    };
    let first = daemon.handle_client("testhost", open()).await;
    assert!(first.is_ok(), "{first:?}");
    let closed = daemon
        .handle_client(
            "testhost",
            C::Close {
                workspace: "abcd1234-den".to_string(),
            },
        )
        .await;
    assert!(closed.is_ok(), "{closed:?}");
    let reopened = daemon.handle_client("testhost", open()).await;
    assert!(reopened.is_ok(), "{reopened:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 2, "{launches:?}");
}

#[tokio::test]
async fn client_open_workspace_reopens_after_remote_tab_gone() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let (daemon, _journal) = remote_journaled_daemon(vec![]).await;
    let open = || C::OpenWorkspace {
        workspace: "abcd1234-den".to_string(),
        members: vec!["abcd1234-den:nvim".to_string()],
        from: None,
    };
    let first = daemon.handle_client("testhost", open()).await;
    assert!(first.is_ok(), "{first:?}");
    daemon.forget_remote_tab("testhost", "abcd1234-den:nvim", None, None);
    let reopened = daemon.handle_client("testhost", open()).await;
    assert!(reopened.is_ok(), "{reopened:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 2, "{launches:?}");
}

#[tokio::test]
async fn client_open_workspace_prunes_a_dead_registered_tab() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    client_open(&daemon, "abcd1234-den");
    daemon.session_routes.add_tab(
        "testhost",
        "abcd1234-den:nvim",
        crate::server::remote_driven::LocalTabScreen {
            workspace: "abcd1234-den".to_string(),
            screen: "0xdead".to_string(),
            owner_class: None,
            pid: Some(u32::MAX),
            start: Some(1),
        },
    );
    let reply = daemon
        .handle_client(
            "testhost",
            C::OpenWorkspace {
                workspace: "abcd1234-den".to_string(),
                members: vec!["abcd1234-den:nvim".to_string()],
                from: None,
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "{launches:?}");
}

#[tokio::test]
async fn client_open_workspace_recovers_a_direct_ssh_screen() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_local_screen("0xabc123", "localproj").await;
    client_open(&daemon, "abcd1234-den");
    let _wrapper = FakeWrapper::start_direct("testhost", "abcd1234-den", "0xabc123");
    let open = || C::OpenWorkspace {
        workspace: "abcd1234-den".to_string(),
        members: vec!["abcd1234-den".to_string(), "abcd1234-den:nvim".to_string()],
        from: None,
    };
    let first = daemon.handle_client("testhost", open()).await;
    assert!(first.is_ok(), "{first:?}");
    {
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1, "{launches:?}");
        assert!(
            launches[0].iter().any(|arg| arg == "--surface-id=0xabc123"),
            "{launches:?}"
        );
        assert!(!launches[0].iter().any(|arg| arg == "+new-window"));
        assert!(launches[0].iter().any(|arg| arg == "abcd1234-den:nvim"));
    }
    let second = daemon.handle_client("testhost", open()).await;
    assert!(second.is_ok(), "{second:?}");
    assert_eq!(daemon.sessions.launches.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn picker_open_recovers_a_direct_ssh_master_before_attaching() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_local_screen("0xabc123", "localproj").await;
    let workspace = "abcd1234-den";
    let member = "abcd1234-den:nvim";
    put_host_table(
        &daemon,
        vec![host_session(member, 11, 0), host_session(workspace, 10, 0)],
    )
    .await;
    let direct = FakeWrapper::start_direct("testhost", workspace, "0xabc123");
    let Reply::Ok(value) = ask(
        &daemon,
        Request::OpenRemoteWorkspace {
            host: "testhost".to_string(),
            workspace: workspace.to_string(),
            screen: Some("0xdef456".to_string()),
        },
    )
    .await
    else {
        panic!("picker open failed");
    };
    assert_eq!(value["tabs"], serde_json::json!([member]));
    {
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1, "{launches:?}");
        assert!(launches[0].contains(&"--surface-id=0xabc123".to_string()));
        assert!(launches[0].contains(&member.to_string()));
        assert!(!launches[0].contains(&"+new-window".to_string()));
    }

    let duplicate = FakeWrapper::start("testhost", workspace, "0xdef456");
    let Reply::Ok(value) = ask(
        &daemon,
        Request::RemoteArgv {
            host: "testhost".to_string(),
            session: workspace.to_string(),
            screen: Some("0xdef456".to_string()),
            pid: Some(duplicate.id()),
        },
    )
    .await
    else {
        panic!("duplicate picker attach failed");
    };
    assert_eq!(value["existing"], true);
    assert_eq!(value["argv"], serde_json::json!([]));
    let registered = daemon
        .session_routes
        .tab_screen("testhost", workspace)
        .unwrap();
    assert_eq!(registered.pid, Some(direct.id()));
    assert_eq!(registered.screen, "0xabc123");
}

#[tokio::test]
async fn direct_remote_argv_recovers_a_surviving_parent_before_registering() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_local_screen("0xabc123", "localproj").await;
    let session = "abcd1234-den";
    let surviving = FakeWrapper::start("testhost", session, "0xabc123");
    let duplicate = FakeWrapper::start("testhost", session, "0xdef456");
    let _unrelated = FakeWrapper::start("testhost", "abcd1234-den:nvim", "0x777");
    let reply = ask(
        &daemon,
        Request::RemoteArgv {
            host: "testhost".to_string(),
            session: session.to_string(),
            screen: Some("0xdef456".to_string()),
            pid: Some(duplicate.id()),
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("direct duplicate attach failed: {reply:?}");
    };
    assert_eq!(value["existing"], true);
    assert_eq!(value["argv"], serde_json::json!([]));
    let registered = daemon
        .session_routes
        .tab_screen("testhost", session)
        .unwrap();
    assert_eq!(registered.pid, Some(surviving.id()));
    assert_eq!(registered.screen, "0xabc123");
    assert!(
        !daemon
            .session_routes
            .has_tab("testhost", "abcd1234-den:nvim")
    );
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    assert!(launches[0].iter().any(|arg| arg.contains("0xabc123")));
    assert!(!launches[0].iter().any(|arg| arg.contains("0xdef456")));
}

#[tokio::test]
async fn client_close_recovers_and_closes_a_direct_ssh_screen() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    client_open(&daemon, "abcd1234-den");
    let mut wrapper = FakeWrapper::start_direct("testhost", "abcd1234-den", "0xabc123");
    let reply = daemon
        .handle_client(
            "testhost",
            C::Close {
                workspace: "abcd1234-den".to_string(),
            },
        )
        .await;
    let Ok(Reply::Ok(value)) = reply else {
        panic!("close failed: {reply:?}");
    };
    assert_eq!(value["closed"], 1);
    let status = exit_within(wrapper.child_mut(), 5);
    assert!(
        !status.success(),
        "the direct ssh wrapper was not signalled"
    );
    assert!(!daemon.session_routes.is_opened("testhost", "abcd1234-den"));
    assert!(!daemon.session_routes.has_tab("testhost", "abcd1234-den"));
}

#[tokio::test]
async fn client_open_workspace_reuses_the_screen_of_the_asking_tab() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_local_screen("0xabc", "localproj").await;
    put_host_table(&daemon, vec![host_session("abcd1234-den:neovim", 10, 0)]).await;
    let reply = ask(
        &daemon,
        Request::RemoteArgv {
            host: "testhost".to_string(),
            session: "ssh-desktop".to_string(),
            screen: Some("0xabc".to_string()),
            pid: None,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::OpenWorkspace {
                workspace: "abcd1234-den".to_string(),
                members: vec!["abcd1234-den:neovim".to_string()],
                from: Some("ssh-desktop".to_string()),
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert!(
        launches[0].contains(&"--surface-id=0xabc".to_string()),
        "{launches:?}"
    );
    assert!(
        launches[0].contains(&format!("--class={}", naming::screen_class("localproj"))),
        "{launches:?}"
    );
    assert!(
        !launches[0].contains(&format!(
            "--class={}",
            naming::screen_class("testhost/abcd1234-den:neovim")
        )),
        "{launches:?}"
    );
    assert!(
        !launches[0].contains(&"+new-window".to_string()),
        "{launches:?}"
    );
    assert!(launches[0].contains(&"abcd1234-den:neovim".to_string()));
}

#[tokio::test]
async fn client_open_workspace_asks_for_a_screen_when_the_asking_tab_is_unknown() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_config(vec![], icon_config()).await;
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::OpenWorkspace {
                workspace: "abcd1234-den".to_string(),
                members: vec!["abcd1234-den:neovim".to_string()],
                from: Some("ssh-newworkspace-123".to_string()),
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert!(
        launches[0].contains(&"+new-window".to_string()),
        "{launches:?}"
    );
    let title = launches[0]
        .iter()
        .find(|a| a.starts_with("--title="))
        .expect("screen title");
    assert!(!title.starts_with("--title=den:"), "{title}");
    assert!(title.contains("\u{e7b5}  neovim"), "{title}");
    assert!(
        launches[0].iter().any(|a| a.starts_with("DEN_LAUNCH=")),
        "the launch carries the marker: {launches:?}"
    );
}

#[tokio::test]
async fn client_open_workspace_refuses_a_hostile_asking_tab() {
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::OpenWorkspace {
                workspace: "abcd1234-den".to_string(),
                members: vec!["abcd1234-den:neovim".to_string()],
                from: Some("../x".to_string()),
            },
        )
        .await;
    assert!(reply.is_err(), "{reply:?}");
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn client_requests_cannot_name_other_hosts_workspaces_or_foreign_sessions() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    let r = daemon
        .handle_client(
            "stranger",
            C::OpenWorkspace {
                workspace: "abcd1234-den".to_string(),
                members: vec!["abcd1234-den".to_string()],
                from: None,
            },
        )
        .await;
    assert!(r.is_err(), "{r:?}");
    for members in [
        vec!["ffff0000-other".to_string()],
        vec!["abcd1234-den:x/../y".to_string()],
        vec!["abcd1234-den;rm".to_string()],
        vec![],
        (0..40).map(|i| format!("abcd1234-den:t{i}")).collect(),
    ] {
        let r = daemon
            .handle_client(
                "testhost",
                C::OpenWorkspace {
                    workspace: "abcd1234-den".to_string(),
                    members: members.clone(),
                    from: None,
                },
            )
            .await;
        assert!(r.is_err(), "{members:?}: {r:?}");
    }
    let r = daemon
        .handle_client(
            "testhost",
            C::EnsureTab {
                workspace: "abcd1234-den".to_string(),
                session: "abcd1234-den:yazi".to_string(),
            },
        )
        .await;
    assert!(r.is_err(), "{r:?}");
    client_open(&daemon, "abcd1234-den");
    for session in ["ffff0000-other:yazi", "abcd1234-denx", "abcd1234-den:"] {
        let r = daemon
            .handle_client(
                "testhost",
                C::EnsureTab {
                    workspace: "abcd1234-den".to_string(),
                    session: session.to_string(),
                },
            )
            .await;
        assert!(r.is_err(), "{session:?}: {r:?}");
    }
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_tab_that_is_on_screen_reopens_its_workspace_after_a_dend_restart() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_local_screen("0xabc123", "localproj").await;
    let _wrapper = FakeWrapper::start("testhost", "abcd1234-den:neovim", "0xabc123");
    let reply = daemon
        .handle_client(
            "testhost",
            C::EnsureTab {
                workspace: "abcd1234-den".to_string(),
                session: "abcd1234-den:yazi".to_string(),
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    assert_eq!(
        daemon.remote_session_screen("testhost", "abcd1234-den:neovim"),
        Some("0xabc123".to_string()),
        "the wrapper's own screen is known again"
    );
}

#[tokio::test]
async fn focus_brings_a_tab_forward_that_a_restarted_dend_forgot() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_local_screen("0xabc123", "localproj").await;
    let _wrapper = FakeWrapper::start("testhost", "abcd1234-den:neovim", "0xabc123");
    let reply = daemon
        .handle_client(
            "testhost",
            C::FocusTab {
                session: "abcd1234-den:neovim".to_string(),
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    assert!(!daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn focus_tab_falls_back_to_the_launch_registry_for_a_direct_ssh_screen() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let dir = crate::testutil::unique_dir("focus-tab-direct-ssh");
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
    let (host_tx, _) = watch::channel(vec!["testhost".to_string()]);
    let daemon = Arc::new(Daemon::new(
        screen.clone(),
        Arc::new(FakeSessions {
            table: vec![],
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
            path: dir.join("den.toml"),
        },
        vec![],
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts {
                hosts: vec!["testhost".to_string()],
            }),
            dir.join("hosts.toml"),
            host_tx,
        ),
    ));
    let token = daemon
        .registry
        .launch("testhost/abcd1234-den")
        .await
        .unwrap();
    daemon
        .registry
        .bind_launch(token, "testhost/abcd1234-den", ScreenId(7))
        .await;

    let reply = daemon
        .handle_client(
            "testhost",
            C::FocusTab {
                session: "abcd1234-den".to_string(),
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    assert_eq!(*screen.focused.lock().unwrap(), vec![ScreenId(7)]);
    assert!(
        daemon.sessions.launches.lock().unwrap().is_empty(),
        "the registry fallback focuses the screen itself, no present-surface launch"
    );
}

#[tokio::test]
async fn focus_tab_without_a_wrapper_or_a_registry_binding_is_still_refused() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    let reply = daemon
        .handle_client(
            "testhost",
            C::FocusTab {
                session: "abcd1234-den".to_string(),
            },
        )
        .await;
    assert!(reply.is_err(), "{reply:?}");
}

#[tokio::test]
async fn focus_tab_with_a_screenless_registration_is_refused_without_reopening() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    let session = "abcd1234-den:nvim";
    let wrapper = FakeWrapper::start_without_screen("testhost", session);
    daemon
        .register_remote_tab("testhost", session, "", Some(wrapper.id()))
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let reply = daemon
        .handle_client(
            "testhost",
            C::FocusTab {
                session: session.to_string(),
            },
        )
        .await;
    let Err(error) = reply else {
        panic!("a screen-less tab was focused or reopened: {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message.contains("no presentable screen"));
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn client_ensure_tab_opens_a_tab_in_the_workspaces_screen_and_focus_brings_it_forward() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_local_screen("0x5", "localproj").await;
    client_open(&daemon, "abcd1234-den");
    daemon
        .register_remote_tab("testhost", "abcd1234-den:nvim", "0x5", None)
        .await
        .unwrap();
    let r = daemon
        .handle_client(
            "testhost",
            C::EnsureTab {
                workspace: "abcd1234-den".to_string(),
                session: "abcd1234-den:lazygit".to_string(),
            },
        )
        .await;
    assert!(r.is_ok(), "{r:?}");
    {
        let launches = daemon.sessions.launches.lock().unwrap();
        assert!(
            launches[0].contains(&"--surface-id=0x5".to_string()),
            "{launches:?}"
        );
        assert!(launches[0].contains(&"abcd1234-den:lazygit".to_string()));
    }
    let r = daemon
        .handle_client(
            "testhost",
            C::FocusTab {
                session: "abcd1234-den:nvim".to_string(),
            },
        )
        .await;
    assert!(r.is_ok(), "{r:?}");
    {
        let launches = daemon.sessions.launches.lock().unwrap();
        assert!(
            launches[1].iter().any(|a| a.contains("present-surface"))
                || launches[1].iter().any(|a| a.contains("0x5")),
            "{:?}",
            launches[1]
        );
    }
    let r = daemon
        .handle_client(
            "testhost",
            C::FocusTab {
                session: "abcd1234-den:yazi".to_string(),
            },
        )
        .await;
    assert!(r.is_err(), "{r:?}");
}

#[tokio::test]
async fn client_ensure_tab_retries_a_launch_whose_wrapper_never_starts() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_local_screen("0x5", "localproj").await;
    client_open(&daemon, "abcd1234-den");
    daemon
        .register_remote_tab("testhost", "abcd1234-den:nvim", "0x5", None)
        .await
        .unwrap();
    daemon.timeouts.write_or_recover().wrapper_start = std::time::Duration::from_millis(500);
    let watched = daemon.clone();
    let wrapper = tokio::spawn(async move {
        loop {
            if watched.sessions.launches.lock().unwrap().len() >= 2 {
                let token = {
                    let launches = watched.sessions.launches.lock().unwrap();
                    launches[1]
                        .iter()
                        .find_map(|arg| arg.strip_prefix("DEN_LAUNCH="))
                        .expect("the second launch carries its token")
                        .to_string()
                };
                return FakeWrapper::start_with_token(
                    "testhost",
                    "abcd1234-den:lazygit",
                    "0x5",
                    &token,
                );
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    });
    let reply = daemon
        .handle_client(
            "testhost",
            C::EnsureTab {
                workspace: "abcd1234-den".to_string(),
                session: "abcd1234-den:lazygit".to_string(),
            },
        )
        .await;
    let _wrapper = wrapper.await.expect("the second launch gets a wrapper");
    assert!(reply.is_ok(), "{reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 2);
    assert!(
        launches
            .iter()
            .all(|argv| argv.contains(&"--surface-id=0x5".to_string()))
    );
}

#[tokio::test]
async fn client_ensure_tab_rejects_two_launches_whose_wrappers_never_start() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_local_screen("0x5", "localproj").await;
    client_open(&daemon, "abcd1234-den");
    daemon
        .register_remote_tab("testhost", "abcd1234-den:nvim", "0x5", None)
        .await
        .unwrap();
    daemon.timeouts.write_or_recover().wrapper_start = std::time::Duration::from_millis(50);
    let started = std::time::Instant::now();
    let reply = daemon
        .handle_client(
            "testhost",
            C::EnsureTab {
                workspace: "abcd1234-den".to_string(),
                session: "abcd1234-den:lazygit".to_string(),
            },
        )
        .await;
    let Err(error) = reply else {
        panic!("two dropped launches were reported as successful: {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::SpawnFailed);
    assert_eq!(daemon.sessions.launches.lock().unwrap().len(), 2);
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

#[tokio::test]
async fn client_ensure_tab_rejects_a_late_wrapper_from_the_first_attempt() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_local_screen("0x5", "localproj").await;
    client_open(&daemon, "abcd1234-den");
    daemon
        .register_remote_tab("testhost", "abcd1234-den:nvim", "0x5", None)
        .await
        .unwrap();
    daemon.timeouts.write_or_recover().wrapper_start = std::time::Duration::from_millis(500);
    let watched = daemon.clone();
    let wrapper = tokio::spawn(async move {
        loop {
            if watched.sessions.launches.lock().unwrap().len() >= 2 {
                let token = {
                    let launches = watched.sessions.launches.lock().unwrap();
                    launches[0]
                        .iter()
                        .find_map(|arg| arg.strip_prefix("DEN_LAUNCH="))
                        .expect("the first launch carries its token")
                        .to_string()
                };
                return FakeWrapper::start_with_token(
                    "testhost",
                    "abcd1234-den:lazygit",
                    "0x5",
                    &token,
                );
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    });
    let reply = daemon
        .handle_client(
            "testhost",
            C::EnsureTab {
                workspace: "abcd1234-den".to_string(),
                session: "abcd1234-den:lazygit".to_string(),
            },
        )
        .await;
    let _wrapper = wrapper.await.expect("the late wrapper starts");
    let Err(error) = reply else {
        panic!("a wrapper from the first attempt validated the second: {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::SpawnFailed);
    assert_eq!(daemon.sessions.launches.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_routed_tab_is_drawn_on_the_client_screen_not_here() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&workspace, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master], Box::new(|_| {})).await;
    let (route, seen) = fake_route("route-tab").await;
    daemon.bind_route(&workspace, route).await;

    let reply = routed_tab_request(&daemon, &workspace, &workspace).await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{seen:?}");
    let request: den_protocol::ClientRequest = serde_json::from_str(&seen[0]).unwrap();
    assert_eq!(
        request,
        den_protocol::ClientRequest::EnsureTab {
            workspace: workspace.clone(),
            session: format!("{workspace}:lazygit"),
        }
    );
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    assert!(!seen[0].contains("lazygit\"]"), "{seen:?}");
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
        panic!("attach-session failed");
    };
    assert_eq!(attach["attach"]["argv"], serde_json::json!(["lazygit"]));
}

#[tokio::test]
async fn a_tab_whose_screen_has_nothing_of_the_workspace_is_drawn_here() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&workspace, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master], Box::new(|_| {})).await;
    let (route, seen) = fake_route_saying(
        "route-lost-workspace",
        "{\"err\":{\"code\":\"not-found\",\"message\":\"workspace is not open from testhost here\"}}",
    )
    .await;
    daemon.bind_route(&workspace, route).await;

    let reply = ask(
        &daemon,
        Request::Routed {
            from: workspace.clone(),
            request: Box::new(Request::Tab {
                name: "lazygit".to_string(),
                dir: Some("/home/p/x".to_string()),
                workspace: Some(workspace.clone()),
                argv: vec!["sh".to_string()],
                env: vec![],
            }),
        },
    )
    .await;
    assert_eq!(seen.lock().unwrap().len(), 1, "the screen was asked first");
    match reply {
        Reply::Err(error) => {
            assert_eq!(
                error.code,
                den_protocol::ErrorCode::SpawnFailed,
                "{error:?}"
            );
            assert!(error.message.contains("den open first"), "{error:?}");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_routed_tab_that_is_already_attached_is_only_focused() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let tab = naming::tab_name(&workspace, "lazygit");
    let mut master = session(&workspace, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master, session(&tab, 1)], Box::new(|_| {})).await;
    let (route, seen) = fake_route("route-focus").await;
    daemon.bind_route(&workspace, route).await;
    let reply = routed_tab_request(&daemon, &workspace, &workspace).await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let request: den_protocol::ClientRequest =
        serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
    assert_eq!(
        request,
        den_protocol::ClientRequest::FocusTab { session: tab }
    );
}

#[tokio::test]
async fn a_routed_tab_without_argv_carries_the_configured_tool_command() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&workspace, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master], Box::new(|_| {})).await;
    let mut config = Config::default();
    config.tools = vec![crate::config::AutostartTab {
        name: "lazygit".to_string(),
        cmd: crate::config::CommandLine::Argv(vec![
            "sh".to_string(),
            "-c".to_string(),
            "echo from-tools".to_string(),
        ]),
    }];
    daemon.replace_config(config);
    let (route, seen) = fake_route("route-tools").await;
    daemon.bind_route(&workspace, route).await;
    let reply = routed_tab_request(&daemon, &workspace, &workspace).await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let request: den_protocol::ClientRequest =
        serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
    assert_eq!(
        request,
        den_protocol::ClientRequest::EnsureTab {
            workspace: workspace.clone(),
            session: format!("{workspace}:lazygit"),
        }
    );
    let Reply::Ok(value) = ask(
        &daemon,
        Request::AttachSession {
            session: format!("{workspace}:lazygit"),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session failed");
    };
    assert_eq!(
        value["attach"]["argv"],
        serde_json::json!(["sh", "-c", "echo from-tools"]),
        "the pending attach carries the configured command"
    );
}

#[tokio::test]
async fn a_dead_route_is_dropped_and_the_action_falls_back_to_this_screen() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&workspace, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master], Box::new(|_| {})).await;
    daemon
        .bind_route(&workspace, "/nonexistent/den/route.sock".to_string())
        .await;
    let reply = routed_tab_request(&daemon, &workspace, &workspace).await;
    let _ = reply;
    assert!(daemon.session_routes.routes_empty().await);
}

#[tokio::test]
async fn a_caller_without_a_route_is_handled_as_if_it_were_not_routed() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let daemon = test_daemon(vec![session(&workspace, 1)], Box::new(|_| {})).await;
    let routed = routed_tab_request(&daemon, "nobody", &workspace).await;
    let plain = ask(
        &daemon,
        Request::Tab {
            name: "lazygit".to_string(),
            dir: Some("/home/p/x".to_string()),
            workspace: Some(workspace.clone()),
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    assert_eq!(routed, plain);
}

#[tokio::test]
async fn a_routed_open_of_a_new_workspace_plans_its_sessions_and_hands_them_to_the_client() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let (route, seen) = fake_route("route-open").await;
    daemon.bind_route("shell", route).await;
    let reply = ask(
        &daemon,
        Request::Routed {
            from: "shell".to_string(),
            request: Box::new(Request::Open {
                dir: Some("/home/p/newproj".to_string()),
                cmd: vec![],
                attach: false,
                mode: None,
                reopen: false,
            }),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let name = naming::workspace_name(std::path::Path::new("/home/p/newproj"));
    let request: den_protocol::ClientRequest =
        serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
    let den_protocol::ClientRequest::OpenWorkspace {
        workspace,
        members,
        from,
    } = request
    else {
        panic!("expected open-workspace");
    };
    assert_eq!(workspace, name);
    assert!(!members.is_empty());
    assert_eq!(from, None, "an open that does not attach opens a screen");
    let Reply::Ok(attach) = ask(
        &daemon,
        Request::AttachSession {
            session: members[0].clone(),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session of a planned session failed");
    };
    assert_eq!(attach["existing"], false);
    assert_eq!(attach["attach"]["dir"], "/home/p/newproj");
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_routed_open_that_attaches_names_the_asking_tab() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let (route, seen) = fake_route("route-open-attach").await;
    daemon.bind_route("ssh-newworkspace-123", route).await;
    let reply = ask(
        &daemon,
        Request::Routed {
            from: "ssh-newworkspace-123".to_string(),
            request: Box::new(Request::Open {
                dir: Some("/home/p/newproj".to_string()),
                cmd: vec![],
                attach: true,
                mode: None,
                reopen: false,
            }),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let request: den_protocol::ClientRequest =
        serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
    assert_eq!(
        request,
        den_protocol::ClientRequest::OpenWorkspace {
            workspace: naming::workspace_name(std::path::Path::new("/home/p/newproj")),
            members: vec![naming::workspace_name(std::path::Path::new(
                "/home/p/newproj"
            ))],
            from: Some("ssh-newworkspace-123".to_string()),
        }
    );
}

#[tokio::test]
async fn opening_a_workspace_here_claims_it_back_from_the_client_screen() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&workspace, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master], Box::new(|_| {})).await;
    let (route, seen) = fake_route("route-back").await;
    daemon.bind_route(&workspace, route).await;
    daemon.claim_back(&workspace).await;
    let request: den_protocol::ClientRequest =
        serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
    assert_eq!(
        request,
        den_protocol::ClientRequest::Close {
            workspace: workspace.clone()
        }
    );
    assert!(daemon.session_routes.routes_empty().await);
}

#[tokio::test]
async fn attach_existing_and_detach_viewer_preserve_liveness_and_exact_cleanup() {
    let _scan = WRAPPER_SCAN.lock().await;
    let tab = "abcd1234-den:lazygit";
    let mut listed = session(tab, 0);
    listed.created = 42;
    listed.pid = Some(1234);
    let daemon = test_daemon(vec![listed], Box::new(|_| {})).await;
    daemon.set_table(vec![]).await;
    let mut attach = fake_zmx_attach(tab);
    let (route, _seen) = fake_route("route-existing").await;

    let reply = daemon
        .attach_existing_session(
            tab,
            42,
            1234,
            Some(route.clone()),
            Some("android".to_string()),
            Some(attach.id()),
        )
        .await
        .unwrap();
    let Reply::Ok(value) = reply else {
        panic!("attach-existing failed");
    };
    assert_eq!(value["existing"], true);
    let viewer = daemon.session_routes.viewer(tab).await.unwrap();
    assert_eq!(viewer.route, route);
    assert_eq!(viewer.pid, Some(attach.id()));
    assert!(viewer.is_live(tab));

    let reply = daemon.detach_viewer(tab, &route).await.unwrap();
    let Reply::Ok(value) = reply else {
        panic!("detach-viewer failed");
    };
    assert_eq!(value["detached"], true);
    assert!(daemon.session_routes.viewer(tab).await.is_none());
    assert!(daemon.session_routes.routes_empty().await);
    assert!(std::path::Path::new(&route).exists());
    assert!(attach.try_wait().unwrap().is_none());

    let reply = daemon.detach_viewer(tab, &route).await.unwrap();
    let Reply::Ok(value) = reply else {
        panic!("repeat detach-viewer failed");
    };
    assert_eq!(value["detached"], false);
    attach.kill().ok();
    attach.wait().ok();
}

#[tokio::test]
async fn attach_existing_rejects_stale_identities_without_side_effects() {
    let tab = "abcd1234-den:lazygit";
    let mut listed = session(tab, 0);
    listed.created = 42;
    listed.pid = Some(1234);
    let daemon = test_daemon(vec![listed], Box::new(|_| {})).await;

    for (session, created, pid) in [
        (tab, 41, 1234),
        (tab, 42, 4321),
        (tab, 42, 0),
        ("abcd1234-den:missing", 42, 1234),
    ] {
        let error = daemon
            .attach_existing_session(
                session,
                created,
                pid,
                Some("/nonexistent/den/route.sock".to_string()),
                None,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::NoSession, "{session}: {error:?}");
    }
    assert!(daemon.session_routes.viewers_empty().await);
    assert!(daemon.session_routes.routes_empty().await);
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    assert!(daemon.sessions.kills.lock().unwrap().is_empty());
}

#[tokio::test]
async fn claim_back_ends_the_client_attach_and_refuses_a_reconnect() {
    let _scan = WRAPPER_SCAN.lock().await;
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let tab = format!("{workspace}:lazygit");
    let mut master = session(&workspace, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master, session(&tab, 1)], Box::new(|_| {})).await;
    let mut attach = fake_zmx_attach(&tab);
    let (route, _seen) = fake_route("route-end").await;
    daemon
        .attach_session(
            &tab,
            Some(route),
            Some("notebook".to_string()),
            Some(attach.id()),
        )
        .await
        .unwrap();
    let viewed = daemon.viewed_from(&attached_names(&daemon).await).await;
    assert_eq!(viewed.get(&tab).map(String::as_str), Some("notebook"));

    daemon.claim_back(&workspace).await;

    let status = exit_within(&mut attach, 5);
    assert!(!status.success(), "the attach should have been signalled");
    assert!(daemon.session_routes.viewers_empty().await);
    assert!(
        daemon
            .viewed_from(&attached_names(&daemon).await)
            .await
            .is_empty()
    );
    // A tab of that screen that reconnects by itself is refused, with a
    // code the wrapper does not retry.
    let (again, _s) = fake_route("route-again").await;
    let refused = daemon
        .attach_session(&tab, Some(again.clone()), None, None)
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::ClaimedByOther);
    assert_ne!(refused.exit_code(), 255);
    let reply = ask(
        &daemon,
        Request::Claim {
            workspace: workspace.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    assert!(
        daemon
            .attach_session(&tab, Some(again), None, None)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn tabs_are_restored_here_right_after_a_claim() {
    // The client's attaches end asynchronously: the host must see its tab sessions
    // free before it restores, or it skips every tab as "attached" and opens one.
    let _scan = WRAPPER_SCAN.lock().await;
    let tab = "abcd1234-den:lazygit";
    let daemon = tab_daemon(
        vec![session("abcd1234-den", 1), session(tab, 1)],
        "abcd1234-den",
    )
    .await;
    *daemon.sessions.detach_after.lock().unwrap() = Some(0);
    let mut attach = fake_zmx_attach(tab);
    let (route, _seen) = fake_route("route-restore").await;
    daemon
        .attach_session(tab, Some(route), None, Some(attach.id()))
        .await
        .unwrap();
    daemon.claim_back("abcd1234-den").await;
    exit_within(&mut attach, 5);
    let (_, errors) = daemon.restore_members(None, "abcd1234-den").await;
    assert!(errors.is_empty(), "{errors:?}");
    let launches = daemon.sessions.launches.lock().unwrap().clone();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert!(
        launches[0].iter().any(|a| a.contains("lazygit")),
        "{launches:?}"
    );
}

#[tokio::test]
async fn a_workspace_the_host_draws_again_lifts_the_claim() {
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let tab = naming::tab_name(&workspace, "lazygit");
    let daemon = test_daemon(vec![session(&tab, 1)], Box::new(|_| {})).await;
    daemon.session_routes.mark_claimed(&workspace).await;
    let (route, _seen) = fake_route("route-lift").await;
    daemon
        .send_route(
            &route,
            &den_protocol::ClientRequest::EnsureTab {
                workspace: workspace.clone(),
                session: tab.clone(),
            },
        )
        .await
        .ok();
    assert!(daemon.session_routes.claimed_empty().await);
    assert!(
        daemon
            .attach_session(&tab, Some("/run/x/r.sock".to_string()), None, None)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn focusing_a_session_a_client_views_claims_the_workspace_back() {
    let _scan = WRAPPER_SCAN.lock().await;
    let tab = "abcd1234-den:lazygit";
    let daemon = tab_daemon(
        vec![session("abcd1234-den", 1), session(tab, 1)],
        "abcd1234-den",
    )
    .await;
    let mut attach = fake_zmx_attach(tab);
    let (route, _seen) = fake_route("route-focus").await;
    daemon
        .attach_session(tab, Some(route), Some("notebook".into()), Some(attach.id()))
        .await
        .unwrap();
    let reply = ask(
        &daemon,
        Request::Focus {
            session: tab.to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    exit_within(&mut attach, 5);
    assert!(!daemon.has_viewers("abcd1234-den").await);
}

#[tokio::test]
async fn focusing_a_session_whose_viewer_route_is_gone_is_unreachable() {
    let _scan = WRAPPER_SCAN.lock().await;
    let workspace = "abcd1234-den";
    let tab = "abcd1234-den:lazygit";
    let daemon = tab_daemon(vec![session(workspace, 1), session(tab, 1)], workspace).await;
    let mut attach = fake_zmx_attach(tab);
    let dead = crate::testutil::unique_dir("dead-route").join("nobody.sock");
    daemon
        .attach_session(
            tab,
            Some(dead.display().to_string()),
            Some("notebook".into()),
            Some(attach.id()),
        )
        .await
        .unwrap();
    let reply = ask(
        &daemon,
        Request::Focus {
            session: workspace.to_string(),
        },
    )
    .await;
    let Reply::Err(error) = &reply else {
        panic!("a viewer whose route is gone must refuse the focus: {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::UnreachableHost, "{reply:?}");
    assert_eq!(error.exit_code(), 2);
    assert!(error.message.contains("notebook"), "{error:?}");
    assert!(
        daemon.sessions.launches.lock().unwrap().is_empty(),
        "nothing may be drawn on the host"
    );
    assert!(attach.try_wait().unwrap().is_none(), "the attach was ended");
    assert!(
        daemon.has_viewers(workspace).await,
        "the viewer was dropped"
    );
    assert!(
        daemon.session_routes.route(tab).await.is_some(),
        "the route was dropped"
    );
    attach.kill().unwrap();
    let _ = attach.wait();
}

#[tokio::test]
async fn a_client_screen_that_outlived_a_restart_shows_up_again() {
    let _scan = WRAPPER_SCAN.lock().await;
    let workspace = "abcd1234-den";
    let tab_session = "abcd1234-den:lazygit";
    let mut master = session(workspace, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master, session(tab_session, 1)], Box::new(|_| {})).await;
    let (route, _seen) = fake_route("route-restart").await;
    let mut tab = fake_client_tab(tab_session, "notebook", &route);
    assert!(
        daemon
            .viewed_from(&attached_names(&daemon).await)
            .await
            .is_empty()
    );
    daemon.recover_viewers().await;
    let viewed = daemon.viewed_from(&attached_names(&daemon).await).await;
    assert_eq!(
        viewed.get(tab_session).map(String::as_str),
        Some("notebook")
    );
    assert_eq!(
        daemon.session_routes.route(tab_session).await.as_deref(),
        Some(route.as_str())
    );
    assert!(daemon.remote_owned(None, workspace).await);
    tab.kill().unwrap();
    let _ = tab.wait();
}

#[tokio::test]
async fn a_viewer_recorded_by_an_attach_is_not_replaced_by_the_scan() {
    let _scan = WRAPPER_SCAN.lock().await;
    let tab_session = "abcd1234-den:lazygit";
    let daemon = test_daemon(vec![session(tab_session, 1)], Box::new(|_| {})).await;
    let mut attach = fake_zmx_attach(tab_session);
    let (route, _seen) = fake_route("route-recorded").await;
    daemon
        .attach_session(
            tab_session,
            Some(route.clone()),
            Some("notebook".into()),
            Some(attach.id()),
        )
        .await
        .unwrap();
    let (other, _seen) = fake_route("route-scan").await;
    let mut tab = fake_client_tab(tab_session, "elsewhere", &other);
    daemon.recover_viewers().await;
    let viewed = daemon.viewed_from(&attached_names(&daemon).await).await;
    assert_eq!(
        viewed.get(tab_session).map(String::as_str),
        Some("notebook")
    );
    assert_eq!(
        daemon.session_routes.route(tab_session).await.as_deref(),
        Some(route.as_str())
    );
    tab.kill().unwrap();
    let _ = tab.wait();
    attach.kill().unwrap();
    let _ = attach.wait();
}

#[tokio::test]
async fn a_viewer_whose_attach_is_gone_is_forgotten() {
    let _scan = WRAPPER_SCAN.lock().await;
    let tab = "abcd1234-den:lazygit";
    let daemon = test_daemon(vec![session(tab, 1)], Box::new(|_| {})).await;
    let mut attach = fake_zmx_attach(tab);
    let (route, _seen) = fake_route("route-gone").await;
    daemon
        .attach_session(tab, Some(route), Some("notebook".into()), Some(attach.id()))
        .await
        .unwrap();
    let local = attached_names(&daemon).await;
    assert_eq!(daemon.viewed_from(&local).await.len(), 1);
    attach.kill().unwrap();
    let _ = attach.wait();
    assert!(daemon.viewed_from(&local).await.is_empty());
    assert!(daemon.session_routes.viewers_empty().await);
    assert!(daemon.session_routes.routes_empty().await);
}

#[tokio::test]
async fn the_sweep_forgets_a_dead_viewer_without_a_listing() {
    let _scan = WRAPPER_SCAN.lock().await;
    let tab = "abcd1234-den:lazygit";
    let daemon = test_daemon(vec![session(tab, 1)], Box::new(|_| {})).await;
    let mut attach = fake_zmx_attach(tab);
    let (route, _seen) = fake_route("route-sweep").await;
    daemon
        .attach_session(tab, Some(route), Some("notebook".into()), Some(attach.id()))
        .await
        .unwrap();
    assert_eq!(daemon.session_routes.viewer_count().await, 1);
    attach.kill().unwrap();
    let _ = attach.wait();
    daemon.sweep_dead_viewers().await;
    assert!(daemon.session_routes.viewers_empty().await);
    assert!(daemon.session_routes.routes_empty().await);
}

#[tokio::test]
async fn a_route_of_a_tab_still_attached_survives_a_restart() {
    let dir = crate::testutil::unique_dir("routes-restart");
    let state = dir.join("state");
    let sockets = dir.join("sockets");
    std::fs::create_dir_all(&sockets).unwrap();
    let (route, seen) = fake_route("route-restart").await;
    let (before, journal) = remote_journaled_daemon_in(&state, vec![]).await;
    before.client_sockets.set_dir(sockets.clone()).unwrap();
    before.bind_route("sess", route).await;
    journal.flush().await.unwrap();
    drop(before);
    drop(journal);

    assert!(
        !sockets.join("den-routes").exists(),
        "no den-routes file was ever written"
    );

    let (after, _journal) = remote_journaled_daemon_in(&state, vec![]).await;
    after.client_sockets.set_dir(sockets.clone()).unwrap();
    let mut config = Config::default();
    config.remote.clipboard = true;
    after.replace_config(config);
    after.recover_routes().await;
    after.push_clipboard(&image("image/png", b"png")).await;
    crate::testutil::eventually("the image went over the recovered route", || {
        !seen.lock().unwrap().is_empty()
    })
    .await;
}

#[tokio::test]
async fn a_route_whose_socket_is_gone_is_forgotten() {
    let dir = crate::testutil::unique_dir("routes-gone");
    let state = dir.join("state");
    let sockets = dir.join("sockets");
    std::fs::create_dir_all(&sockets).unwrap();
    let gone = sockets.join("nobody-listens.sock");
    let (before, journal) = remote_journaled_daemon_in(&state, vec![]).await;
    before.client_sockets.set_dir(sockets.clone()).unwrap();
    before.bind_route("sess", gone.display().to_string()).await;
    journal.flush().await.unwrap();
    drop(before);
    drop(journal);

    let (after, journal) = remote_journaled_daemon_in(&state, vec![]).await;
    after.client_sockets.set_dir(sockets.clone()).unwrap();
    after.recover_routes().await;
    journal.flush().await.unwrap();
    assert!(after.session_routes.routes_empty().await);
    let read = den_journal::read_journal(journal.path()).unwrap();
    assert!(
        read.entries.iter().any(|e| {
            e["type"].as_str() == Some("route_dropped") && e["session"].as_str() == Some("sess")
        }),
        "the dead route is dropped in the journal too: {:?}",
        read.entries
    );
    assert!(crate::server::replay_routes(&read.entries).is_empty());
}

#[tokio::test]
async fn the_den_routes_file_is_imported_once_with_the_liveness_filter() {
    let dir = crate::testutil::unique_dir("routes-import");
    let state = dir.join("state");
    let sockets = dir.join("sockets");
    std::fs::create_dir_all(&sockets).unwrap();
    let (live, _seen) = fake_route("route-import-live").await;
    let dead = sockets.join("dead.sock");
    std::fs::write(
        sockets.join("den-routes"),
        format!(
            "sess-live\t{live}\nsess-dead\t{}\nno-tab-here\n\tsess-empty-route\n",
            dead.display()
        ),
    )
    .unwrap();

    let (daemon, journal) = remote_journaled_daemon_in(&state, vec![]).await;
    daemon.client_sockets.set_dir(sockets.clone()).unwrap();
    daemon.recover_routes().await;
    journal.flush().await.unwrap();

    let read = den_journal::read_journal(journal.path()).unwrap();
    let imported: Vec<&serde_json::Value> = read
        .entries
        .iter()
        .filter(|e| e["origin"].as_str() == Some(crate::journal::ROUTES_IMPORT_ORIGIN))
        .collect();
    assert_eq!(
        imported.len(),
        2,
        "one route_bound plus the marker: {imported:?}"
    );
    assert_eq!(imported[0]["type"].as_str(), Some("route_bound"));
    assert_eq!(imported[0]["session"].as_str(), Some("sess-live"));
    assert_eq!(imported[0]["route"].as_str(), Some(live.as_str()));
    assert_eq!(
        imported[1]["type"].as_str(),
        Some(crate::journal::MIGRATED_TYPE),
        "the marker is appended last"
    );
    assert_eq!(imported[1]["imported"], 1);
    assert!(
        !read
            .entries
            .iter()
            .any(|e| e["session"].as_str() == Some("sess-dead")),
        "a dead socket route is not imported"
    );
    assert!(!sockets.join("den-routes").exists());
    let moved = std::fs::read_dir(&sockets)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().starts_with("den-routes.corrupt-"))
                .unwrap_or(false)
        })
        .expect("the den-routes file was moved aside");
    assert!(
        std::fs::read_to_string(&moved)
            .unwrap()
            .contains("sess-live")
    );
    assert_eq!(
        daemon.session_routes.route("sess-live").await.as_deref(),
        Some(live.as_str())
    );
    assert_eq!(daemon.session_routes.route("sess-dead").await, None);

    let entries_after_first = read.entries.len();
    let (second, journal) = remote_journaled_daemon_in(&state, vec![]).await;
    second.client_sockets.set_dir(sockets.clone()).unwrap();
    second.recover_routes().await;
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    assert_eq!(
        read.entries
            .iter()
            .filter(|e| e["origin"].as_str() == Some(crate::journal::ROUTES_IMPORT_ORIGIN))
            .count(),
        2,
        "a second start does not re-import"
    );
    assert_eq!(
        read.entries
            .iter()
            .filter(|e| e["type"].as_str() == Some(crate::journal::MIGRATED_TYPE))
            .count(),
        1
    );
    assert!(
        read.entries.len() > entries_after_first,
        "recovery re-records the surviving route, but imports nothing"
    );
    assert_eq!(
        second.session_routes.route("sess-live").await.as_deref(),
        Some(live.as_str())
    );
}

#[tokio::test]
async fn a_large_den_routes_import_never_drops_entries() {
    let dir = crate::testutil::unique_dir("routes-import-large");
    let state = dir.join("state");
    let sockets = dir.join("sockets");
    std::fs::create_dir_all(&sockets).unwrap();
    let (live, _seen) = fake_route("route-import-large").await;
    let mut text = String::new();
    for i in 0..300 {
        text.push_str(&format!("sess-{i:04}\t{live}\n"));
    }
    let legacy = sockets.join("den-routes");
    std::fs::write(&legacy, text).unwrap();
    let journal = crate::journal::Journal::start(state.join("journal.log"))
        .await
        .unwrap();

    assert!(
        crate::server::remote_driven::import_legacy_routes(&journal, &legacy)
            .await
            .unwrap()
    );
    let read = den_journal::read_journal(journal.path()).unwrap();
    assert_eq!(
        read.entries.len(),
        301,
        "300 routes plus the marker, more than the writer queue holds"
    );
    assert_eq!(
        read.entries
            .iter()
            .filter(|e| e["type"].as_str() == Some(crate::journal::MIGRATED_TYPE))
            .count(),
        1
    );
    assert_eq!(crate::server::replay_routes(&read.entries).len(), 300);
    assert!(!legacy.exists());
}

#[tokio::test]
async fn removing_a_host_takes_its_client_socket_away() {
    let daemon = remote_daemon(vec![]).await;
    let dir = crate::testutil::unique_dir("client-socket-removed");
    std::fs::create_dir_all(&dir).unwrap();
    daemon.client_sockets.set_dir(dir.clone()).unwrap();
    daemon.bind_client_sockets().await;
    let (path, _) = daemon.client_socket_state("testhost").await;
    let path = path.expect("a socket path");
    assert!(path.exists(), "not bound");

    daemon.unbind_client_socket("testhost").await;

    assert!(!path.exists(), "the socket file stayed behind");
    assert!(!daemon.session_routes.has_client_socket("testhost"));
    assert!(
        !daemon.client_socket_state("testhost").await.1,
        "something still answers there"
    );
}

#[tokio::test]
async fn a_registered_host_has_its_client_socket_without_any_open() {
    let daemon = remote_daemon(vec![]).await;
    let dir = crate::testutil::unique_dir("client-sockets");
    std::fs::create_dir_all(&dir).unwrap();
    daemon.client_sockets.set_dir(dir.clone()).unwrap();
    daemon.bind_client_sockets().await;
    let (path, listening) = daemon.client_socket_state("testhost").await;
    let path = path.expect("a socket path");
    assert!(path.starts_with(&dir), "bound outside the runtime dir");
    assert!(path.exists(), "not bound");
    assert!(listening, "nothing listens on {}", path.display());
    daemon.bind_client_sockets().await;
    assert_eq!(
        daemon.session_routes.client_socket_count(),
        1,
        "bound twice"
    );
}

#[tokio::test]
async fn a_route_with_no_listener_counts_as_nothing_sent() {
    let daemon = remote_daemon(vec![]).await;
    let dead = crate::testutil::unique_dir("route-missing").join("nobody.sock");
    let fail = daemon
        .send_route_within(
            &dead.display().to_string(),
            &den_protocol::ClientRequest::FocusTab {
                session: "abcd1234-den".to_string(),
            },
            std::time::Duration::from_millis(200),
        )
        .await;
    assert!(
        matches!(
            fail,
            Err(crate::server::remote_driven::RouteFail::ConnectFailed(_))
        ),
        "a missing socket is retried, not reported: {fail:?}"
    );
}

#[tokio::test]
async fn a_route_that_closes_without_answering_is_gone() {
    let daemon = remote_daemon(vec![]).await;
    let dir = crate::testutil::unique_dir("route-closed");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("route.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            drop(stream);
        }
    });
    let fail = daemon
        .send_route_within(
            &path.display().to_string(),
            &den_protocol::ClientRequest::FocusTab {
                session: "abcd1234-den".to_string(),
            },
            std::time::Duration::from_millis(200),
        )
        .await;
    assert!(
        matches!(
            fail,
            Err(crate::server::remote_driven::RouteFail::Dropped(_))
        ),
        "a closed route is gone, not slow: {fail:?}"
    );
}

#[tokio::test]
async fn a_route_that_stays_silent_is_only_down() {
    let daemon = remote_daemon(vec![]).await;
    let dir = crate::testutil::unique_dir("route-silent");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("route.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            std::mem::forget(stream);
        }
    });
    let fail = daemon
        .send_route_within(
            &path.display().to_string(),
            &den_protocol::ClientRequest::FocusTab {
                session: "abcd1234-den".to_string(),
            },
            std::time::Duration::from_millis(100),
        )
        .await;
    assert!(
        matches!(
            fail,
            Err(crate::server::remote_driven::RouteFail::NoReply(_))
        ),
        "a slow screen keeps its route: {fail:?}"
    );
}

#[tokio::test]
async fn an_unanswered_route_does_not_claim_the_workspace_from_its_own_screen() {
    let _scan = WRAPPER_SCAN.lock().await;
    let tab = "abcd1234-den:lazygit";
    let daemon = tab_daemon(
        vec![session("abcd1234-den", 1), session(tab, 1)],
        "abcd1234-den",
    )
    .await;
    let mut attach = fake_zmx_attach(tab);
    let dead = crate::testutil::unique_dir("dead-route").join("nobody.sock");
    daemon
        .attach_session(
            tab,
            Some(dead.display().to_string()),
            Some("notebook".into()),
            Some(attach.id()),
        )
        .await
        .unwrap();
    for request in [
        Request::Focus {
            session: tab.to_string(),
        },
        Request::Restore {
            workspace: Some("abcd1234-den".to_string()),
        },
    ] {
        let reply = ask(
            &daemon,
            Request::Routed {
                from: tab.to_string(),
                request: Box::new(request),
            },
        )
        .await;
        let Reply::Err(error) = &reply else {
            panic!("a viewed screen keeps its workspace: {reply:?}");
        };
        assert_eq!(error.code, ErrorCode::UnreachableHost, "{reply:?}");
    }
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    assert_eq!(daemon.registry.count().await, 0);
    assert!(attach.try_wait().unwrap().is_none(), "the attach was ended");
    assert!(daemon.session_routes.claimed_empty().await);
    assert!(
        daemon.has_viewers("abcd1234-den").await,
        "the viewer was dropped"
    );
    assert!(
        daemon.session_routes.route(tab).await.is_some(),
        "the route was dropped"
    );
    attach.kill().unwrap();
    let _ = attach.wait();
}

#[tokio::test]
async fn a_routed_restore_without_a_live_viewer_runs_here() {
    let tab = "abcd1234-den:lazygit";
    let daemon = tab_daemon(
        vec![session("abcd1234-den", 0), session(tab, 0)],
        "abcd1234-den",
    )
    .await;
    let reply = ask(
        &daemon,
        Request::Routed {
            from: tab.to_string(),
            request: Box::new(Request::Restore {
                workspace: Some("abcd1234-den".to_string()),
            }),
        },
    )
    .await;
    assert!(matches!(&reply, Reply::Ok(_)), "{reply:?}");
    assert_eq!(daemon.sessions.launches.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_reused_pid_is_not_signalled() {
    let _scan = WRAPPER_SCAN.lock().await;
    let tab = "abcd1234-den:lazygit";
    let daemon = test_daemon(vec![session(tab, 1)], Box::new(|_| {})).await;
    let mut attach = fake_zmx_attach(tab);
    let (route, _seen) = fake_route("route-reuse").await;
    daemon
        .attach_session(tab, Some(route), None, Some(attach.id()))
        .await
        .unwrap();
    daemon.session_routes.set_viewer_start(tab, Some(1)).await;
    daemon.claim_back("abcd1234-den").await;
    assert!(
        attach.try_wait().unwrap().is_none(),
        "a reused pid was signalled"
    );
    attach.kill().unwrap();
    let _ = attach.wait();
}

#[tokio::test]
async fn a_failed_open_keeps_the_claim_mark() {
    let tab = "abcd1234-den:lazygit";
    let daemon = test_daemon(vec![session(tab, 1)], Box::new(|_| {})).await;
    daemon.session_routes.mark_claimed("abcd1234-den").await;
    let dead = crate::testutil::unique_dir("dead-open").join("nobody.sock");
    let sent = daemon
        .send_route(
            &dead.display().to_string(),
            &den_protocol::ClientRequest::EnsureTab {
                workspace: "abcd1234-den".to_string(),
                session: tab.to_string(),
            },
        )
        .await;
    assert!(sent.is_err());
    assert!(daemon.session_routes.is_claimed("abcd1234-den").await);
}

#[tokio::test]
async fn claim_back_signals_only_a_real_zmx_attach() {
    // Pids are reused: a recorded pid that is some other process is left alone.
    let _scan = WRAPPER_SCAN.lock().await;
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let tab = format!("{workspace}:lazygit");
    let daemon = test_daemon(vec![session(&tab, 1)], Box::new(|_| {})).await;
    let mut bystander = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let (route, _seen) = fake_route("route-bystander").await;
    daemon
        .attach_session(&tab, Some(route), None, Some(bystander.id()))
        .await
        .unwrap();
    daemon.claim_back(&workspace).await;
    assert!(
        bystander.try_wait().unwrap().is_none(),
        "bystander was killed"
    );
    bystander.kill().unwrap();
    let _ = bystander.wait();
}

#[test]
fn client_names_are_plain_host_names() {
    use crate::server::remote_driven::clean_client;
    assert_eq!(
        clean_client(Some("notebook".into())).as_deref(),
        Some("notebook")
    );
    assert_eq!(clean_client(Some("a b".into())), None);
    assert_eq!(clean_client(Some("x;rm".into())), None);
    assert_eq!(clean_client(Some(String::new())), None);
    assert_eq!(clean_client(Some("x".repeat(65))), None);
    assert_eq!(clean_client(None), None);
}

#[tokio::test]
async fn a_host_cannot_open_more_than_its_budget_of_tabs_per_minute() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon(vec![]).await;
    client_open(&daemon, "abcd1234-den");
    let mut refused = false;
    for i in 0..70 {
        let r = daemon
            .handle_client(
                "testhost",
                C::EnsureTab {
                    workspace: "abcd1234-den".to_string(),
                    session: format!("abcd1234-den:t{i}"),
                },
            )
            .await;
        if r.is_err() {
            refused = true;
            assert!(i >= 60, "refused too early at {i}");
            break;
        }
    }
    assert!(refused, "no limit");
    assert!(daemon.sessions.launches.lock().unwrap().len() <= 60);
}

#[tokio::test]
async fn a_registered_tab_keeps_its_workspace_addressable_after_a_dend_restart() {
    use den_protocol::ClientRequest as C;
    let _scan = WRAPPER_SCAN.lock().await;
    let daemon = remote_daemon_with_local_screen("0x9", "localproj").await;
    let reply = ask(
        &daemon,
        Request::RemoteArgv {
            host: "testhost".to_string(),
            session: "abcd1234-den:nvim".to_string(),
            screen: Some("0x9".to_string()),
            pid: None,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let r = daemon
        .handle_client(
            "testhost",
            C::EnsureTab {
                workspace: "abcd1234-den".to_string(),
                session: "abcd1234-den:lazygit".to_string(),
            },
        )
        .await;
    assert!(r.is_ok(), "{r:?}");
}

#[tokio::test]
async fn a_workspace_opened_over_ssh_mode_accepts_a_routed_tab_from_inside() {
    let _scan = WRAPPER_SCAN.lock().await;
    use den_protocol::ClientRequest as C;
    let command: &'static str =
        Box::leak(crate::ssh::remote_path_command("~/Git/den").into_boxed_str());
    let workspace = naming::workspace_name_in(
        std::path::Path::new("/home/panda/Git/den"),
        Some(std::path::Path::new("/home/panda")),
        Some("hostbox"),
    );
    let listing: &'static str = Box::leak(
        format!(
            "name={workspace}\tclients=1\tcreated=10\tcwd=file:///home/panda/Git/den\tcmd=nvim\tkind=workspace\n"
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
            reopen: false,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    assert!(
        daemon.session_routes.is_opened("testhost", &workspace),
        "opening over ssh mode must mark the workspace as opened on this screen"
    );
    let before = daemon.sessions.launches.lock().unwrap().len();
    let tabbed = daemon
        .handle_client(
            "testhost",
            C::EnsureTab {
                workspace: workspace.clone(),
                session: format!("{workspace}:probe"),
            },
        )
        .await;
    assert!(
        tabbed.is_ok(),
        "a routed tab for the opened workspace was refused: {tabbed:?}"
    );
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        launches.len() > before,
        "the routed tab did not launch a wrapper on this screen"
    );
    let probe = format!("{workspace}:probe");
    assert!(
        launches[before].iter().any(|a| a.contains(&probe)),
        "the wrapper attaches to the new tab: {:?}",
        launches[before]
    );
}
