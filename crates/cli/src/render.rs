use crate::args::{Command, ConfigCommand};
use crate::client::print_reply;
use den_protocol::Reply;

pub(crate) fn list_kind_wire(kind: &str) -> Result<String, String> {
    match kind {
        "workspace" | "tab" | "ssh" | "other" => Ok(kind.to_string()),
        _ => Err(format!(
            "unknown kind {kind:?} (workspace, tab, ssh or other)"
        )),
    }
}

fn kind_display(kind: den_protocol::SessionKind) -> &'static str {
    match kind {
        den_protocol::SessionKind::Workspace => "workspace",
        den_protocol::SessionKind::Tab => "tab",
        den_protocol::SessionKind::Ssh => "ssh",
        den_protocol::SessionKind::Other => "other",
    }
}

pub(crate) fn view_state(info: &den_protocol::SessionInfo) -> String {
    match &info.viewed_from {
        Some(client) => format!("on {client}"),
        None if info.attached => "attached".to_string(),
        None => "detached".to_string(),
    }
}

pub(crate) fn print_command_output(command: &Command, reply: &Reply, json: bool) {
    if json || matches!(reply, Reply::Err(_)) {
        print_reply(reply, json);
        return;
    }
    let Reply::Ok(value) = reply else {
        return;
    };
    use den_protocol::reply::{
        CaptureReply, ConfigReloadReply, DirsReply, MountReply, PingReply, PortReply, RestoreReply,
        SessionFocus, SessionOpened, SessionStatus,
    };
    match command {
        Command::Mount { .. } => match serde_json::from_value::<MountReply>(value.clone()).ok() {
            Some(reply) => println!("{}", reply.mount_path),
            None => println!("{value}"),
        },
        Command::Port { .. } => match serde_json::from_value::<PortReply>(value.clone()).ok() {
            Some(reply) => println!("{}", reply.local),
            None => println!("{value}"),
        },
        Command::Config {
            command: ConfigCommand::Reload,
        } => match serde_json::from_value::<ConfigReloadReply>(value.clone()).ok() {
            Some(reply) => {
                println!("reloaded {}", reply.path);
                for note in &reply.notes {
                    eprintln!("  note: {note}");
                }
            }
            None => print_reply(reply, json),
        },
        Command::List { .. } => {
            let mut infos: Vec<den_protocol::SessionInfo> =
                serde_json::from_value(value.clone()).unwrap_or_default();
            infos.sort_by(|a, b| list_sort_key(a).cmp(&list_sort_key(b)));
            let widths = ListWidths::for_rows(&infos);
            println!("{}", list_header(widths));
            for info in &infos {
                println!("{}", list_line(info, widths));
            }
        }
        Command::Dirs { .. } => {
            let dirs = serde_json::from_value::<DirsReply>(value.clone())
                .ok()
                .map(|reply| reply.dirs);
            for dir in dirs.iter().flatten() {
                println!("{dir}");
            }
        }
        Command::Tools { .. } => {
            let tools = serde_json::from_value::<Vec<String>>(value.clone()).unwrap_or_default();
            for tool in tools {
                println!("{tool}");
            }
        }
        Command::Capture { .. } => {
            if let Ok(reply) = serde_json::from_value::<CaptureReply>(value.clone()) {
                print!("{}", reply.capture);
            }
        }
        Command::Clipboard { .. } => {}
        Command::Open { .. }
        | Command::OpenDetached { .. }
        | Command::Ssh { .. }
        | Command::Tab { .. } => {
            let Some(opened) = serde_json::from_value::<SessionOpened>(value.clone()).ok() else {
                print_reply(reply, json);
                return;
            };
            if let Some(hint) = &opened.hint {
                eprintln!("den: {hint}");
            }
            if opened.existing {
                println!("{} already open", opened.session);
            } else {
                println!("opened {}", opened.session);
            }
        }
        Command::Ping { .. } => match serde_json::from_value::<PingReply>(value.clone()).ok() {
            Some(reply) => {
                let caps = reply
                    .capabilities
                    .map(|caps| caps.names().join(", "))
                    .unwrap_or_else(|| "unknown (older den)".to_string());
                println!(
                    "protocol {} - den {} - compositor {} - caps {}{}",
                    reply.protocol_version,
                    reply.version,
                    if reply.compositor { "yes" } else { "no" },
                    if caps.is_empty() { "none" } else { &caps },
                    reply
                        .arch
                        .as_deref()
                        .map(|arch| format!(" - {arch}"))
                        .unwrap_or_default()
                )
            }
            None => print_reply(reply, json),
        },
        Command::Focus { .. } | Command::Attach { .. } => {
            match serde_json::from_value::<SessionFocus>(value.clone()).ok() {
                Some(reply) => println!("focused {}", reply.session),
                None => print_reply(reply, json),
            }
        }
        Command::Restore { .. } => match serde_json::from_value::<RestoreReply>(value.clone()).ok()
        {
            Some(reply) => {
                for name in &reply.restored {
                    println!("restored {name}");
                }
                for error in &reply.errors {
                    eprintln!("den: {error}");
                }
            }
            None => print_reply(reply, json),
        },
        Command::Status { session, .. } => {
            if session.is_none() {
                let statuses =
                    serde_json::from_value::<std::collections::BTreeMap<String, String>>(
                        value.clone(),
                    )
                    .unwrap_or_default();
                if statuses.is_empty() {
                    eprintln!("den: {NO_STATUS_HINT}");
                }
                for (name, status) in &statuses {
                    println!("{:<32} {}", name, status);
                }
            } else if let Ok(reply) = serde_json::from_value::<SessionStatus>(value.clone()) {
                match reply.status {
                    Some(status) => println!("{status}"),
                    None => eprintln!("den: {NO_STATUS_HINT}"),
                }
            } else {
                eprintln!("den: {NO_STATUS_HINT}");
            }
        }
        _ => print_reply(reply, json),
    }
}

