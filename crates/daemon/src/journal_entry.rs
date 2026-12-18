use crate::token::Token;
use serde::{Deserialize, Serialize};

/// One journal line, typed. The tag renames to the historical kind strings:
/// journals written before this enum must keep replaying byte-compatible.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JournalEntry {
    LaunchRegistered {
        session: String,
        token: Token,
    },
    SessionOpened {
        session: String,
        origin: String,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        host: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        display: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        mode: Option<String>,
    },
    SessionEnded {
        session: String,
        origin: String,
    },
    ScreenBound {
        session: String,
        screen: u64,
        token: Option<Token>,
    },
    ScreenUnbound {
        session: String,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        screen: Option<u64>,
    },
    RouteDropped {
        session: String,
        route: String,
    },
    RouteBound {
        session: String,
        route: String,
    },
    ClaimPlaced {
        workspace: String,
    },
    ClaimLifted {
        workspace: String,
    },
    NextAttachRecorded {
        session: String,
        dir: Option<String>,
        argv: Vec<String>,
        labels: Vec<String>,
        env: Vec<(String, String)>,
        expires_at: u64,
    },
    NextAttachTaken {
        session: String,
    },
    WorkspaceOpened {
        host: String,
        workspace: String,
    },
    WorkspaceForgotten {
        host: String,
        workspace: String,
    },
    ViewerDetached {
        session: String,
        client: Option<String>,
        route: String,
        pid: Option<u32>,
    },
}

