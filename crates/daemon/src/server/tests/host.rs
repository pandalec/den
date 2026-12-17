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

/// The host is mine even when nothing can be installed there: registration
/// must not fail on a missing capability.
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
    // `UserKnownHostsFile /dev/null`: nothing to pin, nothing to fail on.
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
    let state = dir.join("registry2.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, EventBus::default()).await;
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon: Arc<Daemon<FakeSessions>> = Arc::new(Daemon::new(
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
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error");
    };
    assert_eq!(error.code, ErrorCode::UnreachableHost);
    assert_eq!(error.exit_code(), 2);
}
