use den_protocol::{ClientRequest, Event, Reply, Request};
use serde_json::Value;

fn fixture(name: &str) -> Value {
    let path = format!("tests/fixtures/{name}");
    let raw = std::fs::read_to_string(&path).unwrap();
    serde_json::from_str(&raw).unwrap()
}

fn wire(value: &impl serde::Serialize) -> Value {
    serde_json::to_value(value).unwrap()
}

#[test]
fn request_focus_wire_shape_is_stable() {
    let request = Request::Focus {
        session: "abcd1234-den".to_string(),
    };
    assert_eq!(wire(&request), fixture("request-focus.json"));
    let parsed: Request = serde_json::from_value(fixture("request-focus.json")).unwrap();
    assert_eq!(parsed, request);
}

#[test]
fn request_open_wire_shape_is_stable() {
    let request = Request::Open {
        dir: Some("/home/panda/Git/github.com/den".to_string()),
        cmd: vec!["nvim".to_string()],
        attach: false,
        mode: None,
        reopen: false,
    };
    assert_eq!(wire(&request), fixture("request-open.json"));
    let parsed: Request = serde_json::from_value(fixture("request-open.json")).unwrap();
    assert_eq!(parsed, request);
}

#[test]
fn request_clipboard_wire_shape_is_stable() {
    let request = Request::Clipboard {
        mime: "image/png".to_string(),
        data: "iVBORw0KGgo=".to_string(),
    };
    assert_eq!(wire(&request), fixture("request-clipboard.json"));
    let parsed: Request = serde_json::from_value(fixture("request-clipboard.json")).unwrap();
    assert_eq!(parsed, request);
}

#[test]
fn request_ssh_wire_shape_is_stable() {
    let request = Request::Ssh {
        host: "panda@server".to_string(),
        args: vec!["-p".to_string(), "2222".to_string()],
        plain: false,
        attach: true,
    };
    assert_eq!(wire(&request), fixture("request-ssh.json"));
    let parsed: Request = serde_json::from_value(fixture("request-ssh.json")).unwrap();
    assert_eq!(parsed, request);
}

#[test]
fn client_request_clipboard_wire_shape_is_stable() {
    let request = ClientRequest::Clipboard {
        mime: "image/png".to_string(),
        data: "iVBORw0KGgo=".to_string(),
    };
    assert_eq!(wire(&request), fixture("client-request-clipboard.json"));
    let parsed: ClientRequest =
        serde_json::from_value(fixture("client-request-clipboard.json")).unwrap();
    assert_eq!(parsed, request);
}

#[test]
fn reply_err_ambiguous_wire_shape_is_stable() {
    let reply = Reply::Err(den_protocol::ApiError::ambiguous(vec![
        "aaaa1111-lazygit".to_string(),
        "bbbb2222-lazygit".to_string(),
    ]));
    assert_eq!(wire(&reply), fixture("reply-err-ambiguous.json"));
    let parsed: Reply = serde_json::from_value(fixture("reply-err-ambiguous.json")).unwrap();
    assert_eq!(parsed, reply);
}

#[test]
fn reply_ok_wire_shape_is_stable() {
    let reply = Reply::ok(serde_json::json!({ "session": "abcd1234-den" }));
    assert_eq!(wire(&reply), fixture("reply-ok.json"));
    let parsed: Reply = serde_json::from_value(fixture("reply-ok.json")).unwrap();
    assert_eq!(parsed, reply);
}

#[test]
fn event_gap_wire_shape_is_stable() {
    let event = Event::Gap {
        seq: 42,
        last_contiguous: 41,
    };
    assert_eq!(wire(&event), fixture("event-gap.json"));
    let parsed: Event = serde_json::from_value(fixture("event-gap.json")).unwrap();
    assert_eq!(parsed, event);
    assert_eq!(parsed.seq(), 42);
}

