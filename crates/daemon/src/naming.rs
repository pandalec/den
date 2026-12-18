use den_protocol::{SessionInfo, SessionKind};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub fn slug(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// A zmx label value may only carry `[A-Za-z0-9-_.]`, and zmx refuses the whole
/// session otherwise. Everything else, the separator included, is written as
/// `_xx` (hex), so the value survives a round trip through the label.
pub fn label_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("_{byte:02x}"));
        }
    }
    out
}

/// The text behind [`label_value`], or `None` when the value was not written
/// by it.
pub fn label_text(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'_' {
            let hex = value.get(index + 1..index + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(out).ok()
}

/// What tells two machines apart in a workspace name: `/etc/machine-id`, else
/// the hostname. Read once, so a rename takes a dend restart. The same order
/// is in `ssh::remote_path_command`, which asks a host for its own key.
pub fn machine_key() -> Option<String> {
    static KEY: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    KEY.get_or_init(|| {
        read_key("/etc/machine-id")
            .or_else(|| read_key("/proc/sys/kernel/hostname"))
            .or_else(|| read_key("/etc/hostname"))
    })
    .clone()
}

fn read_key(path: &str) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.len() <= 128)
}

/// The identity of a workspace directory, the input of its hash: `~/<rest>`
/// for a directory below `home`, the absolute path for anything else, plus
/// the machine the directory lives on. Two machines never agree on a name,
/// so the same path on both cannot be confused.
pub fn dir_key_in(dir: &Path, home: Option<&Path>, machine: Option<&str>) -> String {
    let path = if let Some(home) = home.filter(|h| h.is_absolute() && h.parent().is_some())
        && let Ok(rest) = dir.strip_prefix(home)
    {
        if rest.as_os_str().is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", rest.to_string_lossy())
        }
    } else {
        dir.to_string_lossy().to_string()
    };
    match machine.map(str::trim).filter(|m| !m.is_empty()) {
        Some(machine) => format!("{machine}\0{path}"),
        None => path,
    }
}

/// The running user's home directory, from `$HOME`.
fn local_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
}

pub fn dir_hash_in(dir: &Path, home: Option<&Path>, machine: Option<&str>) -> String {
    let d = Sha256::digest(dir_key_in(dir, home, machine).as_bytes());
    d.iter().take(4).map(|b| format!("{b:02x}")).collect()
}

pub fn dir_hash(dir: &Path) -> String {
    dir_hash_in(dir, local_home().as_deref(), machine_key().as_deref())
}

pub fn argv_hash(argv: &[String]) -> String {
    let joined = argv.join("\0");
    let digest = Sha256::digest(joined.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    hex[..8].to_string()
}

/// The workspace name of `dir`, with `home` and `machine` belonging to the
/// machine the directory lives on (the remote's for a remote workspace).
pub fn project_name_in(dir: &Path, home: Option<&Path>, machine: Option<&str>) -> String {
    let base = Path::new(dir)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    format!("{}-{}", dir_hash_in(dir, home, machine), slug(&base))
}

pub fn project_name(dir: &Path) -> String {
    project_name_in(dir, local_home().as_deref(), machine_key().as_deref())
}

pub fn tool_name(project: &str, tool: &str) -> String {
    format!("{project}:{}", slug(tool))
}

/// The workspace a session's labels name, new `workspace` key first.
pub fn label_workspace(labels: &BTreeMap<String, String>) -> Option<&str> {
    labels
        .get("workspace")
        .or_else(|| labels.get("project"))
        .map(String::as_str)
}

/// The tab name a session's labels carry, new `tab` key first.
pub fn label_tab(labels: &BTreeMap<String, String>) -> Option<&str> {
    labels
        .get("tab")
        .or_else(|| labels.get("tool"))
        .map(String::as_str)
}

/// Every label with its older spelling beside it, so old and new readers
/// both see what they look for. The new spelling comes last: zmx keeps the
/// last value of a repeated key.
pub fn both_label_spellings(labels: &[(String, String)]) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(labels.len() * 2);
    for (key, value) in labels {
        out.push((key.clone(), value.clone()));
        match (key.as_str(), value.as_str()) {
            ("kind", "project") => out.push(("kind".to_string(), "workspace".to_string())),
            ("kind", "tool") => out.push(("kind".to_string(), "tab".to_string())),
            ("project", _) => out.push(("workspace".to_string(), value.clone())),
            ("tool", _) => out.push(("tab".to_string(), value.clone())),
            _ => {}
        }
    }
    out
}

