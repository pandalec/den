use super::*;
use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn restore_reopens_workspace_and_its_tabs() {
    let daemon = tab_daemon(
        vec![
            session("abcd1234-den", 0),
            session("abcd1234-den:lazygit", 0),
            session("abcd1234-den:vibe", 0),
            session("ffff0000-other", 0),
        ],
        "abcd1234-den",
    )
    .await;
    let reply = ask(
        &daemon,
        Request::Restore {
            workspace: Some("abcd1234-den".to_string()),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 3, "screen + two tabs");
    assert_eq!(launches[0][1], "+new-window");
    assert!(launches[1][1] == "+new-tab" && launches[2][1] == "+new-tab");
    assert!(launches[1].contains(&"abcd1234-den:lazygit".to_string()));
    assert!(launches[2].contains(&"abcd1234-den:vibe".to_string()));
}

#[tokio::test]
async fn a_restore_of_members_puts_the_first_in_a_screen_and_the_rest_in_tabs() {
    let daemon = tab_daemon(
        vec![
            session("abcd1234-den", 0),
            session("abcd1234-den:lazygit", 0),
        ],
        "abcd1234-den",
    )
    .await;
    let (restored, errors) = daemon
        .restore_project("abcd1234-den", None)
        .await
        .expect("restore");
    assert_eq!(
        restored,
        vec![
            "abcd1234-den".to_string(),
            "abcd1234-den:lazygit".to_string()
        ]
    );
    assert!(errors.is_empty(), "{errors:?}");
    let launches = daemon.sessions.launches.lock().unwrap().clone();
    assert_eq!(launches.len(), 2, "{launches:?}");
    assert_eq!(launches[0][1], "+new-window");
    assert!(
        launches[0].contains(&"abcd1234-den".to_string()),
        "{launches:?}"
    );
    assert_eq!(launches[1][1], "+new-tab");
    assert!(
        launches[1].contains(&"abcd1234-den:lazygit".to_string()),
        "{launches:?}"
    );
}

#[tokio::test]
async fn a_restore_without_members_opens_the_first_autostart_tab_here() {
    let dir = Path::new("/home/p/x");
    let project = naming::project_name(dir);
    let mut config = Config::default();
    config.workspace.autostart = vec![crate::config::AutostartTab {
        name: "editor".to_string(),
        cmd: "hx {dir}".into(),
    }];
    let daemon = tab_daemon_with_config(vec![], &project, config).await;
    let (restored, errors) = daemon
        .restore_project(&project, Some(dir))
        .await
        .expect("restore");
    assert!(restored.is_empty(), "{restored:?}");
    assert!(errors.is_empty(), "{errors:?}");
    let launches = daemon.sessions.launches.lock().unwrap().clone();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert_eq!(launches[0][1], "+new-window");
    assert!(
        launches[0].contains(&format!("{project}:editor")),
        "{launches:?}"
    );
    assert!(launches[0].contains(&"hx".to_string()), "{launches:?}");
    assert!(starts_in(&launches[0], dir), "{launches:?}");
}

#[tokio::test]
async fn a_restore_without_members_or_autostart_opens_the_workspace_itself() {
    let dir = Path::new("/home/p/x");
    let project = naming::project_name(dir);
    let daemon = tab_daemon_with_config(vec![], &project, Config::default()).await;
    let (restored, errors) = daemon
        .restore_project(&project, Some(dir))
        .await
        .expect("restore");
    assert!(restored.is_empty(), "{restored:?}");
    assert!(errors.is_empty(), "{errors:?}");
    let launches = daemon.sessions.launches.lock().unwrap().clone();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert_eq!(launches[0][1], "+new-window");
    assert!(launches[0].contains(&project.to_string()), "{launches:?}");
    assert!(launches[0].contains(&"nvim".to_string()), "{launches:?}");
    assert!(starts_in(&launches[0], dir), "{launches:?}");
}

#[tokio::test]
async fn set_table_auto_restores_detached_tabs_when_workspace_attaches() {
    let daemon = tab_daemon(
        vec![
            session("abcd1234-den", 0),
            session("abcd1234-den:lazygit", 0),
        ],
        "abcd1234-den",
    )
    .await;
    daemon.start_background();
    daemon
        .set_table(vec![
            session("abcd1234-den", 0),
            session("abcd1234-den:lazygit", 0),
        ])
        .await;
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    daemon
        .set_table(vec![
            session("abcd1234-den", 1),
            session("abcd1234-den:lazygit", 0),
        ])
        .await;
    crate::testutil::eventually("restore worker opens the tab", || {
        !daemon.sessions.launches.lock().unwrap().is_empty()
    })
    .await;
    {
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1, "one tab for the detached member");
        assert_eq!(launches[0][1], "+new-tab");
        assert!(launches[0].contains(&"abcd1234-den:lazygit".to_string()));
    }
    daemon
        .set_table(vec![
            session("abcd1234-den", 1),
            session("abcd1234-den:lazygit", 0),
        ])
        .await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        daemon.sessions.launches.lock().unwrap().len(),
        1,
        "no duplicate restore while the workspace stays attached"
    );
}

