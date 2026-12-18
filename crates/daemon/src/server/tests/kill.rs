use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn kill_remote_sends_ssh_kill_and_registry_drop() {
    let daemon = remote_daemon(vec![]).await;
    daemon
        .set_host_table("testhost", vec![session("abcd1234-den", 1)])
        .await;
    let reply = ask(
        &daemon,
        Request::Kill {
            sessions: vec!["testhost/abcd1234-den".to_string()],
            workspace: false,
            force: true,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["killed"][0], "testhost/abcd1234-den");
    assert!(daemon.sessions.kills.lock().unwrap().is_empty());
}

#[tokio::test]
async fn kill_resolves_and_kills() {
    let daemon = test_daemon(vec![session("abcd1234-den", 1)], Box::new(|_| {})).await;
    let reply = ask(
        &daemon,
        Request::Kill {
            sessions: vec!["abcd1234-den".to_string()],
            workspace: false,
            force: true,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)));
    let killed = daemon.sessions.kills.lock().unwrap();
    assert_eq!(*killed, vec!["abcd1234-den".to_string()]);
}

#[tokio::test]
async fn kill_workspace_expands_to_tabs() {
    let daemon = test_daemon(
        vec![
            session("abcd1234-den", 1),
            session("abcd1234-den:vibe", 1),
            session("ffff9999-other", 0),
        ],
        Box::new(|_| {}),
    )
    .await;
    let reply = ask(
        &daemon,
        Request::Kill {
            sessions: vec!["abcd1234-den".to_string()],
            workspace: true,
            force: true,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)));
    let killed = daemon.sessions.kills.lock().unwrap();
    assert_eq!(
        *killed,
        vec!["abcd1234-den".to_string(), "abcd1234-den:vibe".to_string()]
    );
}

#[tokio::test]
async fn kill_workspace_of_tab_only_workspace_drops_its_screen_entry() {
    // Autostart workspaces have tabs only: no zmx session named after
    // the workspace, but a registry entry for its screen.
    let daemon = test_daemon(
        vec![
            session("abcd1234-den:neovim", 1),
            session("abcd1234-den:shell", 1),
        ],
        Box::new(|_| {}),
    )
    .await;
    daemon.registry.launch("abcd1234-den").await.unwrap();
    assert_eq!(daemon.registry.count().await, 1);
    let reply = ask(
        &daemon,
        Request::Kill {
            sessions: vec!["abcd1234-den".to_string()],
            workspace: true,
            force: true,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    assert_eq!(
        *daemon.sessions.kills.lock().unwrap(),
        vec![
            "abcd1234-den:neovim".to_string(),
            "abcd1234-den:shell".to_string()
        ]
    );
    assert_eq!(daemon.registry.count().await, 0, "no stale screen entry");
}

#[tokio::test]
async fn kill_workspace_of_a_remote_workspace_that_is_only_tabs() {
    let daemon = remote_daemon(vec![]).await;
    daemon
        .set_host_table(
            "testhost",
            vec![
                host_tab("abcd1234-den:neovim", "abcd1234-den", 10),
                host_tab("abcd1234-den:shell", "abcd1234-den", 11),
            ],
        )
        .await;
    let reply = ask(
        &daemon,
        Request::Kill {
            sessions: vec!["testhost/abcd1234-den".to_string()],
            workspace: true,
            force: true,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(
        value["killed"],
        serde_json::json!([
            "testhost/abcd1234-den:neovim",
            "testhost/abcd1234-den:shell"
        ])
    );
    assert!(
        daemon.sessions.kills.lock().unwrap().is_empty(),
        "killed on the host, not here"
    );
}
