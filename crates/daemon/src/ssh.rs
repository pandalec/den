use crate::sessions::{ZmxSession, parse_list, zmx_attach_argv};
pub use crate::ssh_forward::{
    ClipboardForward, RouteForward, remote_tab_command, ssh_open_tab_argv, ssh_tab_argv,
};
pub use crate::ssh_install::{
    Checksum, DEN_RELEASE_REPO, DEN_SPEC, HostFacts, ProvisionInfo, ReleaseSpec, ZMX_SPEC,
    den_asset, den_release_arch, fetch_command, parse_den_version, parse_fetch_output,
    parse_zmx_version, pin_path_in, read_pin, release_arch, release_asset, release_url, write_pin,
    zmx_asset,
};
pub use crate::ssh_manifest::{
    ManifestEntry, UndoInfo, folds_host_install_entry, parse_manifest, replay_host_installs,
    snapshot_host_installs,
};
use den_protocol::CaptureFormat;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemoteError {
    #[error("{0}")]
    Unreachable(String),
    #[error("{0}")]
    FingerprintMismatch(String),
    #[error("{message}")]
    Unconfirmed {
        message: String,
        fingerprints: Vec<String>,
    },
    #[error("{message}")]
    ConfirmTools { message: String, tools: Vec<String> },
    #[error("{0}")]
    Failed(String),
}

