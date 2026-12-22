use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn host_add_provisions_and_registers() {
    let mut responses = host_key_responses(None);
    responses.extend([
        ("loginctl", ok_output("Linger=yes")),
        ("command -v zmx", ok_output("/usr/bin/zmx")),
    ]);
    let daemon = remote_daemon(responses).await;
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "panda@newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
            take_back: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["linger"], true);
    assert_eq!(value["zmx_pushed"], false);
    assert_eq!(value["registered"], true);
    assert!(
        daemon
            .host_state
            .hosts
            .read()
            .await
            .contains("panda@newhost.de")
    );
    let saved = crate::hosts::Hosts::load(&daemon.host_state.hosts_file).unwrap();
    assert!(saved.contains("panda@newhost.de"));
}

/// Every answer `host add` needs, in the order the canned runner scans them
/// (`--version` before `command -v den`: the version call contains both words).
pub(crate) fn den_install_responses() -> Vec<(&'static str, std::process::Output)> {
    let mut responses = host_key_responses(None);
    responses.extend([
        ("loginctl", ok_output("Linger=no")),
        ("command -v zmx", ok_output("/usr/bin/zmx")),
        ("--version", ok_output("den 0.8.0")),
        ("command -v den", ok_output("/usr/bin/den")),
        ("uname -m", ok_output("x86_64")),
        ("for p in", ok_output("0\n0\n0\n")),
        ("is-active", fail_output("inactive")),
    ]);
    responses
}

#[tokio::test]
async fn host_add_installs_den_so_the_host_can_run_it() {
    let daemon = remote_daemon(den_install_responses()).await;
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "panda@newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
            take_back: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["den_pushed"], true);
    assert_eq!(value["den_version"], "0.8.0");
    assert_eq!(value["service_installed"], true);
    assert_eq!(value["service_started"], true);
    assert_eq!(value["lingered"], true);
    assert_eq!(value["linger"], true);
}

#[tokio::test]
async fn host_remove_undoes_the_install_and_forgets_the_host() {
    let mut responses = den_install_responses();
    responses.extend([
        (
            "cat ~/.local/state/den/host-add",
            ok_output("file\t~/.local/bin/den\t0\nfile\t~/.local/bin/dend\t0\n"),
        ),
        ("for p in", ok_output("0\n0\n")),
    ]);
    let daemon = remote_daemon(responses).await;
    let Reply::Ok(_) = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "panda@newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
            take_back: None,
        },
    )
    .await
    else {
        panic!("expected the host to be added");
    };
    let reply = ask(
        &daemon,
        Request::HostRemove {
            user_at_host: "panda@newhost.de".to_string(),
            keep: false,
            take_back: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["unregistered"], true);
    assert_eq!(value["removed"][0], "~/.local/bin/den");
    assert_eq!(value["removed"][1], "~/.local/bin/dend");
    assert!(value["kept"].as_array().is_some_and(Vec::is_empty));
    assert!(
        !daemon
            .host_state
            .hosts
            .read()
            .await
            .contains("panda@newhost.de")
    );
    let saved = crate::hosts::Hosts::load(&daemon.host_state.hosts_file).unwrap();
    assert!(!saved.contains("panda@newhost.de"));
}

#[tokio::test]
async fn host_remove_keep_leaves_the_host_alone() {
    let daemon = remote_daemon(den_install_responses()).await;
    let _ = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "panda@newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
            take_back: None,
        },
    )
    .await;
    let reply = ask(
        &daemon,
        Request::HostRemove {
            user_at_host: "panda@newhost.de".to_string(),
            keep: true,
            take_back: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["unregistered"], true);
    assert!(value["removed"].as_array().is_some_and(Vec::is_empty));
    assert!(value["warnings"].as_array().is_some_and(Vec::is_empty));
}

