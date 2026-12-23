use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn list_merges_remote_sessions_with_host_tag() {
    let daemon = test_daemon(vec![session("aaaa1111-local", 1)], Box::new(|_| {})).await;
    daemon
        .set_host_table("testhost", vec![session("abcd1234-den", 1)])
        .await;
    let reply = ask(
        &daemon,
        Request::List {
            kind: None,
            host: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok");
    };
    let infos: Vec<SessionInfo> = serde_json::from_value(value).unwrap();
    assert_eq!(infos.len(), 2);
    let remote = infos.iter().find(|i| i.host.is_some()).unwrap();
    assert_eq!(remote.name, "abcd1234-den");
    assert_eq!(remote.host.as_deref(), Some("testhost"));
    let reply = ask(
        &daemon,
        Request::List {
            kind: None,
            host: Some("testhost".to_string()),
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok");
    };
    let only_remote: Vec<SessionInfo> = serde_json::from_value(value).unwrap();
    assert_eq!(only_remote.len(), 1);
}

#[tokio::test]
async fn list_rejects_legacy_and_unknown_kinds() {
    let daemon = test_daemon(vec![session("abcd1234-den", 2)], Box::new(|_| {})).await;
    for kind in ["project", "tool", "unknown"] {
        let reply = ask(
            &daemon,
            Request::List {
                kind: Some(kind.to_string()),
                host: None,
            },
        )
        .await;
        assert!(
            matches!(&reply, Reply::Err(error) if error.code == den_protocol::ErrorCode::InvalidArgument),
            "{kind}: {reply:?}"
        );
    }
    let Reply::Ok(value) = ask(
        &daemon,
        Request::List {
            kind: None,
            host: None,
        },
    )
    .await
    else {
        panic!("unfiltered list failed");
    };
    assert_eq!(value.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn list_returns_merged_table() {
    let mut listed = session("abcd1234-den", 2);
    listed.pid = Some(4321);
    let daemon = test_daemon(vec![listed], Box::new(|_| {})).await;
    let reply = ask(
        &daemon,
        Request::List {
            kind: None,
            host: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok");
    };
    let infos: Vec<SessionInfo> = serde_json::from_value(value).unwrap();
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].name, "abcd1234-den");
    assert_eq!(infos[0].pid, Some(4321));
    assert!(infos[0].attached);
}

#[tokio::test]
async fn list_workspaces_of_a_host_includes_workspaces_that_are_only_tabs() {
    let daemon = remote_daemon(vec![]).await;
    daemon
        .set_host_table(
            "testhost",
            vec![
                host_tab("abcd1234-den:neovim", "abcd1234-den", 10),
                host_tab("abcd1234-den:shell", "abcd1234-den", 12),
            ],
        )
        .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::List {
            kind: Some("workspace".to_string()),
            host: Some("testhost".to_string()),
        },
    )
    .await
    else {
        panic!("list failed");
    };
    let workspaces = value.as_array().unwrap();
    assert_eq!(workspaces.len(), 1, "{value}");
    assert_eq!(workspaces[0]["name"], "abcd1234-den");
    assert_eq!(workspaces[0]["host"], "testhost");
    assert_eq!(workspaces[0]["kind"], "workspace");
    assert!(workspaces[0].get("pid").is_none());
    assert_eq!(workspaces[0]["created"], 10, "the oldest member's age");
}

#[tokio::test]
async fn list_reports_a_workspace_attached_when_one_of_its_tabs_is() {
    let daemon = remote_daemon(vec![]).await;
    daemon
        .set_host_table(
            "testhost",
            vec![
                host_session("abcd1234-den", 10, 0),
                tab_with_clients("abcd1234-den:neovim", "abcd1234-den", 11, 1),
            ],
        )
        .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::List {
            kind: Some("workspace".to_string()),
            host: Some("testhost".to_string()),
        },
    )
    .await
    else {
        panic!("list failed");
    };
    assert_eq!(value.as_array().unwrap().len(), 1, "{value}");
    assert_eq!(value[0]["attached"], true, "{value}");
}

#[tokio::test]
async fn list_reports_a_local_workspace_attached_when_one_of_its_tabs_is() {
    let workspace = "abcd1234-den";
    let daemon = test_daemon(
        vec![
            session(workspace, 0),
            tab_with_clients("abcd1234-den:neovim", workspace, 11, 1),
        ],
        Box::new(|_| {}),
    )
    .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::List {
            kind: Some("workspace".to_string()),
            host: None,
        },
    )
    .await
    else {
        panic!("list failed");
    };
    let workspaces: Vec<&serde_json::Value> = value
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["name"] == workspace)
        .collect();
    assert_eq!(workspaces.len(), 1, "{value}");
    assert_eq!(workspaces[0]["attached"], true, "{value}");
}