const NO_STATUS_HINT: &str = "no status reported yet - tab sessions report one by emitting \
     OSC 9;4 progress, an OSC 9 notification or OSC 7501 (status changes only, so a tab that \
     is idle since dend started shows nothing)";

#[derive(Clone, Copy)]
struct ListWidths {
    state: usize,
    title: usize,
}

impl Default for ListWidths {
    fn default() -> Self {
        Self {
            state: 9,
            title: 24,
        }
    }
}

impl ListWidths {
    fn for_rows(infos: &[den_protocol::SessionInfo]) -> Self {
        let mut widths = Self::default();
        for info in infos {
            widths.state = widths.state.max(view_state(info).chars().count());
            widths.title = widths.title.max(info.display_name.chars().count());
        }
        widths
    }
}

fn list_header(widths: ListWidths) -> String {
    format!(
        "{:<9} {:<state_width$} {:<6} {:<title_width$} NAME",
        "KIND",
        "STATE",
        "SCREEN",
        "TITLE",
        state_width = widths.state,
        title_width = widths.title
    )
}

fn list_sort_key(info: &den_protocol::SessionInfo) -> (u8, &str, &Option<String>) {
    let rank = match info.kind {
        den_protocol::SessionKind::Tab => 0,
        den_protocol::SessionKind::Workspace => 1,
        den_protocol::SessionKind::Ssh => 2,
        den_protocol::SessionKind::Other => 3,
    };
    (rank, &info.name, &info.host)
}

fn list_line(info: &den_protocol::SessionInfo, widths: ListWidths) -> String {
    let screen = if info.remote {
        "remote"
    } else {
        match info.screen_alive {
            Some(true) => "yes",
            _ => "no",
        }
    };
    let address = if info.remote {
        match &info.host {
            Some(host) => format!("{host}/{}", info.name),
            None => info.name.clone(),
        }
    } else {
        info.name.clone()
    };
    let mode = match info.mode {
        Some(mode) => format!(" ({})", mode.as_str()),
        None => String::new(),
    };
    format!(
        "{:<9} {:<state_width$} {:<6} {:<title_width$} {}{mode}",
        kind_display(info.kind),
        view_state(info),
        screen,
        info.display_name,
        address,
        state_width = widths.state,
        title_width = widths.title
    )
}

