use den_protocol::CaptureFormat;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct ZmxSession {
    pub name: String,
    /// Attached clients. In the daemon's local table this excludes den's
    /// own status tail (see `Daemon::refresh_local`).
    pub clients: u32,
    pub created: u64,
    pub cwd: Option<String>,
    pub cmd: String,
    pub args: String,
    pub labels: BTreeMap<String, String>,
}

const RESERVED_KEYS: [&str; 12] = [
    "name",
    "session_name",
    "clients",
    "created",
    "cwd",
    "cmd",
    "args",
    "pid",
    "session_pid",
    "status",
    "started_in",
    "start_dir",
];

pub fn parse_list(output: &str) -> Vec<ZmxSession> {
    output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter(|line| !line.trim_start().starts_with("no sessions"))
        .filter_map(parse_line)
        .collect()
}

/// Whether `line` holds a control character other than the tab that
/// separates fields. Session names, labels and paths end up in the user's
/// terminal (`den list`, events) and in other programs' arguments; a
/// listing from a remote host is not trusted to leave escape sequences out.
fn has_control_chars(line: &str) -> bool {
    line.chars().any(|c| c.is_control() && c != '\t')
}

/// A ghostty surface id as reported by a session's environment: it becomes
/// an argument of a local `ghostty` command, so only plain tokens pass.
pub fn is_surface_id(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

fn parse_line(line: &str) -> Option<ZmxSession> {
    if has_control_chars(line) {
        return None;
    }
    let line = line
        .strip_prefix("→ ")
        .or_else(|| line.strip_prefix("→\t"))
        .unwrap_or(line);
    let line = strip_to_first_field(line)?;
    let fields: Vec<(&str, &str)> = line.split('\t').filter_map(split_field).collect();

    let get = |key: &str| fields.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);

    let name = get("name").or_else(|| get("session_name"))?;
    if get("status") == Some("unreachable") {
        return None;
    }

    let labels = fields
        .iter()
        .filter(|(k, _)| !RESERVED_KEYS.contains(k))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();

    Some(ZmxSession {
        name: name.to_string(),
        clients: get("clients").and_then(|v| v.parse().ok()).unwrap_or(0),
        created: get("created").and_then(|v| v.parse().ok()).unwrap_or(0),
        cwd: get("cwd").filter(|v| !v.is_empty()).map(str::to_string),
        cmd: get("cmd").unwrap_or_default().to_string(),
        args: get("args").unwrap_or_default().to_string(),
        labels,
    })
}

fn strip_to_first_field(line: &str) -> Option<&str> {
    for prefix in ["name=", "session_name="] {
        if line.starts_with(prefix) {
            return Some(line);
        }
    }
    line.find("name=")
        .or_else(|| line.find("session_name="))
        .map(|i| &line[i..])
}

fn split_field(field: &str) -> Option<(&str, &str)> {
    let (k, v) = field.split_once('=')?;
    (!k.is_empty()).then_some((k, v))
}

/// Why a zmx (or terminal launch) command failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SessionError {
    /// The command could not run: missing binary, timeout, I/O.
    #[error("{0}")]
    Run(String),
    /// The command ran and exited unsuccessfully.
    #[error("`{command}` failed ({status}){}", detail(.stderr))]
    Failed {
        command: String,
        status: String,
        stderr: String,
    },
}

fn detail(stderr: &str) -> String {
    let stderr = stderr.trim();
    if stderr.is_empty() {
        String::new()
    } else {
        format!(": {stderr}")
    }
}