impl RemoteError {
    pub fn message(&self) -> &str {
        match self {
            RemoteError::Unreachable(m)
            | RemoteError::FingerprintMismatch(m)
            | RemoteError::Unconfirmed { message: m, .. }
            | RemoteError::ConfirmTools { message: m, .. }
            | RemoteError::Failed(m) => m,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTarget {
    pub hostname: String,
    pub port: u16,
    pub host_key_alias: Option<String>,
    pub known_hosts: PathBuf,
    pub hash_known_hosts: bool,
    /// `RemoteCommand` from the user's ssh config: it would make every
    /// `ssh host <cmd>` fail, so den says so instead of looking broken.
    pub remote_command: Option<String>,
}

impl SshTarget {
    pub fn from_ssh_g(output: &str) -> Option<Self> {
        let mut target = Self::fallback("");
        let mut hostname = None;
        for line in output.lines() {
            let Some((key, value)) = line.split_once(' ') else {
                continue;
            };
            let value = value.trim();
            match key {
                "hostname" => hostname = Some(value.to_string()),
                "port" => target.port = value.parse().unwrap_or(22),
                "hostkeyalias" if value != "none" => {
                    target.host_key_alias = Some(value.to_string());
                }
                "userknownhostsfile" => {
                    if let Some(first) = value.split_whitespace().next() {
                        target.known_hosts = expand_home(first);
                    }
                }
                "hashknownhosts" => target.hash_known_hosts = value == "yes",
                "remotecommand" if value != "none" && !value.is_empty() => {
                    target.remote_command = Some(value.to_string());
                }
                _ => {}
            }
        }
        target.hostname = hostname?;
        Some(target)
    }

    pub fn fallback(host: &str) -> Self {
        Self {
            hostname: host.rsplit_once('@').map_or(host, |(_, h)| h).to_string(),
            port: 22,
            host_key_alias: None,
            known_hosts: expand_home("~/.ssh/known_hosts"),
            hash_known_hosts: false,
            remote_command: None,
        }
    }

    pub fn known_hosts_name(&self) -> String {
        match (&self.host_key_alias, self.port) {
            (Some(alias), _) => alias.clone(),
            (None, 22) => self.hostname.clone(),
            (None, port) => format!("[{}]:{port}", self.hostname),
        }
    }
}

fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join(rest),
        None => PathBuf::from(path),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKey {
    pub known_hosts_line: String,
    pub fingerprint_line: String,
}

impl HostKey {
    pub fn fingerprint(&self) -> Option<&str> {
        self.fingerprint_line
            .split_whitespace()
            .find(|t| t.starts_with("SHA256:"))
    }
}

/// One shell word safe in every login shell ssh can meet (POSIX, zsh, fish);
/// fish treats \' and \\ inside single quotes as escapes, hence '"'"' for a quote.
pub fn sh_quote(s: &str) -> String {
    if s == "~" {
        return s.to_string();
    }
    // The tilde stays unquoted (and so is expanded by the remote shell); the
    // slash must stay unquoted too, or bash does not expand it.
    if let Some(rest) = s.strip_prefix("~/") {
        return format!(
            "~/{}",
            if rest.is_empty() {
                String::new()
            } else {
                sh_quote(rest)
            }
        );
    }
    // A leading `=` is expanded by zsh (`=ls` is the path of ls).
    if !s.is_empty()
        && !s.starts_with('=')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/:=@%+,".contains(&b))
    {
        return s.to_string();
    }
    let mut escaped = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '\'' => escaped.push_str("'\"'\"'"),
            '\\' => escaped.push_str("'\"\\\\\"'"),
            c => escaped.push(c),
        }
    }
    format!("'{escaped}'")
}

/// `env` carries the substitution as an argument: fish (a login shell ssh
/// runs the command through) refuses `"$(...)"` in command position.
pub const REMOTE_ZMX: &str = "env \"$(command -v zmx || echo $HOME/.local/bin/zmx)\"";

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
        // Notice a dead link in ~15 s instead of hanging on it.
        "-o".to_string(),
        "ServerAliveInterval=5".to_string(),
        "-o".to_string(),
        "ServerAliveCountMax=3".to_string(),
        "-o".to_string(),
        "ControlMaster=auto".to_string(),
        "-o".to_string(),
        format!("ControlPath={}/cm-%C", ssh_cache_dir().display()),
        "-o".to_string(),
        "ControlPersist=600".to_string(),
        // An ssh config with `RemoteCommand` turns every `ssh host <cmd>` into an
        // error, and every call den makes is exactly that.
        "-o".to_string(),
        "RemoteCommand=none".to_string(),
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

/// The path is printed resolved (`pwd -P`): the CLI canonicalizes a local one,
/// so a symlinked path would name the workspace differently on the host.
pub fn remote_path_command(path: &str) -> String {
    format!(
        "cd {} && pwd -P && printf '%s\\n' \"$HOME\" \"$(cat /etc/machine-id 2>/dev/null || true)\" \"$(cat /proc/sys/kernel/hostname /etc/hostname 2>/dev/null || true)\"",
        sh_quote(path)
    )
}

pub fn parse_remote_path(text: &str) -> (String, Option<String>, Option<String>) {
    let mut lines = text.lines();
    let resolved = lines.next().unwrap_or_default().trim().to_string();
    let home = lines
        .next()
        .map(|h| h.trim().to_string())
        .filter(|h| h.starts_with('/'));
    let machine = lines
        .map(str::trim)
        .find(|k| !k.is_empty() && k.len() <= 128)
        .map(str::to_string);
    (resolved, home, machine)
}

/// On PATH, else the user's local bin: a non-interactive ssh often has a short PATH.
pub const REMOTE_DEN: &str = "env \"$(command -v den || echo $HOME/.local/bin/den)\"";

pub fn den_remote_command(args: &[&str]) -> String {
    let quoted: Vec<String> = args.iter().map(|a| sh_quote(a)).collect();
    format!("{REMOTE_DEN} {}", quoted.join(" "))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DenProbe {
    pub protocol_version: u32,
    pub protocol_min: u32,
    pub compositor: bool,
    pub runtime_dir: Option<String>,
    pub capabilities: Option<den_protocol::Capabilities>,
    pub arch: Option<String>,
}

impl DenProbe {
    pub fn speaks_our_protocol(&self) -> bool {
        den_protocol::protocol_negotiates(self.protocol_min, self.protocol_version)
    }

    fn known_capabilities(&self) -> den_protocol::Capabilities {
        let draw = den_protocol::Capabilities::DRAW;
        match self.capabilities {
            Some(caps) => caps,
            None if self.compositor => draw,
            None => den_protocol::Capabilities::default(),
        }
    }

    pub fn can_draw(&self) -> bool {
        self.known_capabilities()
            .contains(den_protocol::Capabilities::DRAW)
    }

    pub fn has_zmx(&self) -> Option<bool> {
        self.capabilities
            .map(|caps| caps.contains(den_protocol::Capabilities::ZMX))
    }

    pub fn can_run_tabs(&self) -> Option<bool> {
        self.capabilities
            .map(|caps| caps.contains(den_protocol::Capabilities::TABS))
    }

    pub fn has_user_session(&self) -> Option<bool> {
        self.capabilities
            .map(|caps| caps.contains(den_protocol::Capabilities::USER_SESSION))
    }

    pub fn protocol_range(&self) -> String {
        if self.protocol_min == self.protocol_version {
            self.protocol_version.to_string()
        } else {
            format!("{}-{}", self.protocol_min, self.protocol_version)
        }
    }

    pub fn capabilities_summary(&self) -> String {
        let Some(caps) = self.capabilities else {
            return "an older den that only says whether it draws".to_string();
        };
        let names = caps.names();
        if names.is_empty() {
            "nothing else".to_string()
        } else {
            names.join(", ")
        }
    }
}

/// `None` for anything but den's own ping output, so an unrelated `den` is never mistaken for one.
pub fn parse_ping(output: &str) -> Option<DenProbe> {
    let value: serde_json::Value = serde_json::from_str(output.trim()).ok()?;
    let protocol_version = u32::try_from(value.get("protocol_version")?.as_u64()?).ok()?;
    Some(DenProbe {
        protocol_version,
        protocol_min: value
            .get("protocol_min")
            .and_then(serde_json::Value::as_u64)
            .and_then(|min| u32::try_from(min).ok())
            .filter(|min| *min <= protocol_version)
            .unwrap_or(protocol_version),
        compositor: value.get("compositor")?.as_bool()?,
        runtime_dir: value
            .get("runtime_dir")
            .and_then(|v| v.as_str())
            .filter(|d| d.starts_with('/') && !d.contains(':') && !d.chars().any(char::is_control))
            .map(str::to_string),
        capabilities: value
            .get("capabilities")
            .and_then(serde_json::Value::as_u64)
            .and_then(|bits| u32::try_from(bits).ok())
            .map(den_protocol::Capabilities),
        arch: value
            .get("arch")
            .and_then(|v| v.as_str())
            .filter(|arch| !arch.is_empty() && !arch.chars().any(char::is_control))
            .map(str::to_string),
    })
}

#[async_trait::async_trait]
pub trait CommandRunner: Send + Sync {
    async fn run(
        &self,
        argv: &[String],
        stdin: Option<Vec<u8>>,
    ) -> Result<std::process::Output, String>;
}

pub struct ProcessRunner;

#[async_trait::async_trait]
impl CommandRunner for ProcessRunner {
    async fn run(
        &self,
        argv: &[String],
        stdin: Option<Vec<u8>>,
    ) -> Result<std::process::Output, String> {
        let transfers = is_transfer_argv(argv);
        let timeout = if transfers {
            crate::process::TRANSFER_TIMEOUT
        } else {
            crate::process::REMOTE_TIMEOUT
        };
        let command = crate::process::command(argv).map_err(|e| e.to_string())?;
        crate::process::output(command, stdin, timeout)
            .await
            .map_err(|e| e.to_string())
    }
}

/// BatchMode connections must trust exactly the key the user confirmed;
/// `~/.ssh` is created 0700 and the file 0600.
pub(crate) fn pin_host_key(target: &SshTarget, key: &HostKey) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    if let Some(dir) = target.known_hosts.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&target.known_hosts)?;
    writeln!(file, "{}", key.known_hosts_line)?;
    file.sync_all()
}

