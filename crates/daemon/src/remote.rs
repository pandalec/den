use crate::hosts::hosts_path;
use crate::sessions::{ZmxSession, parse_list, zmx_attach_argv};
use den_protocol::CaptureFormat;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteError {
    Unreachable(String),
    FingerprintMismatch(String),
    Failed(String),
}

impl RemoteError {
    pub fn message(&self) -> &str {
        match self {
            RemoteError::Unreachable(m)
            | RemoteError::FingerprintMismatch(m)
            | RemoteError::Failed(m) => m,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionInfo {
    pub linger: bool,
    pub zmx_pushed: bool,
    pub terminfo_pushed: bool,
    pub warnings: Vec<String>,
}

pub fn sh_quote(s: &str) -> String {
    if s == "~" {
        return s.to_string();
    }
    if s.starts_with("~/") {
        return format!("~{}", sh_quote(&s[1..]));
    }
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/:=@%+,".contains(&b))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub const REMOTE_ZMX: &str = "\"$(command -v zmx || echo $HOME/.local/bin/zmx)\"";

pub fn zmx_remote_command(argv: &[String]) -> String {
    let mut parts: Vec<String> = argv.iter().map(|a| sh_quote(a)).collect();
    if parts.first().is_some_and(|p| p == "zmx") {
        parts[0] = REMOTE_ZMX.to_string();
    }
    parts.join(" ")
}

pub fn ssh_cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_default()
        .join("den")
}

pub fn ssh_opts() -> Vec<String> {
    let opts = vec![
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-o".to_string(),
        "ConnectTimeout=5".to_string(),
        "-o".to_string(),
        "ControlMaster=auto".to_string(),
        "-o".to_string(),
        format!("ControlPath={}/cm-%C", ssh_cache_dir().display()),
        "-o".to_string(),
        "ControlPersist=600".to_string(),
    ];
    opts
}

pub fn ssh_remote_argv(host: &str, command: &str) -> Vec<String> {
    let mut argv = vec!["ssh".to_string()];
    argv.extend(ssh_opts());
    // End option parsing: the destination can never be read as an option.
    argv.push("--".to_string());
    argv.push(host.to_string());
    argv.push(command.to_string());
    argv
}

pub fn ssh_list_argv(host: &str) -> Vec<String> {
    ssh_remote_argv(host, &format!("{REMOTE_ZMX} list"))
}

pub fn ssh_attach_argv(
    host: &str,
    session: &str,
    labels: &[(String, String)],
    cmd: &[String],
) -> Vec<String> {
    ssh_remote_argv(
        host,
        &zmx_remote_command(&zmx_attach_argv(session, labels, cmd, false)),
    )
}

pub fn ssh_open_argv(
    host: &str,
    dir: &str,
    session: &str,
    labels: &[(String, String)],
    cmd: &[String],
) -> Vec<String> {
    ssh_remote_argv(
        host,
        &format!(
            "cd {} && exec {}",
            sh_quote(dir),
            zmx_remote_command(&zmx_attach_argv(session, labels, cmd, false))
        ),
    )
}

#[async_trait::async_trait]
pub trait Runner: Send + Sync {
    async fn run(
        &self,
        argv: &[String],
        stdin: Option<Vec<u8>>,
    ) -> Result<std::process::Output, String>;
}

pub struct ProcessRunner;

#[async_trait::async_trait]
impl Runner for ProcessRunner {
    async fn run(
        &self,
        argv: &[String],
        stdin: Option<Vec<u8>>,
    ) -> Result<std::process::Output, String> {
        let mut command = tokio::process::Command::new(&argv[0]);
        command.args(&argv[1..]);
        if stdin.is_some() {
            command.stdin(std::process::Stdio::piped());
        }
        command.stdout(std::process::Stdio::piped());
        command.stderr(std::process::Stdio::piped());
        let mut child = command.spawn().map_err(|e| e.to_string())?;
        if let Some(bytes) = stdin {
            use tokio::io::AsyncWriteExt;
            if let Some(mut handle) = child.stdin.take() {
                handle.write_all(&bytes).await.map_err(|e| e.to_string())?;
                handle.shutdown().await.map_err(|e| e.to_string())?;
            }
        }
        child.wait_with_output().await.map_err(|e| e.to_string())
    }
}

fn stdout_string(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn stderr_string(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).trim().to_string()
}

#[derive(Clone)]
pub struct SshRemotes {
    runner: Arc<dyn Runner>,
}

impl SshRemotes {
    pub fn new() -> Self {
        Self {
            runner: Arc::new(ProcessRunner),
        }
    }

    pub fn with_runner(runner: Arc<dyn Runner>) -> Self {
        Self { runner }
    }

    fn remote(&self, host: &str, command: &str) -> Vec<String> {
        ssh_remote_argv(host, command)
    }

    async fn must_succeed(
        &self,
        argv: &[String],
        stdin: Option<Vec<u8>>,
    ) -> Result<std::process::Output, RemoteError> {
        let output = self
            .runner
            .run(argv, stdin)
            .await
            .map_err(RemoteError::Unreachable)?;
        if !output.status.success() {
            return Err(RemoteError::Failed(stderr_string(&output)));
        }
        Ok(output)
    }

    pub async fn list(&self, host: &str) -> Result<Vec<ZmxSession>, RemoteError> {
        let output = self.must_succeed(&ssh_list_argv(host), None).await?;
        Ok(parse_list(&stdout_string(&output)))
    }

    pub async fn kill(&self, host: &str, names: &[String]) -> Result<(), RemoteError> {
        let command = format!(
            "{REMOTE_ZMX} kill {}",
            names
                .iter()
                .map(|n| sh_quote(n))
                .collect::<Vec<_>>()
                .join(" ")
        );
        self.must_succeed(&self.remote(host, &command), None)
            .await?;
        Ok(())
    }

    pub async fn send(&self, host: &str, session: &str, text: &str) -> Result<(), RemoteError> {
        let command = format!("{REMOTE_ZMX} send {} {}", sh_quote(session), sh_quote(text));
        self.must_succeed(&self.remote(host, &command), None)
            .await?;
        Ok(())
    }

    pub async fn capture(
        &self,
        host: &str,
        session: &str,
        screen: bool,
        format: CaptureFormat,
    ) -> Result<String, RemoteError> {
        let mut command = format!(
            "{REMOTE_ZMX} history {} {}",
            sh_quote(session),
            match format {
                CaptureFormat::Vt => "--vt",
                CaptureFormat::Html => "--html",
            }
        );
        if screen {
            command.push_str(" --screen");
        }
        let output = self
            .must_succeed(&self.remote(host, &command), None)
            .await?;
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }

    pub async fn env_var(
        &self,
        host: &str,
        session: &str,
        key: &str,
    ) -> Result<Option<String>, RemoteError> {
        let command = format!(
            "{REMOTE_ZMX} print-env {} {}",
            sh_quote(session),
            sh_quote(key)
        );
        let output = self
            .must_succeed(&self.remote(host, &command), None)
            .await?;
        let value = stdout_string(&output);
        Ok((!value.is_empty()).then_some(value))
    }

    pub async fn remote_path(&self, host: &str, path: &str) -> Result<String, RemoteError> {
        let command = format!("cd {} && pwd", sh_quote(path));
        let output = self
            .must_succeed(&self.remote(host, &command), None)
            .await?;
        Ok(stdout_string(&output))
    }

    pub async fn provision(
        &self,
        host: &str,
        fingerprint: Option<&str>,
    ) -> Result<ProvisionInfo, RemoteError> {
        let mut warnings = Vec::new();
        if let Some(confirmed) = fingerprint {
            self.verify_fingerprint(host, confirmed).await?;
        }
        self.must_succeed(&self.remote(host, "true"), None)
            .await
            .map_err(|_| RemoteError::Unreachable(format!("{host} does not answer over ssh")))?;

        let linger = match self
            .must_succeed(
                &self.remote(host, "loginctl show-user \"$USER\" --property=Linger"),
                None,
            )
            .await
        {
            Ok(output) => stdout_string(&output).contains("Linger=yes"),
            Err(_) => false,
        };
        if !linger {
            warnings.push(
                "enable-linger is off on the host: remote sessions die when the last ssh logout \
                 ends the user manager (run: loginctl enable-linger)"
                    .to_string(),
            );
        }

        let has_zmx = self
            .must_succeed(&self.remote(host, "command -v zmx"), None)
            .await
            .map(|o| !stdout_string(&o).is_empty())
            .unwrap_or(false);
        let zmx_pushed = if has_zmx {
            false
        } else {
            self.push_zmx(host).await?
        };

        let terminfo_pushed = self.push_terminfo(host, &mut warnings).await;

        Ok(ProvisionInfo {
            linger,
            zmx_pushed,
            terminfo_pushed,
            warnings,
        })
    }

    async fn verify_fingerprint(&self, host: &str, confirmed: &str) -> Result<(), RemoteError> {
        let keys = self
            .runner
            .run(
                &[
                    "ssh-keyscan".to_string(),
                    "-T".to_string(),
                    "5".to_string(),
                    "--".to_string(),
                    host.to_string(),
                ],
                None,
            )
            .await
            .map_err(|e| RemoteError::Unreachable(format!("keyscan failed: {e}")))?;
        if !keys.status.success() || keys.stdout.is_empty() {
            return Err(RemoteError::Unreachable(format!(
                "cannot scan host keys of {host}"
            )));
        }
        let fingerprints = self
            .runner
            .run(
                &["ssh-keygen".to_string(), "-lf".to_string(), "-".to_string()],
                Some(keys.stdout.clone()),
            )
            .await
            .map_err(|e| RemoteError::Unreachable(format!("fingerprint parse failed: {e}")))?;
        let found: Vec<String> = String::from_utf8_lossy(&fingerprints.stdout)
            .split_whitespace()
            .filter(|t| t.starts_with("SHA256:"))
            .map(str::to_string)
            .collect();
        if !found.iter().any(|f| f == confirmed) {
            return Err(RemoteError::FingerprintMismatch(format!(
                "host keys of {host} do not match the confirmed fingerprint {confirmed}"
            )));
        }
        Ok(())
    }

    async fn push_zmx(&self, host: &str) -> Result<bool, RemoteError> {
        let local_zmx = self
            .runner
            .run(
                &[
                    "sh".to_string(),
                    "-c".to_string(),
                    "command -v zmx".to_string(),
                ],
                None,
            )
            .await
            .map_err(|e| RemoteError::Failed(format!("local zmx not found: {e}")))?;
        let local_path = stdout_string(&local_zmx);
        if local_path.is_empty() {
            return Err(RemoteError::Failed(
                "zmx is not installed locally; nothing to push".to_string(),
            ));
        }
        let local_arch = self
            .runner
            .run(&["uname".to_string(), "-m".to_string()], None)
            .await
            .map(|o| stdout_string(&o))
            .map_err(RemoteError::Failed)?;
        let remote_arch = self
            .must_succeed(&self.remote(host, "uname -m"), None)
            .await?;
        if local_arch != stdout_string(&remote_arch) {
            return Err(RemoteError::Failed(format!(
                "arch mismatch: local {local_arch} vs {host} {} — install zmx there manually",
                stdout_string(&remote_arch)
            )));
        }
        self.must_succeed(&self.remote(host, "mkdir -p ~/.local/bin"), None)
            .await?;
        let mut scp = vec!["scp".to_string()];
        scp.extend(ssh_opts());
        scp.push("--".to_string());
        scp.push(local_path);
        scp.push(format!("{host}:~/.local/bin/zmx"));
        self.must_succeed(&scp, None).await?;
        self.must_succeed(&self.remote(host, &format!("{REMOTE_ZMX} list")), None)
            .await?;
        Ok(true)
    }

    async fn push_terminfo(&self, host: &str, warnings: &mut Vec<String>) -> bool {
        let terminfo = match self
            .runner
            .run(
                &[
                    "infocmp".to_string(),
                    "-x".to_string(),
                    "xterm-ghostty".to_string(),
                ],
                None,
            )
            .await
        {
            Ok(output) if output.status.success() => output.stdout,
            _ => {
                warnings.push("xterm-ghostty terminfo not found locally; skipped".to_string());
                return false;
            }
        };
        match self
            .must_succeed(&self.remote(host, "tic -x -"), Some(terminfo))
            .await
        {
            Ok(_) => true,
            Err(e) => {
                warnings.push(format!("terminfo push failed: {}", e.message()));
                false
            }
        }
    }
}

impl Default for SshRemotes {
    fn default() -> Self {
        Self::new()
    }
}

pub fn default_hosts_path() -> PathBuf {
    hosts_path()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sh_quote_safe_tokens_pass_through() {
        assert_eq!(sh_quote("pandale.de"), "pandale.de");
        assert_eq!(sh_quote("abcd1234-den"), "abcd1234-den");
        assert_eq!(sh_quote("/home/p/git/den"), "/home/p/git/den");
        assert_eq!(sh_quote("kind=ssh"), "kind=ssh");
    }

    #[test]
    fn sh_quote_hostile_strings_are_single_quoted() {
        assert_eq!(sh_quote("$(rm -rf)"), "'$(rm -rf)'");
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
        assert_eq!(sh_quote(""), "''");
        assert_eq!(sh_quote("`; exit"), "'`; exit'");
    }

    #[test]
    fn sh_quote_keeps_tilde_expansion() {
        assert_eq!(sh_quote("~/Git/den"), "~/Git/den");
        assert_eq!(sh_quote("~"), "~");
        assert_eq!(sh_quote("~/my projects"), "~'/my projects'");
    }

    #[test]
    fn zmx_remote_command_quotes_labels_with_spaces() {
        let argv = zmx_attach_argv(
            "abcd1234-den",
            &[
                ("kind".to_string(), "project".to_string()),
                ("dir".to_string(), "/home/p/my projects".to_string()),
            ],
            &["nvim".to_string()],
            false,
        );
        assert_eq!(
            zmx_remote_command(&argv),
            "\"$(command -v zmx || echo $HOME/.local/bin/zmx)\" attach --labels 'kind=project dir=/home/p/my projects' abcd1234-den nvim"
        );
    }

    #[test]
    fn ssh_argv_shapes() {
        let list = ssh_list_argv("pandale.de");
        assert_eq!(list[0], "ssh");
        assert!(list.contains(&"BatchMode=yes".to_string()));
        assert!(list.contains(&"ControlPersist=600".to_string()));
        assert_eq!(
            *list.last().unwrap(),
            "\"$(command -v zmx || echo $HOME/.local/bin/zmx)\" list".to_string()
        );

        let attach = ssh_attach_argv(
            "pandale.de",
            "ssh-pandale.de",
            &[("kind".to_string(), "ssh".to_string())],
            &[],
        );
        assert_eq!(attach[0], "ssh");
        assert_eq!(
            *attach.last().unwrap(),
            "\"$(command -v zmx || echo $HOME/.local/bin/zmx)\" attach --labels kind=ssh ssh-pandale.de"
                .to_string()
        );

        let open = ssh_open_argv(
            "pandale.de",
            "~/Git/den",
            "abcd1234-den",
            &[],
            &["nvim".to_string()],
        );
        assert_eq!(
            *open.last().unwrap(),
            "cd ~/Git/den && exec \"$(command -v zmx || echo $HOME/.local/bin/zmx)\" attach abcd1234-den nvim"
        );
    }

    #[test]
    fn destination_follows_end_of_options() {
        let argv = ssh_list_argv("pandale.de");
        let host_at = argv.iter().position(|a| a == "pandale.de").unwrap();
        assert_eq!(argv[host_at - 1], "--");
        assert!(argv[..host_at - 1].iter().all(|a| a != "--"));
    }

    #[test]
    fn hostile_remote_dir_is_quoted_in_open_command() {
        let open = ssh_open_argv(
            "pandale.de",
            "/srv/my projects; rm -rf",
            "abcd1234-den",
            &[],
            &["nvim".to_string()],
        );
        assert_eq!(
            *open.last().unwrap(),
            "cd '/srv/my projects; rm -rf' && exec \"$(command -v zmx || echo $HOME/.local/bin/zmx)\" attach abcd1234-den nvim"
        );
    }
}