impl SessionError {
    /// `Failed` for an unsuccessful `output` of `argv`.
    fn failed(argv: &[String], output: &std::process::Output) -> Self {
        // Name the program and subcommand, not every argument (send text,
        // long attach command lines).
        let command = argv.iter().take(2).cloned().collect::<Vec<_>>().join(" ");
        SessionError::Failed {
            command,
            status: output.status.to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }
}

#[async_trait::async_trait]
pub trait Sessions: Send + Sync {
    async fn list(&self) -> Result<Vec<ZmxSession>, SessionError>;
    async fn env_var(&self, session: &str, key: &str) -> Result<Option<String>, SessionError>;
    async fn kill(&self, names: &[String]) -> Result<(), SessionError>;
    async fn send(&self, session: &str, text: &str) -> Result<(), SessionError>;
    async fn capture(
        &self,
        session: &str,
        screen: bool,
        format: CaptureFormat,
    ) -> Result<String, SessionError>;
    async fn launch(
        &self,
        title: &str,
        dir: Option<&std::path::Path>,
        env: &[(String, String)],
        argv: &[String],
    ) -> Result<(), SessionError>;
}

pub fn local_path_from_cwd(uri: &str, hostname: &str) -> Option<std::path::PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    if let Some(path) = rest.strip_prefix('/') {
        return Some(std::path::PathBuf::from(format!("/{path}")));
    }
    let (host, path) = rest.split_once('/')?;
    (host.is_empty() || host == hostname).then(|| std::path::PathBuf::from(format!("/{path}")))
}

pub fn table_cwd_path(session: &ZmxSession) -> Option<std::path::PathBuf> {
    static HOSTNAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let hostname = HOSTNAME.get_or_init(|| {
        std::fs::read_to_string("/proc/sys/kernel/hostname")
            .unwrap_or_default()
            .trim()
            .to_string()
    });
    local_path_from_cwd(session.cwd.as_deref()?, hostname)
}

pub fn labels_string(labels: &[(String, String)]) -> Option<String> {
    (!labels.is_empty()).then(|| {
        labels
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(" ")
    })
}

pub fn zmx_attach_argv(
    name: &str,
    labels: &[(String, String)],
    argv: &[String],
    gate: bool,
) -> Vec<String> {
    let mut out = vec!["zmx".to_string(), "attach".to_string()];
    if let Some(labels) = labels_string(labels) {
        out.push("--labels".to_string());
        out.push(labels);
    }
    out.push(name.to_string());
    if gate && !argv.is_empty() {
        out.extend(["den".to_string(), "gate".to_string(), "--".to_string()]);
    }
    out.extend(argv.iter().cloned());
    out
}

pub fn ensure_socket_parents(argv: &[String]) {
    for arg in argv {
        let Some(parent) = std::path::Path::new(arg).parent() else {
            continue;
        };
        if arg.ends_with(".sock") && !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).ok();
        }
    }
}

pub fn ghostty_tab_argv(surface_id: &str, title: Option<&str>, command: &[String]) -> Vec<String> {
    let mut out = vec![
        "ghostty".to_string(),
        "+new-tab".to_string(),
        format!("--surface-id={surface_id}"),
    ];
    if let Some(title) = title {
        out.push(format!("--title={title}"));
    }
    out.push("-e".to_string());
    out.extend(command.iter().cloned());
    out
}

pub fn ghostty_argv(
    title: Option<&str>,
    dir: Option<&std::path::Path>,
    command: &[String],
) -> Vec<String> {
    let mut out = vec!["ghostty".to_string(), "+new-window".to_string()];
    if let Some(title) = title {
        out.push(format!("--title={title}"));
    }
    if let Some(dir) = dir {
        out.push(format!("--working-directory={}", dir.display()));
    }
    out.push("-e".to_string());
    out.extend(command.iter().cloned());
    out
}

pub struct ZmxSessions;

impl ZmxSessions {
    /// Runs `argv`; a non-zero exit is an error carrying zmx's stderr.
    async fn run(&self, argv: &[String]) -> Result<std::process::Output, SessionError> {
        let command = crate::process::command(argv).map_err(SessionError::Run)?;
        let output = crate::process::output(command, None, crate::process::LOCAL_TIMEOUT)
            .await
            .map_err(SessionError::Run)?;
        if !output.status.success() {
            return Err(SessionError::failed(argv, &output));
        }
        Ok(output)
    }
}

