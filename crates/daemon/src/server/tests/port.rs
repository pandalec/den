use crate::server::port_forwards::local_port;
use crate::server::*;
use crate::testutil::*;

struct RecordingRunner {
    calls: Mutex<Vec<Vec<String>>>,
    fail: bool,
}

#[async_trait]
impl CommandRunner for RecordingRunner {
    async fn run(
        &self,
        argv: &[String],
        _stdin: Option<Vec<u8>>,
    ) -> Result<std::process::Output, String> {
        self.calls.lock().unwrap().push(argv.to_vec());
        if self.fail {
            return Err("ssh: connect to host server: Connection refused".to_string());
        }
        Ok(ok_output(""))
    }
}

fn recording(fail: bool) -> Arc<RecordingRunner> {
    Arc::new(RecordingRunner {
        calls: Mutex::new(vec![]),
        fail,
    })
}

fn port_config() -> Config {
    let mut config = Config::default();
    config.port.insert(
        "pg".to_string(),
        crate::config::PortConfig {
            host: "server".to_string(),
            remote: 5432,
        },
    );
    config
}

fn pg_endpoint() -> String {
    format!("DEN_PORT_PG=127.0.0.1:{}", local_port("pg"))
}

fn forward_creates(calls: &[Vec<String>]) -> usize {
    calls
        .iter()
        .filter(|argv| argv.iter().any(|token| token == "forward" || token == "-N"))
        .count()
}

#[tokio::test]
async fn open_with_a_port_config_launches_with_the_den_port_env() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    daemon.replace_config(port_config());
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("/home/p/x".to_string()),
            cmd: vec!["nvim".to_string()],
            attach: false,
            mode: None,
            reopen: false,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "one screen spawn: {launches:?}");
    let expected = pg_endpoint();
    assert!(
        launches[0].contains(&expected),
        "missing {expected:?} in {:?}",
        launches[0]
    );
}

#[tokio::test]
async fn a_second_session_start_shares_the_claim_and_creates_one_forward() {
    let runner = recording(false);
    let daemon = daemon_with_runner(vec![], port_config(), runner.clone()).await;
    // An attach reply takes the claim without launching a screen; a launch
    // would settle against the fake table, whose listing reaps the claim.
    for host in ["alpha", "beta"] {
        let reply = ask(
            &daemon,
            Request::Ssh {
                host: host.to_string(),
                args: vec![],
                plain: false,
                attach: true,
            },
        )
        .await;
        let Reply::Ok(value) = reply else {
            panic!("expected ok, got {reply:?}");
        };
        let env: Vec<String> = value["attach"]["env"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e.as_str().unwrap_or_default().to_string())
            .collect();
        let expected = pg_endpoint();
        assert!(env.contains(&expected), "missing {expected:?} in {env:?}");
    }
    assert_eq!(daemon.port_forwards.claim_count(), 1);
    let snapshot = daemon.port_forwards.snapshot();
    assert_eq!(snapshot.len(), 1);
    assert_eq!(
        snapshot[0].1.sessions.len(),
        2,
        "both sessions hold the one claim: {:?}",
        snapshot[0].1.sessions
    );
    let calls = runner.calls.lock().unwrap();
    assert_eq!(
        forward_creates(&calls),
        1,
        "one forward create for the shared claim: {calls:?}"
    );
}

#[tokio::test]
async fn killing_the_last_holder_cancels_the_emptied_claim() {
    let runner = recording(false);
    let name = "abcd1234-den".to_string();
    let daemon = daemon_with_runner(vec![session(&name, 1)], port_config(), runner.clone()).await;
    let env = daemon.port_env(&name).await.expect("the forward comes up");
    let port_env = env
        .iter()
        .find(|(key, _)| key == "DEN_PORT_PG")
        .map(|(_, value)| value.clone())
        .expect("DEN_PORT_PG is set");
    assert_eq!(port_env, format!("127.0.0.1:{}", local_port("pg")));
    assert_eq!(daemon.port_forwards.claim_count(), 1);
    let reply = ask(
        &daemon,
        Request::Kill {
            sessions: vec![name.clone()],
            workspace: false,
            force: false,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    assert_eq!(
        daemon.port_forwards.claim_count(),
        0,
        "the emptied claim is released"
    );
    eventually("the cancel argv", || {
        runner
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|argv| argv.iter().any(|token| token == "cancel"))
    })
    .await;
    let calls = runner.calls.lock().unwrap();
    let cancel = calls
        .iter()
        .find(|argv| argv.iter().any(|token| token == "cancel"))
        .expect("a cancel argv was recorded");
    assert!(cancel.iter().any(|token| token == "-O"), "{cancel:?}");
    let spec = format!("127.0.0.1:{}:127.0.0.1:5432", local_port("pg"));
    assert!(cancel.contains(&spec), "{cancel:?}");
    assert_eq!(cancel.last().unwrap(), "server");
}

#[tokio::test]
async fn open_with_an_unreachable_port_host_fails_with_a_typed_error() {
    let daemon = daemon_with_runner(vec![], port_config(), recording(true)).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("/home/p/x".to_string()),
            cmd: vec!["nvim".to_string()],
            attach: false,
            mode: None,
            reopen: false,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected an error, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::UnreachableHost);
    assert!(error.message.contains("pg"), "{}", error.message);
    assert!(error.message.contains("server"), "{}", error.message);
    assert!(
        daemon.sessions.launches.lock().unwrap().is_empty(),
        "nothing was launched"
    );
    assert_eq!(
        daemon.port_forwards.claim_count(),
        0,
        "the failed claim is rolled back"
    );
}

#[tokio::test]
async fn den_port_op_replies_with_the_local_endpoint() {
    let runner = recording(false);
    let daemon = daemon_with_runner(vec![], Config::default(), runner.clone()).await;
    let reply = ask(
        &daemon,
        Request::Port {
            target: "server:5432".to_string(),
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    let expected = format!("127.0.0.1:{}", local_port("server:5432"));
    assert_eq!(value["local"].as_str().unwrap(), expected);
    {
        let calls = runner.calls.lock().unwrap();
        assert_eq!(
            forward_creates(&calls),
            1,
            "the one-off forward was created: {calls:?}"
        );
    }
    let reply = ask(
        &daemon,
        Request::Port {
            target: "bogus".to_string(),
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected an error, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::InvalidArgument);
}