#[test]
fn request_host_add_wire_shape_is_stable() {
    let request = Request::HostAdd {
        user_at_host: "panda@pandale.de".to_string(),
        fingerprint: Some("SHA256:abcdefghijklmnopqrstuvwxyz0123456789abcdefghij".to_string()),
        zmx: None,

        take_back: None,
    };
    assert_eq!(wire(&request), fixture("request-host-add.json"));
    let parsed: Request = serde_json::from_value(fixture("request-host-add.json")).unwrap();
    assert_eq!(parsed, request);
    let bare = serde_json::from_str::<Request>(r#"{"op":"host-add","user_at_host":"pandale.de"}"#)
        .unwrap();
    assert_eq!(
        bare,
        Request::HostAdd {
            user_at_host: "pandale.de".to_string(),
            fingerprint: None,
            zmx: None,

            take_back: None,
        }
    );
}

#[test]
fn unknown_event_types_decode_instead_of_failing() {
    let raw = r#"{"type":"future-thing","seq":1,"extra":true}"#;
    let event: Event = serde_json::from_str(raw).unwrap();
    assert_eq!(event, Event::Unknown);
}

#[test]
fn unknown_error_codes_decode_instead_of_failing() {
    let raw = r#"{"err":{"code":"future-code","message":"x"}}"#;
    let reply: Reply = serde_json::from_str(raw).unwrap();
    let Reply::Err(error) = reply else {
        panic!("expected an error reply");
    };
    assert_eq!(error.code, den_protocol::ErrorCode::Unknown);
    assert_eq!(error.message, "x");
    assert_eq!(error.exit_code(), 1);
}

#[test]
fn request_routed_tab_wire_shape_is_stable() {
    let request = Request::Routed {
        from: "abcd1234-den".to_string(),
        request: Box::new(Request::Tab {
            name: "lazygit".to_string(),
            dir: Some("/home/panda/Git/github.com/den".to_string()),
            workspace: Some("abcd1234-den".to_string()),
            argv: vec![],
            env: vec![],
        }),
    };
    assert_eq!(wire(&request), fixture("request-routed-tab.json"));
    let parsed: Request = serde_json::from_value(fixture("request-routed-tab.json")).unwrap();
    assert_eq!(parsed, request);
}

#[test]
fn request_attach_session_wire_shape_is_stable() {
    let request = Request::AttachSession {
        session: "abcd1234-den:lazygit".to_string(),
        route: None,
        client: None,
    };
    assert_eq!(wire(&request), fixture("request-attach-session.json"));
    let parsed: Request = serde_json::from_value(fixture("request-attach-session.json")).unwrap();
    assert_eq!(parsed, request);
}

#[test]
fn client_request_ensure_tab_wire_shape_is_stable() {
    let request = ClientRequest::EnsureTab {
        workspace: "abcd1234-den".to_string(),
        session: "abcd1234-den:lazygit".to_string(),
    };
    assert_eq!(wire(&request), fixture("client-request-ensure-tab.json"));
    let parsed: ClientRequest =
        serde_json::from_value(fixture("client-request-ensure-tab.json")).unwrap();
    assert_eq!(parsed, request);
}

#[test]
fn client_request_status_wire_shape_is_stable() {
    let request = ClientRequest::Status {
        session: "abcd1234-den:vibe".to_string(),
        status: "blocked".to_string(),
    };
    assert_eq!(wire(&request), fixture("client-request-status.json"));
    let parsed: ClientRequest =
        serde_json::from_value(fixture("client-request-status.json")).unwrap();
    assert_eq!(parsed, request);
}

#[test]
fn client_request_notify_wire_shape_is_stable() {
    let request = ClientRequest::Notify {
        session: "abcd1234-den:vibe".to_string(),
        body: "build finished".to_string(),
    };
    assert_eq!(wire(&request), fixture("client-request-notify.json"));
    let parsed: ClientRequest =
        serde_json::from_value(fixture("client-request-notify.json")).unwrap();
    assert_eq!(parsed, request);
}

#[test]
fn event_notification_wire_shape_is_stable() {
    let event = Event::Notification {
        seq: 7,
        session: "abcd1234-den:vibe".to_string(),
        body: "build finished".to_string(),
    };
    assert_eq!(wire(&event), fixture("event-notification.json"));
    let parsed: Event = serde_json::from_value(fixture("event-notification.json")).unwrap();
    assert_eq!(parsed, event);
    assert_eq!(parsed.seq(), 7);
}

#[test]
fn a_client_request_cannot_say_anything_but_the_client_ops() {
    for op in ["list", "kill", "send", "open", "tool", "host-add", "events"] {
        let line = serde_json::json!({ "op": op, "session": "x", "project": "p" });
        assert!(
            serde_json::from_value::<ClientRequest>(line).is_err(),
            "{op} must not parse as a client request"
        );
    }
}

#[test]
fn the_mount_op_emits_mount_and_reads_mount_path() {
    let request = Request::Mount {
        target: "desk:/home/p/x".to_string(),
    };
    assert_eq!(
        wire(&request),
        serde_json::json!({ "op": "mount", "target": "desk:/home/p/x" })
    );
    let old: Request =
        serde_json::from_value(serde_json::json!({ "op": "mount-path", "target": "desk:/x" }))
            .unwrap();
    assert_eq!(
        old,
        Request::Mount {
            target: "desk:/x".to_string()
        }
    );
}

#[test]
fn the_capture_field_emits_visible_and_reads_screen() {
    let request = Request::Capture {
        session: "abcd1234-den".to_string(),
        visible: true,
        format: den_protocol::CaptureFormat::Vt,
    };
    assert_eq!(
        wire(&request),
        serde_json::json!({ "op": "capture", "session": "abcd1234-den", "visible": true, "format": "vt" })
    );
    let old: Request = serde_json::from_value(
        serde_json::json!({ "op": "capture", "session": "abcd1234-den", "screen": true }),
    )
    .unwrap();
    assert_eq!(
        old,
        Request::Capture {
            session: "abcd1234-den".to_string(),
            visible: true,
            format: den_protocol::CaptureFormat::Vt,
        }
    );
}

#[test]
fn new_spellings_read_where_old_spellings_are_emitted() {
    let tab: Request = serde_json::from_value(serde_json::json!({
        "op": "tab", "name": "nvim", "workspace": "abcd1234-den"
    }))
    .unwrap();
    assert_eq!(
        tab,
        Request::Tab {
            name: "nvim".to_string(),
            dir: None,
            workspace: Some("abcd1234-den".to_string()),
            argv: vec![],
            env: vec![],
        }
    );
    let open: ClientRequest = serde_json::from_value(serde_json::json!({
        "op": "open-workspace", "workspace": "abcd1234-den", "members": []
    }))
    .unwrap();
    assert_eq!(
        open,
        ClientRequest::OpenWorkspace {
            workspace: "abcd1234-den".to_string(),
            members: vec![],
            from: None,
        }
    );
    let event: Event = serde_json::from_value(serde_json::json!({
        "type": "screen-opened", "seq": 1, "session": "abcd1234-den"
    }))
    .unwrap();
    assert_eq!(
        event,
        Event::ScreenOpened {
            seq: 1,
            session: "abcd1234-den".to_string(),
        }
    );
    let kind: den_protocol::SessionKind =
        serde_json::from_value(serde_json::json!("workspace")).unwrap();
    assert_eq!(kind, den_protocol::SessionKind::Workspace);
    assert_eq!(
        den_protocol::SessionKind::from_wire("tab"),
        Some(den_protocol::SessionKind::Tab)
    );
    let info: den_protocol::SessionInfo = serde_json::from_value(serde_json::json!({
        "name": "abcd1234-den",
        "kind": "tool",
        "attached": true,
        "created": 1,
        "display": "den",
        "workspace": "abcd1234-den",
        "screen_alive": true
    }))
    .unwrap();
    assert_eq!(info.workspace.as_deref(), Some("abcd1234-den"));
    assert_eq!(info.screen_alive, Some(true));
}

#[test]
fn the_taken_over_error_code_keeps_its_wire_value() {
    let error = den_protocol::ApiError::new(
        den_protocol::ErrorCode::ClaimedByOther,
        "claimed by another screen",
    );
    assert_eq!(
        wire(&error),
        serde_json::json!({ "code": "taken-over", "message": "claimed by another screen" })
    );
    let parsed: den_protocol::ApiError =
        serde_json::from_value(serde_json::json!({ "code": "taken-over", "message": "x" }))
            .unwrap();
    assert_eq!(parsed.code, den_protocol::ErrorCode::ClaimedByOther);
}

#[test]
fn the_window_events_keep_their_wire_tags() {
    let opened = Event::ScreenOpened {
        seq: 1,
        session: "abcd1234-den".to_string(),
    };
    assert_eq!(
        wire(&opened),
        serde_json::json!({ "type": "window-opened", "seq": 1, "session": "abcd1234-den" })
    );
    let closed: Event = serde_json::from_value(
        serde_json::json!({ "type": "window-closed", "seq": 2, "session": "s" }),
    )
    .unwrap();
    assert_eq!(
        closed,
        Event::ScreenClosed {
            seq: 2,
            session: "s".to_string()
        }
    );
}

#[test]
fn the_session_kind_values_keep_their_wire_words() {
    assert_eq!(
        wire(&den_protocol::SessionKind::Workspace),
        serde_json::json!("project")
    );
    assert_eq!(
        wire(&den_protocol::SessionKind::Tab),
        serde_json::json!("tool")
    );
    let kind: den_protocol::SessionKind =
        serde_json::from_value(serde_json::json!("project")).unwrap();
    assert_eq!(kind, den_protocol::SessionKind::Workspace);
}