#[async_trait::async_trait]
impl Sessions for ZmxSessions {
    async fn list(&self) -> Result<Vec<ZmxSession>, SessionError> {
        let output = self.run(&["zmx".into(), "list".into()]).await?;
        Ok(parse_list(&String::from_utf8_lossy(&output.stdout)))
    }

    async fn env_var(&self, session: &str, key: &str) -> Result<Option<String>, SessionError> {
        let output = self
            .run(&[
                "zmx".to_string(),
                "print-env".to_string(),
                session.to_string(),
                key.to_string(),
            ])
            .await?;
        let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok((!value.is_empty()).then_some(value))
    }

    async fn kill(&self, names: &[String]) -> Result<(), SessionError> {
        let mut argv = vec!["zmx".to_string(), "kill".to_string()];
        argv.extend(names.iter().cloned());
        self.run(&argv).await?;
        Ok(())
    }

    async fn send(&self, session: &str, text: &str) -> Result<(), SessionError> {
        self.run(&[
            "zmx".to_string(),
            "send".to_string(),
            session.to_string(),
            text.to_string(),
        ])
        .await?;
        Ok(())
    }

    async fn capture(
        &self,
        session: &str,
        screen: bool,
        format: CaptureFormat,
    ) -> Result<String, SessionError> {
        let mut argv = vec![
            "zmx".to_string(),
            "history".to_string(),
            session.to_string(),
        ];
        argv.push(match format {
            CaptureFormat::Vt => "--vt".to_string(),
            CaptureFormat::Html => "--html".to_string(),
        });
        if screen {
            argv.push("--screen".to_string());
        }
        let output = self.run(&argv).await?;
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }

    async fn launch(
        &self,
        _title: &str,
        dir: Option<&std::path::Path>,
        env: &[(String, String)],
        argv: &[String],
    ) -> Result<(), SessionError> {
        let mut command = crate::process::command(argv).map_err(SessionError::Run)?;
        command
            .envs(env.iter().cloned())
            .env_remove("ZMX_SESSION")
            .env_remove("GHOSTTY_SURFACE_ID")
            .current_dir(dir.unwrap_or(std::path::Path::new("/")));
        let output = crate::process::output(command, None, crate::process::LAUNCH_TIMEOUT)
            .await
            .map_err(SessionError::Run)?;
        if !output.status.success() {
            return Err(SessionError::failed(argv, &output));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_commands_name_the_command_and_the_reason() {
        use std::os::unix::process::ExitStatusExt;
        let output = std::process::Output {
            status: std::process::ExitStatus::from_raw(1 << 8),
            stdout: Vec::new(),
            stderr: b"error: session not found\n".to_vec(),
        };
        let argv = ["zmx", "kill", "abcd1234-den"].map(String::from);
        assert_eq!(
            SessionError::failed(&argv, &output).to_string(),
            "`zmx kill` failed (exit status: 1): error: session not found"
        );
        let silent = std::process::Output {
            stderr: Vec::new(),
            ..output
        };
        assert_eq!(
            SessionError::failed(&argv, &silent).to_string(),
            "`zmx kill` failed (exit status: 1)"
        );
    }

    const SAMPLE: &str = "\
→ name=abcd1234-den\tclients=2\tcreated=1700000000\tcwd=file:///home/panda/Git/github.com/den\tcmd=nvim\targs=\towner=panda\tkind=project\tdir=/home/panda/Git/github.com/den
name=abcd1234-den:vibe\tclients=0\tcreated=1700000050\tcwd=file:///home/panda/Git/github.com/den\tcmd=zmx\targs=\towner=panda\tkind=tool\tproject=abcd1234-den
name=ssh-pandale.de\tclients=1\tcreated=1700000100\tcwd=file:///home/panda\tcmd=ssh\targs=pandale.de
name=randomsession\tclients=0\tcreated=1700000200\tcwd=file:///tmp
";

    #[test]
    fn local_path_from_cwd_handles_zmx_uris() {
        assert_eq!(
            local_path_from_cwd("file://pndpc/tmp/den-e2e", "pndpc"),
            Some(std::path::PathBuf::from("/tmp/den-e2e"))
        );
        assert_eq!(
            local_path_from_cwd("file:///tmp/den-e2e", "pndpc"),
            Some(std::path::PathBuf::from("/tmp/den-e2e"))
        );
        assert_eq!(
            local_path_from_cwd("file://otherhost/tmp/x", "pndpc"),
            None,
            "a foreign host is not a local path"
        );
        assert_eq!(local_path_from_cwd("file://onlyhost", "pndpc"), None);
        assert_eq!(local_path_from_cwd("/tmp/plain", "pndpc"), None);
    }

    #[test]
    fn parses_core_fields_and_labels() {
        let sessions = parse_list(SAMPLE);
        assert_eq!(sessions.len(), 4);

        let project = &sessions[0];
        assert_eq!(project.name, "abcd1234-den");
        assert_eq!(project.clients, 2);
        assert_eq!(project.created, 1700000000);
        assert_eq!(
            project.cwd.as_deref(),
            Some("file:///home/panda/Git/github.com/den")
        );
        assert_eq!(project.cmd, "nvim");
        assert_eq!(
            project.labels.get("kind").map(String::as_str),
            Some("project")
        );
        assert_eq!(
            project.labels.get("dir").map(String::as_str),
            Some("/home/panda/Git/github.com/den")
        );
        assert!(!project.labels.contains_key("name"));
        assert!(!project.labels.contains_key("clients"));

        let ssh = &sessions[2];
        assert_eq!(ssh.cmd, "ssh");
        assert_eq!(ssh.args, "pandale.de");
    }

    #[test]
    fn strips_current_session_arrow() {
        let sessions = parse_list(SAMPLE);
        assert_eq!(sessions[0].name, "abcd1234-den");
    }

    #[test]
    fn unknown_fields_are_labels() {
        let sessions = parse_list(SAMPLE);
        assert_eq!(sessions[3].name, "randomsession");
        assert!(sessions[3].labels.is_empty());
    }

    #[test]
    fn empty_output_and_no_sessions_line() {
        assert!(parse_list("").is_empty());
        assert!(parse_list("no sessions").is_empty());
        assert!(parse_list("\n\nno sessions\n").is_empty());
    }

    #[test]
    fn skips_unreachable_zombie_sockets() {
        let out = "name=dead\tclients=0\tcreated=1\tcwd=\tstatus=unreachable\nname=alive\tclients=0\tcreated=2\tcwd=\n";
        let sessions = parse_list(out);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].name, "alive");
    }