#[tokio::test]
async fn host_remove_of_an_unregistered_host_still_answers() {
    let daemon = remote_daemon(den_install_responses()).await;
    let reply = ask(
        &daemon,
        Request::HostRemove {
            user_at_host: "never.added".to_string(),
            keep: false,
            take_back: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["unregistered"], false);
    assert!(value["warnings"].as_array().is_some_and(|w| {
        w.iter()
            .any(|w| w.as_str().is_some_and(|w| w.contains("was not in")))
    }));
}

#[tokio::test]
async fn host_add_refuses_to_overwrite_an_unparsable_hosts_file() {
    let mut responses = host_key_responses(None);
    responses.extend([
        ("loginctl", ok_output("Linger=yes")),
        ("command -v zmx", ok_output("/usr/bin/zmx")),
    ]);
    let daemon = remote_daemon(responses).await;
    std::fs::write(&daemon.host_state.hosts_file, "hosts = [\"keep.me\"").unwrap();
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
            take_back: None,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::Io);
    assert!(error.message.contains("hosts.toml"), "{}", error.message);
    assert_eq!(
        std::fs::read_to_string(&daemon.host_state.hosts_file).unwrap(),
        "hosts = [\"keep.me\""
    );
}

#[tokio::test]
async fn host_add_keeps_hosts_added_to_the_file_since_startup() {
    let mut responses = host_key_responses(None);
    responses.extend([
        ("loginctl", ok_output("Linger=yes")),
        ("command -v zmx", ok_output("/usr/bin/zmx")),
    ]);
    let daemon = remote_daemon(responses).await;
    std::fs::write(&daemon.host_state.hosts_file, "hosts = [\"edited.in\"]").unwrap();
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
            take_back: None,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let saved = crate::hosts::Hosts::load(&daemon.host_state.hosts_file).unwrap();
    assert_eq!(saved.hosts, vec!["edited.in", "newhost.de"]);
}

#[tokio::test]
async fn option_shaped_hosts_never_reach_ssh() {
    let daemon = remote_daemon(vec![]).await;
    for request in [
        Request::Ssh {
            host: "-oProxyCommand=touch /tmp/pwned".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
        Request::HostAdd {
            user_at_host: "-oProxyCommand=touch /tmp/pwned".to_string(),
            fingerprint: None,
            zmx: None,
            take_back: None,
        },
    ] {
        let Reply::Err(error) = ask(&daemon, request).await else {
            panic!("hostile host accepted");
        };
        assert_eq!(error.code, ErrorCode::InvalidArgument);
    }
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn host_add_lets_a_host_without_zmx_fetch_its_release() {
    let sha = "d".repeat(64);
    let mut responses = host_key_responses(None);
    responses.extend([
        ("sh -c zmx version", ok_output("zmx\t\t1.0.2\n")),
        (")\" version", ok_output("")),
        ("uname -s -m", ok_output("Linux aarch64")),
        (
            "releases/download",
            ok_output(&format!("{sha}\nzmx\t\t1.0.2\n")),
        ),
    ]);
    let daemon = remote_daemon(responses).await;
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
            take_back: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["zmx_pushed"], true);
    assert_eq!(value["zmx_version"], "1.0.2");
    assert!(
        value["zmx_note"]
            .as_str()
            .is_some_and(|n| n.starts_with("fetched 1.0.2")),
        "{value}"
    );
}

#[tokio::test]
async fn host_add_registers_even_when_zmx_cannot_be_installed() {
    let mut responses = host_key_responses(None);
    responses.extend([
        ("sh -c zmx version", ok_output("zmx\t\t1.0.2\n")),
        (")\" version", ok_output("")),
        ("uname -s -m", fail_output("")),
    ]);
    let daemon = remote_daemon(responses).await;
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
            take_back: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["registered"], true);
    assert_eq!(value["zmx_pushed"], false);
    let warnings = value["warnings"].as_array().expect("warnings");
    assert!(
        warnings
            .iter()
            .filter_map(|w| w.as_str())
            .any(|w| w.contains("no zmx release")),
        "{value}"
    );
    assert!(
        daemon
            .host_state
            .hosts
            .read()
            .await
            .contains("panda@newhost.de")
            || daemon.host_state.hosts.read().await.contains("newhost.de")
    );
}