fn is_transfer_argv(argv: &[String]) -> bool {
    argv.first().is_some_and(|p| p == "scp")
        || argv
            .iter()
            .any(|a| a.contains("github.com") && a.contains("/releases/download/"))
}

pub(crate) fn stdout_string(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn stderr_string(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).trim().to_string()
}

#[derive(Clone)]
pub struct SshTransport {
    pub(crate) runner: Arc<dyn CommandRunner>,
    pub(crate) cache: PathBuf,
}

impl SshTransport {
    pub fn new() -> Self {
        Self {
            runner: Arc::new(ProcessRunner),
            cache: ssh_cache_dir(),
        }
    }

    #[cfg(test)]
    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            runner,
            cache: ssh_cache_dir(),
        }
    }

    #[cfg(test)]
    pub fn with_runner_and_cache(runner: Arc<dyn CommandRunner>, cache: PathBuf) -> Self {
        Self { runner, cache }
    }

    pub(crate) fn remote(&self, host: &str, command: &str) -> Vec<String> {
        ssh_remote_argv(host, command)
    }

    pub(crate) async fn must_succeed(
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
            // ssh itself exits 255 when the connection fails; a dead host must
            // surface as unreachable (exit 2), not as a generic failure (exit 1).
            if output.status.code() == Some(255) {
                return Err(RemoteError::Unreachable(stderr_string(&output)));
            }
            return Err(RemoteError::Failed(stderr_string(&output)));
        }
        Ok(output)
    }

    pub async fn list(&self, host: &str) -> Result<Vec<ZmxSession>, RemoteError> {
        let output = self.must_succeed(&ssh_list_argv(host), None).await?;
        Ok(parse_list(&stdout_string(&output)))
    }

    pub async fn probe(&self, host: &str) -> Result<Option<DenProbe>, RemoteError> {
        let argv = self.remote(host, &den_remote_command(&["ping", "--json"]));
        let output = self
            .runner
            .run(&argv, None)
            .await
            .map_err(RemoteError::Unreachable)?;
        if output.status.code() == Some(255) {
            return Err(RemoteError::Unreachable(stderr_string(&output)));
        }
        if !output.status.success() {
            return Ok(None);
        }
        Ok(parse_ping(&stdout_string(&output)))
    }

    pub async fn claim(&self, host: &str, workspace: &str) -> Result<(), RemoteError> {
        let command = den_remote_command(&["claim", workspace]);
        self.must_succeed(&self.remote(host, &command), None)
            .await?;
        Ok(())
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
        visible: bool,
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
        if visible {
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

    pub async fn remote_home(&self, host: &str) -> Result<String, RemoteError> {
        let output = self
            .must_succeed(&self.remote(host, "printf '%s' \"$HOME\""), None)
            .await?;
        let home = stdout_string(&output);
        if home.starts_with('/')
            && !home.contains([',', '\\'])
            && !home.chars().any(char::is_control)
        {
            Ok(home)
        } else {
            Err(RemoteError::Failed(format!(
                "{host} reported an unusable home directory ({home:?})"
            )))
        }
    }

    pub async fn remote_path(
        &self,
        host: &str,
        path: &str,
    ) -> Result<(String, Option<String>, Option<String>), RemoteError> {
        let output = self
            .must_succeed(&self.remote(host, &remote_path_command(path)), None)
            .await?;
        Ok(parse_remote_path(&stdout_string(&output)))
    }

    /// `ssh -G` resolves aliases, HostName, Port and known_hosts exactly as the
    /// later connections will, so keys are scanned and pinned under the right name.
    pub(crate) async fn resolve(&self, host: &str) -> SshTarget {
        let argv = ["ssh", "-G", "--", host].map(str::to_string);
        match self.runner.run(&argv, None).await {
            Ok(output) if output.status.success() => {
                SshTarget::from_ssh_g(&String::from_utf8_lossy(&output.stdout))
                    .unwrap_or_else(|| SshTarget::fallback(host))
            }
            _ => SshTarget::fallback(host),
        }
    }

    pub(crate) async fn scan_host_keys(
        &self,
        target: &SshTarget,
    ) -> Result<Vec<HostKey>, RemoteError> {
        let mut argv = vec!["ssh-keyscan".to_string(), "-T".to_string(), "5".to_string()];
        if target.hash_known_hosts && target.host_key_alias.is_none() {
            argv.push("-H".to_string());
        }
        argv.extend([
            "-p".to_string(),
            target.port.to_string(),
            "--".to_string(),
            target.hostname.clone(),
        ]);
        let scanned = self
            .runner
            .run(&argv, None)
            .await
            .map_err(|e| RemoteError::Unreachable(format!("keyscan failed: {e}")))?;
        let mut keys = Vec::new();
        for line in String::from_utf8_lossy(&scanned.stdout).lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let known_hosts_line = match &target.host_key_alias {
                Some(alias) => match line.split_once(' ') {
                    Some((_, key)) => format!("{alias} {key}"),
                    None => continue,
                },
                None => line.to_string(),
            };
            let fingerprint = self
                .runner
                .run(
                    &["ssh-keygen", "-lf", "-"].map(str::to_string),
                    Some(format!("{known_hosts_line}\n").into_bytes()),
                )
                .await
                .map_err(|e| RemoteError::Failed(format!("ssh-keygen failed: {e}")))?;
            if let Some(fingerprint_line) = String::from_utf8_lossy(&fingerprint.stdout)
                .lines()
                .next()
                .filter(|l| l.contains("SHA256:"))
            {
                keys.push(HostKey {
                    known_hosts_line,
                    fingerprint_line: fingerprint_line.to_string(),
                });
            }
        }
        if keys.is_empty() {
            return Err(RemoteError::Unreachable(format!(
                "cannot scan host keys of {}:{}",
                target.hostname, target.port
            )));
        }
        Ok(keys)
    }

    pub(crate) async fn host_key_known(&self, target: &SshTarget) -> bool {
        let mut argv = vec!["ssh-keygen".to_string(), "-F".to_string()];
        argv.push(target.known_hosts_name());
        argv.push("-f".to_string());
        argv.push(target.known_hosts.display().to_string());
        matches!(self.runner.run(&argv, None).await, Ok(o) if o.status.success())
    }
}

