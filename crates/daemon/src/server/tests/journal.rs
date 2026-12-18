use crate::server::*;
use crate::testutil::*;
use crate::token::title_for;

#[tokio::test]
async fn a_binding_survives_a_restart_without_registry_json() {
    let dir = crate::testutil::unique_dir("journal-restart");
    let (daemon, journal) = journaled_daemon_in(&dir, vec![]).await;
    let token = daemon.registry.launch("abcd1234-den").await.unwrap();
    daemon
        .registry
        .screen_event(ScreenEvent::Opened(crate::registry::ScreenInfo {
            id: ScreenId(5),
            title: title_for(&token, "den"),
            app_id: None,
            workspace: None,
            focused: false,
        }))
        .await;
    daemon.registry.count().await;
    journal.flush().await.unwrap();
    drop(daemon);
    drop(journal);

    assert!(
        !dir.join("registry.json").exists(),
        "no registry.json was ever written"
    );

    let (daemon, _journal) = journaled_daemon_in(&dir, vec![]).await;
    assert_eq!(
        daemon.registry.focus_query("abcd1234-den").await.unwrap(),
        crate::registry::FocusDecision::FocusScreen(ScreenId(5)),
        "the replayed journal is the truth for screen ownership"
    );
    assert_eq!(
        daemon.registry.alive_query("abcd1234-den").await,
        Some(true)
    );
}

#[tokio::test]
async fn screen_and_route_mutations_are_shadowed_to_the_journal() {
    let (daemon, journal) = journaled_daemon(vec![]).await;
    let token = daemon.registry.launch("abcd1234-den").await.unwrap();
    daemon
        .registry
        .screen_event(ScreenEvent::Opened(crate::registry::ScreenInfo {
            id: ScreenId(5),
            title: title_for(&token, "den"),
            app_id: None,
            workspace: None,
            focused: false,
        }))
        .await;
    daemon
        .registry
        .screen_event(ScreenEvent::Closed(ScreenId(5)))
        .await;
    daemon.registry.count().await;
    daemon
        .bind_route("abcd1234-den", "/run/x/one.sock".to_string())
        .await;
    journal.flush().await.unwrap();

    let read = den_protocol::journal::read_journal(journal.path()).unwrap();
    let kinds: Vec<&str> = read
        .entries
        .iter()
        .map(|e| e["type"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        kinds,
        vec![
            "launch_registered",
            "session_opened",
            "screen_bound",
            "screen_unbound",
            "route_bound"
        ]
    );
    assert_eq!(read.entries[0]["session"].as_str(), Some("abcd1234-den"));
    assert_eq!(read.entries[1]["session"].as_str(), Some("abcd1234-den"));
    assert_eq!(read.entries[1]["origin"].as_str(), Some("den"));
    assert_eq!(read.entries[2]["session"].as_str(), Some("abcd1234-den"));
    assert_eq!(read.entries[2]["screen"], 5);
    assert_eq!(read.entries[3]["session"].as_str(), Some("abcd1234-den"));
    assert_eq!(read.entries[4]["session"].as_str(), Some("abcd1234-den"));
    assert_eq!(read.entries[4]["route"].as_str(), Some("/run/x/one.sock"));
}

#[tokio::test]
async fn host_add_and_remove_are_shadowed_to_the_journal() {
    let mut responses = host_key_responses(None);
    responses.extend([
        ("loginctl", ok_output("Linger=yes")),
        ("command -v zmx", ok_output("/usr/bin/zmx")),
    ]);
    let (daemon, journal) = remote_journaled_daemon(responses).await;
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "panda@newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let reply = ask(
        &daemon,
        Request::HostRemove {
            user_at_host: "panda@newhost.de".to_string(),
            keep: true,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    journal.flush().await.unwrap();

    let read = den_protocol::journal::read_journal(journal.path()).unwrap();
    let kinds: Vec<&str> = read
        .entries
        .iter()
        .map(|e| e["type"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(kinds, vec!["host_registered", "host_deregistered"]);
    assert_eq!(read.entries[0]["host"].as_str(), Some("panda@newhost.de"));
    assert_eq!(read.entries[0]["origin"].as_str(), Some("host-add"));
    assert_eq!(read.entries[1]["host"].as_str(), Some("panda@newhost.de"));
    assert_eq!(read.entries[1]["origin"].as_str(), Some("host-remove"));
}
