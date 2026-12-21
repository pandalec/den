use den_protocol::CaptureFormat;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct ZmxSession {
    pub name: String,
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

/// Session names, labels and paths end up in the user's terminal and in other
/// programs' arguments; a remote host's listing is not trusted to omit escapes.
fn has_control_chars(line: &str) -> bool {
    line.chars().any(|c| c.is_control() && c != '\t')
}

fn parse_line(line: &str) -> Option<ZmxSession> {
    if has_control_chars(line) {
        return None;
    }
    let line = line
        .strip_prefix("\u{2192} ")
        .or_else(|| line.strip_prefix("\u{2192}\t"))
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

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Run(#[from] crate::process::ProcessError),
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
    fn failed(argv: &[String], output: &std::process::Output) -> Self {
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
        visible: bool,
        format: CaptureFormat,
    ) -> Result<String, SessionError>;
    async fn launch(
        &self,
        title: &str,
        dir: Option<&std::path::Path>,
        env: &[(String, String)],
        argv: &[String],
    ) -> Result<(), SessionError>;

    /// Fire-and-forget spawn of a long-running helper; the default no-op
    /// keeps test fakes from spawning real processes.
    async fn launch_detached(&self, argv: &[String]) -> Result<(), SessionError> {
        let _ = argv;
        Ok(())
    }

    /// Run argv and capture stdout; the default refuses so callers can tell
    /// an unverifiable probe from a real answer.
    async fn run_capture(&self, argv: &[String]) -> Result<String, SessionError> {
        let _ = argv;
        Err(SessionError::Failed {
            command: String::new(),
            status: "unsupported".to_string(),
            stderr: "this backend cannot capture command output".to_string(),
        })
    }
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
    local_path_from_cwd(session.cwd.as_deref()?, crate::env::hostname())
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
    let labels = crate::naming::both_label_spellings(labels);
    if let Some(labels) = labels_string(&labels) {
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

pub struct ZmxCli;

impl ZmxCli {
    async fn run(&self, argv: &[String]) -> Result<std::process::Output, SessionError> {
        let command = crate::process::command(argv)?;
        let output = crate::process::output(command, None, crate::process::LOCAL_TIMEOUT).await?;
        if !output.status.success() {
            return Err(SessionError::failed(argv, &output));
        }
        Ok(output)
    }
}

#[async_trait::async_trait]
impl Sessions for ZmxCli {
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
        visible: bool,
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
        if visible {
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
        let mut command = crate::process::command(argv)?;
        command
            .envs(env.iter().cloned())
            .env_remove("ZMX_SESSION")
            .env_remove(crate::terminal::current().screen_env_var())
            .current_dir(dir.unwrap_or(std::path::Path::new("/")));
        let output = crate::process::output(command, None, crate::process::LAUNCH_TIMEOUT).await?;
        if !output.status.success() {
            return Err(SessionError::failed(argv, &output));
        }
        Ok(())
    }

    async fn launch_detached(&self, argv: &[String]) -> Result<(), SessionError> {
        let program = argv.first().cloned().unwrap_or_default();
        let mut command = crate::process::command(argv)?;
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        command.spawn().map_err(|e| {
            SessionError::Run(crate::process::ProcessError::Spawn {
                program,
                message: e.to_string(),
            })
        })?;
        Ok(())
    }

    async fn run_capture(&self, argv: &[String]) -> Result<String, SessionError> {
        let output = self.run(argv).await?;
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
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
\u{2192} name=abcd1234-den\tclients=2\tcreated=1700000000\tcwd=file:///home/panda/Git/github.com/den\tcmd=nvim\targs=\towner=panda\tkind=project\tdir=/home/panda/Git/github.com/den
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

        let workspace = &sessions[0];
        assert_eq!(workspace.name, "abcd1234-den");
        assert_eq!(workspace.clients, 2);
        assert_eq!(workspace.created, 1700000000);
        assert_eq!(
            workspace.cwd.as_deref(),
            Some("file:///home/panda/Git/github.com/den")
        );
        assert_eq!(workspace.cmd, "nvim");
        assert_eq!(
            workspace.labels.get("kind").map(String::as_str),
            Some("project")
        );
        assert_eq!(
            workspace.labels.get("dir").map(String::as_str),
            Some("/home/panda/Git/github.com/den")
        );
        assert!(!workspace.labels.contains_key("name"));
        assert!(!workspace.labels.contains_key("clients"));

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
    fn lines_with_control_characters_are_dropped() {
        let out = "name=evil\x1b]52;c;x\x07\tclients=0\tcreated=1\nname=ok\tclients=0\tcreated=1\nname=cr\rx\tclients=0\tcreated=1\n";
        let sessions = parse_list(out);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].name, "ok");
    }

    #[test]
    fn malformed_lines_are_skipped_not_fatal() {
        let out = "garbage without any fields\n\t\t\nname=ok\tclients=0\tcreated=1\n";
        let sessions = parse_list(out);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].name, "ok");
    }
}
