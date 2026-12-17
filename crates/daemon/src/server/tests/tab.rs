use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn attach_session_of_an_existing_session_carries_the_den_env() {
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let tool = naming::tool_name(&project, "lazygit");
    let daemon = test_daemon(
        vec![session(&project, 1), session(&tool, 0)],
        Box::new(|_| {}),
    )
    .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::AttachSession {
            session: tool.clone(),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session failed");
    };
    assert_eq!(value["existing"], true);
    let env: Vec<&str> = value["attach"]["env"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        env.contains(&format!("DEN_SESSION={tool}").as_str()),
        "{env:?}"
    );
    assert!(
        env.contains(&format!("DEN_PROJECT={project}").as_str()),
        "{env:?}"
    );
}

#[tokio::test]
async fn attach_session_creates_a_missing_tool_from_the_hosts_own_config() {
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&project, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master], Box::new(|_| {})).await;
    let tool = naming::tool_name(&project, "lazygit");
    let Reply::Ok(value) = ask(
        &daemon,
        Request::AttachSession {
            session: tool.clone(),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session failed");
    };
    assert_eq!(value["existing"], false);
    assert_eq!(value["attach"]["argv"], serde_json::json!(["lazygit"]));
    assert_eq!(value["attach"]["dir"], "/home/p/x");
    let labels = value["attach"]["labels"].to_string();
    assert!(labels.contains("kind=tool") && labels.contains(&format!("project={project}")));
}

#[tokio::test]
async fn attach_session_refuses_what_it_cannot_derive_from_a_name() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    for bad in [
        "",
        "..",
        "a/b",
        "-x",
        "a\nb",
        "nosuch",
        "abcd1234-nosuch:tool",
    ] {
        let reply = ask(
            &daemon,
            Request::AttachSession {
                session: bad.to_string(),
                route: None,
                client: None,
            },
        )
        .await;
        assert!(matches!(reply, Reply::Err(_)), "{bad:?}: {reply:?}");
    }
}

#[tokio::test]
async fn claim_closes_only_a_window_this_machine_has() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let reply = ask(
        &daemon,
        Request::Claim {
            project: "abcd1234-den".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let reply = ask(
        &daemon,
        Request::Claim {
            project: "../x".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Err(_)), "{reply:?}");
}

#[tokio::test]
async fn attach_session_makes_the_landing_shell_of_a_host() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::AttachSession {
            session: "ssh-laptop".to_string(),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session failed");
    };
    assert_eq!(value["attach"]["labels"], serde_json::json!(["kind=ssh"]));
    assert_eq!(value["attach"]["argv"].as_array().unwrap().len(), 1);
    assert!(
        value["attach"]["argv"][0]
            .as_str()
            .unwrap()
            .starts_with('/')
    );
}
