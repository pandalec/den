use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn status_tail_is_discounted_only_from_listings_that_saw_it() {
    let daemon =
        Arc::try_unwrap(tool_daemon(vec![session("abcd1234-den", 1)], "abcd1234-den").await)
            .ok()
            .expect("sole owner")
            .with_status_tracker(StatusTracker::new(
                EventBus::default(),
                Arc::new(crate::testutil::SilentSpawner),
            ));
    let listed_before_tail = std::time::Instant::now();
    // The tool's viewer is attached; den's tail joins it now.
    let mut tool = tool_session("abcd1234-den:vibe");
    tool.clients = 1;
    daemon.set_table(vec![tool.clone()]).await;
    assert_eq!(daemon.status.tail_count(), 1);
    assert_eq!(
        daemon.table.with(|t| t.local[0].clients).await,
        1,
        "listing ran before the tail"
    );
    // A listing started before the tail connected cannot contain it.
    daemon
        .set_listed_table(vec![tool.clone()], listed_before_tail)
        .await;
    assert_eq!(daemon.table.with(|t| t.local[0].clients).await, 1);
    // A later listing counts viewer + tail = 2; the tail is discounted.
    tool.clients = 2;
    daemon.set_table(vec![tool]).await;
    assert_eq!(daemon.table.with(|t| t.local[0].clients).await, 1);
    let reply = ask(
        &daemon,
        Request::List {
            kind: None,
            host: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("{reply:?}");
    };
    assert!(
        value
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "abcd1234-den:vibe" && s["attached"] == true)
    );
}