/// The string form of [`both_label_spellings`], for replies that carry
/// labels as `key=value` words.
pub fn both_label_spellings_str(labels: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(labels.len() * 2);
    for label in labels {
        out.push(label.clone());
        if let Some((key, value)) = label.split_once('=') {
            match (key, value) {
                ("kind", "project") => out.push("kind=workspace".to_string()),
                ("kind", "tool") => out.push("kind=tab".to_string()),
                ("project", _) => out.push(format!("workspace={value}")),
                ("tool", _) => out.push(format!("tab={value}")),
                _ => {}
            }
        }
    }
    out
}

pub fn ssh_name(host: &str) -> String {
    format!("ssh-{}", slug(host))
}

pub fn project_of_tool(name: &str) -> Option<&str> {
    let (project, tool) = name.rsplit_once(':')?;
    (!tool.is_empty() && !project.is_empty()).then_some(project)
}

pub fn classify(name: &str, labels: &BTreeMap<String, String>, cmd: &str) -> SessionKind {
    if let Some(kind) = labels.get("kind") {
        match kind.as_str() {
            "project" | "workspace" => return SessionKind::Workspace,
            "tool" | "tab" => return SessionKind::Tab,
            "ssh" => return SessionKind::Ssh,
            _ => {}
        }
    }
    if name.starts_with("ssh-") || cmd.starts_with("ssh") {
        return SessionKind::Ssh;
    }
    if name.rsplit_once(':').is_some() {
        return SessionKind::Tab;
    }
    let bytes = name.as_bytes();
    let looks_hashed =
        bytes.len() > 9 && bytes[..8].iter().all(|b| b.is_ascii_hexdigit()) && bytes[8] == b'-';
    if looks_hashed {
        SessionKind::Workspace
    } else {
        SessionKind::Other
    }
}

pub fn program_of(cmd: &str) -> Option<String> {
    let rest = cmd.strip_prefix("den gate -- ")?;
    let program = rest.split_whitespace().next()?;
    Some(
        std::path::Path::new(program)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| program.to_string()),
    )
}

/// The human part of a workspace session name (`abcd1234-den` -> `den`).
pub fn project_display(name: &str) -> &str {
    name.split_once('-').map_or(name, |(_, display)| display)
}

/// Whether `session` belongs to workspace `project`: the workspace session
/// itself, a `workspace:tab` session, or one labeled with the workspace.
pub fn is_member(session: &crate::sessions::ZmxSession, project: &str) -> bool {
    session.name == project
        || session
            .name
            .strip_prefix(project)
            .is_some_and(|rest| rest.starts_with(':'))
        || label_workspace(&session.labels) == Some(project)
}