#[tokio::test]
async fn host_add_without_confirmation_returns_scanned_keys_only() {
    let daemon = remote_daemon(host_key_responses(None)).await;
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "panda@newhost.de".to_string(),
            fingerprint: None,
            zmx: None,
            take_back: None,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("unconfirmed host key must not provision, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::Unconfirmed);
    assert_eq!(
        error.matches,
        vec!["256 SHA256:testkey newhost.de (ED25519)".to_string()]
    );
    assert!(
        !daemon
            .host_state
            .hosts
            .read()
            .await
            .contains("panda@newhost.de")
    );
}

#[tokio::test]
async fn host_add_pins_the_confirmed_key_of_an_unknown_host() {
    let known_hosts = crate::testutil::unique_dir("known-hosts").join("known_hosts");
    let mut responses = host_key_responses(Some(&known_hosts));
    responses.extend([
        ("loginctl", ok_output("Linger=yes")),
        ("command -v zmx", ok_output("/usr/bin/zmx")),
    ]);
    let daemon = remote_daemon(responses).await;
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "panda@newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
            take_back: None,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    assert_eq!(
        std::fs::read_to_string(&known_hosts).unwrap(),
        "newhost.de ssh-ed25519 AAAAkey\n"
    );
}

#[tokio::test]
async fn host_add_accepts_a_host_whose_ssh_config_discards_known_hosts() {
    let mut responses = host_key_responses(Some(Path::new("/dev/null")));
    responses.extend([
        ("loginctl", ok_output("Linger=yes")),
        ("command -v zmx", ok_output("/usr/bin/zmx")),
    ]);
    let daemon = remote_daemon(responses).await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "panda@newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
            take_back: None,
        },
    )
    .await
    else {
        panic!("host-add failed");
    };
    assert_eq!(value["registered"], true);
    let warnings = value["warnings"].to_string();
    assert!(warnings.contains("/dev/null"), "{warnings}");
    assert!(
        daemon
            .host_state
            .hosts
            .read()
            .await
            .contains("panda@newhost.de")
    );
}

#[tokio::test]
async fn host_add_refuses_fingerprint_mismatch() {
    let daemon = remote_daemon(host_key_responses(None)).await;
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "newhost.de".to_string(),
            fingerprint: Some("SHA256:totallydifferent".to_string()),
            zmx: None,
            take_back: None,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error");
    };
    assert_eq!(error.code, ErrorCode::NotProvisioned);
    assert!(error.message.contains("do not match"));
    assert!(!daemon.host_state.hosts.read().await.contains("newhost.de"));
}

#[tokio::test]
async fn host_add_unreachable_host_is_exit_two() {
    struct UnreachableRunner;
    #[async_trait]
    impl CommandRunner for UnreachableRunner {
        async fn run(
            &self,
            _argv: &[String],
            _stdin: Option<Vec<u8>>,
        ) -> Result<std::process::Output, String> {
            Ok(fail_output("ssh: connect to host: No route to host"))
        }
    }
    let dir = crate::testutil::unique_dir("remote");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .expect("the journal starts");
    let registry = RegistryActor::start(journal, EventBus::default()).await;
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon: Arc<Daemon<FakeSessions>> = Arc::new(Daemon::new(
        Arc::new(FakeScreen {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(|_| {}),
        }),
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
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        vec![],
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(UnreachableRunner)),
            RwLock::new(Hosts::default()),
            dir.join("hosts2.toml"),
            host_tx,
        ),
    ));
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "dead.host".to_string(),
            fingerprint: None,
            zmx: None,
            take_back: None,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error");
    };
    assert_eq!(error.code, ErrorCode::UnreachableHost);
    assert_eq!(error.exit_code(), 2);
}

