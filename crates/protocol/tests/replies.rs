use den_protocol::reply::{
    AttachSpec, DenModeReply, MountReply, OpenRemoteWorkspaceReply, OpenReply, RemotePanelReply,
    RemoteWorkspace, SessionAttach,
};
use serde_json::Value;

fn pretty(value: &impl serde::Serialize) -> String {
    serde_json::to_string_pretty(&serde_json::to_value(value).unwrap()).unwrap()
}

#[test]
fn a_mount_reply_names_the_point_the_host_and_the_mode() {
    let reply = MountReply {
        mount_path: "/home/p/.den/mnt/x".to_string(),
        host: "desk".to_string(),
        mode: "mount".to_string(),
    };
    assert_eq!(
        pretty(&reply),
        r#"{
  "host": "desk",
  "mode": "mount",
  "path": "/home/p/.den/mnt/x"
}"#
    );
    let value = serde_json::to_value(&reply).unwrap();
    let parsed: MountReply = serde_json::from_value(value).unwrap();
    assert_eq!(parsed, reply);
    assert!(
        serde_json::from_value::<MountReply>(serde_json::json!({
            "mount_path": "/home/p/.den/mnt/x",
            "host": "desk",
            "mode": "mount"
        }))
        .is_err()
    );
}

#[test]
fn an_open_mount_reply_is_the_ssh_shape_plus_the_path() {
    let reply = OpenReply {
        session: "desk/den".to_string(),
        existing: false,
        mode: Some("mount".to_string()),
        path: Some("/home/p/.den/mnt/x".to_string()),
    };
    assert_eq!(
        pretty(&reply),
        r#"{
  "existing": false,
  "mode": "mount",
  "path": "/home/p/.den/mnt/x",
  "session": "desk/den"
}"#
    );
    let existing = OpenReply {
        path: None,
        existing: true,
        ..reply
    };
    assert_eq!(
        pretty(&existing),
        r#"{
  "existing": true,
  "mode": "mount",
  "session": "desk/den"
}"#
    );
}

#[test]
fn an_attach_spec_carries_only_what_the_tab_needs() {
    let open = AttachSpec {
        session: "abcd1234-den".to_string(),
        dir: Some("/home/p/den".to_string()),
        labels: vec!["kind=workspace".to_string()],
        argv: Vec::new(),
        env: None,
        title: Some("den".to_string()),
    };
    assert_eq!(
        pretty(&open),
        r#"{
  "argv": [],
  "dir": "/home/p/den",
  "labels": [
    "kind=workspace"
  ],
  "session": "abcd1234-den",
  "title": "den"
}"#
    );
    let ssh = AttachSpec {
        dir: None,
        title: None,
        env: Some(vec!["DEN_KIND=ssh".to_string()]),
        ..open
    };
    assert_eq!(
        pretty(&ssh),
        r#"{
  "argv": [],
  "env": [
    "DEN_KIND=ssh"
  ],
  "labels": [
    "kind=workspace"
  ],
  "session": "abcd1234-den"
}"#
    );
}

#[test]
fn a_session_attach_reply_is_the_opened_shape_with_the_tab_description() {
    let reply = SessionAttach {
        session: "ssh-desk".to_string(),
        existing: true,
        hint: None,
        attach: AttachSpec {
            session: "ssh-desk".to_string(),
            ..AttachSpec::default()
        },
    };
    assert_eq!(
        pretty(&reply),
        r#"{
  "attach": {
    "argv": [],
    "labels": [],
    "session": "ssh-desk"
  },
  "existing": true,
  "session": "ssh-desk"
}"#
    );
}

#[test]
fn a_den_mode_reply_lists_the_workspaces_to_pick_from() {
    let reply = DenModeReply {
        host: "desk".to_string(),
        mode: "den".to_string(),
        workspaces: vec![RemoteWorkspace {
            name: "abcd1234-den".to_string(),
            display: "den".to_string(),
            attached: true,
            sessions: 2,
        }],
        shell: "ssh-desk".to_string(),
    };
    assert_eq!(
        pretty(&reply),
        r#"{
  "host": "desk",
  "mode": "den",
  "shell": "ssh-desk",
  "workspaces": [
    {
      "attached": true,
      "display": "den",
      "name": "abcd1234-den",
      "sessions": 2
    }
  ]
}"#
    );
    let value = serde_json::to_value(&reply).unwrap();
    let parsed: DenModeReply = serde_json::from_value(value).unwrap();
    assert_eq!(parsed, reply);
}

#[test]
fn den_mode_reply_ignores_the_legacy_projects_key() {
    let reply: DenModeReply = serde_json::from_value(serde_json::json!({
        "host": "desk",
        "mode": "den",
        "projects": [],
        "shell": "ssh-desk"
    }))
    .unwrap();
    assert!(reply.workspaces.is_empty());
    let value = serde_json::to_value(&reply).unwrap();
    assert!(value.get("workspaces").is_some());
    assert!(value.get("projects").is_none());
}

#[test]
fn an_opened_remote_workspace_names_its_master_and_its_tabs() {
    let reply = OpenRemoteWorkspaceReply {
        session: "desk/abcd1234-den".to_string(),
        attach: den_protocol::reply::AttachArgv {
            argv: vec![
                "den".to_string(),
                "host".to_string(),
                "attach".to_string(),
                "desk".to_string(),
                "abcd1234-den".to_string(),
            ],
        },
        tabs: vec!["abcd1234-den:yazi".to_string()],
        errors: Vec::new(),
    };
    assert_eq!(
        pretty(&reply),
        r#"{
  "attach": {
    "argv": [
      "den",
      "host",
      "attach",
      "desk",
      "abcd1234-den"
    ]
  },
  "errors": [],
  "session": "desk/abcd1234-den",
  "tabs": [
    "abcd1234-den:yazi"
  ]
}"#
    );
}

#[test]
fn a_remote_panel_reply_grows_the_restored_list_only_when_it_opened_one() {
    let shown = RemotePanelReply {
        session: "desk/abcd1234-den".to_string(),
        host: "desk".to_string(),
        restored: None,
        errors: None,
    };
    assert_eq!(
        pretty(&shown),
        r#"{
  "host": "desk",
  "session": "desk/abcd1234-den"
}"#
    );
    let opened = RemotePanelReply {
        restored: Some(vec!["desk/abcd1234-den:nvim".to_string()]),
        errors: Some(Vec::new()),
        ..shown
    };
    assert_eq!(
        pretty(&opened),
        r#"{
  "errors": [],
  "host": "desk",
  "restored": [
    "desk/abcd1234-den:nvim"
  ],
  "session": "desk/abcd1234-den"
}"#
    );
}

#[test]
fn a_reply_struct_reads_back_from_its_own_bytes() {
    let reply = SessionAttach {
        session: "abcd1234-den".to_string(),
        existing: false,
        hint: Some("register the host first".to_string()),
        attach: AttachSpec {
            session: "abcd1234-den".to_string(),
            dir: Some("/home/p/den".to_string()),
            labels: vec!["kind=workspace".to_string()],
            argv: vec!["nvim".to_string()],
            env: Some(vec!["DEN_KIND=workspace".to_string()]),
            title: Some("den".to_string()),
        },
    };
    let value: Value = serde_json::to_value(&reply).unwrap();
    let parsed: SessionAttach = serde_json::from_value(value).unwrap();
    assert_eq!(parsed, reply);
}
