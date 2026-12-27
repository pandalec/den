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
fn request_tools_wire_shape_is_stable() {
    let request = Request::Tools;
    assert_eq!(wire(&request), fixture("request-tools.json"));
    let parsed: Request = serde_json::from_value(fixture("request-tools.json")).unwrap();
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
fn request_open_detached_wire_shape_is_stable() {
    let request = Request::OpenDetached {
        dir: Some("/home/panda/Git/github.com/den".to_string()),
        cmd: vec!["nvim".to_string()],
    };
    assert_eq!(wire(&request), fixture("request-open-detached.json"));
    let parsed: Request = serde_json::from_value(fixture("request-open-detached.json")).unwrap();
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
fn request_open_url_wire_shape_is_stable() {
    let request = Request::OpenUrl {
        url: "https://example.com/a?b=c".to_string(),
    };
    assert_eq!(wire(&request), fixture("request-open-url.json"));
    let parsed: Request = serde_json::from_value(fixture("request-open-url.json")).unwrap();
    assert_eq!(parsed, request);
}

#[test]
fn client_request_open_url_wire_shape_is_stable() {
    let request = ClientRequest::OpenUrl {
        url: "https://example.com/a?b=c".to_string(),
    };
    assert_eq!(wire(&request), fixture("client-request-open-url.json"));
    let parsed: ClientRequest =
        serde_json::from_value(fixture("client-request-open-url.json")).unwrap();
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
fn request_attach_existing_wire_shape_is_stable() {
    let request = Request::AttachExisting {
        session: "abcd1234-den:lazygit".to_string(),
        created: 1700000050,
        pid: 1234,
        route: Some("/run/user/1000/den-client-ab12.sock".to_string()),
        client: Some("android".to_string()),
    };
    assert_eq!(wire(&request), fixture("request-attach-existing.json"));
    let parsed: Request = serde_json::from_value(fixture("request-attach-existing.json")).unwrap();
    assert_eq!(parsed, request);
}

#[test]
fn request_detach_viewer_wire_shape_is_stable() {
    let request = Request::DetachViewer {
        session: "abcd1234-den:lazygit".to_string(),
        route: "/run/user/1000/den-client-ab12.sock".to_string(),
    };
    assert_eq!(wire(&request), fixture("request-detach-viewer.json"));
    let parsed: Request = serde_json::from_value(fixture("request-detach-viewer.json")).unwrap();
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
    for op in ["list", "kill", "send", "open", "tab", "host-add", "events"] {
        let line = serde_json::json!({ "op": op, "session": "x", "workspace": "p" });
        assert!(
            serde_json::from_value::<ClientRequest>(line).is_err(),
            "{op} must not parse as a client request"
        );
    }
}

#[test]
fn the_mount_op_emits_mount_and_rejects_its_legacy_alias() {
    let request = Request::Mount {
        target: "desk:/home/p/x".to_string(),
    };
    let value = wire(&request);
    assert_eq!(
        value,
        serde_json::json!({ "op": "mount", "target": "desk:/home/p/x" })
    );
    let parsed: Request = serde_json::from_value(value).unwrap();
    assert_eq!(parsed, request);
    assert!(
        serde_json::from_value::<Request>(serde_json::json!({
            "op": "mount-path", "target": "desk:/x"
        }))
        .is_err()
    );
}

#[test]
fn the_capture_field_emits_visible() {
    let request = Request::Capture {
        session: "abcd1234-den".to_string(),
        visible: true,
        format: den_protocol::CaptureFormat::Vt,
    };
    let value = wire(&request);
    assert_eq!(
        value,
        serde_json::json!({ "op": "capture", "session": "abcd1234-den", "visible": true, "format": "vt" })
    );
    let parsed: Request = serde_json::from_value(value).unwrap();
    assert_eq!(parsed, request);
}

#[test]
fn frozen_request_names_and_fields_round_trip() {
    let cases = vec![
        (
            Request::Tab {
                name: "nvim".to_string(),
                dir: None,
                workspace: Some("abcd1234-den".to_string()),
                argv: vec![],
                env: vec![],
            },
            serde_json::json!({
                "op": "tab", "name": "nvim", "workspace": "abcd1234-den"
            }),
        ),
        (
            Request::RemoteArgv {
                host: "desk".to_string(),
                session: "desk/abcd1234-den:nvim".to_string(),
                screen: Some("screen-1".to_string()),
                pid: None,
            },
            serde_json::json!({
                "op": "remote-argv",
                "host": "desk",
                "session": "desk/abcd1234-den:nvim",
                "screen": "screen-1"
            }),
        ),
        (
            Request::OpenRemoteWorkspace {
                host: "desk".to_string(),
                workspace: "abcd1234-den".to_string(),
                screen: Some("screen-1".to_string()),
            },
            serde_json::json!({
                "op": "open-remote-workspace",
                "host": "desk",
                "workspace": "abcd1234-den",
                "screen": "screen-1"
            }),
        ),
        (
            Request::Claim {
                workspace: "abcd1234-den".to_string(),
            },
            serde_json::json!({ "op": "claim", "workspace": "abcd1234-den" }),
        ),
        (
            Request::Restore {
                workspace: Some("abcd1234-den".to_string()),
            },
            serde_json::json!({ "op": "restore", "workspace": "abcd1234-den" }),
        ),
        (
            Request::Kill {
                sessions: vec!["abcd1234-den:nvim".to_string()],
                workspace: true,
                force: false,
            },
            serde_json::json!({
                "op": "kill",
                "sessions": ["abcd1234-den:nvim"],
                "workspace": true,
                "force": false
            }),
        ),
    ];
    for (request, expected) in cases {
        assert_eq!(wire(&request), expected);
        let parsed: Request = serde_json::from_value(expected).unwrap();
        assert_eq!(parsed, request);
    }
}

#[test]
fn legacy_request_client_request_and_kind_names_are_rejected() {
    for value in [
        serde_json::json!({ "op": "tool", "name": "nvim" }),
        serde_json::json!({
            "op": "open-remote-project", "host": "desk", "workspace": "abcd1234-den"
        }),
    ] {
        assert!(serde_json::from_value::<Request>(value).is_err());
    }
    for value in [
        serde_json::json!({
            "op": "open-project", "workspace": "abcd1234-den", "members": []
        }),
        serde_json::json!({
            "op": "ensure-tab", "project": "abcd1234-den", "session": "abcd1234-den:nvim"
        }),
    ] {
        assert!(serde_json::from_value::<ClientRequest>(value).is_err());
    }
    for word in ["project", "tool"] {
        assert!(
            serde_json::from_value::<den_protocol::SessionKind>(serde_json::json!(word)).is_err()
        );
        assert_eq!(den_protocol::SessionKind::from_wire(word), None);
    }
}

#[test]
fn legacy_optional_fields_are_not_honored() {
    let tab: Request = serde_json::from_value(serde_json::json!({
        "op": "tab", "name": "nvim", "project": "abcd1234-den"
    }))
    .unwrap();
    let Request::Tab { workspace, .. } = tab else {
        panic!("wrong request variant");
    };
    assert_eq!(workspace, None);

    let capture: Request = serde_json::from_value(serde_json::json!({
        "op": "capture", "session": "abcd1234-den", "screen": true
    }))
    .unwrap();
    let Request::Capture { visible, .. } = capture else {
        panic!("wrong request variant");
    };
    assert!(!visible);

    let remote: Request = serde_json::from_value(serde_json::json!({
        "op": "remote-argv", "host": "desk", "session": "s", "surface": "old"
    }))
    .unwrap();
    let Request::RemoteArgv { screen, .. } = remote else {
        panic!("wrong request variant");
    };
    assert_eq!(screen, None);

    let info: den_protocol::SessionInfo = serde_json::from_value(serde_json::json!({
        "name": "abcd1234-den:nvim",
        "kind": "tab",
        "attached": true,
        "created": 1,
        "display": "nvim",
        "project": "abcd1234-den",
        "window_alive": true
    }))
    .unwrap();
    assert_eq!(info.workspace, None);
    assert_eq!(info.screen_alive, None);
}

#[test]
fn the_session_kind_values_and_helpers_use_frozen_words() {
    for (kind, word) in [
        (den_protocol::SessionKind::Workspace, "workspace"),
        (den_protocol::SessionKind::Tab, "tab"),
        (den_protocol::SessionKind::Ssh, "ssh"),
        (den_protocol::SessionKind::Other, "other"),
    ] {
        assert_eq!(wire(&kind), serde_json::json!(word));
        assert_eq!(kind.as_str(), word);
        assert_eq!(kind.env_str(), word);
        assert_eq!(den_protocol::SessionKind::from_wire(word), Some(kind));
        let parsed: den_protocol::SessionKind =
            serde_json::from_value(serde_json::json!(word)).unwrap();
        assert_eq!(parsed, kind);
    }
}

#[test]
fn session_info_uses_frozen_fields_and_kind_values() {
    let value = serde_json::json!({
        "name": "abcd1234-den:nvim",
        "kind": "tab",
        "attached": true,
        "created": 1,
        "display": "den",
        "workspace": "abcd1234-den",
        "screen_alive": true
    });
    let info: den_protocol::SessionInfo = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(info.kind, den_protocol::SessionKind::Tab);
    assert_eq!(info.workspace.as_deref(), Some("abcd1234-den"));
    assert_eq!(info.screen_alive, Some(true));
    assert_eq!(info.pid, None);
    assert_eq!(wire(&info), value);
}

#[test]
fn session_info_pid_is_optional_and_round_trips() {
    let value = serde_json::json!({
        "name": "abcd1234-den:nvim",
        "kind": "tab",
        "attached": true,
        "created": 1,
        "pid": 1234,
        "display": "den",
        "workspace": "abcd1234-den"
    });
    let info: den_protocol::SessionInfo = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(info.pid, Some(1234));
    assert_eq!(wire(&info), value);
}

#[test]
fn session_info_remote_defaults_false_and_skips_when_false() {
    let absent = serde_json::json!({
        "name": "abcd1234-den",
        "kind": "workspace",
        "attached": false,
        "created": 1,
        "display": "den"
    });
    let info: den_protocol::SessionInfo = serde_json::from_value(absent.clone()).unwrap();
    assert!(!info.remote, "absent remote decodes as false");
    assert_eq!(wire(&info), absent, "false remote is not serialized");

    let explicit_false = serde_json::json!({
        "name": "ssh-box",
        "kind": "ssh",
        "attached": false,
        "created": 1,
        "display": "box",
        "host": "box",
        "remote": false
    });
    let info: den_protocol::SessionInfo = serde_json::from_value(explicit_false).unwrap();
    assert!(!info.remote);
    assert_eq!(info.host.as_deref(), Some("box"));
    let serialized = wire(&info);
    assert!(
        serialized.get("remote").is_none(),
        "false remote is skipped on the wire: {serialized}"
    );

    let remote = serde_json::json!({
        "name": "abcd1234-den",
        "kind": "workspace",
        "attached": true,
        "created": 1,
        "display": "den",
        "host": "panda@box",
        "remote": true
    });
    let info: den_protocol::SessionInfo = serde_json::from_value(remote.clone()).unwrap();
    assert!(info.remote);
    assert_eq!(wire(&info), remote, "true remote round-trips");
}

#[test]
fn the_claimed_by_other_error_code_uses_its_frozen_wire_value() {
    let error = den_protocol::ApiError::new(
        den_protocol::ErrorCode::ClaimedByOther,
        "claimed by another screen",
    );
    let value = serde_json::json!({
        "code": "claimed-by-other", "message": "claimed by another screen"
    });
    assert_eq!(wire(&error), value);
    let parsed: den_protocol::ApiError = serde_json::from_value(value).unwrap();
    assert_eq!(parsed.code, den_protocol::ErrorCode::ClaimedByOther);
    let retired: den_protocol::ApiError = serde_json::from_value(serde_json::json!({
        "code": "taken-over", "message": "x"
    }))
    .unwrap();
    assert_eq!(retired.code, den_protocol::ErrorCode::Unknown);
}

#[test]
fn screen_events_use_their_frozen_wire_tags() {
    for (event, event_type) in [
        (
            Event::ScreenOpened {
                seq: 1,
                session: "abcd1234-den".to_string(),
            },
            "screen-opened",
        ),
        (
            Event::ScreenClosed {
                seq: 2,
                session: "abcd1234-den".to_string(),
            },
            "screen-closed",
        ),
    ] {
        let value = wire(&event);
        assert_eq!(value["type"], serde_json::json!(event_type));
        let parsed: Event = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, event);
    }
    for event_type in ["window-opened", "window-closed"] {
        let retired: Event = serde_json::from_value(serde_json::json!({
            "type": event_type, "seq": 1, "session": "abcd1234-den"
        }))
        .unwrap();
        assert_eq!(retired, Event::Unknown);
    }
}