#[tokio::test]
async fn set_table_tails_tool_sessions_and_status_op_reports() {
    let spawner = Arc::new(ScriptedSpawner {
        calls: Mutex::new(vec![]),
        script: b"\x1b]7501;working\x07".to_vec(),
    });
    let tracker = StatusTracker::new(EventBus::default(), spawner.clone());
    let daemon = Daemon::new(
        Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(|_| {}),
        }),
        Arc::new(FakeSessions {
            table: vec![],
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
        RegistryActor::start(
            {
                let dir = crate::testutil::unique_dir("status");
                std::fs::create_dir_all(&dir).unwrap();
                let state = dir.join("registry.json");
                std::fs::remove_file(&state).ok();
                state
            },
            EventBus::default(),
        )
        .await,
        ConfigSource {
            config: Config::default(),
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        vec![],
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            crate::testutil::unique_dir("status-hosts").join("hosts.toml"),
            watch::channel(Vec::<String>::new()).0,
        ),
    )
    .with_status_tracker(tracker);

    daemon
        .set_table(vec![
            session("abcd1234-den", 1),
            tool_session("abcd1234-den:vibe"),
        ])
        .await;
    assert_eq!(
        spawner.calls.lock().unwrap().clone(),
        vec!["abcd1234-den:vibe".to_string()],
        "only tool sessions get tails"
    );
    crate::testutil::eventually("tail reports working", || {
        daemon.status.get("abcd1234-den:vibe").as_deref() == Some("working")
    })
    .await;

    let reply = ask(&daemon, Request::Status { session: None }).await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    let statuses = value.as_object().expect("map of statuses");
    assert_eq!(
        statuses.get("abcd1234-den:vibe").and_then(|s| s.as_str()),
        Some("working")
    );

    let reply = ask(
        &daemon,
        Request::Status {
            session: Some("abcd1234-den:vibe".to_string()),
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["status"], "working");

    daemon.set_table(vec![session("abcd1234-den", 1)]).await;
    assert!(
        daemon.status.get("abcd1234-den:vibe").is_none(),
        "status cleared when the tool session leaves the table"
    );

    daemon
        .set_table(vec![
            session("abcd1234-den", 1),
            tool_session("abcd1234-den:vibe"),
        ])
        .await;
    assert!(!spawner.calls.lock().unwrap().is_empty());
    daemon.flush_state().await;
    assert!(
        daemon.status.tail_count() == 0,
        "shutdown tears down status tails"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_route_that_never_answers_does_not_hold_the_status_relay() {
    let hung_session = "abcd1234-den:slow";
    let live_session = "abcd1234-den:vibe";
    let daemon = tool_daemon(
        vec![
            session("abcd1234-den", 1),
            session(hung_session, 1),
            session(live_session, 1),
        ],
        "abcd1234-den",
    )
    .await;
    let hung_route = silent_route("route-silent").await;
    daemon.bind_route(hung_session, hung_route).await;
    let (live_route, seen) = fake_route("route-live").await;
    daemon.bind_route(live_session, live_route).await;
    Daemon::spawn_status_relay(daemon.clone());

    // The silent screen is asked first, and the live one must not wait for it.
    for (session, status) in [(hung_session, "working"), (live_session, "blocked")] {
        daemon.bus.publish(|seq| Event::StatusChanged {
            seq,
            session: session.to_string(),
            status: status.to_string(),
        });
    }
    let relayed = tokio::time::timeout(Duration::from_secs(3), async {
        crate::testutil::eventually("the live route sees its status", || {
            !seen.lock().unwrap().is_empty()
        })
        .await;
    })
    .await;
    assert!(
        relayed.is_ok(),
        "a silent screen must not hold another session's status"
    );
}

#[tokio::test]
async fn a_status_change_of_a_viewed_session_is_relayed_to_its_screen() {
    let tool = "abcd1234-den:vibe";
    let daemon = tool_daemon(
        vec![session("abcd1234-den", 1), session(tool, 1)],
        "abcd1234-den",
    )
    .await;
    let mut attach = fake_zmx_attach(tool);
    let (route, seen) = fake_route("route-status").await;
    daemon
        .attach_session(
            tool,
            Some(route),
            Some("notebook".into()),
            Some(attach.id()),
        )
        .await
        .unwrap();
    Daemon::spawn_status_relay(daemon.clone());
    daemon.bus.publish(|seq| Event::StatusChanged {
        seq,
        session: tool.to_string(),
        status: "blocked".to_string(),
    });
    crate::testutil::eventually("status relayed", || {
        seen.lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("\"op\":\"status\""))
    })
    .await;
    let line = seen.lock().unwrap()[0].clone();
    assert_eq!(
        serde_json::from_str::<den_protocol::ClientRequest>(&line).unwrap(),
        den_protocol::ClientRequest::Status {
            session: tool.to_string(),
            status: "blocked".to_string(),
        }
    );
    attach.kill().ok();
    let _ = attach.wait();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_relay_survives_a_status_nobody_views() {
    // A session no client screen shows has no route: there is nothing to
    // send it to, and a failed send must not end the relay task.
    let tool = "abcd1234-den:vibe";
    let daemon = tool_daemon(
        vec![session("abcd1234-den", 1), session(tool, 1)],
        "abcd1234-den",
    )
    .await;
    Daemon::spawn_status_relay(daemon.clone());
    for status in ["working", "blocked"] {
        daemon.bus.publish(|seq| Event::StatusChanged {
            seq,
            session: tool.to_string(),
            status: status.to_string(),
        });
    }
    // The relay is still alive after events it could not place.
    let (route, seen) = fake_route("route-status-clear").await;
    daemon.bind_route(tool, route).await;
    daemon.bus.publish(|seq| Event::StatusChanged {
        seq,
        session: tool.to_string(),
        status: "blocked".to_string(),
    });
    crate::testutil::eventually("status relayed", || !seen.lock().unwrap().is_empty()).await;
}

#[tokio::test]
async fn a_relayed_status_is_kept_as_the_remote_address() {
    let daemon = remote_daemon(vec![]).await;
    let mut live = daemon.bus.live();
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::Status {
                session: "abcd1234-den:vibe".to_string(),
                // A remote status is written to this terminal too.
                status: "blocked\u{1b}[31m".to_string(),
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    assert_eq!(
        daemon.status.get("testhost/abcd1234-den:vibe").as_deref(),
        Some("blocked[31m")
    );
    match live.try_recv() {
        Ok(Event::StatusChanged {
            session, status, ..
        }) => {
            assert_eq!(session, "testhost/abcd1234-den:vibe");
            assert_eq!(status, "blocked[31m");
        }
        other => panic!("expected a status event, got {other:?}"),
    }
}

#[tokio::test]
async fn a_relayed_status_needs_a_plain_session_name() {
    let daemon = remote_daemon(vec![]).await;
    for bad in ["../x", "a/b", "-rf", "a\u{1b}[31m"] {
        let reply = daemon
            .handle_client(
                "testhost",
                den_protocol::ClientRequest::Status {
                    session: bad.to_string(),
                    status: "blocked".to_string(),
                },
            )
            .await;
        assert!(reply.is_err(), "{bad:?} was accepted");
    }
}

#[tokio::test]
async fn a_relayed_status_survives_local_refreshes_and_goes_with_its_session() {
    let daemon = remote_daemon(vec![]).await;
    let address = "testhost/abcd1234-den:vibe";
    daemon
        .set_host_table("testhost", vec![host_session("abcd1234-den:vibe", 10, 1)])
        .await;
    daemon.status.relay(address, "blocked");
    daemon
        .set_table(vec![tool_session("abcd1234-den:vibe")])
        .await;
    assert_eq!(
        daemon.status.get(address).as_deref(),
        Some("blocked"),
        "a local table refresh must not drop a remote status"
    );
    let reply = ask(
        &daemon,
        Request::Status {
            session: Some(address.to_string()),
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["session"], address);
    assert_eq!(value["status"], "blocked");

    daemon.set_host_table("testhost", vec![]).await;
    assert!(
        daemon.status.get(address).is_none(),
        "the status goes when its session leaves the host's table"
    );
}

// --- the clipboard bridge ---

#[tokio::test]
async fn a_screen_that_attaches_late_learns_the_status_that_is_already_there() {
    // The tool spoke before the tab attached; the relay loop was not
    // listening for it. Attaching sends the status the table holds now, or
    // `den status` here would show nothing until the tool speaks again.
    let tool = "abcd1234-den:vibe";
    let daemon = tool_daemon(
        vec![session("abcd1234-den", 1), session(tool, 1)],
        "abcd1234-den",
    )
    .await;
    daemon.status.relay(tool, "blocked");
    let mut attach = fake_zmx_attach(tool);
    let (route, seen) = fake_route("route-snapshot").await;
    daemon
        .attach_session(tool, Some(route.clone()), None, Some(attach.id()))
        .await
        .unwrap();
    Daemon::spawn_status_snapshot(daemon.clone(), route, tool.to_string());
    crate::testutil::eventually("status snapshot", || !seen.lock().unwrap().is_empty()).await;
    let request: den_protocol::ClientRequest =
        serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
    assert_eq!(
        request,
        den_protocol::ClientRequest::Status {
            session: tool.to_string(),
            status: "blocked".to_string(),
        }
    );
    attach.kill().ok();
    let _ = attach.wait();
}

#[tokio::test]
async fn a_screen_that_attaches_to_a_silent_session_gets_nothing() {
    let tool = "abcd1234-den:vibe";
    let daemon = tool_daemon(
        vec![session("abcd1234-den", 1), session(tool, 1)],
        "abcd1234-den",
    )
    .await;
    let mut attach = fake_zmx_attach(tool);
    let (route, seen) = fake_route("route-snapshot-empty").await;
    daemon
        .attach_session(tool, Some(route.clone()), None, Some(attach.id()))
        .await
        .unwrap();
    Daemon::spawn_status_snapshot(daemon.clone(), route, tool.to_string());
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        seen.lock().unwrap().is_empty(),
        "{:?}",
        seen.lock().unwrap()
    );
    attach.kill().ok();
    let _ = attach.wait();
}
