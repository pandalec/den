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

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SessionIdentity {
    pub host: Option<String>,
    pub display: Option<String>,
    pub mode: Option<String>,
}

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

// Legacy reader for pre-slice host= labels (the label_value escrow). It mis-decodes
// literal _xx in slugged values, so it is gated on the mode=mount label the old writer set.
pub fn legacy_host(labels: &BTreeMap<String, String>) -> Option<String> {
    (labels.get("mode").map(String::as_str) == Some("mount"))
        .then(|| labels.get("host").and_then(|value| label_text(value)))
        .flatten()
}

/// `/etc/machine-id`, else the hostname, read once; `ssh::remote_path_command`
/// must ask a host in this same order or its key would not match the workspace name.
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

pub fn workspace_name_in(dir: &Path, home: Option<&Path>, machine: Option<&str>) -> String {
    let base = Path::new(dir)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    format!("{}-{}", dir_hash_in(dir, home, machine), slug(&base))
}

pub fn workspace_name(dir: &Path) -> String {
    workspace_name_in(dir, local_home().as_deref(), machine_key().as_deref())
}

pub fn tab_name(workspace: &str, tab: &str) -> String {
    format!("{workspace}:{}", slug(tab))
}

pub fn label_workspace(labels: &BTreeMap<String, String>) -> Option<&str> {
    labels
        .get("workspace")
        .or_else(|| labels.get("project"))
        .map(String::as_str)
}

pub fn label_tab(labels: &BTreeMap<String, String>) -> Option<&str> {
    labels
        .get("tab")
        .or_else(|| labels.get("tool"))
        .map(String::as_str)
}

/// Old and new spellings side by side so both readers see what they look for;
/// the new spelling comes last because zmx keeps the last value of a repeated key.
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

pub fn workspace_of_tab(name: &str) -> Option<&str> {
    let (workspace, tab) = name.rsplit_once(':')?;
    (!tab.is_empty() && !workspace.is_empty()).then_some(workspace)
}