pub(crate) fn event_line(raw: &str) -> String {
    let event: Result<den_protocol::Event, _> = serde_json::from_str(raw);
    let Ok(event) = event else {
        return raw.to_string();
    };
    let (kind, detail) = match &event {
        den_protocol::Event::Unknown => return raw.to_string(),
        den_protocol::Event::DaemonStarted { .. } => ("daemon-started", None),
        den_protocol::Event::SessionUpdated { session, .. } => {
            ("session-updated", Some(session.clone()))
        }
        den_protocol::Event::SessionEnded { session, .. } => {
            ("session-ended", Some(session.clone()))
        }
        den_protocol::Event::ScreenOpened { session, .. } => {
            ("screen-opened", Some(session.clone()))
        }
        den_protocol::Event::ScreenClosed { session, .. } => {
            ("screen-closed", Some(session.clone()))
        }
        den_protocol::Event::FocusChanged { session, .. } => ("focus-changed", session.clone()),
        den_protocol::Event::StatusChanged {
            session, status, ..
        } => ("status-changed", Some(format!("{session} {status}"))),
        den_protocol::Event::Notification { session, body, .. } => {
            ("notification", Some(format!("{session} {body}")))
        }
        den_protocol::Event::Gap {
            last_contiguous, ..
        } => (
            "gap",
            Some(format!(
                "resync via `den list`; you have through {last_contiguous}"
            )),
        ),
    };
    match detail {
        Some(detail) => format!("{:>6}  {kind:<16} {detail}", event.seq()),
        None => format!("{:>6}  {kind}", event.seq()),
    }
}

#[cfg(test)]
mod tests {
    use super::{ListWidths, event_line, list_header, list_line, list_sort_key};

    fn info(name: &str, host: Option<&str>) -> den_protocol::SessionInfo {
        info_with_remote(name, host, host.is_some())
    }