fn status_facts(manifest: Option<&str>) -> String {
    let block = match manifest {
        Some(lines) => format!("host_manifest_begin\n{lines}host_manifest_end\n"),
        None => String::new(),
    };
    format!(
        "arch {}\nlinger yes\nden_present 1\ndend_present 1\nzmx_present 1\nunit_present 1\nunit_active active\n{block}",
        std::env::consts::ARCH
    )
}

#[tokio::test]
async fn host_status_imports_the_on_host_manifest_once() {
    let facts = status_facts(Some("file\t~/.local/bin/den\t0\nlinger\tuser\t0\n"));
    let (daemon, journal) = remote_journaled_daemon(vec![("sh -s", ok_output(&facts))]).await;
    for round in 0..2 {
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
        assert!(
            !status.items.iter().any(|item| item.item == "manifest"),
            "a fresh import is not drift: {status:?}"
        );
        journal.flush().await.unwrap();
        let read = den_journal::read_journal(journal.path()).unwrap();
        let installs: Vec<_> = read
            .entries
            .iter()
            .filter(|e| e["type"].as_str() == Some("host_add_installed"))
            .collect();
        assert_eq!(installs.len(), 1, "round {round} re-imported: {installs:?}");
        assert_eq!(installs[0]["host"].as_str(), Some("testhost"));
        assert_eq!(installs[0]["origin"].as_str(), Some("migrated:host-add"));
        assert_eq!(installs[0]["items"].as_array().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn host_status_flags_journal_manifest_drift() {
    let dir = crate::testutil::unique_dir("host-status-drift");
    let facts = status_facts(Some("file\t~/.local/bin/den\t0\n"));
    let (daemon, journal) =
        remote_journaled_daemon_in(&dir, vec![("sh -s", ok_output(&facts))]).await;
    journal.append(
        "host_add_installed",
        serde_json::json!({
            "host": "testhost",
            "origin": "host-add",
            "items": [
                {"kind": "file", "name": "~/.local/bin/den", "existed": false},
                {"kind": "file", "name": "~/.local/bin/dend", "existed": false}
            ]
        }),
    );
    journal.flush().await.unwrap();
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
    let manifest = status
        .items
        .iter()
        .find(|item| item.item == "manifest")
        .expect("a drift row");
    assert!(manifest.drift.is_some(), "{manifest:?}");
    assert_eq!(manifest.wanted, "2 items recorded");
    assert_eq!(manifest.present, "1 items on the host");

    let dir = crate::testutil::unique_dir("host-status-agree");
    let facts = status_facts(Some("file\t~/.local/bin/den\t0\n"));
    let (daemon, journal) =
        remote_journaled_daemon_in(&dir, vec![("sh -s", ok_output(&facts))]).await;
    journal.append(
        "host_add_installed",
        serde_json::json!({
            "host": "testhost",
            "origin": "host-add",
            "items": [{"kind": "file", "name": "~/.local/bin/den", "existed": false}]
        }),
    );
    journal.flush().await.unwrap();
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
    assert!(
        !status.items.iter().any(|item| item.item == "manifest"),
        "agreeing records are not drift: {status:?}"
    );
}

#[tokio::test]
async fn host_remove_imports_the_on_host_manifest() {
    let (daemon, journal) = remote_journaled_daemon(vec![
        (
            "cat ~/.local/state/den/host-add",
            ok_output("file\t~/.local/bin/den\t0\n"),
        ),
        ("sh -s", ok_output("")),
    ])
    .await;
    let reply = ask(
        &daemon,
        Request::HostRemove {
            user_at_host: "testhost".to_string(),
            keep: false,
            take_back: None,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    journal.flush().await.unwrap();
    let read = den_journal::read_journal(journal.path()).unwrap();
    let kinds: Vec<&str> = read
        .entries
        .iter()
        .map(|e| e["type"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(kinds, vec!["host_add_installed", "host_deregistered"]);
    assert_eq!(read.entries[0]["host"].as_str(), Some("testhost"));
    assert_eq!(
        read.entries[0]["origin"].as_str(),
        Some("migrated:host-add")
    );
    assert_eq!(read.entries[0]["items"].as_array().unwrap().len(), 1);
}
