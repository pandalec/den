use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn a_mount_target_without_a_host_prefix_is_refused() {
    let daemon = remote_daemon(vec![]).await;
    for target in [
        "/home/p/Git/den",
        "host:",
        ":x",
        "/tmp/a:b",
        "https://example",
    ] {
        let reply = ask(
            &daemon,
            Request::Mount {
                target: target.to_string(),
            },
        )
        .await;
        let Reply::Err(error) = reply else {
            panic!("expected an error for {target:?}, got {reply:?}");
        };
        assert_eq!(error.code, ErrorCode::InvalidArgument, "{target:?}");
        assert!(
            error.message.contains("expected host:path"),
            "{target:?}: {}",
            error.message
        );
    }
}

#[tokio::test]
async fn a_valid_host_path_target_returns_a_mount_reply() {
    let command: &'static str =
        Box::leak(crate::ssh::remote_path_command("~/Git/den").into_boxed_str());
    let daemon = remote_daemon(vec![(
        command,
        ok_output("/home/p/Git/den\n/home/p\n\nhostbox\n"),
    )])
    .await;
    let point = crate::testutil::unique_dir("mount-point").join("testhost-home");
    *daemon.mount_point_override.lock().unwrap() = Some(point.clone());
    let reply = ask(
        &daemon,
        Request::Mount {
            target: "testhost:~/Git/den".to_string(),
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected a mount reply, got {reply:?}");
    };
    assert_eq!(value["host"], "testhost");
    assert_eq!(value["mode"], "mount");
    assert_eq!(value["path"], point.display().to_string());
}