pub fn session_info(
    session: &crate::sessions::ZmxSession,
    screen_alive: Option<bool>,
    host: Option<String>,
) -> SessionInfo {
    let name = session.name.as_str();
    let labels = &session.labels;
    let kind = classify(name, labels, &session.cmd);
    let display = match &kind {
        SessionKind::Workspace => project_display(name).to_string(),
        SessionKind::Tab => label_tab(labels)
            .map(str::to_string)
            .or_else(|| name.rsplit_once(':').map(|(_, t)| t.to_string()))
            .unwrap_or_else(|| {
                project_of_tool(name)
                    .map(|p| project_display(p).to_string())
                    .unwrap_or_else(|| name.to_string())
            }),
        SessionKind::Ssh => labels
            .get("host")
            .cloned()
            .or_else(|| name.strip_prefix("ssh-").map(|s| s.to_string()))
            .unwrap_or_else(|| name.to_string()),
        SessionKind::Other => name.to_string(),
    };
    SessionInfo {
        name: name.to_string(),
        kind,
        attached: session.clients > 0,
        viewed_from: None,
        created: session.created,
        cwd: session.cwd.clone(),
        display_name: display,
        workspace: label_workspace(labels).map(str::to_string).or_else(|| {
            project_of_tool(name)
                .filter(|p| p.contains('-'))
                .map(|p| p.to_string())
        }),
        screen_alive,
        labels: labels.clone(),
        // A local session that works on a mounted remote directory names the
        // host it mirrors, so it is addressed like the host's own workspace.
        mode: labels.get("mode").and_then(|m| m.parse().ok()),
        host: host.or_else(|| {
            (labels.get("mode").map(String::as_str) == Some("mount"))
                .then(|| labels.get("host").cloned())
                .flatten()
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_carries_any_text_zmx_accepts() {
        for text in [
            "panda@den-b",
            "root@10.20.30.0",
            "a_b.c-d",
            "",
            "u:/x y",
            "\u{fc}n\u{ef}code",
        ] {
            let value = label_value(text);
            assert!(
                value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')),
                "{text:?} became {value:?}"
            );
            assert_eq!(label_text(&value).as_deref(), Some(text), "{value:?}");
        }
        assert_eq!(label_value("panda@den-b"), "panda_40den-b");
        assert_eq!(label_text("plain"), Some("plain".into()));
        assert_eq!(label_text("half_2"), None);
        assert_eq!(label_text("bad_zz"), None);
    }

    #[test]
    fn membership_and_display() {
        let mut tool = crate::sessions::ZmxSession {
            name: "abcd1234-den:lazygit".to_string(),
            clients: 0,
            created: 0,
            cwd: None,
            cmd: String::new(),
            args: String::new(),
            labels: Default::default(),
        };
        assert!(is_member(&tool, "abcd1234-den"));
        assert!(
            !is_member(&tool, "abcd1234-de"),
            "prefix of another workspace"
        );
        tool.name = "scratch".to_string();
        assert!(!is_member(&tool, "abcd1234-den"));
        tool.labels
            .insert("project".to_string(), "abcd1234-den".to_string());
        assert!(is_member(&tool, "abcd1234-den"), "labeled member");
        assert_eq!(project_display("abcd1234-my-proj"), "my-proj");
        assert_eq!(project_display("plain"), "plain");
    }

    #[test]
    fn workspace_name_is_stable_and_slugified() {
        let a = project_name(Path::new("/home/panda/Git/github.com/den"));
        let b = project_name(Path::new("/home/panda/Git/github.com/den"));
        assert_eq!(a, b);
        assert_eq!(a.len(), 8 + 1 + 3);
        assert!(a.ends_with("-den"));
        assert!(a[..8].bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn a_workspace_name_is_the_same_on_one_machine_whatever_its_home_is() {
        let a = project_name_in(
            Path::new("/home/alice/Git/den"),
            Some(Path::new("/home/alice")),
            Some("machine-a"),
        );
        let b = project_name_in(
            Path::new("/Users/bob/Git/den"),
            Some(Path::new("/Users/bob")),
            Some("machine-a"),
        );
        assert_eq!(a, b, "same place below a different home, same machine");
        let other = project_name_in(
            Path::new("/home/alice/Git/other"),
            Some(Path::new("/home/alice")),
            Some("machine-a"),
        );
        assert_ne!(a, other);
    }

    #[test]
    fn two_machines_never_share_a_workspace_name() {
        let home = Some(Path::new("/home/panda"));
        let dir = Path::new("/home/panda/.dotfiles");
        let laptop = project_name_in(dir, home, Some("machine-a"));
        let desktop = project_name_in(dir, home, Some("machine-b"));
        assert_ne!(laptop, desktop, "the same path on two machines collides");
        assert!(laptop.ends_with("-.dotfiles") && desktop.ends_with("-.dotfiles"));
        let keyless = project_name_in(dir, home, None);
        assert_ne!(keyless, laptop);
        assert_ne!(keyless, desktop);
    }

    #[test]
    fn workspaces_outside_home_hash_their_absolute_path() {
        let home = Some(Path::new("/home/alice"));
        let machine = Some("machine-a");
        assert_ne!(
            project_name_in(Path::new("/srv/den"), home, machine),
            project_name_in(Path::new("/opt/den"), home, machine)
        );
        assert_eq!(
            project_name_in(Path::new("/srv/den"), home, machine),
            project_name_in(Path::new("/srv/den"), None, machine)
        );
        // A sibling that merely starts with the home path is not inside it.
        assert_ne!(
            project_name_in(Path::new("/home/alice2/den"), home, machine),
            project_name_in(Path::new("/home/alice/den"), home, machine)
        );
        assert_eq!(
            dir_key_in(Path::new("/home/alice/den"), home, machine),
            "machine-a\0~/den"
        );
        assert_eq!(
            dir_key_in(Path::new("/home/alice"), home, machine),
            "machine-a\0~"
        );
        assert_eq!(
            dir_key_in(Path::new("/srv/den"), home, machine),
            "machine-a\0/srv/den"
        );
    }

    #[test]
    fn hostile_dir_names_are_neutralized() {
        let n = project_name(Path::new("/tmp/$(rm -rf); `x`"));
        for c in "$();`\\\n\0".chars() {
            assert!(!n.contains(c), "name contains hostile char {c:?}: {n}");
        }
        assert!(n.ends_with("x_"));
        assert!(n[..9].ends_with('-'));
        assert!(n[..8].bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn tab_and_ssh_names() {
        assert_eq!(
            tool_name("abcd1234-proj", "lazygit"),
            "abcd1234-proj:lazygit"
        );
        assert_eq!(ssh_name("panda@pandale.de"), "ssh-panda_pandale.de");
    }

    #[test]
    fn classify_prefers_labels() {
        let mut labels = BTreeMap::new();
        labels.insert("kind".to_string(), "ssh".to_string());
        assert_eq!(classify("whatever", &labels, ""), SessionKind::Ssh);
    }

    #[test]
    fn classify_falls_back_to_name_shape() {
        assert_eq!(
            classify("abcd1234-proj", &BTreeMap::new(), ""),
            SessionKind::Workspace
        );
        assert_eq!(
            classify("abcd1234-proj:lazygit", &BTreeMap::new(), ""),
            SessionKind::Tab
        );
        assert_eq!(
            classify("ssh-pandale.de", &BTreeMap::new(), ""),
            SessionKind::Ssh
        );
        assert_eq!(
            classify("randomname", &BTreeMap::new(), "ssh foo"),
            SessionKind::Ssh
        );
        assert_eq!(
            classify("randomname", &BTreeMap::new(), ""),
            SessionKind::Other
        );
    }

    #[test]
    fn info_groups_tabs_by_workspace_label() {
        let mut labels = BTreeMap::new();
        labels.insert("project".to_string(), "abcd1234-proj".to_string());
        labels.insert("kind".to_string(), "tool".to_string());
        let session = crate::sessions::ZmxSession {
            name: "abcd1234-proj:vibe".to_string(),
            clients: 0,
            created: 0,
            cwd: None,
            cmd: String::new(),
            args: String::new(),
            labels,
        };
        let info = session_info(&session, Some(false), None);
        assert_eq!(info.workspace.as_deref(), Some("abcd1234-proj"));
        assert_eq!(info.display_name, "vibe");
        assert!(!info.attached);
    }
}
