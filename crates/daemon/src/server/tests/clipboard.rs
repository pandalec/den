use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn a_tab_left_open_across_a_restart_still_carries_its_clipboard() {
    // The forwards of attached tabs are in memory only, and an upgrade
    // restarts dend while the tabs keep their ssh: their sockets are on disk,
    // so the bridge finds them again instead of staying silent.
    let daemon = remote_daemon(vec![]).await;
    let dir = crate::testutil::unique_dir("clip-forwards");
    std::fs::create_dir_all(&dir).unwrap();
    daemon.socket_dir.set(dir.clone()).unwrap();
    let tab = dir.join("clip-0123abcd-00000000000000ff.sock");
    let _live = UnixListener::bind(&tab).unwrap();
    let not_a_tab = dir.join("client-0123abcd.sock");
    let _other = UnixListener::bind(&not_a_tab).unwrap();

    let forwards = daemon.clipboard_forwards();
    assert_eq!(forwards, vec![tab.display().to_string()], "{forwards:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_image_copied_here_goes_to_the_host_the_tab_views() {
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let (sock, seen) = fake_route("clip-forward").await;
    daemon.clipboard.add_forward(sock);
    let png = image("image/png", b"\x89PNG not really");
    daemon.push_clipboard(&png).await;
    let request: Request = serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
    assert_eq!(
        request,
        Request::Clipboard {
            mime: "image/png".to_string(),
            data: crate::clipboard::encode_base64(&png.data),
        }
    );
    // The same image read again is not sent again: it is already there.
    daemon.push_clipboard(&png).await;
    assert_eq!(seen.lock().unwrap().len(), 1, "sent twice");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_image_copied_here_goes_to_every_screen_that_views_a_session() {
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let (first, first_seen) = fake_route("clip-view-1").await;
    let (second, second_seen) = fake_route("clip-view-2").await;
    daemon.bind_route("abcd1234-den:vibe", first).await;
    daemon.bind_route("abcd1234-den", second).await;
    daemon.push_clipboard(&image("image/png", b"png")).await;
    for seen in [first_seen, second_seen] {
        let lines = seen.lock().unwrap().clone();
        assert_eq!(lines.len(), 1, "{lines:?}");
        let request: den_protocol::ClientRequest = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(
            request,
            den_protocol::ClientRequest::Clipboard {
                mime: "image/png".to_string(),
                data: crate::clipboard::encode_base64(b"png"),
            }
        );
    }
}

#[tokio::test]
async fn the_clipboard_watch_feeds_the_bridge() {
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let (sock, seen) = fake_route("clip-watch").await;
    daemon.clipboard.add_forward(sock);
    Daemon::spawn_clipboard(daemon.clone());
    crate::testutil::eventually("watch started", || clipboard.feed.lock().unwrap().is_some()).await;
    clipboard
        .feed
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .send(image("image/png", b"png"))
        .unwrap();
    crate::testutil::eventually("image pushed", || !seen.lock().unwrap().is_empty()).await;
}

#[tokio::test]
async fn a_hosts_image_lands_on_this_clipboard() {
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let data = crate::clipboard::encode_base64(b"\x89PNG host side");
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::Clipboard {
                mime: "image/png".to_string(),
                data,
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    assert_eq!(
        clipboard.writes.lock().unwrap().as_slice(),
        [image("image/png", b"\x89PNG host side")]
    );
    // What was just written is not pushed back to the host that sent it.
    let (sock, seen) = fake_route("clip-echo").await;
    daemon.clipboard.add_forward(sock);
    daemon
        .push_clipboard(&image("image/png", b"\x89PNG host side"))
        .await;
    assert!(seen.lock().unwrap().is_empty(), "echoed an image back");
}

#[tokio::test]
async fn a_clipboard_request_writes_the_image_here() {
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let reply = ask(
        &daemon,
        Request::Clipboard {
            mime: "image/png".to_string(),
            data: crate::clipboard::encode_base64(b"png"),
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["bytes"], 3);
    assert_eq!(clipboard.writes.lock().unwrap().len(), 1);
    // The screen sending the same image twice must not rewrite it: the
    // second write would drop whatever was copied here in between.
    let _ = ask(
        &daemon,
        Request::Clipboard {
            mime: "image/png".to_string(),
            data: crate::clipboard::encode_base64(b"png"),
        },
    )
    .await;
    assert_eq!(clipboard.writes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_same_image_copied_again_later_is_written_again() {
    // A clip the user emptied in between must fill up again when the other
    // screen copies the very same picture once more.
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let request = Request::Clipboard {
        mime: "image/png".to_string(),
        data: crate::clipboard::encode_base64(b"png"),
    };
    assert!(matches!(ask(&daemon, request.clone()).await, Reply::Ok(_)));
    daemon.clipboard.claim_at(
        image("image/png", b"png").fingerprint(),
        std::time::Instant::now() - Duration::from_secs(3600),
    );
    assert!(matches!(ask(&daemon, request).await, Reply::Ok(_)));
    assert_eq!(clipboard.writes.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn an_image_whose_write_failed_is_taken_again() {
    // A machine without a clipboard answers with an error; the same image
    // arriving once more must be written, not skipped as "already there".
    let clipboard = Arc::new(FakeClipboard::default());
    clipboard
        .broken
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let request = Request::Clipboard {
        mime: "image/png".to_string(),
        data: crate::clipboard::encode_base64(b"png"),
    };
    assert!(matches!(ask(&daemon, request.clone()).await, Reply::Err(_)));
    clipboard
        .broken
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(matches!(ask(&daemon, request).await, Reply::Ok(_)));
    assert_eq!(clipboard.writes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_forward_of_a_closed_tab_is_forgotten() {
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let (sock, _seen) = fake_route("clip-closed").await;
    daemon.clipboard.add_forward(sock.clone());
    assert_eq!(daemon.clipboard_forwards().len(), 1);
    std::fs::remove_file(&sock).unwrap();
    assert!(daemon.clipboard_forwards().is_empty());
}

#[tokio::test]
async fn only_carried_images_are_written_to_the_clipboard() {
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let huge = vec![b'x'; crate::clipboard::MAX_IMAGE_BYTES + 1];
    for (mime, data) in [
        ("text/plain", crate::clipboard::encode_base64(b"hi")),
        (
            "image/png; rm -rf ~",
            crate::clipboard::encode_base64(b"hi"),
        ),
        ("image/png", "not base64!".to_string()),
        ("image/png", String::new()),
        ("image/png", crate::clipboard::encode_base64(&huge)),
    ] {
        let reply = ask(
            &daemon,
            Request::Clipboard {
                mime: mime.to_string(),
                data,
            },
        )
        .await;
        assert!(matches!(reply, Reply::Err(_)), "{mime} was accepted");
    }
    assert!(clipboard.writes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_turned_off_bridge_writes_nothing() {
    let clipboard = Arc::new(FakeClipboard::default());
    let mut config = Config::default();
    config.remote.clipboard = false;
    let daemon = clipboard_daemon(config, clipboard.clone()).await;
    let reply = ask(
        &daemon,
        Request::Clipboard {
            mime: "image/png".to_string(),
            data: crate::clipboard::encode_base64(b"png"),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Err(_)), "{reply:?}");
    assert!(clipboard.writes.lock().unwrap().is_empty());
}