    #[test]
    fn accepts_key_aliases() {
        let out = "name=alias\tclients=0\tcreated=9\tstarted_in=/tmp\tsession_pid=123\n";
        let sessions = parse_list(out);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].name, "alias");
    }

    #[test]
    fn cwd_with_spaces_survives_tab_split() {
        let out =
            "name=sp\tclients=0\tcreated=1\tcwd=file:///home/panda/My Projects Folder\tcmd=fish\n";
        let sessions = parse_list(out);
        assert_eq!(
            sessions[0].cwd.as_deref(),
            Some("file:///home/panda/My Projects Folder")
        );
    }

    #[test]
    fn labels_string_joins_and_omits_when_empty() {
        let none: Vec<(String, String)> = vec![];
        assert_eq!(labels_string(&none), None);
        let labels = vec![
            ("kind".to_string(), "ssh".to_string()),
            ("host".to_string(), "pandale.de".to_string()),
        ];
        assert_eq!(
            labels_string(&labels).as_deref(),
            Some("kind=ssh host=pandale.de")
        );
    }

    #[test]
    fn ensure_socket_parents_creates_missing_parents_and_skips_non_sockets() {
        let base = crate::testutil::unique_dir("sock-test");
        let _ = std::fs::remove_dir_all(&base);
        let sock = base.join("nested").join("x.sock");
        let argv = vec![
            "nvim".to_string(),
            "--listen".to_string(),
            sock.display().to_string(),
            "/tmp/plain-arg.txt".to_string(),
        ];
        ensure_socket_parents(&argv);
        ensure_socket_parents(&argv);
        assert!(base.join("nested").exists());
        assert!(!sock.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn zmx_attach_argv_is_an_argv_array_never_a_shell_string() {
        let argv = zmx_attach_argv(
            "ssh-pandale.de",
            &[("kind".to_string(), "ssh".to_string())],
            &["ssh".to_string(), "pandale.de".to_string()],
            false,
        );
        assert_eq!(
            argv,
            vec![
                "zmx",
                "attach",
                "--labels",
                "kind=ssh",
                "ssh-pandale.de",
                "ssh",
                "pandale.de",
            ]
        );
        let hostile = zmx_attach_argv("n", &[], &["a b".to_string(), "$(x)".to_string()], true);
        assert_eq!(
            hostile,
            vec!["zmx", "attach", "n", "den", "gate", "--", "a b", "$(x)"]
        );
    }

    #[test]
    fn ghostty_argv_carries_title_and_command() {
        let title = "den:0123456789abcdef0123456789abcdef proj";
        let argv = ghostty_argv(
            Some(title),
            Some(std::path::Path::new("/home/panda/Git/github.com/den")),
            &["zmx".to_string(), "attach".to_string(), "n".to_string()],
        );
        assert_eq!(argv[0], "ghostty");
        assert_eq!(argv[1], "+new-window");
        assert_eq!(argv[2], format!("--title={title}"));
        assert_eq!(
            argv[3],
            "--working-directory=/home/panda/Git/github.com/den"
        );
        assert_eq!(argv[4], "-e");
        assert_eq!(argv[5], "zmx");
    }

    #[test]
    fn ghostty_argv_without_title_skips_the_flag() {
        let argv = ghostty_argv(None, None, &["x".to_string()]);
        assert!(!argv.iter().any(|a| a.starts_with("--title")));
    }

    #[test]
    fn ghostty_tab_argv_targets_surface() {
        let argv = ghostty_tab_argv("0x1", Some("t"), &["x".to_string()]);
        assert_eq!(argv[0], "ghostty");
        assert!(argv.contains(&"--surface-id=0x1".to_string()));
        assert!(argv.contains(&"--title=t".to_string()));
    }

    #[test]
    fn ghostty_tab_argv_without_title_skips_the_flag() {
        let argv = ghostty_tab_argv("0x1", None, &["x".to_string()]);
        assert!(!argv.iter().any(|a| a.starts_with("--title")));
    }

    #[test]
    fn lines_with_control_characters_are_dropped() {
        let out = "name=evil\x1b]52;c;x\x07\tclients=0\tcreated=1\nname=ok\tclients=0\tcreated=1\nname=cr\rx\tclients=0\tcreated=1\n";
        let sessions = parse_list(out);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].name, "ok");
    }

    #[test]
    fn surface_ids_are_plain_tokens() {
        assert!(is_surface_id("0x5581a3f0"));
        assert!(is_surface_id("abc-1_2.3"));
        for bad in ["", "a b", "x;y", "--title=x", "-x", "a\nb", &"a".repeat(65)] {
            assert!(!is_surface_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn malformed_lines_are_skipped_not_fatal() {
        let out = "garbage without any fields\n\t\t\nname=ok\tclients=0\tcreated=1\n";
        let sessions = parse_list(out);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].name, "ok");
    }
}