    fn info_with_remote(
        name: &str,
        host: Option<&str>,
        remote: bool,
    ) -> den_protocol::SessionInfo {
        den_protocol::SessionInfo {
            name: name.to_string(),
            kind: den_protocol::SessionKind::Tab,
            attached: false,
            viewed_from: None,
            created: 0,
            pid: None,
            cwd: None,
            host: host.map(str::to_string),
            remote,
            mode: None,
            display_name: "neovim".to_string(),
            workspace: None,
            screen_alive: None,
            labels: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn list_rows_carry_the_host_in_the_address_form() {
        assert!(
            list_line(&info("abcd1234-den:neovim", None), ListWidths::default())
                .ends_with("abcd1234-den:neovim")
        );
        let remote = list_line(
            &info("39b0b07f-den-sessions:neovim", Some("desktop")),
            ListWidths::default(),
        );
        assert!(
            remote.ends_with("desktop/39b0b07f-den-sessions:neovim"),
            "{remote}"
        );
        assert!(
            remote.starts_with("tab       detached  remote neovim"),
            "{remote}"
        );
    }

    #[test]
    fn local_row_without_host_identity_shows_local_screen_and_bare_name() {
        let mut row = info_with_remote("abcd1234-den", None, false);
        row.screen_alive = Some(true);
        let line = list_line(&row, ListWidths::default());
        assert!(line.contains(" yes "), "{line}");
        assert!(!line.contains("remote"), "{line}");
        assert!(line.ends_with("abcd1234-den"), "{line}");
    }

    #[test]
    fn local_row_with_host_identity_shows_local_screen_and_bare_name() {
        let mut row = info_with_remote("ssh-box", Some("box"), false);
        row.kind = den_protocol::SessionKind::Ssh;
        row.display_name = "box".to_string();
        let line = list_line(&row, ListWidths::default());
        assert!(!line.contains(" remote "), "{line}");
        assert!(line.ends_with(" ssh-box"), "{line}");
        assert!(!line.ends_with("box/ssh-box"), "{line}");
    }

    #[test]
    fn remote_table_row_shows_remote_screen_and_host_qualified_name() {
        let row = info_with_remote("abcd1234-den", Some("desktop"), true);
        let line = list_line(&row, ListWidths::default());
        assert!(line.contains(" remote "), "{line}");
        assert!(line.ends_with("desktop/abcd1234-den"), "{line}");
    }

    #[test]
    fn local_row_viewed_from_client_shows_on_client_state() {
        let mut row = info_with_remote("abcd1234-den:neovim", None, false);
        row.viewed_from = Some("den-android".to_string());
        row.screen_alive = Some(false);
        let line = list_line(&row, ListWidths::default());
        assert!(line.contains("on den-android"), "{line}");
        assert!(!line.contains(" remote "), "{line}");
        assert!(line.ends_with("abcd1234-den:neovim"), "{line}");
    }

    #[test]
    fn list_columns_align_for_long_states_and_titles() {
        let mut plain = info("abcd1234-den:neovim", None);
        plain.attached = true;
        plain.screen_alive = Some(true);
        plain.display_name = "nvim".to_string();
        let mut viewed = info("54ad306d-.dotfiles:neovim", None);
        viewed.attached = true;
        viewed.viewed_from = Some("den-android".to_string());
        viewed.screen_alive = Some(false);
        viewed.display_name = "a-title-that-is-longer-than-twenty-four-characters".to_string();
        let infos = vec![plain, viewed];
        let widths = ListWidths::for_rows(&infos);
        let header = list_header(widths);
        let plain_line = list_line(&infos[0], widths);
        let viewed_line = list_line(&infos[1], widths);
        let state_at = 10;
        let screen_at = state_at + widths.state + 1;
        let title_at = screen_at + 6 + 1;
        let name_at = title_at + widths.title + 1;

        assert!(header[state_at..].starts_with("STATE"));
        assert!(header[screen_at..].starts_with("SCREEN"));
        assert!(header[title_at..].starts_with("TITLE"));
        assert!(header[name_at..].starts_with("NAME"));
        assert!(plain_line[state_at..].starts_with("attached"));
        assert!(viewed_line[state_at..].starts_with("on den-android"));
        assert!(plain_line[screen_at..].starts_with("yes"));
        assert!(viewed_line[screen_at..].starts_with("no"));
        assert!(plain_line[title_at..].starts_with("nvim"));
        assert!(viewed_line[title_at..].starts_with(&infos[1].display_name));
        assert!(plain_line[name_at..].starts_with(&infos[0].name));
        assert!(viewed_line[name_at..].starts_with(&infos[1].name));
    }

    #[test]
    fn list_rows_sort_by_kind_then_name() {
        let mut tab = info("bbbb-zeta:nvim", None);
        tab.kind = den_protocol::SessionKind::Tab;
        let mut alpha = info("aaaa-alpha", None);
        alpha.kind = den_protocol::SessionKind::Workspace;
        let mut zeta = info("bbbb-zeta", None);
        zeta.kind = den_protocol::SessionKind::Workspace;
        let mut remote = info("cccc-remote", Some("panda@box"));
        remote.kind = den_protocol::SessionKind::Workspace;
        let mut infos = [zeta, tab, remote, alpha];
        infos.sort_by(|a, b| list_sort_key(a).cmp(&list_sort_key(b)));
        let names: Vec<&str> = infos.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(
            names,
            ["bbbb-zeta:nvim", "aaaa-alpha", "bbbb-zeta", "cccc-remote"]
        );
    }

    #[test]
    fn event_line_shows_unknown_events_raw() {
        let raw = r#"{"type":"future-thing","seq":9}"#;
        assert_eq!(event_line(raw), raw);
    }

    #[test]
    fn event_line_renders_kind_and_detail() {
        let raw = r#"{"type":"session-updated","seq":12,"session":"abcd1234-den"}"#;
        assert_eq!(event_line(raw), "    12  session-updated  abcd1234-den");
        let raw = r#"{"type":"gap","seq":42,"last_contiguous":41}"#;
        assert!(event_line(raw).contains("gap"));
        assert!(event_line(raw).contains("den list"));
        assert_eq!(event_line("not json"), "not json");
    }

    #[test]
    fn screen_events_keep_their_frozen_names() {
        let raw = r#"{"type":"screen-opened","seq":3,"session":"abcd1234-den"}"#;
        assert_eq!(event_line(raw), "     3  screen-opened    abcd1234-den");
        let raw = r#"{"type":"screen-closed","seq":4,"session":"abcd1234-den"}"#;
        assert_eq!(event_line(raw), "     4  screen-closed    abcd1234-den");
    }

    #[test]
    fn list_kind_words_emit_frozen_values_and_reject_legacy() {
        for kind in ["workspace", "tab", "ssh", "other"] {
            assert_eq!(super::list_kind_wire(kind).unwrap(), kind.to_string());
        }
        for kind in ["project", "tool", "unknown"] {
            assert!(super::list_kind_wire(kind).is_err(), "{kind}");
        }
    }
}
