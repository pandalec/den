use crate::sessions::{ZmxSession, parse_list, zmx_attach_argv};
use den_protocol::CaptureFormat;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemoteError {
    #[error("{0}")]
    Unreachable(String),
    #[error("{0}")]
    FingerprintMismatch(String),
    /// Host keys were scanned but no fingerprint was confirmed yet; carries
    /// the scanned `ssh-keygen -l` lines for the user to check.
    #[error("{message}")]
    Unconfirmed {
        message: String,
        fingerprints: Vec<String>,
    },
    #[error("{0}")]
    Failed(String),
}

impl RemoteError {
    pub fn message(&self) -> &str {
        match self {
            RemoteError::Unreachable(m)
            | RemoteError::FingerprintMismatch(m)
            | RemoteError::Unconfirmed { message: m, .. }
            | RemoteError::Failed(m) => m,
        }
    }
}

/// Where ssh actually connects for a host, after ~/.ssh/config: what
/// ssh-keyscan must scan and under which name known_hosts records it.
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
    /// Parses `ssh -G` output; `None` when it lacks a hostname.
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

    /// Best effort without ssh config: `user@host` connects to `host:22`.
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

    /// The name ssh looks the host key up under.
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

/// One scanned host key: its known_hosts line and its fingerprint line
/// (`256 SHA256:... host (ED25519)`).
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

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProvisionInfo {
    pub linger: bool,
    pub lingered: bool,
    pub zmx_pushed: bool,
    pub zmx_version: Option<String>,
    /// `present`, `fetched`, `copied`, or why zmx is not there.
    pub zmx_note: Option<String>,
    pub terminfo_pushed: bool,
    pub den_pushed: bool,
    pub den_version: Option<String>,
    /// `fetched 0.8.1 for arm64`, `copied ...`, `kept`, or why neither ran.
    pub den_note: Option<String>,
    pub service_installed: bool,
    pub service_started: bool,
    pub warnings: Vec<String>,
    pub items: Vec<ManifestEntry>,
}

/// What a host has now, as one ssh round trip answers it: the facts
/// `host-status` compares against what `host-add` would put there.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostFacts {
    pub arch: Option<String>,
    pub linger: Option<bool>,
    pub den_present: bool,
    pub den_version: Option<String>,
    pub dend_present: bool,
    pub dend_version: Option<String>,
    pub zmx_present: bool,
    pub zmx_version: Option<String>,
    pub unit_present: bool,
    pub unit_active: Option<bool>,
    /// Whether the host has this terminal's terminfo entry; `None` when den
    /// has no entry of its own to look for.
    pub terminfo: Option<bool>,
    /// Whether the host runs a compositor session, where `host-add` leaves the
    /// unit installed but not started on purpose.
    pub graphical: Option<bool>,
    /// The on-host manifest lines the probe read back, between its markers;
    /// `None` when the answer carried no manifest block at all.
    pub manifest: Option<Vec<String>>,
}

impl HostFacts {
    /// Reads the key/value lines the probe script prints; anything else is
    /// ignored, so a host that answers partly still reports what it answered.
    pub fn parse(text: &str, terminfo_asked: bool) -> Self {
        let mut facts = HostFacts::default();
        for line in text.lines() {
            let Some((key, value)) = line.trim().split_once(' ') else {
                continue;
            };
            let value = value.trim();
            let flag = match value {
                "1" | "yes" | "true" => Some(true),
                "0" | "no" | "false" => Some(false),
                _ => None,
            };
            match key {
                "arch" if !value.is_empty() => facts.arch = Some(value.to_string()),
                "linger" => facts.linger = flag,
                "den_present" => facts.den_present = flag == Some(true),
                "den_version" if !value.is_empty() => facts.den_version = Some(value.to_string()),
                "dend_present" => facts.dend_present = flag == Some(true),
                "dend_version" if !value.is_empty() => facts.dend_version = Some(value.to_string()),
                "zmx_present" => facts.zmx_present = flag == Some(true),
                "zmx_version" if !value.is_empty() => facts.zmx_version = Some(value.to_string()),
                "unit_present" => facts.unit_present = flag == Some(true),
                "unit_active" if !value.is_empty() => {
                    facts.unit_active = Some(value == "active");
                }
                "terminfo" if terminfo_asked => facts.terminfo = flag,
                "graphical" if !value.is_empty() => facts.graphical = Some(value == "active"),
                _ => {}
            }
        }
        facts
    }
}

fn manifest_block(text: &str) -> Option<Vec<String>> {
    let mut collected = Vec::new();
    let mut in_block = false;
    let mut seen = false;
    for line in text.lines() {
        match line.trim() {
            "host_manifest_begin" => {
                in_block = true;
                seen = true;
            }
            "host_manifest_end" => in_block = false,
            _ if in_block => collected.push(line.to_string()),
            _ => {}
        }
    }
    seen.then_some(collected)
}

/// What `host-remove` took off a host, and what it left because it was there
/// before `host-add` ran.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UndoInfo {
    pub removed: Vec<String>,
    pub kept: Vec<String>,
    pub warnings: Vec<String>,
    pub manifest: Vec<ManifestEntry>,
}

#[derive(Debug, Clone, Default)]
struct DenInstall {
    den_pushed: bool,
    den_version: Option<String>,
    service_installed: bool,
    service_started: bool,
    /// `fetched 0.8.1 for arm64`, `copied`, or why neither happened.
    note: String,
}

struct ZmxInstall {
    pushed: bool,
    version: Option<String>,
    note: String,
}

enum ZmxPlan {
    Present { version: String },
    Copy { path: String },
    Fetch { version: String, arch: String },
    GiveUp { note: &'static str, warning: String },
}

/// A host whose zmx is older or newer than this machine's still answers, but
/// its `zmx list` output is what den parses, so say it out loud.
fn version_gap(host: &str, local: Option<&str>, remote: Option<&str>) -> Option<String> {
    match (local, remote) {
        (Some(local), Some(remote)) if local != remote => Some(format!(
            "{host} runs zmx {remote}, this machine {local}: the session list there may not \
             parse as expected (install the same version on both)"
        )),
        _ => None,
    }
}

/// The release asset architecture for a `uname -m`, where zmx publishes one.
pub fn release_arch(uname_m: &str) -> Option<&'static str> {
    match uname_m.trim() {
        "x86_64" | "amd64" => Some("x86_64"),
        "aarch64" | "arm64" => Some("aarch64"),
        _ => None,
    }
}

/// Where den publishes its own release assets: the repository this build is
/// released from, so `host add` fetches the tarball the release job uploaded.
pub const DEN_RELEASE_REPO: &str = "pandalec/den";

/// The release asset architecture for den: the release names the same
/// machines amd64 and arm64.
pub fn den_release_arch(uname_m: &str) -> Option<&'static str> {
    match uname_m.trim() {
        "x86_64" | "amd64" => Some("amd64"),
        "aarch64" | "arm64" => Some("arm64"),
        _ => None,
    }
}

pub fn den_asset(version: &str, arch: &str) -> String {
    format!("den-v{version}-linux-{arch}.tar.gz")
}

fn den_release_url(version: &str) -> String {
    format!("https://github.com/{DEN_RELEASE_REPO}/releases/download/v{version}")
}

/// Where den remembers the hash of the tarball it accepted for one version and
/// architecture, so a second host of the same pair is checked against the bytes
/// the first one was checked against.
pub fn den_pin_path_in(cache: &Path, version: &str, arch: &str) -> PathBuf {
    cache
        .join("den")
        .join(version)
        .join(format!("{arch}.sha256"))
}

/// The shell script that puts den and dend on the host from den's own release:
/// nothing is uploaded, the tarball is the host's architecture, and the hash is
/// checked before anything is unpacked. With no pin the release's
/// `checksums.txt` is the reference, so the first host of a version learns the
/// hash and every later one is checked against it.
pub fn den_fetch_command(version: &str, arch: &str, pin: Option<&str>) -> String {
    let asset = sh_quote(&den_asset(version, arch));
    let url = sh_quote(&den_release_url(version));
    let check = match pin {
        Some(pin) => format!(
            "if [ \"$hash\" != {} ]; then echo 'checksum mismatch' >&2; exit 3; fi",
            sh_quote(pin)
        ),
        None => "get \"$u/checksums.txt\" checksums.txt\n\
                 if ! grep -q \"$hash  $f\" checksums.txt && ! grep -q \"$hash \" checksums.txt; \
                 then echo 'checksum mismatch' >&2; exit 3; fi"
            .to_string(),
    };
    format!(
        "set -e\n\
         d=$(mktemp -d)\n\
         trap 'rm -rf \"$d\"' EXIT\n\
         cd \"$d\"\n\
         f={asset}\n\
         u={url}\n\
         get() {{ if command -v curl >/dev/null 2>&1; then curl -fsSL --max-time 300 -o \"$2\" \"$1\"; else wget -q -O \"$2\" \"$1\"; fi; }}\n\
         get \"$u/$f\" \"$f\"\n\
         hash=$(sha256sum \"$f\" | cut -d' ' -f1)\n\
         {check}\n\
         tar -xzf \"$f\"\n\
         den=$(find . -type f -name den | head -n 1)\n\
         dend=$(find . -type f -name dend | head -n 1)\n\
         mkdir -p \"$HOME/.local/bin\"\n\
         cp \"$den\" \"$HOME/.local/bin/den\"\n\
         cp \"$dend\" \"$HOME/.local/bin/dend\"\n\
         chmod 755 \"$HOME/.local/bin/den\" \"$HOME/.local/bin/dend\"\n\
         printf '%s\\n' \"$hash\"\n\
         env \"$HOME/.local/bin/den\" --version"
    )
}

/// Splits [`den_fetch_command`] output: the tarball hash and the version the
/// installed den reports.
pub fn parse_den_fetch_output(text: &str) -> (Option<String>, Option<String>) {
    let sha = text
        .lines()
        .map(str::trim)
        .find(|l| l.len() == 64 && l.chars().all(|c| c.is_ascii_hexdigit()))
        .map(|l| l.to_ascii_lowercase());
    (sha, parse_den_version(text))
}

/// The version out of `zmx version` (`zmx\t\t1.0.2`).
pub fn parse_zmx_version(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let field = line.split_whitespace().nth(1)?.trim_start_matches('v');
        let digits = field.chars().next().is_some_and(|c| c.is_ascii_digit())
            && field.chars().all(|c| c.is_ascii_digit() || c == '.');
        digits.then(|| field.to_string())
    })
}

/// The version out of `den --version` (`den 0.8.0`).
pub fn parse_den_version(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|t| {
            t.chars().next().is_some_and(|c| c.is_ascii_digit())
                && t.chars().all(|c| c.is_ascii_digit() || c == '.')
        })
        .map(str::to_string)
}

/// One item `host-add` put on a host: what it is, where, and whether the
/// host had it before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestEntry {
    pub kind: String,
    pub name: String,
    pub existed: bool,
}

fn manifest_line(kind: &str, name: &str, existed: bool) -> String {
    format!(
        "{kind}\t{}\t{}\n",
        name.replace(['\t', '\n'], " "),
        u8::from(existed)
    )
}

pub fn parse_manifest(text: &str) -> Vec<ManifestEntry> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let kind = fields.next()?.trim();
            let name = fields.next()?.trim();
            let existed = fields.next()?.trim();
            (!kind.is_empty() && !name.is_empty()).then(|| ManifestEntry {
                kind: kind.to_string(),
                name: name.to_string(),
                existed: existed == "1",
            })
        })
        .collect()
}