#[tokio::test]
async fn overlapping_and_repeated_restores_open_one_tab() {
    let table = vec![
        session("abcd1234-den", 1),
        session("abcd1234-den:lazygit", 0),
    ];
    let daemon = tab_daemon(table, "abcd1234-den").await;
    tokio::join!(
        daemon.restore_members(None, "abcd1234-den"),
        daemon.restore_members(None, "abcd1234-den")
    );
    // The table still says detached (no poll yet): the fresh tab must
    // not be opened a second time.
    daemon.restore_members(None, "abcd1234-den").await;
    assert_eq!(daemon.sessions.launches.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_dropped_restore_does_not_block_the_next_one() {
    let table = vec![
        session("abcd1234-den", 1),
        session("abcd1234-den:lazygit", 0),
    ];
    let daemon = tab_daemon(table, "abcd1234-den").await;

    // The member tab launch is serialized: holding that lock parks the
    // restore after it marked the workspace, and the timeout drops it.
    let stalled = daemon.tab_launcher.slot().await;
    let dropped = tokio::time::timeout(
        std::time::Duration::from_millis(100),
        daemon.restore_members(None, "abcd1234-den"),
    )
    .await;
    assert!(
        dropped.is_err(),
        "the restore is parked behind the held lock"
    );
    drop(stalled);

    let (members, errors) = daemon.restore_members(None, "abcd1234-den").await;
    assert_eq!(
        members,
        vec![
            "abcd1234-den".to_string(),
            "abcd1234-den:lazygit".to_string()
        ]
    );
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(
        daemon.sessions.launches.lock().unwrap().len(),
        1,
        "a restore dropped mid-flight must not leave its workspace marked"
    );
}

#[tokio::test]
async fn set_table_auto_restore_skips_attached_members_and_detached_workspaces() {
    let daemon = tab_daemon(
        vec![
            session("abcd1234-den", 0),
            session("abcd1234-den:lazygit", 0),
        ],
        "abcd1234-den",
    )
    .await;
    daemon.start_background();
    daemon
        .set_table(vec![
            session("abcd1234-den", 1),
            session("abcd1234-den:lazygit", 1),
        ])
        .await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(
        daemon.sessions.launches.lock().unwrap().is_empty(),
        "attached member must not get a second tab"
    );
    daemon
        .set_table(vec![
            session("abcd1234-den", 0),
            session("abcd1234-den:lazygit", 0),
        ])
        .await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(
        daemon.sessions.launches.lock().unwrap().is_empty(),
        "detached workspace must not trigger restore"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn screen_open_restore_survives_a_lagging_subscription() {
    let mut detached = tab_session("abcd1234-den:lazygit");
    detached.clients = 0;
    let daemon = tab_daemon(vec![session("abcd1234-den", 1), detached], "abcd1234-den").await;
    daemon.start_background();
    let task = spawn_screen_open_restore(daemon.clone());
    // The task has not run yet (current-thread runtime): overflow its
    // subscription before it reads anything.
    for _ in 0..(crate::bus::LIVE_CAPACITY + 50) {
        daemon.bus.publish(|seq| Event::SessionUpdated {
            seq,
            session: "noise".to_string(),
        });
    }
    daemon.bus.publish(|seq| Event::ScreenOpened {
        seq,
        session: "abcd1234-den".to_string(),
    });
    crate::testutil::eventually("detached tab restored", || {
        !daemon.sessions.launches.lock().unwrap().is_empty()
    })
    .await;
    assert!(!task.is_finished());
    task.abort();
}

#[tokio::test]
async fn a_workspace_drawn_on_another_screen_is_not_auto_restored() {
    // Host side: a bound route.
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let tool = naming::tool_name(&project, "lazygit");
    let mut master = session(&project, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master, session(&tool, 0)], Box::new(|_| {})).await;
    daemon
        .bind_route(&tool, "/run/x/route.sock".to_string())
        .await;
    let (restored, errors) = daemon.restore_members(None, &project).await;
    assert!(restored.is_empty() && errors.is_empty());
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    // Client side: a workspace this dend opened from the host.
    let daemon = remote_daemon(vec![]).await;
    client_open(&daemon, "abcd1234-den");
    let (restored, errors) = daemon
        .restore_members(Some("testhost"), "abcd1234-den")
        .await;
    assert!(restored.is_empty() && errors.is_empty());
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}