impl Default for SshTransport {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
pub(crate) mod testkit {
    use super::*;

    type Answer = Box<dyn Fn(&[String]) -> Option<(i32, String)> + Send + Sync>;

    pub(crate) struct MockRunner {
        answer: Answer,
    }

    impl MockRunner {
        pub(crate) fn with<F>(answer: F) -> Arc<dyn CommandRunner>
        where
            F: Fn(&[String]) -> Option<(i32, String)> + Send + Sync + 'static,
        {
            Arc::new(Self {
                answer: Box::new(answer),
            })
        }
    }

    #[async_trait::async_trait]
    impl CommandRunner for MockRunner {
        async fn run(
            &self,
            argv: &[String],
            _stdin: Option<Vec<u8>>,
        ) -> Result<std::process::Output, String> {
            use std::os::unix::process::ExitStatusExt;
            let (code, stdout) = (self.answer)(argv).ok_or_else(|| "no answer".to_string())?;
            Ok(std::process::Output {
                status: std::process::ExitStatus::from_raw(code << 8),
                stdout: stdout.into_bytes(),
                stderr: Vec::new(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::MockRunner;
    use super::*;

    #[test]
    fn sh_quote_is_safe_in_every_installed_shell() {
        let dir = crate::testutil::unique_dir("quote");
        std::fs::create_dir_all(&dir).unwrap();
        let home = dir.join("home");
        std::fs::create_dir_all(home.join("My Dir")).unwrap();
        let hostile = [
            "a\\",
            "\\';touch PWNED;#",
            "';touch PWNED;'",
            "$(touch PWNED)",
            "`touch PWNED`",
            "a\nb",
            "=ls",
            "x y",
            "it's",
            "\\\\",
            "tab\there",
        ];
        let mut ran = 0;
        for shell in ["sh", "bash", "zsh", "fish", "dash"] {
            for payload in hostile {
                let script = format!("printf '%s' {}", sh_quote(payload));
                let out = match std::process::Command::new(shell)
                    .args(["-c", &script])
                    .current_dir(&dir)
                    .env("HOME", &home)
                    .output()
                {
                    Ok(out) => out,
                    Err(_) => break,
                };
                ran += 1;
                assert_eq!(
                    String::from_utf8_lossy(&out.stdout),
                    payload,
                    "{shell} misread {payload:?}: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                assert!(!dir.join("PWNED").exists(), "{shell} ran {payload:?}");
            }
            let script = format!("printf '%s' {}", sh_quote("~/My Dir"));
            if let Ok(out) = std::process::Command::new(shell)
                .args(["-c", &script])
                .env("HOME", &home)
                .output()
            {
                assert_eq!(
                    String::from_utf8_lossy(&out.stdout),
                    format!("{}/My Dir", home.display()),
                    "{shell} did not expand ~"
                );
            }
        }
        assert!(ran > 0, "no shell available to test with");
    }

    #[test]
    fn sh_quote_never_panics_on_arbitrary_input() {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        for seed in 0..10_000u64 {
            let mut hasher = DefaultHasher::new();
            seed.hash(&mut hasher);
            let mut state = hasher.finish();

            let len = (state % 128) as usize;
            let mut input = String::new();
            for _ in 0..len {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let byte = (state >> 33) as u8;
                input.push(byte as char);
            }

            let result = std::panic::catch_unwind(|| sh_quote(&input));
            assert!(result.is_ok(), "sh_quote panicked on {input:?}");

            if let Ok(quoted) = result {
                assert!(
                    !quoted.is_empty() || input.is_empty(),
                    "empty output for non-empty input"
                );
                if !input.is_empty() && !input.starts_with('~') && !input.starts_with('=') {
                    let safe = input
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-/:=@%+,".contains(&b));
                    if safe {
                        assert_eq!(quoted, input, "safe string was quoted: {input:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn release_downloads_get_the_transfer_timeout() {
        let argv = |parts: &[&str]| parts.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        assert!(is_transfer_argv(&argv(&["scp", "-r", "a", "b: c"])));
        assert!(is_transfer_argv(&argv(&[
            "ssh",
            "host",
            "curl -fsSL https://github.com/pandalec/den/releases/download/v0.9.0/den.tar.gz"
        ])));
        assert!(is_transfer_argv(&argv(&[
            "ssh",
            "host",
            "curl -fsSL https://github.com/neurosnap/zmx/releases/download/v1.0.2/zmx.tar.gz"
        ])));
        assert!(!is_transfer_argv(&argv(&["ssh", "host", "true"])));
        assert!(!is_transfer_argv(&argv(&[
            "curl",
            "-fsSL",
            "https://example.com/not-a-release"
        ])));
    }

    #[tokio::test]
    async fn ssh_exit_255_is_unreachable_but_other_failures_are_failed() {
        let argv = || vec!["ssh".to_string(), "panda@server".to_string()];
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|_| Some((255, "Connection refused".to_string()))),
            crate::testutil::unique_dir("exit-255"),
        );
        let err = remotes.must_succeed(&argv(), None).await.unwrap_err();
        assert!(
            matches!(err, RemoteError::Unreachable(_)),
            "ssh 255 means the host is unreachable: {err:?}"
        );

        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|_| Some((1, "boom".to_string()))),
            crate::testutil::unique_dir("exit-1"),
        );
        let err = remotes.must_succeed(&argv(), None).await.unwrap_err();
        assert!(
            matches!(err, RemoteError::Failed(_)),
            "a remote command failure stays a failure: {err:?}"
        );
    }

    #[tokio::test]
    async fn remote_home_rejects_values_that_could_inject_mount_options() {
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|argv| {
                let line = argv.join(" ");
                if line.contains("$HOME") {
                    return Some((0, "/home/panda,ssh_command=touch /tmp/pwned".to_string()));
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("home-injection"),
        );
        assert!(remotes.remote_home("panda@server").await.is_err());

        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|argv| {
                let line = argv.join(" ");
                if line.contains("$HOME") {
                    return Some((0, "/home/panda".to_string()));
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("home-plain"),
        );
        assert_eq!(
            remotes.remote_home("panda@server").await.unwrap(),
            "/home/panda"
        );
    }

    #[test]
    fn a_remote_command_in_the_ssh_config_is_reported() {
        let target =
            SshTarget::from_ssh_g("hostname server\nport 22\nremotecommand zmx attach x\n")
                .expect("target");
        assert_eq!(target.remote_command.as_deref(), Some("zmx attach x"));
        let plain = SshTarget::from_ssh_g("hostname server\nport 22\nremotecommand none\n")
            .expect("target");
        assert_eq!(plain.remote_command, None);
    }

    #[test]
    fn every_ssh_call_neutralises_a_remote_command() {
        let opts = ssh_opts();
        assert!(
            opts.windows(2)
                .any(|w| w[0] == "-o" && w[1] == "RemoteCommand=none"),
            "{opts:?}"
        );
    }

    #[test]
    fn remote_path_output_splits_into_path_home_and_machine() {
        let (path, home, machine) =
            parse_remote_path("/home/p/Git/den\n/home/p\n98bdcd823ff74473\nhostbox\n");
        assert_eq!(path, "/home/p/Git/den");
        assert_eq!(home.as_deref(), Some("/home/p"));
        assert_eq!(machine.as_deref(), Some("98bdcd823ff74473"));
    }

    #[test]
    fn remote_path_falls_back_to_the_hostname_without_a_machine_id() {
        let (_, home, machine) = parse_remote_path("/home/p/x\n/home/p\n\nhostbox\n");
        assert_eq!(home.as_deref(), Some("/home/p"));
        assert_eq!(machine.as_deref(), Some("hostbox"));
    }

    #[test]
    fn remote_path_without_a_home_reports_none() {
        let (path, home, machine) = parse_remote_path("/srv/x\n\nhostbox\n");
        assert_eq!(path, "/srv/x");
        assert_eq!(home, None, "a relative home is not a home");
        assert_eq!(machine.as_deref(), Some("hostbox"));
    }

    #[test]
    fn remote_path_command_works_in_every_installed_shell() {
        let dir = crate::testutil::unique_dir("remote-path");
        let home = dir.join("home");
        let workspace = home.join("My Dir");
        std::fs::create_dir_all(&workspace).unwrap();
        let link = dir.join("link");
        std::os::unix::fs::symlink(&workspace, &link).unwrap();
        let Some(machine) = crate::naming::machine_key() else {
            return;
        };
        let mut ran = 0;
        for shell in ["sh", "bash", "dash", "zsh", "fish"] {
            let Ok(out) = std::process::Command::new(shell)
                .arg("-c")
                .arg(remote_path_command(&link.display().to_string()))
                .env("HOME", &home)
                .output()
            else {
                continue;
            };
            assert!(
                out.status.success(),
                "{shell} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let (path, reported_home, reported_machine) =
                parse_remote_path(&String::from_utf8_lossy(&out.stdout));
            assert_eq!(path, workspace.display().to_string(), "{shell} path");
            assert_eq!(
                reported_home,
                Some(home.display().to_string()),
                "{shell} home"
            );
            assert_eq!(
                reported_machine.as_deref(),
                Some(machine.as_str()),
                "{shell}"
            );
            ran += 1;
        }
        assert!(ran > 0, "no shell available to test with");
    }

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
        assert_eq!(sh_quote("it's"), "'it'\"'\"'s'");
        assert_eq!(sh_quote(""), "''");
        assert_eq!(sh_quote("`; exit"), "'`; exit'");
    }

    #[test]
    fn sh_quote_keeps_tilde_expansion() {
        assert_eq!(sh_quote("~/Git/den"), "~/Git/den");
        assert_eq!(sh_quote("~"), "~");
        assert_eq!(sh_quote("~/my projects"), "~/'my projects'");
    }

    #[test]
    fn zmx_remote_command_quotes_labels_with_spaces() {
        let argv = zmx_attach_argv(
            "abcd1234-den",
            &[
                ("kind".to_string(), "workspace".to_string()),
                ("dir".to_string(), "/home/p/my projects".to_string()),
            ],
            &["nvim".to_string()],
            false,
        );
        assert_eq!(
            zmx_remote_command(&argv),
            "env \"$(command -v zmx || echo $HOME/.local/bin/zmx)\" attach --labels 'kind=workspace dir=/home/p/my projects' abcd1234-den nvim"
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
            "env \"$(command -v zmx || echo $HOME/.local/bin/zmx)\" list".to_string()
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
            "env \"$(command -v zmx || echo $HOME/.local/bin/zmx)\" attach --labels kind=ssh ssh-pandale.de"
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
            "cd ~/Git/den && exec env \"$(command -v zmx || echo $HOME/.local/bin/zmx)\" attach abcd1234-den nvim"
        );
    }

    #[test]
    fn a_peer_that_only_says_it_draws_is_read_without_capabilities() {
        let probe = parse_ping(
            "{\"protocol_version\":2,\"compositor\":true,\"runtime_dir\":\"/run/user/1000\"}",
        )
        .unwrap();
        assert_eq!(probe.protocol_min, 2);
        assert!(probe.speaks_our_protocol());
        assert!(probe.can_draw());
        assert_eq!(probe.has_zmx(), None);
        assert_eq!(probe.can_run_tabs(), None);
        assert!(probe.capabilities_summary().contains("older den"));
    }

    #[test]
    fn a_v1_only_peer_is_refused() {
        let probe = parse_ping(
            "{\"protocol_version\":1,\"protocol_min\":1,\"compositor\":true,\"runtime_dir\":\"/run/user/1000\"}",
        )
        .unwrap();
        assert!(!probe.speaks_our_protocol());
    }

    #[test]
    fn announced_capabilities_are_what_the_caller_asks_about() {
        use den_protocol::Capabilities;
        let caps = Capabilities::DRAW.union(Capabilities::USER_SESSION);
        let probe = parse_ping(&format!(
            "{{\"protocol_version\":2,\"compositor\":true,\"capabilities\":{},\"arch\":\"aarch64\"}}",
            caps.0
        ))
        .unwrap();
        assert!(probe.can_draw());
        assert_eq!(probe.has_zmx(), Some(false));
        assert_eq!(probe.can_run_tabs(), Some(false));
        assert_eq!(probe.has_user_session(), Some(true));
        assert_eq!(probe.arch.as_deref(), Some("aarch64"));
        assert_eq!(probe.capabilities_summary(), "draw, user-session");
    }

    #[test]
    fn a_protocol_range_decides_compatibility_not_equality() {
        let ahead = parse_ping(
            "{\"protocol_version\":3,\"protocol_min\":2,\"compositor\":false,\"capabilities\":2}",
        )
        .unwrap();
        assert_eq!(ahead.protocol_range(), "2-3");
        assert!(ahead.speaks_our_protocol());
        let future = parse_ping(
            "{\"protocol_version\":3,\"protocol_min\":3,\"compositor\":false,\"capabilities\":2}",
        )
        .unwrap();
        assert!(!future.speaks_our_protocol());
        let spanning = parse_ping(
            "{\"protocol_version\":2,\"protocol_min\":1,\"compositor\":false,\"capabilities\":2}",
        )
        .unwrap();
        assert_eq!(spanning.protocol_range(), "1-2");
        assert!(spanning.speaks_our_protocol());
    }

    #[test]
    fn ping_output_is_parsed_strictly() {
        let ok = parse_ping(
            "{\"protocol_version\":1,\"compositor\":true,\"runtime_dir\":\"/run/user/1000\"}\n",
        )
        .unwrap();
        assert_eq!(ok.protocol_version, 1);
        assert!(ok.compositor);
        assert_eq!(ok.runtime_dir.as_deref(), Some("/run/user/1000"));
        assert_eq!(parse_ping("den: command not found"), None);
        assert_eq!(parse_ping("{\"protocol_version\":1}"), None);
        let bad_dir = parse_ping(
            "{\"protocol_version\":1,\"compositor\":false,\"runtime_dir\":\"rel\\u0007\"}",
        )
        .unwrap();
        assert_eq!(bad_dir.runtime_dir, None);
    }

    #[test]
    fn ssh_g_output_resolves_the_connection_target() {
        let out = "user panda\nhostname 10.0.0.5\nport 2222\nhashknownhosts yes\n\
                   userknownhostsfile /k/known_hosts /k/known_hosts2\nhostkeyalias none\n";
        let target = SshTarget::from_ssh_g(out).unwrap();
        assert_eq!(target.hostname, "10.0.0.5");
        assert_eq!(target.port, 2222);
        assert!(target.hash_known_hosts);
        assert_eq!(target.known_hosts, PathBuf::from("/k/known_hosts"));
        assert_eq!(target.known_hosts_name(), "[10.0.0.5]:2222");
        let aliased = SshTarget::from_ssh_g("hostname h\nport 22\nhostkeyalias box\n").unwrap();
        assert_eq!(aliased.known_hosts_name(), "box");
        assert_eq!(
            SshTarget::fallback("panda@pandale.de").hostname,
            "pandale.de"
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
            "cd '/srv/my projects; rm -rf' && exec env \"$(command -v zmx || echo $HOME/.local/bin/zmx)\" attach abcd1234-den nvim"
        );
    }
}