impl ManifestEntry {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "kind": self.kind,
            "name": self.name,
            "existed": self.existed,
        })
    }

    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        Some(Self {
            kind: value["kind"].as_str()?.to_string(),
            name: value["name"].as_str()?.to_string(),
            existed: value["existed"].as_bool()?,
        })
    }
}

pub fn folds_host_install_entry(entry: &serde_json::Value) -> bool {
    entry["type"].as_str() == Some("host_add_installed")
}

/// Folds in entry order, duplicates kept: the on-host manifest accumulates
/// the same way (`cat >>`), and host status compares the two line for line.
pub fn replay_host_installs(
    entries: &[serde_json::Value],
) -> std::collections::BTreeMap<String, Vec<ManifestEntry>> {
    let mut installs: std::collections::BTreeMap<String, Vec<ManifestEntry>> =
        std::collections::BTreeMap::new();
    for entry in entries {
        match entry["type"].as_str() {
            Some("host_add_installed") => {
                let Some(host) = entry["host"].as_str() else {
                    continue;
                };
                let items = entry["items"].as_array().map_or_else(Vec::new, |items| {
                    items.iter().filter_map(ManifestEntry::from_json).collect()
                });
                installs.entry(host.to_string()).or_default().extend(items);
            }
            Some("snapshot") => {
                if let Some(carried) = entry["host_installs"].as_object() {
                    installs = carried
                        .iter()
                        .filter_map(|(host, items)| {
                            let items: Vec<ManifestEntry> = items
                                .as_array()?
                                .iter()
                                .filter_map(ManifestEntry::from_json)
                                .collect();
                            Some((host.clone(), items))
                        })
                        .collect();
                }
            }
            _ => {}
        }
    }
    installs
}

pub fn snapshot_host_installs(
    installs: &std::collections::BTreeMap<String, Vec<ManifestEntry>>,
) -> serde_json::Value {
    let mut carried = serde_json::Map::new();
    for (host, items) in installs {
        carried.insert(
            host.clone(),
            serde_json::Value::Array(items.iter().map(ManifestEntry::to_json).collect()),
        );
    }
    serde_json::Value::Object(carried)
}

/// What `host-remove` runs on the host: stop and disable the unit `add`
/// installed, delete only the files it created, turn linger off only if it was
/// the one turning it on, then drop the manifest and the empty directories.
fn undo_script(entries: &[ManifestEntry]) -> String {
    let mut script = String::new();
    for entry in entries {
        match entry.kind.as_str() {
            "linger" if !entry.existed => {
                script.push_str("loginctl disable-linger >/dev/null 2>&1 || true\n");
            }
            "file" => {
                if entry.name.ends_with("den.service") {
                    script.push_str(
                        "systemctl --user disable --now den.service >/dev/null 2>&1 || true\n",
                    );
                    script.push_str("systemctl --user daemon-reload >/dev/null 2>&1 || true\n");
                }
                if !entry.existed {
                    script.push_str(&format!("rm -f {}\n", sh_quote(&entry.name)));
                }
            }
            _ => {}
        }
    }
    script.push_str(&format!("rm -f {HOST_MANIFEST}\n"));
    script.push_str("rmdir ~/.local/state/den ~/.local/bin 2>/dev/null || true\n");
    script
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub fn zmx_asset(version: &str, arch: &str) -> String {
    format!("zmx-{version}-linux-{arch}.tar.gz")
}

fn zmx_release_url(version: &str) -> String {
    format!("https://github.com/neurosnap/zmx/releases/download/v{version}")
}

/// Where den remembers the hash of the tarball it accepted for one version
/// and architecture: a later host is then checked against the same bytes
/// instead of against whatever the server happens to serve.
pub fn zmx_pin_path_in(cache: &Path, version: &str, arch: &str) -> PathBuf {
    cache
        .join("zmx")
        .join(version)
        .join(format!("{arch}.sha256"))
}

pub fn read_zmx_pin(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let hash = text.trim();
    (hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| hash.to_ascii_lowercase())
}

pub fn write_zmx_pin(path: &Path, hash: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, format!("{hash}\n"))
}

/// The shell script that installs zmx on the host from the upstream release:
/// no upload, the architecture the host needs, checksum verified before the
/// tarball is unpacked, nothing left behind but the binary.
pub fn zmx_fetch_command(version: &str, arch: &str, pin: Option<&str>) -> String {
    let asset = sh_quote(&zmx_asset(version, arch));
    let url = sh_quote(&zmx_release_url(version));
    // The release's `.sha256` names the file by its build path, so the hash
    // is compared as a string, not through `sha256sum -c`.
    let check = match pin {
        Some(pin) => format!(
            "if [ \"$hash\" != {} ]; then echo 'checksum mismatch' >&2; exit 3; fi",
            sh_quote(pin)
        ),
        None => "get \"$u/$f.sha256\" \"$f.sha256\"\n\
                 if [ \"$hash\" != \"$(cut -d' ' -f1 \"$f.sha256\")\" ]; then echo 'checksum \
                 mismatch' >&2; exit 3; fi"
            .to_string(),
    };
    format!(
        "set -e\n\
         d=$(mktemp -d)\n\
         trap 'rm -rf \"$d\"' EXIT\n\
         cd \"$d\"\n\
         f={asset}\n\
         u={url}\n\
         get() {{ if command -v curl >/dev/null 2>&1; then curl -fsSL --max-time 300 -o \"$2\" \"$1\"; else wget -q -O \"$2\" \"$1\"; fi; }}\n\
         get \"$u/$f\" \"$f\"\n\
         hash=$(sha256sum \"$f\" | cut -d' ' -f1)\n\
         {check}\n\
         tar -xzf \"$f\"\n\
         m=$(find . -type f -name zmx | head -n 1)\n\
         mkdir -p \"$HOME/.local/bin\"\n\
         cp \"$m\" \"$HOME/.local/bin/zmx\"\n\
         chmod 755 \"$HOME/.local/bin/zmx\"\n\
         printf '%s\\n' \"$hash\"\n\
         env \"$HOME/.local/bin/zmx\" version"
    )
}

/// Splits [`zmx_fetch_command`] output: the tarball hash and the version the
/// installed binary reports.
pub fn parse_zmx_fetch_output(text: &str) -> (Option<String>, Option<String>) {
    let sha = text
        .lines()
        .map(str::trim)
        .find(|l| l.len() == 64 && l.chars().all(|c| c.is_ascii_hexdigit()))
        .map(|l| l.to_ascii_lowercase());
    (sha, parse_zmx_version(text))
}

/// Quotes `s` as one shell word that means the same to every login shell
/// ssh may run the command through: POSIX shells, zsh and fish. Single
/// quotes alone are not enough: fish treats `\'` and `\\` inside them as
/// escapes, so a quote is written as `'"'"'` and a backslash as `'"\\"'`
/// (a double-quoted backslash is literal in all of them).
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
        // An ssh config with `RemoteCommand` turns every `ssh host <cmd>`
        // into "Cannot execute command-line and remote command", and every
        // call den makes is exactly that.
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

/// `cd <path> && pwd -P`, then the host user's home, its machine key and its
/// hostname. `$HOME` and the machine key are both needed to name a workspace
/// the way the host's own dend would, so the path is printed resolved (the
/// CLI canonicalizes a local one) and `$HOME` as it is (naming does that
/// too). Needs `$(...)` like every other command den sends over ssh.
pub fn remote_path_command(path: &str) -> String {
    format!(
        "cd {} && pwd -P && printf '%s\\n' \"$HOME\" \"$(cat /etc/machine-id 2>/dev/null || true)\" \"$(cat /proc/sys/kernel/hostname /etc/hostname 2>/dev/null || true)\"",
        sh_quote(path)
    )
}

/// Splits [`remote_path_command`] output: the resolved path, the host home
/// (absolute only) and the machine key (the first non-empty of machine-id,
/// hostname and /etc/hostname).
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

/// Where a remote `den` lives: on PATH, else the user's local bin (a
/// non-interactive ssh often has a short PATH).
pub const REMOTE_DEN: &str = "env \"$(command -v den || echo $HOME/.local/bin/den)\"";

/// `den <args>` as one remote command string; every argument is quoted.
pub fn den_remote_command(args: &[&str]) -> String {
    let quoted: Vec<String> = args.iter().map(|a| sh_quote(a)).collect();
    format!("{REMOTE_DEN} {}", quoted.join(" "))
}

/// What `host-add` put on a host, one `kind<TAB>name<TAB>existed` line per
/// item, so `host-remove` can take away exactly that and nothing else.
const HOST_MANIFEST: &str = "~/.local/state/den/host-add";

const HOST_DEN_UNIT: &str = "\
[Unit]
Description=den session daemon (dend)

[Service]
ExecStart=%h/.local/bin/dend
Restart=on-failure
RestartSec=2

[Install]
WantedBy=default.target
";

/// A reverse unix-socket forward carrying the display route: connections to
/// `remote_sock` on the host reach `local_sock` here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteForward {
    pub remote_sock: String,
    pub local_sock: String,
}

/// The local end of one tab's clipboard forward: ssh binds `local_sock` on
/// this machine and forwards it to the host's own socket, so a clipboard
/// push speaks to the host dend like any other client.
pub struct ClipboardForward {
    pub local_sock: String,
    pub remote_sock: String,
}

/// The interactive ssh one tab of a remote workspace runs: a forced tty, no
/// ControlMaster (a `-R` forward registered on a shared master would
/// outlive the tab), host keys checked as always. The host's own den builds
/// the session command from its own config (`attach-session`), so no
/// command line crosses the wire - only a session name.
pub fn ssh_tab_argv(
    host: &str,
    session: &str,
    route: Option<&RouteForward>,
    clipboard: Option<&ClipboardForward>,
) -> Vec<String> {
    let mut argv = vec!["ssh".to_string(), "-t".to_string()];
    for opt in [
        "BatchMode=yes",
        "ConnectTimeout=5",
        "ServerAliveInterval=5",
        "ServerAliveCountMax=3",
        "ControlPath=none",
    ] {
        argv.push("-o".to_string());
        argv.push(opt.to_string());
    }
    if let Some(clipboard) = clipboard {
        argv.push("-o".to_string());
        argv.push("StreamLocalBindUnlink=yes".to_string());
        argv.push("-L".to_string());
        argv.push(format!(
            "{}:{}",
            clipboard.local_sock, clipboard.remote_sock
        ));
    }
    let mut command = den_remote_command(&["attach-session", session]);
    if let Some(route) = route {
        argv.push("-R".to_string());
        argv.push(format!("{}:{}", route.remote_sock, route.local_sock));
        // DEN_CLIENT names this screen in the host's listings.
        let client = crate::env::hostname().to_string();
        let client = if !client.is_empty()
            && client
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            format!(" DEN_CLIENT={client}")
        } else {
            String::new()
        };
        command = format!(
            "DEN_ROUTE={}{client} {command}",
            sh_quote(&route.remote_sock)
        );
    }
    argv.push("--".to_string());
    argv.push(host.to_string());
    argv.push(remote_tab_command(&command));
    argv
}

/// The remote command of a tab, kept readable when it cannot even start
/// (`127` not found, `126` not executable, `255` ssh): the reason stays on
/// screen until a key is pressed, instead of the tab closing on its way out.
/// A command that ran and failed on its own terms keeps its exit code and its
/// own output, because a tab that never ends is a tab nobody can close.
pub fn remote_tab_command(command: &str) -> String {
    format!(
        "sh -c {}",
        sh_quote(&format!(
            "{command} || {{ code=$?; case $code in 126|127|255) printf '\\n[den] the remote \
             command could not start (exit %s); press enter to close\\n' \"$code\"; read -r _ \
             || true ;; esac; }}"
        ))
    )
}