impl JournalEntry {
    /// The (kind, payload) pair the untyped append path renders unchanged.
    pub fn parts(&self) -> (String, serde_json::Value) {
        let value = serde_json::to_value(self).unwrap_or(serde_json::Value::Null);
        let serde_json::Value::Object(mut map) = value else {
            return (String::new(), serde_json::Value::Null);
        };
        let kind = map
            .remove("type")
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        (kind, serde_json::Value::Object(map))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_registered_matches_the_handwritten_payload() {
        let token = Token::from_hex("0b944c9c81f47971c489d3af86820d9c").unwrap();
        let entry = JournalEntry::LaunchRegistered {
            session: "abcd1234-den".to_string(),
            token,
        };
        let (kind, payload) = entry.parts();
        assert_eq!(kind, "launch_registered");
        assert_eq!(
            payload,
            serde_json::json!({"session": "abcd1234-den", "token": token})
        );
    }

    #[test]
    fn session_opened_omits_absent_optional_fields() {
        let local = JournalEntry::SessionOpened {
            session: "abcd1234-den".to_string(),
            origin: "den".to_string(),
            host: None,
            display: None,
            mode: None,
        };
        let (kind, payload) = local.parts();
        assert_eq!(kind, "session_opened");
        assert_eq!(
            payload,
            serde_json::json!({"session": "abcd1234-den", "origin": "den"})
        );

        let remote = JournalEntry::SessionOpened {
            session: "panda@den-b/abcd1234-den".to_string(),
            origin: "den".to_string(),
            host: Some("panda@den-b".to_string()),
            display: Some("den".to_string()),
            mode: Some("mount".to_string()),
        };
        let (_, payload) = remote.parts();
        assert_eq!(
            payload,
            serde_json::json!({
                "session": "panda@den-b/abcd1234-den",
                "origin": "den",
                "host": "panda@den-b",
                "display": "den",
                "mode": "mount",
            })
        );
    }

    #[test]
    fn screen_bound_keeps_a_null_token_while_unbound_omits_the_screen() {
        let bound = JournalEntry::ScreenBound {
            session: "abcd1234-den".to_string(),
            screen: 7,
            token: None,
        };
        let (kind, payload) = bound.parts();
        assert_eq!(kind, "screen_bound");
        assert_eq!(
            payload,
            serde_json::json!({"session": "abcd1234-den", "screen": 7, "token": null})
        );

        let unbound = JournalEntry::ScreenUnbound {
            session: "abcd1234-den".to_string(),
            screen: None,
        };
        let (kind, payload) = unbound.parts();
        assert_eq!(kind, "screen_unbound");
        assert_eq!(payload, serde_json::json!({"session": "abcd1234-den"}));

        let unbound_with_screen = JournalEntry::ScreenUnbound {
            session: "abcd1234-den".to_string(),
            screen: Some(7),
        };
        let (_, payload) = unbound_with_screen.parts();
        assert_eq!(
            payload,
            serde_json::json!({"session": "abcd1234-den", "screen": 7})
        );
    }

    #[test]
    fn route_and_viewer_entries_match_the_handwritten_payloads() {
        let dropped = JournalEntry::RouteDropped {
            session: "abcd1234-den".to_string(),
            route: "r1".to_string(),
        };
        let (kind, payload) = dropped.parts();
        assert_eq!(kind, "route_dropped");
        assert_eq!(
            payload,
            serde_json::json!({"session": "abcd1234-den", "route": "r1"})
        );

        let viewer = JournalEntry::ViewerDetached {
            session: "abcd1234-den".to_string(),
            client: None,
            route: "r1".to_string(),
            pid: None,
        };
        let (kind, payload) = viewer.parts();
        assert_eq!(kind, "viewer_detached");
        assert_eq!(
            payload,
            serde_json::json!({
                "session": "abcd1234-den",
                "client": null,
                "route": "r1",
                "pid": null,
            })
        );
    }

    #[test]
    fn route_book_entries_match_the_handwritten_payloads() {
        let bound = JournalEntry::RouteBound {
            session: "abcd1234-den".to_string(),
            route: "r1".to_string(),
        };
        let (kind, payload) = bound.parts();
        assert_eq!(kind, "route_bound");
        assert_eq!(
            payload,
            serde_json::json!({"session": "abcd1234-den", "route": "r1"})
        );

        let claimed = JournalEntry::ClaimPlaced {
            workspace: "proj".to_string(),
        };
        let (kind, payload) = claimed.parts();
        assert_eq!(kind, "claim_placed");
        assert_eq!(payload, serde_json::json!({"workspace": "proj"}));

        let lifted = JournalEntry::ClaimLifted {
            workspace: "proj".to_string(),
        };
        let (kind, payload) = lifted.parts();
        assert_eq!(kind, "claim_lifted");
        assert_eq!(payload, serde_json::json!({"workspace": "proj"}));

        let recorded = JournalEntry::NextAttachRecorded {
            session: "abcd1234-den".to_string(),
            dir: None,
            argv: vec!["sh".to_string()],
            labels: vec!["l".to_string()],
            env: vec![("A".to_string(), "B".to_string())],
            expires_at: 7,
        };
        let (kind, payload) = recorded.parts();
        assert_eq!(kind, "next_attach_recorded");
        assert_eq!(
            payload,
            serde_json::json!({
                "session": "abcd1234-den",
                "dir": null,
                "argv": ["sh"],
                "labels": ["l"],
                "env": [["A", "B"]],
                "expires_at": 7,
            })
        );

        let taken = JournalEntry::NextAttachTaken {
            session: "abcd1234-den".to_string(),
        };
        let (kind, payload) = taken.parts();
        assert_eq!(kind, "next_attach_taken");
        assert_eq!(payload, serde_json::json!({"session": "abcd1234-den"}));

        let opened = JournalEntry::WorkspaceOpened {
            host: "panda@den-b".to_string(),
            workspace: "proj".to_string(),
        };
        let (kind, payload) = opened.parts();
        assert_eq!(kind, "workspace_opened");
        assert_eq!(
            payload,
            serde_json::json!({"host": "panda@den-b", "workspace": "proj"})
        );

        let forgotten = JournalEntry::WorkspaceForgotten {
            host: "panda@den-b".to_string(),
            workspace: "proj".to_string(),
        };
        let (kind, payload) = forgotten.parts();
        assert_eq!(kind, "workspace_forgotten");
        assert_eq!(
            payload,
            serde_json::json!({"host": "panda@den-b", "workspace": "proj"})
        );
    }

    #[test]
    fn round_trip_preserves_every_variant() {
        let token = Token::from_hex("0b944c9c81f47971c489d3af86820d9c").unwrap();
        let entries = vec![
            JournalEntry::LaunchRegistered {
                session: "s".to_string(),
                token,
            },
            JournalEntry::SessionOpened {
                session: "s".to_string(),
                origin: "den".to_string(),
                host: Some("h".to_string()),
                display: None,
                mode: None,
            },
            JournalEntry::SessionEnded {
                session: "s".to_string(),
                origin: "observed-gone".to_string(),
            },
            JournalEntry::ScreenBound {
                session: "s".to_string(),
                screen: 3,
                token: Some(token),
            },
            JournalEntry::ScreenUnbound {
                session: "s".to_string(),
                screen: Some(3),
            },
            JournalEntry::RouteDropped {
                session: "s".to_string(),
                route: "r".to_string(),
            },
            JournalEntry::RouteBound {
                session: "s".to_string(),
                route: "r".to_string(),
            },
            JournalEntry::ClaimPlaced {
                workspace: "w".to_string(),
            },
            JournalEntry::ClaimLifted {
                workspace: "w".to_string(),
            },
            JournalEntry::NextAttachRecorded {
                session: "s".to_string(),
                dir: Some("/tmp".to_string()),
                argv: vec!["sh".to_string()],
                labels: vec![],
                env: vec![("A".to_string(), "B".to_string())],
                expires_at: 7,
            },
            JournalEntry::NextAttachTaken {
                session: "s".to_string(),
            },
            JournalEntry::WorkspaceOpened {
                host: "h".to_string(),
                workspace: "w".to_string(),
            },
            JournalEntry::WorkspaceForgotten {
                host: "h".to_string(),
                workspace: "w".to_string(),
            },
            JournalEntry::ViewerDetached {
                session: "s".to_string(),
                client: Some("c".to_string()),
                route: "r".to_string(),
                pid: Some(42),
            },
        ];
        for entry in entries {
            let value = serde_json::to_value(&entry).unwrap();
            let back: JournalEntry = serde_json::from_value(value).unwrap();
            assert_eq!(
                serde_json::to_value(&back).unwrap(),
                serde_json::to_value(&entry).unwrap()
            );
        }
    }
}