#[tokio::test]
async fn list_workspaces_of_a_host_does_not_repeat_one_that_has_a_session() {
    let daemon = remote_daemon(vec![]).await;
    daemon
        .set_host_table(
            "testhost",
            vec![
                host_session("abcd1234-den", 10, 1),
                host_tab("abcd1234-den:yazi", "abcd1234-den", 11),
            ],
        )
        .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::List {
            kind: Some("workspace".to_string()),
            host: Some("testhost".to_string()),
        },
    )
    .await
    else {
        panic!("list failed");
    };
    assert_eq!(value.as_array().unwrap().len(), 1, "{value}");
}

#[tokio::test]
async fn list_marks_tail_only_tab_sessions_detached() {
    let dir = "/home/p/x";
    let workspace = naming::workspace_name(std::path::Path::new(dir));
    let tab = format!("{workspace}:shell");
    let table = vec![session(&workspace, 1), session(&tab, 1)];
    let (daemon, _) = tailed_daemon(table, &workspace).await;
    for _ in 0..2 {
        daemon
            .set_table(vec![session(&workspace, 1), session(&tab, 1)])
            .await;
    }
    let reply = ask(
        &daemon,
        Request::List {
            kind: None,
            host: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    let infos: Vec<SessionInfo> = serde_json::from_value(value).unwrap();
    let tab_info = infos.iter().find(|i| i.name == tab).unwrap();
    assert!(
        !tab_info.attached,
        "clients=1 with dend's own tail must read as detached"
    );
}

#[tokio::test]
async fn list_synthesizes_tab_only_workspaces_with_their_oldest_member() {
    let workspace = "abcd1234-den";
    let tab = |name: &str, created: u64, by_label_only: bool| {
        let mut s = session(name, 0);
        s.created = created;
        s.labels.insert("kind".to_string(), "tab".to_string());
        s.labels
            .insert("workspace".to_string(), workspace.to_string());
        if by_label_only {
            s.cmd = "nvim".to_string();
        }
        s
    };
    let daemon = test_daemon(
        vec![
            tab("abcd1234-den:neovim", 200, false),
            tab("renamed-tab", 100, true),
            session("unrelated-proj", 1),
        ],
        Box::new(|_| {}),
    )
    .await;
    let mut remote = session(workspace, 0);
    remote.created = 50;
    daemon.set_host_table("box", vec![remote]).await;
    let reply = ask(
        &daemon,
        Request::List {
            kind: Some("workspace".to_string()),
            host: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("{reply:?}");
    };
    let synthesized: Vec<&serde_json::Value> = value
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["name"] == workspace && s["host"].is_null())
        .collect();
    assert_eq!(synthesized.len(), 1, "{value}");
    assert_eq!(synthesized[0]["created"], 50);
}

#[tokio::test]
async fn list_names_the_screen_that_views_a_session() {
    let _scan = WRAPPER_SCAN.lock().await;
    let workspace = naming::workspace_name(std::path::Path::new("/home/p/x"));
    let tab = format!("{workspace}:lazygit");
    let mut member = session(&tab, 1);
    member
        .labels
        .insert("workspace".to_string(), workspace.clone());
    member.labels.insert("kind".to_string(), "tab".to_string());
    let daemon = test_daemon(vec![member], Box::new(|_| {})).await;
    let (route, _seen) = fake_route("route-list").await;
    let mut attach = fake_zmx_attach(&tab);
    daemon
        .attach_session(
            &tab,
            Some(route),
            Some("notebook".to_string()),
            Some(attach.id()),
        )
        .await
        .unwrap();
    let Reply::Ok(list) = ask(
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
    let infos: Vec<den_protocol::SessionInfo> = serde_json::from_value(list).unwrap();
    let by_name = |n: &str| infos.iter().find(|i| i.name == n).unwrap().clone();
    assert_eq!(by_name(&tab).viewed_from.as_deref(), Some("notebook"));
    let workspace_info = by_name(&workspace);
    assert_eq!(workspace_info.viewed_from.as_deref(), Some("notebook"));
    attach.kill().unwrap();
    let _ = attach.wait();
}