/// D-Bus name elements must not start with a digit (hence `s`); a colon
/// whose suffix contains a slash is a port or IPv6 host, not a tool suffix.
pub fn screen_class(address: &str) -> String {
    let root = match address.rsplit_once(':') {
        Some((prefix, suffix))
            if !prefix.is_empty() && !suffix.is_empty() && !suffix.contains('/') =>
        {
            prefix
        }
        _ => address,
    };
    let digest = Sha256::digest(root.as_bytes());
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("den.s{hex}")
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

pub fn workspace_display(name: &str) -> &str {
    name.split_once('-').map_or(name, |(_, display)| display)
}

pub fn is_member(session: &crate::sessions::ZmxSession, workspace: &str) -> bool {
    session.name == workspace
        || session
            .name
            .strip_prefix(workspace)
            .is_some_and(|rest| rest.starts_with(':'))
        || label_workspace(&session.labels) == Some(workspace)
}

pub fn tab_display(
    name: &str,
    labels: &BTreeMap<String, String>,
    identity: Option<&SessionIdentity>,
) -> Option<String> {
    identity
        .and_then(|i| i.display.clone())
        .or_else(|| name.rsplit_once(':').map(|(_, t)| t.to_string()))
        .or_else(|| label_tab(labels).map(str::to_string))
}

pub fn ssh_display(name: &str, identity: Option<&SessionIdentity>) -> String {
    identity
        .and_then(|i| i.display.clone())
        .or_else(|| name.strip_prefix("ssh-").map(str::to_string))
        .unwrap_or_else(|| name.to_string())
}

pub fn observed_display(name: &str, labels: &BTreeMap<String, String>, cmd: &str) -> String {
    match classify(name, labels, cmd) {
        SessionKind::Workspace => workspace_display(name).to_string(),
        SessionKind::Tab => tab_display(name, labels, None).unwrap_or_else(|| name.to_string()),
        SessionKind::Ssh => ssh_display(name, None),
        SessionKind::Other => name.to_string(),
    }
}

pub fn mount_host(
    identities: &BTreeMap<String, SessionIdentity>,
    session: &crate::sessions::ZmxSession,
) -> Option<String> {
    if let Some(identity) = identities.get(&session.name) {
        if identity.mode.as_deref() == Some("mount") {
            return identity
                .host
                .clone()
                .or_else(|| legacy_host(&session.labels));
        }
        if identity.host.is_some() {
            return None;
        }
    }
    legacy_host(&session.labels)
}

pub fn session_info(
    session: &crate::sessions::ZmxSession,
    screen_alive: Option<bool>,
    host: Option<String>,
    identity: Option<&SessionIdentity>,
) -> SessionInfo {
    let name = session.name.as_str();
    let labels = &session.labels;
    let kind = classify(name, labels, &session.cmd);
    let display = match &kind {
        SessionKind::Workspace => workspace_display(name).to_string(),
        SessionKind::Tab => tab_display(name, labels, identity).unwrap_or_else(|| name.to_string()),
        SessionKind::Ssh => ssh_display(name, identity),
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
            workspace_of_tab(name)
                .filter(|p| p.contains('-'))
                .map(|p| p.to_string())
        }),
        screen_alive,
        labels: labels.clone(),
        mode: identity
            .and_then(|i| i.mode.clone())
            .and_then(|m| m.parse().ok())
            .or_else(|| labels.get("mode").and_then(|m| m.parse().ok())),
        host: host
            .or_else(|| identity.and_then(|i| i.host.clone()))
            .or_else(|| legacy_host(labels)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(workspace_display("abcd1234-my-proj"), "my-proj");
        assert_eq!(workspace_display("plain"), "plain");
    }

    #[test]
    fn workspace_name_is_stable_and_slugified() {
        let a = workspace_name(Path::new("/home/panda/Git/github.com/den"));
        let b = workspace_name(Path::new("/home/panda/Git/github.com/den"));
        assert_eq!(a, b);
        assert_eq!(a.len(), 8 + 1 + 3);
        assert!(a.ends_with("-den"));
        assert!(a[..8].bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn a_workspace_name_is_the_same_on_one_machine_whatever_its_home_is() {
        let a = workspace_name_in(
            Path::new("/home/alice/Git/den"),
            Some(Path::new("/home/alice")),
            Some("machine-a"),
        );
        let b = workspace_name_in(
            Path::new("/Users/bob/Git/den"),
            Some(Path::new("/Users/bob")),
            Some("machine-a"),
        );
        assert_eq!(a, b, "same place below a different home, same machine");
        let other = workspace_name_in(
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
        let laptop = workspace_name_in(dir, home, Some("machine-a"));
        let desktop = workspace_name_in(dir, home, Some("machine-b"));
        assert_ne!(laptop, desktop, "the same path on two machines collides");
        assert!(laptop.ends_with("-.dotfiles") && desktop.ends_with("-.dotfiles"));
        let keyless = workspace_name_in(dir, home, None);
        assert_ne!(keyless, laptop);
        assert_ne!(keyless, desktop);
    }

    #[test]
    fn workspaces_outside_home_hash_their_absolute_path() {
        let home = Some(Path::new("/home/alice"));
        let machine = Some("machine-a");
        assert_ne!(
            workspace_name_in(Path::new("/srv/den"), home, machine),
            workspace_name_in(Path::new("/opt/den"), home, machine)
        );
        assert_eq!(
            workspace_name_in(Path::new("/srv/den"), home, machine),
            workspace_name_in(Path::new("/srv/den"), None, machine)
        );
        // A sibling that merely starts with the home path is not inside it.
        assert_ne!(
            workspace_name_in(Path::new("/home/alice2/den"), home, machine),
            workspace_name_in(Path::new("/home/alice/den"), home, machine)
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
        let n = workspace_name(Path::new("/tmp/$(rm -rf); `x`"));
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
            tab_name("abcd1234-proj", "lazygit"),
            "abcd1234-proj:lazygit"
        );
        assert_eq!(ssh_name("panda@pandale.de"), "ssh-panda_pandale.de");
    }

    #[test]
    fn screen_classes_are_dbus_valid_and_group_tabs_with_their_workspace() {
        let workspace = screen_class("abcd1234-proj");
        assert!(workspace.starts_with("den.s"));
        assert_eq!(workspace.len(), "den.s".len() + 12);
        assert!(workspace[5..].bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(screen_class("abcd1234-proj:lazygit"), workspace);
        assert_eq!(
            screen_class("panda@den-b/abcd1234-proj:nvim"),
            screen_class("panda@den-b/abcd1234-proj")
        );
        assert_ne!(
            screen_class("abcd1234-proj"),
            screen_class("bbbb2222-other")
        );
        assert_ne!(screen_class("host:22/proj"), screen_class("host:23/proj"));
        assert_ne!(screen_class("host:22/proj"), screen_class("host"));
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
        let info = session_info(&session, Some(false), None, None);
        assert_eq!(info.workspace.as_deref(), Some("abcd1234-proj"));
        assert_eq!(info.display_name, "vibe");
        assert!(!info.attached);
    }

    #[test]
    fn info_reads_identity_from_the_journal_not_the_labels() {
        let mut labels = BTreeMap::new();
        labels.insert("kind".to_string(), "ssh".to_string());
        labels.insert("host".to_string(), "panda_40den-b".to_string());
        let session = crate::sessions::ZmxSession {
            name: "ssh-panda_den-b".to_string(),
            clients: 1,
            created: 0,
            cwd: None,
            cmd: String::new(),
            args: String::new(),
            labels,
        };
        let identity = SessionIdentity {
            host: Some("panda@den-b".to_string()),
            display: Some("panda@den-b".to_string()),
            mode: None,
        };
        let info = session_info(&session, None, None, Some(&identity));
        assert_eq!(info.display_name, "panda@den-b");
        assert_eq!(info.host.as_deref(), Some("panda@den-b"));

        let mounted = crate::sessions::ZmxSession {
            name: "abcd1234-proj".to_string(),
            clients: 0,
            created: 0,
            cwd: None,
            cmd: String::new(),
            args: String::new(),
            labels: BTreeMap::new(),
        };
        let identity = SessionIdentity {
            host: Some("panda@den-b".to_string()),
            display: Some("proj".to_string()),
            mode: Some("mount".to_string()),
        };
        let info = session_info(&mounted, None, None, Some(&identity));
        assert_eq!(info.host.as_deref(), Some("panda@den-b"));
        assert_eq!(info.mode, Some(den_protocol::config::HostMode::Mount));

        let identities = BTreeMap::from([("abcd1234-proj".to_string(), identity)]);
        assert_eq!(
            mount_host(&identities, &mounted).as_deref(),
            Some("panda@den-b")
        );
        let other = crate::sessions::ZmxSession {
            name: "abcd1234-other".to_string(),
            clients: 0,
            created: 0,
            cwd: None,
            cmd: String::new(),
            args: String::new(),
            labels: BTreeMap::new(),
        };
        assert_eq!(mount_host(&identities, &other), None);
    }

    #[test]
    fn the_legacy_host_decoder_reads_the_old_escrow_and_not_slugged_values() {
        assert_eq!(label_text("panda_40den-b").as_deref(), Some("panda@den-b"));
        let mut mount_labels = BTreeMap::new();
        mount_labels.insert("mode".to_string(), "mount".to_string());
        mount_labels.insert("host".to_string(), "panda_40den-b".to_string());
        assert_eq!(legacy_host(&mount_labels).as_deref(), Some("panda@den-b"));

        let mut slugged = BTreeMap::new();
        slugged.insert("host".to_string(), "a_40b".to_string());
        assert_eq!(
            legacy_host(&slugged),
            None,
            "a slug-written host label without the mode=mount marker is not decoded"
        );

        let mut legacy_mount = crate::sessions::ZmxSession {
            name: "abcd1234-proj".to_string(),
            clients: 0,
            created: 0,
            cwd: None,
            cmd: String::new(),
            args: String::new(),
            labels: mount_labels,
        };
        let info = session_info(&legacy_mount, None, None, None);
        assert_eq!(
            info.host.as_deref(),
            Some("panda@den-b"),
            "a legacy mount session shows the decoded host, not the escaped label"
        );
        assert_eq!(
            mount_host(&BTreeMap::new(), &legacy_mount).as_deref(),
            Some("panda@den-b")
        );
        legacy_mount
            .labels
            .insert("mode".to_string(), "ssh".to_string());
        assert_eq!(
            mount_host(&BTreeMap::new(), &legacy_mount),
            None,
            "the legacy fallback only applies to the mode=mount escrow"
        );
    }
}
