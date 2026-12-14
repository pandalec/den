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

/// The identity of a project directory, the input of its hash: `~/<rest>`
/// for a directory below `home`, the absolute path for anything else. Two
/// machines with different home directories therefore agree on the name of
/// `~/Git/den`, which is what lets a project be found across hosts.
pub fn dir_key(dir: &Path, home: Option<&Path>) -> String {
    if let Some(home) = home.filter(|h| h.is_absolute() && h.parent().is_some())
        && let Ok(rest) = dir.strip_prefix(home)
    {
        return if rest.as_os_str().is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", rest.to_string_lossy())
        };
    }
    dir.to_string_lossy().to_string()
}

/// The running user's home directory, from `$HOME`.
fn local_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
}

pub fn dir_hash_in(dir: &Path, home: Option<&Path>) -> String {
    let d = Sha256::digest(dir_key(dir, home).as_bytes());
    d.iter().take(4).map(|b| format!("{b:02x}")).collect()
}

pub fn dir_hash(dir: &Path) -> String {
    dir_hash_in(dir, local_home().as_deref())
}

pub fn argv_hash(argv: &[String]) -> String {
    let joined = argv.join("\0");
    let digest = Sha256::digest(joined.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    hex[..8].to_string()
}

/// The project name of `dir`, with `home` the home directory of the machine
/// the directory lives on (the remote's for a remote project).
pub fn project_name_in(dir: &Path, home: Option<&Path>) -> String {
    let base = Path::new(dir)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    format!("{}-{}", dir_hash_in(dir, home), slug(&base))
}

pub fn project_name(dir: &Path) -> String {
    project_name_in(dir, local_home().as_deref())
}

pub fn tool_name(project: &str, tool: &str) -> String {
    format!("{project}:{}", slug(tool))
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
            "project" => return SessionKind::Project,
            "tool" => return SessionKind::Tool,
            "ssh" => return SessionKind::Ssh,
            _ => {}
        }
    }
    if name.starts_with("ssh-") || cmd.starts_with("ssh") {
        return SessionKind::Ssh;
    }
    if name.rsplit_once(':').is_some() {
        return SessionKind::Tool;
    }
    let bytes = name.as_bytes();
    let looks_hashed =
        bytes.len() > 9 && bytes[..8].iter().all(|b| b.is_ascii_hexdigit()) && bytes[8] == b'-';
    if looks_hashed {
        SessionKind::Project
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

/// The human part of a project session name (`abcd1234-den` -> `den`).
pub fn project_display(name: &str) -> &str {
    name.split_once('-').map_or(name, |(_, display)| display)
}

/// Whether `session` belongs to project `project`: the project session
/// itself, a `project:tool` session, or one labeled `project=<project>`.
pub fn is_member(session: &crate::sessions::ZmxSession, project: &str) -> bool {
    session.name == project
        || session
            .name
            .strip_prefix(project)
            .is_some_and(|rest| rest.starts_with(':'))
        || session.labels.get("project").map(String::as_str) == Some(project)
}

pub fn session_info(
    session: &crate::sessions::ZmxSession,
    window_alive: Option<bool>,
    host: Option<String>,
) -> SessionInfo {
    let name = session.name.as_str();
    let labels = &session.labels;
    let kind = classify(name, labels, &session.cmd);
    let display = match &kind {
        SessionKind::Project => project_display(name).to_string(),
        SessionKind::Tool => labels
            .get("tool")
            .cloned()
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
        display,
        project: labels.get("project").cloned().or_else(|| {
            project_of_tool(name)
                .filter(|p| p.contains('-'))
                .map(|p| p.to_string())
        }),
        window_alive,
        labels: labels.clone(),
        host,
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
            "prefix of another project"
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
    fn project_name_is_stable_and_slugified() {
        let a = project_name(Path::new("/home/panda/Git/github.com/den"));
        let b = project_name(Path::new("/home/panda/Git/github.com/den"));
        assert_eq!(a, b);
        assert_eq!(a.len(), 8 + 1 + 3);
        assert!(a.ends_with("-den"));
        assert!(a[..8].bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn projects_under_home_hash_the_same_on_machines_with_different_homes() {
        let a = project_name_in(
            Path::new("/home/alice/Git/den"),
            Some(Path::new("/home/alice")),
        );
        let b = project_name_in(
            Path::new("/Users/bob/Git/den"),
            Some(Path::new("/Users/bob")),
        );
        assert_eq!(a, b);
        let other = project_name_in(
            Path::new("/home/alice/Git/other"),
            Some(Path::new("/home/alice")),
        );
        assert_ne!(a, other);
    }

    #[test]
    fn projects_outside_home_hash_their_absolute_path() {
        let home = Some(Path::new("/home/alice"));
        assert_ne!(
            project_name_in(Path::new("/srv/den"), home),
            project_name_in(Path::new("/opt/den"), home)
        );
        assert_eq!(
            project_name_in(Path::new("/srv/den"), home),
            project_name_in(Path::new("/srv/den"), None)
        );
        // A sibling that merely starts with the home path is not inside it.
        assert_ne!(
            project_name_in(Path::new("/home/alice2/den"), home),
            project_name_in(Path::new("/home/alice/den"), home)
        );
        assert_eq!(dir_key(Path::new("/home/alice/den"), home), "~/den");
        assert_eq!(dir_key(Path::new("/home/alice"), home), "~");
        assert_eq!(dir_key(Path::new("/srv/den"), home), "/srv/den");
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
    fn tool_and_ssh_names() {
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
            SessionKind::Project
        );
        assert_eq!(
            classify("abcd1234-proj:lazygit", &BTreeMap::new(), ""),
            SessionKind::Tool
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
    fn info_groups_tools_by_project_label() {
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
        assert_eq!(info.project.as_deref(), Some("abcd1234-proj"));
        assert_eq!(info.display, "vibe");
        assert!(!info.attached);
    }
}