/// The tab of an ssh-mode open: it lets the host's own den create the workspace
/// in `dir` (no screen there, `den open` without a tty only restores sessions)
/// and then attaches that session through the host's den, so the route, the
/// clipboard forward and `DEN_CLIENT` travel with it. A plain
/// `cd <dir> && zmx attach` would draw the session without telling the host.
pub fn ssh_open_tab_argv(
    host: &str,
    dir: &str,
    session: &str,
    route: Option<&RouteForward>,
    clipboard: Option<&ClipboardForward>,
    cmd: &[String],
) -> Vec<String> {
    let mut argv = ssh_tab_argv(host, session, route, clipboard);
    let launcher = if cmd.is_empty() {
        String::new()
    } else {
        let words: Vec<String> = cmd.iter().map(|w| sh_quote(w)).collect();
        format!(" -- {}", words.join(" "))
    };
    if let Some(command) = argv.pop() {
        argv.push(format!(
            "cd {} && den open .{launcher} >/dev/null 2>&1; {command}",
            sh_quote(dir)
        ));
    }
    argv
}

/// What `den ping --json` on a host reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DenProbe {
    /// The newest protocol the peer speaks; `protocol_min` the oldest.
    pub protocol_version: u32,
    pub protocol_min: u32,
    pub compositor: bool,
    /// The host dend's runtime directory (`XDG_RUNTIME_DIR` there), where
    /// the reverse route socket goes.
    pub runtime_dir: Option<String>,
    /// Absent from a peer older than 0.8.1, which only said `compositor`.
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

    /// `None` for a peer too old to say: not knowing is not the same as no.
    pub fn has_zmx(&self) -> Option<bool> {
        self.capabilities
            .map(|caps| caps.contains(den_protocol::Capabilities::ZMX))
    }

    pub fn can_run_tools(&self) -> Option<bool> {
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

/// Parses `den ping --json` output; `None` for anything else, so a host
/// without den (or with an unrelated `den`) is never mistaken for one.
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
            .filter(|d| d.starts_with('/') && !d.chars().any(char::is_control))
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
        let transfers = argv.first().is_some_and(|p| p == "scp")
            || argv
                .iter()
                .any(|a| a.contains("github.com/neurosnap/zmx/releases"));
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

/// Appends a confirmed host key to the user's known_hosts (creating
/// `~/.ssh` 0700 and the file 0600 when missing), so BatchMode connections
/// trust exactly the key the user confirmed.
fn pin_host_key(target: &SshTarget, key: &HostKey) -> std::io::Result<()> {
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

fn stdout_string(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn stderr_string(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).trim().to_string()
}

#[derive(Clone)]
pub struct SshTransport {
    runner: Arc<dyn CommandRunner>,
    cache: PathBuf,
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

    /// Asks the host's den (`den ping --json`). `Ok(None)`: the host is
    /// reachable but runs no (compatible) den; `Err`: ssh itself failed.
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

    /// Asks the host's den to close its own screen of `project`.
    pub async fn claim(&self, host: &str, project: &str) -> Result<(), RemoteError> {
        let command = den_remote_command(&["claim", project]);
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

    /// Resolves `path` on the host: its absolute form, the host user's home
    /// directory and the host's machine key (both needed to name the workspace
    /// the way the host's own machine would; `None` where the host did not
    /// report one).
    /// The host user's home directory, as the host sees it.
    pub async fn remote_home(&self, host: &str) -> Result<String, RemoteError> {
        let output = self
            .must_succeed(&self.remote(host, "printf '%s' \"$HOME\""), None)
            .await?;
        let home = stdout_string(&output);
        if home.starts_with('/') {
            Ok(home)
        } else {
            Err(RemoteError::Failed(format!(
                "{host} reported no home directory ({home:?})"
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

    /// Provisions a host after its key is confirmed. Without a confirmed
    /// fingerprint nothing is touched: the scanned fingerprints come back
    /// as [`RemoteError::Unconfirmed`] for the user to check. With one, the
    /// matching key is pinned in known_hosts (unless ssh already knows the
    /// host, in which case ssh itself verifies it on every connection).
    pub async fn provision(
        &self,
        host: &str,
        fingerprint: Option<&str>,
        zmx_path: Option<&str>,
    ) -> Result<ProvisionInfo, RemoteError> {
        let mut warnings = Vec::new();
        let target = self.resolve(host).await;
        let keys = self.scan_host_keys(&target).await?;
        let Some(confirmed) = fingerprint else {
            return Err(RemoteError::Unconfirmed {
                message: format!(
                    "confirm the host key of {host} (den host add asks interactively, \
                     or pass --fingerprint)"
                ),
                fingerprints: keys.iter().map(|k| k.fingerprint_line.clone()).collect(),
            });
        };
        let Some(key) = keys.iter().find(|k| k.fingerprint() == Some(confirmed)) else {
            return Err(RemoteError::FingerprintMismatch(format!(
                "host keys of {host} do not match the confirmed fingerprint {confirmed}"
            )));
        };
        if target.known_hosts == Path::new("/dev/null") {
            // The user's ssh config throws known_hosts away for this host
            // (`UserKnownHostsFile /dev/null`, usually with
            // `StrictHostKeyChecking no`): there is nowhere to pin the key,
            // and plain ssh checks nothing either. That is the user's
            // choice; den does not override it, but says so.
            warnings.push(format!(
                "your ssh config sends known_hosts for {host} to /dev/null: the key you \
                 confirmed is not pinned, and ssh will not check the host key for this host"
            ));
        } else if !self.host_key_known(&target).await {
            pin_host_key(&target, key).map_err(|e| {
                RemoteError::Failed(format!(
                    "cannot record the host key in {}: {e}",
                    target.known_hosts.display()
                ))
            })?;
        }
        self.must_succeed(&self.remote(host, "true"), None)
            .await
            .map_err(|_| RemoteError::Unreachable(format!("{host} does not answer over ssh")))?;
        if let Some(command) = &target.remote_command {
            warnings.push(format!(
                "your ssh config runs `{command}` for {host}: den cannot run commands there, \
                 so sessions and the status poll fail (set `RemoteCommand none` for this host)"
            ));
        }

        let mut manifest = Vec::new();
        let (linger, lingered) = self.ensure_linger(host, &mut warnings, &mut manifest).await;

        let zmx_existed = self
            .path_exists(host, &["~/.local/bin/zmx"])
            .await
            .first()
            .copied()
            .unwrap_or(false);
        let (zmx, zmx_warnings) = self.provision_zmx(host, zmx_path).await;
        warnings.extend(zmx_warnings);
        if zmx.pushed {
            manifest.push(manifest_line("file", "~/.local/bin/zmx", zmx_existed));
        }

        let (terminfo_pushed, terminfo_files) = self.push_terminfo(host, &mut warnings).await;
        for entry in terminfo_files {
            manifest.push(manifest_line("file", &entry, false));
        }

        let den = self.provision_den(host, &mut warnings, &mut manifest).await;

        if let Err(e) = self.append_manifest(host, &manifest).await {
            warnings.push(format!("{host}: could not record what was installed: {e}"));
        }
        let items = parse_manifest(&manifest.concat());

        Ok(ProvisionInfo {
            linger,
            lingered,
            zmx_pushed: zmx.pushed,
            zmx_version: zmx.version,
            zmx_note: Some(zmx.note),
            terminfo_pushed,
            den_pushed: den.den_pushed,
            den_version: den.den_version,
            den_note: Some(den.note),
            service_installed: den.service_installed,
            service_started: den.service_started,
            warnings,
            items,
        })
    }

    /// Turns linger on when it is off, because without it the host's user
    /// manager (and with it dend) dies with the last ssh logout. Reports
    /// whether it was already on and whether this turned it on, so
    /// `host-remove` knows whether it may turn it off again.
    async fn ensure_linger(
        &self,
        host: &str,
        warnings: &mut Vec<String>,
        manifest: &mut Vec<String>,
    ) -> (bool, bool) {
        let on = match self
            .must_succeed(
                &self.remote(host, "loginctl show-user \"$USER\" --property=Linger"),
                None,
            )
            .await
        {
            Ok(output) => stdout_string(&output).contains("Linger=yes"),
            Err(_) => false,
        };
        if on {
            return (true, false);
        }
        match self
            .must_succeed(&self.remote(host, "loginctl enable-linger"), None)
            .await
        {
            Ok(_) => {
                manifest.push(manifest_line("linger", "user", false));
                (true, true)
            }
            Err(e) => {
                warnings.push(format!(
                    "could not enable linger on {host} ({}): run `loginctl enable-linger` there, \
                     with sudo if logind refuses it - until then sessions die when the last ssh \
                     logout ends the user manager",
                    e.message()
                ));
                (false, false)
            }
        }
    }

    /// Copies this machine's `den` and `dend` to the host and installs a user
    /// unit that keeps dend running there, so `den ssh` on the host finds a
    /// daemon instead of falling back to a bare shell. Nothing already on the
    /// host is replaced, and every path it does write is recorded in the
    /// manifest for [`Self::undo`].
    async fn provision_den(
        &self,
        host: &str,
        warnings: &mut Vec<String>,
        manifest: &mut Vec<String>,
    ) -> DenInstall {
        let mut install = DenInstall::default();
        let bins = ["~/.local/bin/den", "~/.local/bin/dend"];
        let unit = "~/.config/systemd/user/den.service";
        let existed = self.path_exists(host, &[bins[0], bins[1], unit]).await;
        if existed[0] && existed[1] {
            for (i, path) in bins.iter().enumerate() {
                manifest.push(manifest_line("file", path, existed[i]));
                warnings.push(format!(
                    "{host} already had {path}: left it alone, so it may not match this \
                     machine's den"
                ));
            }
            install.note = "kept".to_string();
        } else {
            // Half an install (someone deleted one binary) is put back whole:
            // the two come from one release and must match.
            for (i, path) in bins.iter().enumerate() {
                if existed[i] {
                    warnings.push(format!(
                        "{host} had {path} and gets it replaced, so the two binaries match"
                    ));
                }
            }
            let (note, from_binaries) = self
                .put_den_binaries(host, warnings, manifest, &existed)
                .await;
            install.note = note;
            if let Some(version) = from_binaries {
                install.den_pushed = true;
                install.den_version = Some(version);
            }
        }
        manifest.push(manifest_line("file", unit, existed[2]));
        if existed[2] {
            warnings.push(format!(
                "{host} already had {unit}: left it alone, so dend there starts the way its \
                 owner configured"
            ));
            return install;
        }
        if let Err(e) = self
            .must_succeed(
                &self.remote(
                    host,
                    "mkdir -p ~/.config/systemd/user && cat > ~/.config/systemd/user/den.service",
                ),
                Some(HOST_DEN_UNIT.as_bytes().to_vec()),
            )
            .await
        {
            warnings.push(format!(
                "could not install {unit} on {host}: {}",
                e.message()
            ));
            return install;
        }
        install.service_installed = true;
        if self.has_graphical_session(host).await {
            warnings.push(format!(
                "{host} runs a compositor session: den installed {unit} but did not enable it, \
                 because dend needs that session's environment (start it there, or run \
                 `systemctl --user enable --now den.service`)"
            ));
            return install;
        }
        let _ = self
            .must_succeed(&self.remote(host, "systemctl --user daemon-reload"), None)
            .await;
        match self
            .must_succeed(
                &self.remote(host, "systemctl --user enable --now den.service"),
                None,
            )
            .await
        {
            Ok(_) => install.service_started = true,
            Err(e) => warnings.push(format!(
                "installed {unit} on {host} but could not start it ({}): remote sessions there \
                 cannot be driven until dend runs",
                e.message()
            )),
        }
        install
    }

    /// The binaries themselves: the host's own release first (any
    /// architecture, checksum pinned per version and arch), this machine's
    /// binaries when that fails and the architectures match.
    async fn put_den_binaries(
        &self,
        host: &str,
        warnings: &mut Vec<String>,
        manifest: &mut Vec<String>,
        existed: &[bool],
    ) -> (String, Option<String>) {
        let version = env!("CARGO_PKG_VERSION");
        let remote = self
            .must_succeed(&self.remote(host, "uname -m"), None)
            .await
            .map(|o| stdout_string(&o))
            .unwrap_or_default();
        if let Some(arch) = den_release_arch(&remote) {
            match self.fetch_den(host, version, arch).await {
                Ok(version) => {
                    for (i, path) in ["~/.local/bin/den", "~/.local/bin/dend"].iter().enumerate() {
                        manifest.push(manifest_line("file", path, existed[i]));
                    }
                    return (format!("fetched {version} for {arch}"), Some(version));
                }
                Err(reason) => warnings.push(reason),
            }
        }
        let local_arch = std::env::consts::ARCH;
        // An architecture the host did not report is not a foreign one: copy
        // as before rather than refuse on a guess.
        let foreign = match den_release_arch(&remote) {
            Some(arch) => Some(arch) != den_release_arch(local_arch),
            None => !remote.trim().is_empty(),
        };
        if foreign {
            warnings.push(format!(
                "{host} is {}, this machine is {local_arch}: den did not fetch the {version} \
                 release there and does not copy binaries across architectures, so the host \
                 keeps its bare shell",
                if remote.trim().is_empty() {
                    "of an unknown architecture"
                } else {
                    remote.trim()
                }
            ));
            return ("none".to_string(), None);
        }
        match self
            .copy_den_binaries(host, warnings, manifest, existed)
            .await
        {
            true => (
                "copied (the host could not fetch its release)".to_string(),
                self.remote_den_version(host).await,
            ),
            false => ("none".to_string(), None),
        }
    }

    async fn fetch_den(&self, host: &str, version: &str, arch: &str) -> Result<String, String> {
        let pin_path = den_pin_path_in(&self.cache, version, arch);
        let pin = read_zmx_pin(&pin_path);
        let command = den_fetch_command(version, arch, pin.as_deref());
        let output = self
            .must_succeed(&self.remote(host, &command), None)
            .await
            .map_err(|e| match &pin {
                Some(pin) => format!(
                    "{host}: the den tarball did not match the checksum {pin} this machine accepted \
                     earlier; nothing was installed ({})",
                    e.message()
                ),
                None => format!(
                    "{host} could not fetch den {version} for {arch} ({}); falling back to this \
                     machine's binaries",
                    e.message()
                ),
            })?;
        let (sha, remote_version) = parse_den_fetch_output(&stdout_string(&output));
        if let Some(sha) = &sha
            && let Err(e) = write_zmx_pin(&pin_path, sha)
        {
            tracing::warn!("could not record the den checksum: {e}");
        }
        let remote_version = remote_version.unwrap_or_else(|| version.to_string());
        if remote_version != version {
            tracing::warn!("{host} reports den {remote_version} after installing {version}");
        }
        Ok(remote_version)
    }

    async fn copy_den_binaries(
        &self,
        host: &str,
        warnings: &mut Vec<String>,
        manifest: &mut Vec<String>,
        existed: &[bool],
    ) -> bool {
        let (Some(den), Ok(dend)) = (self.local_den_path().await, std::env::current_exe()) else {
            warnings.push(format!(
                "this machine has no den/dend binary of its own to copy to {host}: install den \
                 there yourself"
            ));
            return false;
        };
        if let Err(e) = self
            .must_succeed(&self.remote(host, "mkdir -p ~/.local/bin"), None)
            .await
        {
            warnings.push(format!(
                "could not create ~/.local/bin on {host}: {}",
                e.message()
            ));
            return false;
        }
        let mut pushed = 0;
        for (i, (local, remote)) in [(&den, "~/.local/bin/den"), (&dend, "~/.local/bin/dend")]
            .into_iter()
            .enumerate()
        {
            manifest.push(manifest_line("file", remote, existed[i]));
            if let Err(e) = self.scp_to_local_bin(host, local, file_name(remote)).await {
                warnings.push(format!("could not copy {} to {host}: {e}", local.display()));
                continue;
            }
            pushed += 1;
        }
        pushed > 0
    }

    /// What the host has now, in one round trip: `host-status` compares it
    /// with what [`Self::provision`] would put there. A host that answers only
    /// partly still reports the parts it answered, so a missing binary reads as
    /// missing rather than as an unreachable host.
    pub async fn facts(
        &self,
        host: &str,
        terminfo: Option<&str>,
    ) -> Result<HostFacts, RemoteError> {
        let terminfo_line = match terminfo {
            Some(name) => format!(
                "if infocmp {} >/dev/null 2>&1; then echo terminfo 1; else echo terminfo 0; fi\n",
                sh_quote(name)
            ),
            None => String::new(),
        };
        let script = format!(
            r#"echo "arch $(uname -m)"
echo "linger $(loginctl show-user "$USER" --property=Linger 2>/dev/null | cut -d= -f2)"
echo "den_version $({den} --version 2>&1 | head -1)"
echo "dend_version $({dend} --version 2>&1 | head -1)"
echo "zmx_version $({zmx} version 2>&1 | head -1)"
if [ -x {den} ]; then echo "den_present 1"; else echo "den_present 0"; fi
if [ -x {dend} ]; then echo "dend_present 1"; else echo "dend_present 0"; fi
if [ -x {zmx} ] || command -v zmx >/dev/null 2>&1; then echo "zmx_present 1"; else echo "zmx_present 0"; fi
if [ -e "$HOME/.config/systemd/user/den.service" ]; then echo "unit_present 1"; else echo "unit_present 0"; fi
echo "unit_active $(systemctl --user is-active den.service 2>/dev/null | head -1)"
echo "graphical $(systemctl --user is-active graphical-session.target 2>/dev/null | head -1)"
{terminfo_line}echo "host_manifest_begin"
cat "$HOME/.local/state/den/host-add" 2>/dev/null
echo "host_manifest_end"#,
            den = "$(command -v den || echo \"$HOME/.local/bin/den\")",
            dend = "$(command -v dend || echo \"$HOME/.local/bin/dend\")",
            zmx = "$(command -v zmx || echo \"$HOME/.local/bin/zmx\")",
        );
        let output = self
            .must_succeed(&self.remote(host, "sh -s"), Some(script.into_bytes()))
            .await
            .map_err(|e| RemoteError::Unreachable(e.message().to_string()))?;
        let text = stdout_string(&output);
        let mut facts = HostFacts::parse(&text, terminfo.is_some());
        facts.manifest = manifest_block(&text);
        // A shell that could not run the binary answers with prose; only
        // `den <version>` is a version.
        if facts
            .den_version
            .as_deref()
            .is_none_or(|v| parse_den_version(v).is_none())
        {
            facts.den_version = None;
        }
        if facts
            .dend_version
            .as_deref()
            .is_none_or(|v| parse_den_version(v).is_none())
        {
            facts.dend_version = None;
        }
        Ok(facts)
    }

    /// Takes back what [`Self::provision`] recorded in the manifest: its unit,
    /// the binaries it copied, linger if it was the one turning that on, and
    /// the manifest itself. Anything the host had before is left in place.
    pub async fn undo(&self, host: &str) -> Result<UndoInfo, RemoteError> {
        let output = self
            .must_succeed(
                &self.remote(host, &format!("cat {HOST_MANIFEST} 2>/dev/null || true")),
                None,
            )
            .await?;
        let entries = parse_manifest(&stdout_string(&output));
        let script = undo_script(&entries);
        self.must_succeed(&self.remote(host, "sh -s"), Some(script.into_bytes()))
            .await
            .map_err(|e| {
                RemoteError::Failed(format!(
                    "{host}: could not undo the install: {}",
                    e.message()
                ))
            })?;

        let files: Vec<String> = entries
            .iter()
            .filter(|e| e.kind == "file")
            .map(|e| e.name.clone())
            .collect();
        let refs: Vec<&str> = files.iter().map(String::as_str).collect();
        let still_there = self.path_exists(host, &refs).await;
        let mut info = UndoInfo::default();
        for (entry, there) in entries.iter().zip(still_there.iter()) {
            match (entry.existed, *there) {
                (true, _) => info.kept.push(entry.name.clone()),
                (false, true) => info
                    .warnings
                    .push(format!("could not remove {}", entry.name)),
                (false, false) => info.removed.push(entry.name.clone()),
            }
        }
        if entries.is_empty() {
            info.warnings.push(format!(
                "{host} has no record of what den installed there: only the registration was \
                 removed"
            ));
        }
        info.manifest = entries;
        Ok(info)
    }

    /// `ssh -G` resolves aliases, HostName, Port and known_hosts settings
    /// exactly as the later connections will; without it, fall back to the
    /// literal host.
    async fn resolve(&self, host: &str) -> SshTarget {
        let argv = ["ssh", "-G", "--", host].map(str::to_string);
        match self.runner.run(&argv, None).await {
            Ok(output) if output.status.success() => {
                SshTarget::from_ssh_g(&String::from_utf8_lossy(&output.stdout))
                    .unwrap_or_else(|| SshTarget::fallback(host))
            }
            _ => SshTarget::fallback(host),
        }
    }

    async fn scan_host_keys(&self, target: &SshTarget) -> Result<Vec<HostKey>, RemoteError> {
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

    async fn host_key_known(&self, target: &SshTarget) -> bool {
        let mut argv = vec!["ssh-keygen".to_string(), "-F".to_string()];
        argv.push(target.known_hosts_name());
        argv.push("-f".to_string());
        argv.push(target.known_hosts.display().to_string());
        matches!(self.runner.run(&argv, None).await, Ok(o) if o.status.success())
    }

    async fn provision_zmx(&self, host: &str, explicit: Option<&str>) -> (ZmxInstall, Vec<String>) {
        let local = self.local_zmx_version().await;
        let (plan, mut warnings) = self.zmx_plan(host, explicit, local.as_deref()).await;
        let (install, mut from_install) = match plan {
            ZmxPlan::Present { version } => (
                ZmxInstall {
                    pushed: false,
                    version: Some(version),
                    note: "present".to_string(),
                },
                Vec::new(),
            ),
            ZmxPlan::Copy { path } => self.copy_zmx_onto(host, &path, local.as_deref()).await,
            ZmxPlan::Fetch { version, arch } => self.fetch_zmx(host, &version, &arch).await,
            ZmxPlan::GiveUp { note, warning } => (
                ZmxInstall {
                    pushed: false,
                    version: None,
                    note: note.to_string(),
                },
                vec![warning],
            ),
        };
        warnings.append(&mut from_install);
        (install, warnings)
    }

    async fn zmx_plan(
        &self,
        host: &str,
        explicit: Option<&str>,
        local: Option<&str>,
    ) -> (ZmxPlan, Vec<String>) {
        if let Some(path) = explicit {
            return (
                ZmxPlan::Copy {
                    path: path.to_string(),
                },
                Vec::new(),
            );
        }
        if let Some(version) = self.remote_zmx_version(host).await {
            let warnings = version_gap(host, local, Some(&version))
                .into_iter()
                .collect();
            return (ZmxPlan::Present { version }, warnings);
        }
        let Some(local) = local else {
            return (
                ZmxPlan::GiveUp {
                    note: "missing",
                    warning: format!(
                        "{host} has no zmx and this machine has none to offer: sessions there will \
                         not survive your laptop (install zmx on both)"
                    ),
                },
                Vec::new(),
            );
        };
        let remote_arch = self
            .must_succeed(&self.remote(host, "uname -s -m"), None)
            .await
            .map(|o| stdout_string(&o))
            .unwrap_or_default();
        let arch = remote_arch
            .starts_with("Linux")
            .then(|| release_arch(remote_arch.rsplit_once(' ').map_or("", |(_, m)| m).trim()))
            .flatten();
        let Some(arch) = arch else {
            return (
                ZmxPlan::GiveUp {
                    note: "no release",
                    warning: format!(
                        "{host} reports `{remote_arch}`: no zmx release for it, sessions there will \
                         not survive your laptop (install zmx there yourself)"
                    ),
                },
                Vec::new(),
            );
        };
        (
            ZmxPlan::Fetch {
                version: local.to_string(),
                arch: arch.to_string(),
            },
            Vec::new(),
        )
    }

    async fn copy_zmx_onto(
        &self,
        host: &str,
        path: &str,
        local: Option<&str>,
    ) -> (ZmxInstall, Vec<String>) {
        match self.copy_zmx(host, path).await {
            Ok(()) => {
                let version = self.remote_zmx_version(host).await;
                let warnings = version_gap(host, local, version.as_deref())
                    .into_iter()
                    .collect();
                (
                    ZmxInstall {
                        pushed: true,
                        version,
                        note: format!("copied from {path}"),
                    },
                    warnings,
                )
            }
            Err(e) => (
                ZmxInstall {
                    pushed: false,
                    version: None,
                    note: "copy failed".to_string(),
                },
                vec![format!("could not copy {path} to {host}: {e}")],
            ),
        }
    }

    async fn fetch_zmx(&self, host: &str, version: &str, arch: &str) -> (ZmxInstall, Vec<String>) {
        let pin_path = zmx_pin_path_in(&self.cache, version, arch);
        let pin = read_zmx_pin(&pin_path);
        let command = zmx_fetch_command(version, arch, pin.as_deref());
        let output = match self.must_succeed(&self.remote(host, &command), None).await {
            Ok(output) => output,
            Err(e) => {
                if let Some(pin) = &pin {
                    return (
                        ZmxInstall {
                            pushed: false,
                            version: None,
                            note: "checksum mismatch".to_string(),
                        },
                        vec![format!(
                            "{host}: the zmx tarball did not match the checksum {pin} this machine \
                             accepted earlier; nothing was installed ({})",
                            e.message()
                        )],
                    );
                }
                return self.copy_zmx_instead(host, arch, e.message()).await;
            }
        };
        let (sha, remote_version) = parse_zmx_fetch_output(&stdout_string(&output));
        let mut warnings = Vec::new();
        if let Some(sha) = &sha
            && let Err(e) = write_zmx_pin(&pin_path, sha)
        {
            warnings.push(format!("could not record the zmx checksum: {e}"));
        }
        if let Some(remote_version) = &remote_version
            && remote_version != version
        {
            warnings.push(format!(
                "{host} reports zmx {remote_version} after installing {version}"
            ));
        }
        (
            ZmxInstall {
                pushed: true,
                version: remote_version,
                note: format!("fetched {version} for {arch}"),
            },
            warnings,
        )
    }

    async fn copy_zmx_instead(
        &self,
        host: &str,
        arch: &str,
        why: &str,
    ) -> (ZmxInstall, Vec<String>) {
        let missing = ZmxInstall {
            pushed: false,
            version: None,
            note: "missing".to_string(),
        };
        match self.local_arch().await {
            Some(local) if release_arch(&local) == Some(arch) => {
                match self.copy_local_zmx(host).await {
                    Ok(()) => (
                        ZmxInstall {
                            pushed: true,
                            version: self.remote_zmx_version(host).await,
                            note: "copied (the host could not download)".to_string(),
                        },
                        Vec::new(),
                    ),
                    Err(e) => (
                        missing,
                        vec![format!(
                            "{host} could not download zmx and the copy failed: {e}"
                        )],
                    ),
                }
            }
            _ => (
                missing,
                vec![format!(
                    "{host} could not download zmx and its architecture differs from this machine, \
                     so it cannot be copied either; sessions there will not survive your laptop \
                     ({why})"
                )],
            ),
        }
    }

    async fn local_zmx_version(&self) -> Option<String> {
        let output = self
            .runner
            .run(
                &[
                    "sh".to_string(),
                    "-c".to_string(),
                    "zmx version".to_string(),
                ],
                None,
            )
            .await
            .ok()?;
        output
            .status
            .success()
            .then(|| parse_zmx_version(&stdout_string(&output)))
            .flatten()
    }

    async fn remote_zmx_version(&self, host: &str) -> Option<String> {
        let output = self
            .must_succeed(&self.remote(host, &format!("{REMOTE_ZMX} version")), None)
            .await
            .ok()?;
        parse_zmx_version(&stdout_string(&output))
    }

    async fn local_arch(&self) -> Option<String> {
        let output = self
            .runner
            .run(&["uname".to_string(), "-m".to_string()], None)
            .await
            .ok()?;
        output
            .status
            .success()
            .then(|| stdout_string(&output))
            .filter(|a| !a.is_empty())
    }

    async fn local_zmx_path(&self) -> Option<String> {
        let output = self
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
            .ok()?;
        let path = stdout_string(&output);
        (!path.is_empty()).then_some(path)
    }

    async fn copy_local_zmx(&self, host: &str) -> Result<(), String> {
        let Some(path) = self.local_zmx_path().await else {
            return Err("zmx is not installed locally".to_string());
        };
        self.copy_zmx(host, &path).await
    }

    async fn copy_zmx(&self, host: &str, path: &str) -> Result<(), String> {
        self.must_succeed(&self.remote(host, "mkdir -p ~/.local/bin"), None)
            .await
            .map_err(|e| e.message().to_string())?;
        self.scp_to_local_bin(host, Path::new(path), "zmx")
            .await
            .map_err(|e| e.message().to_string())?;
        self.must_succeed(&self.remote(host, &format!("{REMOTE_ZMX} list")), None)
            .await
            .map_err(|e| e.message().to_string())?;
        Ok(())
    }

    async fn scp_to_local_bin(
        &self,
        host: &str,
        local: &Path,
        name: &str,
    ) -> Result<(), RemoteError> {
        let mut scp = vec!["scp".to_string()];
        scp.extend(ssh_opts());
        scp.push("--".to_string());
        scp.push(local.display().to_string());
        scp.push(format!("{host}:~/.local/bin/{name}"));
        self.must_succeed(&scp, None).await.map(|_| ())
    }

    /// Whether each path exists on the host. The script goes over stdin and
    /// runs under `sh -s`, so the host's login shell (fish, zsh) cannot change
    /// what it means.
    async fn path_exists(&self, host: &str, paths: &[&str]) -> Vec<bool> {
        if paths.is_empty() {
            return Vec::new();
        }
        let mut script = String::new();
        for path in paths {
            script.push_str(&format!("if [ -e {path} ]; then echo 1; else echo 0; fi\n"));
        }
        match self
            .must_succeed(&self.remote(host, "sh -s"), Some(script.into_bytes()))
            .await
        {
            Ok(output) => {
                let mut found: Vec<bool> = stdout_string(&output)
                    .lines()
                    .map(|l| l.trim() == "1")
                    .collect();
                found.resize(paths.len(), false);
                found
            }
            Err(_) => vec![false; paths.len()],
        }
    }

    async fn append_manifest(&self, host: &str, lines: &[String]) -> Result<(), String> {
        if lines.is_empty() {
            return Ok(());
        }
        let command = format!("mkdir -p ~/.local/state/den && cat >> {HOST_MANIFEST}");
        self.must_succeed(
            &self.remote(host, &command),
            Some(lines.concat().into_bytes()),
        )
        .await
        .map(|_| ())
        .map_err(|e| e.message().to_string())
    }

    async fn has_graphical_session(&self, host: &str) -> bool {
        self.must_succeed(
            &self.remote(host, "systemctl --user is-active graphical-session.target"),
            None,
        )
        .await
        .is_ok()
    }

    async fn local_den_path(&self) -> Option<PathBuf> {
        let output = self
            .runner
            .run(
                &[
                    "sh".to_string(),
                    "-c".to_string(),
                    "command -v den".to_string(),
                ],
                None,
            )
            .await
            .ok()?;
        let path = stdout_string(&output);
        (output.status.success() && !path.is_empty()).then(|| PathBuf::from(path))
    }

    async fn remote_den_version(&self, host: &str) -> Option<String> {
        let output = self
            .must_succeed(
                &self.remote(host, &den_remote_command(&["--version"])),
                None,
            )
            .await
            .ok()?;
        parse_den_version(&stdout_string(&output))
    }

    /// Pushes this machine's terminfo entry and returns the entries it wrote
    /// on the host (as `~` paths), so `host-remove` can take them away again.
    async fn push_terminfo(&self, host: &str, warnings: &mut Vec<String>) -> (bool, Vec<String>) {
        let Some(name) = crate::terminal::current().terminfo() else {
            return (false, Vec::new());
        };
        let terminfo = match self
            .runner
            .run(
                &["infocmp".to_string(), "-x".to_string(), name.to_string()],
                None,
            )
            .await
        {
            Ok(output) if output.status.success() => output.stdout,
            _ => {
                warnings.push(format!("{name} terminfo not found locally; skipped"));
                return (false, Vec::new());
            }
        };
        let _ = self
            .must_succeed(
                &self.remote(
                    host,
                    "mkdir -p ~/.terminfo ~/.cache/den && touch ~/.cache/den/tic-marker",
                ),
                None,
            )
            .await;
        if let Err(e) = self
            .must_succeed(&self.remote(host, "tic -x -"), Some(terminfo))
            .await
        {
            warnings.push(format!("terminfo push failed: {}", e.message()));
            return (false, Vec::new());
        }
        (true, self.written_terminfo(host).await)
    }

    /// The terminfo files the push above wrote, as `~` paths. `tic` reports
    /// nothing, so the marker file says which files are new.
    async fn written_terminfo(&self, host: &str) -> Vec<String> {
        let output = self
            .must_succeed(
                &self.remote(
                    host,
                    "find ~/.terminfo -type f -newer ~/.cache/den/tic-marker; rm -f ~/.cache/den/tic-marker",
                ),
                None,
            )
            .await;
        let Ok(home) = self.remote_home(host).await else {
            return Vec::new();
        };
        let Ok(output) = output else {
            return Vec::new();
        };
        stdout_string(&output)
            .lines()
            .filter(|line| line.starts_with(&home))
            .map(|line| format!("~{}", &line[home.len()..]))
            .collect()
    }
}

impl Default for SshTransport {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Every installed shell must read a quoted hostile string back as
    /// exactly that string, and run nothing else.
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
                    Err(_) => break, // shell not installed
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
            // The tilde must still expand, whatever follows it.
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

    type Answer = Box<dyn Fn(&[String]) -> Option<(i32, String)> + Send + Sync>;

    struct MockRunner {
        answer: Answer,
    }

    impl MockRunner {
        fn with<F>(answer: F) -> Arc<dyn CommandRunner>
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

    fn joined(argv: &[String]) -> String {
        argv.join(" ")
    }

    #[test]
    fn the_fetch_command_names_the_release_this_repo_publishes() {
        // The repository is private, so a host without credentials cannot
        // download; the URL still has to name the assets the release job
        // uploads, or the fallback copies for no reason at all.
        let command = den_fetch_command("0.8.1", "amd64", None);
        assert!(
            command.contains("https://github.com/pandalec/den/releases/download/v0.8.1"),
            "{command}"
        );
        assert!(
            command.contains("den-v0.8.1-linux-amd64.tar.gz"),
            "{command}"
        );
        assert!(command.contains("checksums.txt"), "{command}");
        assert_eq!(den_asset("0.8.1", "arm64"), "den-v0.8.1-linux-arm64.tar.gz");
        assert_eq!(den_release_arch("aarch64"), Some("arm64"));
        assert_eq!(den_release_arch("x86_64"), Some("amd64"));
        assert_eq!(den_release_arch("riscv64"), None);
        let pinned = den_fetch_command("0.8.1", "amd64", Some("abc123"));
        assert!(pinned.contains("abc123"), "{pinned}");
        assert!(!pinned.contains("checksums.txt"), "{pinned}");
    }

    #[test]
    fn release_arch_maps_what_zmx_publishes() {
        assert_eq!(release_arch("x86_64"), Some("x86_64"));
        assert_eq!(release_arch("amd64\n"), Some("x86_64"));
        assert_eq!(release_arch("aarch64"), Some("aarch64"));
        assert_eq!(release_arch("arm64"), Some("aarch64"));
        assert_eq!(release_arch("riscv64"), None);
    }

    #[test]
    fn zmx_version_comes_out_of_zmx_version() {
        assert_eq!(parse_zmx_version("zmx\t\t1.0.2\n"), Some("1.0.2".into()));
        assert_eq!(parse_zmx_version("zmx v0.9\n"), Some("0.9".into()));
        assert_eq!(parse_zmx_version("socket_dir\t/run/user/1000/zmx\n"), None);
        assert_eq!(parse_zmx_version("nothing here"), None);
    }

    #[test]
    fn fetch_command_is_usable_shell_with_and_without_a_pin() {
        let pin = "a".repeat(64);
        for value in [None, Some(pin.as_str())] {
            let command = zmx_fetch_command("1.0.2", "aarch64", value);
            let out = std::process::Command::new("sh")
                .args(["-n", "-c", &command])
                .output()
                .expect("sh");
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(
                command.contains("zmx-1.0.2-linux-aarch64.tar.gz"),
                "{command}"
            );
            assert!(command.contains("releases/download/v1.0.2"), "{command}");
        }
        let pinned = zmx_fetch_command("1.0.2", "aarch64", Some(&pin));
        assert!(pinned.contains(&pin), "{pinned}");
        assert!(pinned.contains("checksum mismatch"), "{pinned}");
        let unpinned = zmx_fetch_command("1.0.2", "aarch64", None);
        assert!(unpinned.contains("$f.sha256"), "{unpinned}");
    }

    /// Downloads the real release once to prove the script works end to end
    /// (`cargo test -- --ignored zmx_fetch`). Needs network.
    #[test]
    #[ignore]
    fn zmx_fetch_installs_the_release_for_this_arch() {
        let human = std::process::Command::new("uname")
            .arg("-m")
            .output()
            .expect("uname");
        let arch = release_arch(&String::from_utf8_lossy(&human.stdout)).expect("arch");
        let home = crate::testutil::unique_dir("zmx-fetch");
        std::fs::create_dir_all(&home).expect("home");
        let command = zmx_fetch_command("1.0.2", arch, None);
        let out = std::process::Command::new("sh")
            .args(["-c", &command])
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .output()
            .expect("sh");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let (sha, version) = parse_zmx_fetch_output(&String::from_utf8_lossy(&out.stdout));
        let sha = sha.expect("tarball hash printed");
        assert_eq!(version.as_deref(), Some("1.0.2"));
        assert!(home.join(".local/bin/zmx").is_file());
        assert!(!home.join("den").exists(), "left something behind");

        let pinned = zmx_fetch_command("1.0.2", arch, Some(&sha));
        let again = std::process::Command::new("sh")
            .args(["-c", &pinned])
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .output()
            .expect("sh");
        assert!(
            again.status.success(),
            "{}",
            String::from_utf8_lossy(&again.stderr)
        );

        let wrong = zmx_fetch_command("1.0.2", arch, Some(&"0".repeat(64)));
        let refused = std::process::Command::new("sh")
            .args(["-c", &wrong])
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .output()
            .expect("sh");
        assert_eq!(
            refused.status.code(),
            Some(3),
            "a wrong pin must be refused"
        );
        assert!(String::from_utf8_lossy(&refused.stderr).contains("checksum mismatch"));
    }

    #[test]
    fn the_pin_lives_under_the_cache_for_version_and_arch() {
        let path = zmx_pin_path_in(Path::new("/tmp/cache/den"), "1.0.2", "aarch64");
        assert!(path.ends_with("den/zmx/1.0.2/aarch64.sha256"), "{path:?}");
        assert_eq!(
            parse_zmx_fetch_output(&format!("{}\nzmx\t\t1.0.2\n", "b".repeat(64))).0,
            Some("b".repeat(64))
        );
        assert_eq!(
            parse_zmx_fetch_output("zmx\t\t1.0.2\n").1,
            Some("1.0.2".into())
        );
    }

    fn run_shell(command: &str) -> (i32, String, String) {
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("sh runs");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    #[test]
    fn a_tab_command_that_cannot_start_says_why_and_waits() {
        let (code, stdout, stderr) = run_shell(&remote_tab_command("sh -c 'exit 127'"));
        assert_eq!(code, 0, "the wrapper itself must not fail: {stderr}");
        assert!(stdout.contains("could not start (exit 127)"), "{stdout:?}");

        let (code, stdout, _) = run_shell(&remote_tab_command("printf 'it worked'"));
        assert_eq!(code, 0);
        assert_eq!(stdout, "it worked", "a working command is untouched");
    }

    #[test]
    fn a_tab_command_that_ran_and_failed_keeps_its_exit_code() {
        // The tab ends: a command that printed its own reason must not leave a
        // screen nobody can close (the claim refusal path ends this way).
        let (code, stdout, _) = run_shell(&remote_tab_command(
            "printf 'den: claimed by another screen'; exit 2",
        ));
        assert_eq!(code, 2);
        assert_eq!(stdout, "den: claimed by another screen");
    }

    #[test]
    fn a_tab_command_survives_quotes_and_dollars() {
        let inner = "printf '%s' \"a b\" ; printf '%s' \"$HOME\" >/dev/null";
        let (code, stdout, stderr) = run_shell(&remote_tab_command(inner));
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(stdout, "a b");
    }

    #[test]
    fn den_version_comes_out_of_den_version() {
        assert_eq!(parse_den_version("den 0.8.0\n"), Some("0.8.0".into()));
        assert_eq!(parse_den_version("den 0.9.1 (abc)\n"), Some("0.9.1".into()));
        assert_eq!(parse_den_version("den: not found"), None);
    }

    #[test]
    fn manifest_lines_round_trip() {
        let text = manifest_line("file", "~/.local/bin/den", false)
            + &manifest_line("file", "~/.local/bin/dend", true)
            + &manifest_line("linger", "user", false);
        assert_eq!(
            parse_manifest(&text),
            vec![
                ManifestEntry {
                    kind: "file".into(),
                    name: "~/.local/bin/den".into(),
                    existed: false,
                },
                ManifestEntry {
                    kind: "file".into(),
                    name: "~/.local/bin/dend".into(),
                    existed: true,
                },
                ManifestEntry {
                    kind: "linger".into(),
                    name: "user".into(),
                    existed: false,
                },
            ]
        );
        assert!(parse_manifest("").is_empty());
        assert!(parse_manifest("garbage\n\n").is_empty());
    }

    #[test]
    fn host_installs_fold_and_snapshot_round_trip() {
        let entries = vec![
            serde_json::json!({
                "type": "host_add_installed",
                "host": "panda@server",
                "origin": "host-add",
                "items": [
                    {"kind": "file", "name": "~/.local/bin/den", "existed": false},
                    {"kind": "linger", "name": "user", "existed": false}
                ]
            }),
            serde_json::json!({
                "type": "host_add_installed",
                "host": "panda@server",
                "origin": "host-add",
                "items": [{"kind": "file", "name": "~/.local/bin/dend", "existed": true}]
            }),
            serde_json::json!({
                "type": "host_add_installed",
                "host": "other",
                "origin": "migrated:host-add",
                "items": []
            }),
        ];
        let installs = replay_host_installs(&entries);
        assert_eq!(installs.len(), 2);
        let server = &installs["panda@server"];
        assert_eq!(server.len(), 3, "entries accumulate in order: {server:?}");
        assert_eq!(server[0].name, "~/.local/bin/den");
        assert!(!server[0].existed);
        assert_eq!(server[2].name, "~/.local/bin/dend");
        assert!(server[2].existed);
        assert!(installs["other"].is_empty());

        let carried = snapshot_host_installs(&installs);
        let snapshot = serde_json::json!({
            "type": "snapshot",
            "entries": [],
            "host_installs": carried
        });
        let mut compacted = vec![snapshot];
        compacted.push(serde_json::json!({
            "type": "host_add_installed",
            "host": "panda@server",
            "items": [{"kind": "file", "name": "~/.local/bin/zmx", "existed": false}]
        }));
        let after = replay_host_installs(&compacted);
        assert_eq!(after["panda@server"].len(), 4);
        assert_eq!(after["panda@server"][3].name, "~/.local/bin/zmx");
        assert!(
            after["other"].is_empty(),
            "the snapshot carries the empty record too"
        );

        let slice2_snapshot = serde_json::json!({"type": "snapshot", "entries": []});
        assert_eq!(
            replay_host_installs(&[slice2_snapshot, entries[0].clone()])["panda@server"].len(),
            2,
            "a snapshot without host_installs leaves the fold to the entries after it"
        );
        assert!(folds_host_install_entry(&entries[0]));
        assert!(!folds_host_install_entry(
            &serde_json::json!({"type": "host_registered"})
        ));
        assert!(!folds_host_install_entry(
            &serde_json::json!({"type": "snapshot"})
        ));
    }

    #[tokio::test]
    async fn host_facts_carry_the_on_host_manifest_block() {
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|argv| {
                let line = argv.join(" ");
                if line.contains("sh -s") {
                    return Some((
                        0,
                        "arch x86_64\nden_present 1\n\
                         host_manifest_begin\n\
                         file\t~/.local/bin/den\t0\n\
                         linger\tuser\t0\n\
                         host_manifest_end\n"
                            .to_string(),
                    ));
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("facts-manifest"),
        );
        let facts = remotes.facts("panda@server", None).await.unwrap();
        let manifest = facts.manifest.expect("the manifest block");
        assert_eq!(
            parse_manifest(&manifest.join("\n")),
            vec![
                ManifestEntry {
                    kind: "file".into(),
                    name: "~/.local/bin/den".into(),
                    existed: false,
                },
                ManifestEntry {
                    kind: "linger".into(),
                    name: "user".into(),
                    existed: false,
                },
            ]
        );
        assert_eq!(facts.arch.as_deref(), Some("x86_64"));
        assert!(facts.den_present);

        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|argv| {
                let line = argv.join(" ");
                if line.contains("sh -s") {
                    return Some((0, "arch x86_64\nden_present 1\n".to_string()));
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("facts-no-manifest"),
        );
        let facts = remotes.facts("panda@server", None).await.unwrap();
        assert!(
            facts.manifest.is_none(),
            "an answer without the markers observes nothing"
        );
    }

    #[tokio::test]
    async fn undo_takes_back_only_what_add_created() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(move |argv| {
                let line = joined(argv);
                seen.lock().unwrap().push(line.clone());
                if line.contains("cat ~/.local/state/den/host-add") {
                    return Some((
                        0,
                        "file\t~/.local/bin/den\t0\nfile\t~/.local/bin/dend\t1\n\
                         linger\tuser\t0\n"
                            .to_string(),
                    ));
                }
                if line.contains("sh -s") {
                    let rounds = seen
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|l| l.contains("sh -s"))
                        .count();
                    return Some(if rounds == 1 {
                        (0, String::new())
                    } else {
                        (0, "0\n1\n".to_string())
                    });
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("undo"),
        );
        let info = remotes.undo("panda@server").await.unwrap();
        assert_eq!(info.removed, vec!["~/.local/bin/den"]);
        assert_eq!(info.kept, vec!["~/.local/bin/dend"]);
        assert!(info.warnings.is_empty(), "{:?}", info.warnings);
        let calls = calls.lock().unwrap().join("\n");
        assert!(calls.contains("cat ~/.local/state/den/host-add"), "{calls}");
        assert_eq!(calls.matches("sh -s").count(), 2, "{calls}");
    }

    #[test]
    fn the_undo_script_leaves_what_was_there_before() {
        let entries = parse_manifest(
            "file\t~/.local/bin/den\t0\nfile\t~/.local/bin/dend\t1\n\
             file\t~/.config/systemd/user/den.service\t0\nlinger\tuser\t0\n",
        );
        let script = undo_script(&entries);
        assert!(script.contains("rm -f ~/.local/bin/den\n"), "{script}");
        assert!(!script.contains("rm -f ~/.local/bin/dend"), "{script}");
        assert!(
            script.contains("systemctl --user disable --now den.service"),
            "{script}"
        );
        assert!(
            script.contains("rm -f ~/.config/systemd/user/den.service"),
            "{script}"
        );
        assert!(script.contains("loginctl disable-linger"), "{script}");
        assert!(
            script.contains("rm -f ~/.local/state/den/host-add"),
            "{script}"
        );

        let kept = undo_script(&parse_manifest("linger\tuser\t1\n"));
        assert!(!kept.contains("disable-linger"), "{kept}");
    }

    #[tokio::test]
    async fn undo_without_a_manifest_says_so() {
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|argv| {
                let _ = argv;
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("undo-none"),
        );
        let info = remotes.undo("panda@server").await.unwrap();
        assert!(info.removed.is_empty());
        assert!(
            info.warnings.iter().any(|w| w.contains("no record")),
            "{:?}",
            info.warnings
        );
    }

    #[tokio::test]
    async fn a_host_of_another_arch_gets_its_own_release() {
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|argv| {
                let line = joined(argv);
                if line.contains("command -v den") {
                    return Some((0, "/usr/bin/den".to_string()));
                }
                if line.contains("panda@server uname -m") {
                    return Some((0, "aarch64".to_string()));
                }
                if line.contains("uname -m") {
                    return Some((0, "x86_64".to_string()));
                }
                if line.contains("for p in") {
                    return Some((0, "0\n0\n0\n".to_string()));
                }
                if line.contains("den-v0.") {
                    return Some((
                        0,
                        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n\
                         den 0.8.1\n"
                            .to_string(),
                    ));
                }
                if line.contains("is-active") {
                    return Some((3, "inactive".to_string()));
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("den-arch"),
        );
        let mut warnings = Vec::new();
        let mut manifest = Vec::new();
        let install = remotes
            .provision_den("panda@server", &mut warnings, &mut manifest)
            .await;
        assert!(install.den_pushed);
        assert_eq!(install.den_version.as_deref(), Some("0.8.1"));
        assert!(install.note.contains("arm64"), "{}", install.note);
        assert!(
            manifest.concat().contains("file\t~/.local/bin/den\t0"),
            "{manifest:?}"
        );
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[tokio::test]
    async fn a_host_of_another_arch_without_a_release_gets_nothing() {
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|argv| {
                let line = joined(argv);
                if line.contains("command -v den") {
                    return Some((0, "/usr/bin/den".to_string()));
                }
                if line.contains("panda@server uname -m") {
                    return Some((0, "riscv64".to_string()));
                }
                if line.contains("uname -m") {
                    return Some((0, "x86_64".to_string()));
                }
                if line.contains("for p in") {
                    return Some((0, "0\n0\n0\n".to_string()));
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("den-arch-none"),
        );
        let mut warnings = Vec::new();
        let mut manifest = Vec::new();
        let install = remotes
            .provision_den("panda@server", &mut warnings, &mut manifest)
            .await;
        assert!(!install.den_pushed);
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("does not copy binaries")),
            "{warnings:?}"
        );
    }

    #[tokio::test]
    async fn provision_den_copies_the_binaries_and_starts_the_unit() {
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|argv| {
                let line = joined(argv);
                if line == "uname -m" {
                    return Some((0, "x86_64".to_string()));
                }
                if line.contains("den-v0.") {
                    // No route out: the host cannot fetch its own release.
                    return Some((2, "curl: no route to host".to_string()));
                }
                if line.contains("--version") {
                    return Some((0, "den 0.8.0".to_string()));
                }
                if line.contains("command -v den") {
                    return Some((0, "/usr/bin/den".to_string()));
                }
                if line.contains("for p in") {
                    return Some((0, "0\n0\n0\n".to_string()));
                }
                if line.contains("panda@server uname -m") {
                    // The copy fallback needs the host to share this machine's
                    // architecture, on any runner.
                    return Some((0, std::env::consts::ARCH.to_string()));
                }
                if line.contains("is-active") {
                    return Some((3, "inactive".to_string()));
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("den-install"),
        );
        let mut warnings = Vec::new();
        let mut manifest = Vec::new();
        let install = remotes
            .provision_den("panda@server", &mut warnings, &mut manifest)
            .await;
        assert!(install.den_pushed);
        assert_eq!(install.den_version.as_deref(), Some("0.8.0"));
        assert!(install.service_installed);
        assert!(install.service_started);
        assert!(
            install.note.contains("copied"),
            "the fallback says it copied: {}",
            install.note
        );
        assert!(
            warnings.iter().any(|w| w.contains("could not fetch den")),
            "the failed fetch is said out loud: {warnings:?}"
        );
        let manifest = manifest.concat();
        assert!(manifest.contains("file\t~/.local/bin/den\t0"), "{manifest}");
        assert!(
            manifest.contains("file\t~/.config/systemd/user/den.service\t0"),
            "{manifest}"
        );
    }

    #[tokio::test]
    async fn a_host_with_its_own_den_keeps_it() {
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|argv| {
                let line = joined(argv);
                if line == "uname -m" {
                    return Some((0, "x86_64".to_string()));
                }
                if line.contains("command -v den") {
                    return Some((0, "/usr/bin/den".to_string()));
                }
                if line.contains("sh -s") {
                    return Some((0, "1\n1\n1\n".to_string()));
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("den-present"),
        );
        let mut warnings = Vec::new();
        let mut manifest = Vec::new();
        let install = remotes
            .provision_den("panda@server", &mut warnings, &mut manifest)
            .await;
        assert!(!install.den_pushed);
        assert!(!install.service_installed);
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("already had ~/.local/bin/den")),
            "{warnings:?}"
        );
        assert!(
            manifest.concat().contains("file\t~/.local/bin/den\t1"),
            "{:?}",
            manifest
        );
    }

    #[tokio::test]
    async fn half_an_install_is_put_back_whole() {
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|argv| {
                let line = joined(argv);
                if line.contains("den-v0.") {
                    return Some((2, "curl: no route to host".to_string()));
                }
                if line.contains("--version") {
                    return Some((0, "den 0.8.1".to_string()));
                }
                if line.contains("command -v den") {
                    return Some((0, "/usr/bin/den".to_string()));
                }
                if line.contains("sh -s") {
                    // den was deleted by hand; dend and the unit are there.
                    return Some((0, "0\n1\n1\n".to_string()));
                }
                if line.contains("panda@server uname -m") {
                    // The copy fallback needs the host to share this machine's
                    // architecture, on any runner.
                    return Some((0, std::env::consts::ARCH.to_string()));
                }
                if line.contains("is-active") {
                    return Some((3, "inactive".to_string()));
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("den-half"),
        );
        let mut warnings = Vec::new();
        let mut manifest = Vec::new();
        let install = remotes
            .provision_den("panda@server", &mut warnings, &mut manifest)
            .await;
        assert!(install.den_pushed, "the deleted binary comes back");
        assert!(
            warnings.iter().any(|w| w.contains("gets it replaced")),
            "the replaced one is said out loud: {warnings:?}"
        );
        let manifest = manifest.concat();
        assert!(
            manifest.contains("file\t~/.local/bin/den\t0"),
            "the new binary is den's to remove: {manifest}"
        );
        assert!(
            manifest.contains("file\t~/.local/bin/dend\t1"),
            "the replaced one is left to its owner: {manifest}"
        );
    }

    #[tokio::test]
    async fn a_compositor_session_keeps_its_own_unit_disabled() {
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|argv| {
                let line = joined(argv);
                if line == "uname -m" {
                    return Some((0, "x86_64".to_string()));
                }
                if line.contains("command -v den") {
                    return Some((0, "/usr/bin/den".to_string()));
                }
                if line.contains("for p in") {
                    return Some((0, "0\n0\n0\n".to_string()));
                }
                if line.contains("is-active") {
                    return Some((0, "active".to_string()));
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("den-graphical"),
        );
        let mut warnings = Vec::new();
        let mut manifest = Vec::new();
        let install = remotes
            .provision_den("panda@server", &mut warnings, &mut manifest)
            .await;
        assert!(install.service_installed);
        assert!(!install.service_started);
        assert!(
            warnings.iter().any(|w| w.contains("did not enable it")),
            "{warnings:?}"
        );
    }

    #[tokio::test]
    async fn a_host_that_has_zmx_keeps_it() {
        let cache = crate::testutil::unique_dir("zmx-cache");
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|argv| {
                let line = joined(argv);
                (line.contains("version") || line.contains("sh -c zmx version"))
                    .then(|| (0, "zmx\t\t1.0.2\n".to_string()))
            }),
            cache,
        );
        let (install, warnings) = remotes.provision_zmx("panda@server", None).await;
        assert_eq!(install.note, "present");
        assert!(!install.pushed);
        assert_eq!(install.version.as_deref(), Some("1.0.2"));
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[tokio::test]
    async fn no_zmx_anywhere_is_a_warning_not_an_error() {
        let cache = crate::testutil::unique_dir("zmx-cache");
        let remotes = SshTransport::with_runner_and_cache(MockRunner::with(|_| None), cache);
        let (install, warnings) = remotes.provision_zmx("panda@server", None).await;
        assert_eq!(install.note, "missing");
        assert!(!install.pushed);
        assert!(
            warnings.iter().any(|w| w.contains("has no zmx")),
            "{warnings:?}"
        );
    }

    #[tokio::test]
    async fn a_host_without_zmx_fetches_its_own_release() {
        let sha = "c".repeat(64);
        let cache = crate::testutil::unique_dir("zmx-cache");
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with({
                let sha = sha.clone();
                move |argv| {
                    let line = joined(argv);
                    if line.contains("sh -c zmx version") {
                        Some((0, "zmx\t\t1.0.2\n".to_string()))
                    } else if line.contains("uname -s -m") {
                        Some((0, "Linux aarch64".to_string()))
                    } else if line.contains("releases/download") {
                        Some((0, format!("{sha}\nzmx\t\t1.0.2\n")))
                    } else {
                        None
                    }
                }
            }),
            cache,
        );
        let (install, warnings) = remotes.provision_zmx("panda@server", None).await;
        assert!(install.pushed);
        assert_eq!(install.note, "fetched 1.0.2 for aarch64");
        assert_eq!(install.version.as_deref(), Some("1.0.2"));
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[tokio::test]
    async fn a_failed_fetch_on_another_arch_warns_instead_of_failing() {
        let cache = crate::testutil::unique_dir("zmx-cache");
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|argv| {
                let line = joined(argv);
                if line.contains("sh -c zmx version") {
                    Some((0, "zmx\t\t1.0.2\n".to_string()))
                } else if line.contains("uname -s -m") {
                    Some((0, "Linux aarch64".to_string()))
                } else if line.contains("releases/download") {
                    Some((1, String::new()))
                } else if line.starts_with("uname -m") {
                    Some((0, "x86_64".to_string()))
                } else {
                    None
                }
            }),
            cache,
        );
        let (install, warnings) = remotes.provision_zmx("panda@server", None).await;
        assert!(!install.pushed);
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("architecture differs from this machine")),
            "{warnings:?}"
        );
    }

    async fn zmx_plan_of(
        local: Option<&'static str>,
        remote: Option<&'static str>,
        arch: &'static str,
        explicit: Option<&'static str>,
    ) -> String {
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(move |argv| {
                let line = joined(argv);
                if line.contains("uname -s -m") {
                    return Some((0, arch.to_string()));
                }
                if line.contains("version") {
                    return remote.map(|v| (0, format!("zmx\t\t{v}\n")));
                }
                None
            }),
            crate::testutil::unique_dir("zmx-cache"),
        );
        match remotes.zmx_plan("panda@server", explicit, local).await.0 {
            ZmxPlan::Present { .. } => "present".to_string(),
            ZmxPlan::Copy { .. } => "copy".to_string(),
            ZmxPlan::Fetch { version, arch } => format!("fetch {version} {arch}"),
            ZmxPlan::GiveUp { note, .. } => format!("give up: {note}"),
        }
    }

    #[tokio::test]
    async fn the_zmx_plan_has_one_arm_per_case_in_fallback_order() {
        assert_eq!(
            zmx_plan_of(
                Some("1.0.2"),
                Some("1.0.2"),
                "Linux aarch64",
                Some("/opt/zmx")
            )
            .await,
            "copy",
            "an explicit binary wins over what the host already has"
        );
        assert_eq!(
            zmx_plan_of(Some("1.0.2"), Some("1.0.2"), "Linux aarch64", None).await,
            "present"
        );
        assert_eq!(
            zmx_plan_of(None, None, "Linux aarch64", None).await,
            "give up: missing"
        );
        assert_eq!(
            zmx_plan_of(Some("1.0.2"), None, "Darwin arm64", None).await,
            "give up: no release"
        );
        assert_eq!(
            zmx_plan_of(Some("1.0.2"), None, "Linux aarch64", None).await,
            "fetch 1.0.2 aarch64"
        );
    }

    #[tokio::test]
    async fn an_explicit_zmx_binary_is_copied_instead() {
        let cache = crate::testutil::unique_dir("zmx-cache");
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(|argv| {
                let line = joined(argv);
                if line.starts_with("scp") || line.contains("mkdir -p") || line.contains(" list") {
                    Some((0, String::new()))
                } else if line.contains("version") {
                    Some((0, "zmx\t\t1.0.2\n".to_string()))
                } else {
                    None
                }
            }),
            cache,
        );
        let (install, warnings) = remotes
            .provision_zmx("panda@server", Some("/opt/zmx"))
            .await;
        assert!(install.pushed);
        assert!(install.note.contains("/opt/zmx"), "{}", install.note);
        assert!(warnings.is_empty(), "{warnings:?}");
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

    /// The command ssh runs must work in every login shell it can meet, and
    /// report the directory the way the CLI canonicalizes a local one (a
    /// symlinked path would otherwise name the workspace differently on the
    /// host than on the machine that opened it), the home and a machine key.
    #[test]
    fn remote_path_command_works_in_every_installed_shell() {
        let dir = crate::testutil::unique_dir("remote-path");
        let home = dir.join("home");
        let project = home.join("My Dir");
        std::fs::create_dir_all(&project).unwrap();
        let link = dir.join("link");
        std::os::unix::fs::symlink(&project, &link).unwrap();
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
            assert_eq!(path, project.display().to_string(), "{shell} path");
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
        // The slash stays unquoted: bash does not expand a tilde before a quoted slash.
        assert_eq!(sh_quote("~/my projects"), "~/'my projects'");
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
            "env \"$(command -v zmx || echo $HOME/.local/bin/zmx)\" attach --labels 'kind=project kind=workspace dir=/home/p/my projects' abcd1234-den nvim"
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
    fn tab_argv_has_a_tty_no_shared_master_and_only_a_session_name() {
        let argv = ssh_tab_argv("p@desktop", "abcd1234-den:lazygit", None, None);
        assert_eq!(argv[0], "ssh");
        assert!(argv.contains(&"-t".to_string()));
        assert!(argv.contains(&"BatchMode=yes".to_string()));
        assert!(argv.contains(&"ControlPath=none".to_string()));
        assert!(
            !argv
                .iter()
                .any(|a| a.contains("StrictHostKeyChecking") || a.contains("UserKnownHostsFile"))
        );
        let dash = argv.iter().position(|a| a == "--").unwrap();
        assert_eq!(argv[dash + 1], "p@desktop");
        let command = argv.last().unwrap();
        assert!(command.starts_with("sh -c "), "{command}");
        assert!(
            command.contains(
                "env \"$(command -v den || echo $HOME/.local/bin/den)\" \
                 attach-session abcd1234-den:lazygit"
            ),
            "{command}"
        );
        assert!(command.contains("read -r _ || true"), "{command}");
    }

    #[test]
    fn tab_argv_forwards_the_route_and_quotes_hostile_names() {
        let route = RouteForward {
            remote_sock: "/run/user/1000/den/client-ab12.sock".to_string(),
            local_sock: "/run/user/1000/den-client.sock".to_string(),
        };
        let argv = ssh_tab_argv("p@desktop", "x; rm -rf ~", Some(&route), None);
        let r = argv.iter().position(|a| a == "-R").unwrap();
        assert_eq!(
            argv[r + 1],
            "/run/user/1000/den/client-ab12.sock:/run/user/1000/den-client.sock"
        );
        let command = argv.last().unwrap();
        assert!(command.starts_with("sh -c "), "{command}");
        assert!(
            command.contains("DEN_ROUTE=/run/user/1000/den/client-ab12.sock "),
            "{command}"
        );
        assert!(command.contains("attach-session"), "{command}");
        assert!(command.contains("x; rm -rf ~"), "{command}");
        assert!(
            command.ends_with("esac; }'"),
            "the tab keeps its wrapper: {command}"
        );
    }

    #[test]
    fn tab_argv_forwards_the_clipboard_socket_to_the_hosts_own() {
        let clipboard = ClipboardForward {
            local_sock: "/run/user/1000/den/clip-ab12.sock".to_string(),
            remote_sock: "/run/user/1000/den.sock".to_string(),
        };
        let argv = ssh_tab_argv("p@desktop", "abcd1234-den", None, Some(&clipboard));
        let l = argv.iter().position(|a| a == "-L").unwrap();
        assert_eq!(
            argv[l + 1],
            "/run/user/1000/den/clip-ab12.sock:/run/user/1000/den.sock"
        );
        assert!(
            argv.iter().any(|a| a == "StreamLocalBindUnlink=yes"),
            "a stale socket file would keep the second tab from binding: {argv:?}"
        );
    }

    #[test]
    fn a_peer_that_only_says_it_draws_is_read_without_capabilities() {
        let probe = parse_ping(
            "{\"protocol_version\":1,\"compositor\":true,\"runtime_dir\":\"/run/user/1000\"}",
        )
        .unwrap();
        assert_eq!(probe.protocol_min, 1);
        assert!(probe.speaks_our_protocol());
        assert!(probe.can_draw());
        assert_eq!(probe.has_zmx(), None);
        assert_eq!(probe.can_run_tools(), None);
        assert!(probe.capabilities_summary().contains("older den"));
    }

    #[test]
    fn announced_capabilities_are_what_the_caller_asks_about() {
        use den_protocol::Capabilities;
        let caps = Capabilities::DRAW.union(Capabilities::USER_SESSION);
        let probe = parse_ping(&format!(
            "{{\"protocol_version\":1,\"compositor\":true,\"capabilities\":{},\"arch\":\"aarch64\"}}",
            caps.0
        ))
        .unwrap();
        assert!(probe.can_draw());
        assert_eq!(probe.has_zmx(), Some(false));
        assert_eq!(probe.can_run_tools(), Some(false));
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
        assert!(!ahead.speaks_our_protocol());
        let spanning = parse_ping(
            "{\"protocol_version\":2,\"protocol_min\":1,\"compositor\":false,\"capabilities\":2}",
        )
        .unwrap();
        assert_eq!(spanning.protocol_range(), "1-2");
        assert!(spanning.speaks_our_protocol());
    }

    #[test]
    fn a_shell_that_could_not_run_the_binary_is_not_a_version() {
        let facts = HostFacts::parse(
            "den_version sh: 1: /home/p/.local/bin/den: not found\ngraphical active\n",
            false,
        );
        assert!(facts.den_version.is_some(), "the raw line is kept");
        assert_eq!(facts.graphical, Some(true));
        assert!(parse_den_version("sh: 1: den: not found").is_none());
        assert_eq!(parse_den_version("den 0.8.1"), Some("0.8.1".to_string()));
        assert_eq!(parse_den_version("dend 0.8.1"), Some("0.8.1".to_string()));
    }

    #[test]
    fn host_facts_are_read_from_the_keys_the_probe_prints() {
        let text = "\
arch aarch64
linger yes
den_version den 0.8.1
dend_version dend 0.8.1
zmx_version zmx 0.4.0
den_present 1
dend_present 1
zmx_present 1
unit_present 1
unit_active active
terminfo 0
";
        let facts = HostFacts::parse(text, true);
        assert_eq!(facts.arch.as_deref(), Some("aarch64"));
        assert_eq!(facts.linger, Some(true));
        assert_eq!(facts.den_version.as_deref(), Some("den 0.8.1"));
        assert_eq!(facts.zmx_version.as_deref(), Some("zmx 0.4.0"));
        assert!(facts.unit_present);
        assert_eq!(facts.unit_active, Some(true));
        assert_eq!(facts.terminfo, Some(false));
        let quiet = HostFacts::parse("unit_active inactive\n", false);
        assert_eq!(quiet.unit_active, Some(false));
        assert_eq!(quiet.terminfo, None, "not asked, not answered");
        assert!(!quiet.den_present);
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
