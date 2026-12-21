use crate::ssh::{
    REMOTE_DEN, REMOTE_ZMX, RemoteError, SshTransport, pin_host_key, sh_quote, ssh_opts,
    stdout_string,
};
use crate::ssh_manifest::{
    HOST_MANIFEST, ManifestEntry, UndoInfo, dedupe_manifest, manifest_block, manifest_line,
    parse_manifest, undo_script,
};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
pub struct ReleaseSpec {
    pub name: &'static str,
    pub repo: &'static str,
    pub asset: fn(&str, &str) -> String,
    pub bins: &'static [&'static str],
    pub version_arg: &'static str,
    pub parse_version: fn(&str) -> Option<String>,
    pub checksum: Checksum,
    pub remote: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Checksum {
    ChecksumsTxt,
    AssetSha256,
}

pub const DEN_SPEC: ReleaseSpec = ReleaseSpec {
    name: "den",
    repo: DEN_RELEASE_REPO,
    asset: den_asset,
    bins: &["den", "dend"],
    version_arg: "--version",
    parse_version: parse_den_version,
    checksum: Checksum::ChecksumsTxt,
    remote: REMOTE_DEN,
};

pub const ZMX_SPEC: ReleaseSpec = ReleaseSpec {
    name: "zmx",
    repo: "neurosnap/zmx",
    asset: zmx_asset,
    bins: &["zmx"],
    version_arg: "version",
    parse_version: parse_zmx_version,
    checksum: Checksum::AssetSha256,
    remote: REMOTE_ZMX,
};

pub fn release_asset(spec: &ReleaseSpec, version: &str, arch: &str) -> String {
    (spec.asset)(version, arch)
}

pub fn release_url(spec: &ReleaseSpec, version: &str) -> String {
    format!(
        "https://github.com/{}/releases/download/v{version}",
        spec.repo
    )
}

pub fn pin_path_in(spec: &ReleaseSpec, cache: &Path, version: &str, arch: &str) -> PathBuf {
    cache
        .join(spec.name)
        .join(version)
        .join(format!("{arch}.sha256"))
}

pub fn read_pin(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let hash = text.trim();
    (hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| hash.to_ascii_lowercase())
}

pub fn write_pin(path: &Path, hash: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, format!("{hash}\n"))
}

pub fn parse_fetch_output(spec: &ReleaseSpec, text: &str) -> (Option<String>, Option<String>) {
    let sha = text
        .lines()
        .map(str::trim)
        .find(|l| l.len() == 64 && l.chars().all(|c| c.is_ascii_hexdigit()))
        .map(|l| l.to_ascii_lowercase());
    (sha, (spec.parse_version)(text))
}

fn install_script(spec: &ReleaseSpec) -> String {
    let mut script = String::new();
    for bin in spec.bins {
        script.push_str(&format!(
            "{bin}=$(find . -type f -name {bin} | head -n 1)\n"
        ));
    }
    script.push_str("mkdir -p \"$HOME/.local/bin\"\n");
    for bin in spec.bins {
        script.push_str(&format!("cp \"${bin}\" \"$HOME/.local/bin/{bin}\"\n"));
    }
    let targets = spec
        .bins
        .iter()
        .map(|bin| format!("\"$HOME/.local/bin/{bin}\""))
        .collect::<Vec<_>>()
        .join(" ");
    script.push_str(&format!("chmod 755 {targets}\n"));
    script.push_str("printf '%s\\n' \"$hash\"\n");
    script.push_str(&format!(
        "env \"$HOME/.local/bin/{}\" {}",
        spec.bins[0], spec.version_arg
    ));
    script
}

pub fn fetch_command(spec: &ReleaseSpec, version: &str, arch: &str, pin: Option<&str>) -> String {
    let asset = sh_quote(&release_asset(spec, version, arch));
    let url = sh_quote(&release_url(spec, version));
    let check = match pin {
        Some(pin) => format!(
            "if [ \"$hash\" != {} ]; then echo 'checksum mismatch' >&2; exit 3; fi",
            sh_quote(pin)
        ),
        None => match spec.checksum {
            Checksum::ChecksumsTxt => "get \"$u/checksums.txt\" checksums.txt\n\
                 if ! grep -q \"$hash  $f\" checksums.txt && ! grep -q \"$hash \" checksums.txt; \
                 then echo 'checksum mismatch' >&2; exit 3; fi"
                .to_string(),
            Checksum::AssetSha256 => "get \"$u/$f.sha256\" \"$f.sha256\"\n\
                 if [ \"$hash\" != \"$(cut -d' ' -f1 \"$f.sha256\")\" ]; then echo 'checksum \
                 mismatch' >&2; exit 3; fi"
                .to_string(),
        },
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
         {install}",
        install = install_script(spec),
    )
}

pub fn release_arch(uname_m: &str) -> Option<&'static str> {
    match uname_m.trim() {
        "x86_64" | "amd64" => Some("x86_64"),
        "aarch64" | "arm64" => Some("aarch64"),
        _ => None,
    }
}

pub const DEN_RELEASE_REPO: &str = "pandalec/den";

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

pub fn parse_den_version(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|t| {
            t.chars().next().is_some_and(|c| c.is_ascii_digit())
                && t.chars().all(|c| c.is_ascii_digit() || c == '.')
        })
        .map(str::to_string)
}

pub fn parse_zmx_version(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let field = line.split_whitespace().nth(1)?.trim_start_matches('v');
        let digits = field.chars().next().is_some_and(|c| c.is_ascii_digit())
            && field.chars().all(|c| c.is_ascii_digit() || c == '.');
        digits.then(|| field.to_string())
    })
}

pub fn zmx_asset(version: &str, arch: &str) -> String {
    format!("zmx-{version}-linux-{arch}.tar.gz")
}

fn checksum_for_asset(text: &str, asset: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let hash = fields.next()?;
        let named = fields.any(|field| field.ends_with(asset));
        (named && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    })
}

#[derive(Debug, Clone, Default)]
struct Install {
    pushed: bool,
    version: Option<String>,
    service_installed: bool,
    service_started: bool,
    note: String,
}

enum ZmxPlan {
    Present { version: String },
    Copy { path: String },
    Fetch { version: String, arch: String },
    GiveUp { note: &'static str, warning: String },
}

fn version_gap(host: &str, local: Option<&str>, remote: Option<&str>) -> Option<String> {
    match (local, remote) {
        (Some(local), Some(remote)) if local != remote => Some(format!(
            "{host} runs zmx {remote}, this machine {local}: the session list there may not \
             parse as expected (install the same version on both)"
        )),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProvisionInfo {
    pub linger: bool,
    pub lingered: bool,
    pub zmx_pushed: bool,
    pub zmx_version: Option<String>,
    pub zmx_note: Option<String>,
    pub terminfo_pushed: bool,
    pub den_pushed: bool,
    pub den_version: Option<String>,
    pub den_note: Option<String>,
    pub service_installed: bool,
    pub service_started: bool,
    pub warnings: Vec<String>,
    pub items: Vec<ManifestEntry>,
}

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
    pub fzf_present: bool,
    pub unit_present: bool,
    pub unit_active: Option<bool>,
    pub terminfo: Option<bool>,
    pub graphical: Option<bool>,
    pub manifest: Option<Vec<String>>,
}

impl HostFacts {
    pub fn parse(text: &str, terminfo_asked: bool) -> Self {
        let mut facts = HostFacts::default();
        for line in text.lines() {
            let Some((key, value)) = line.trim().split_once(' ') else {
                continue;
            };
            let value = value.trim();
            let value = value
                .chars()
                .filter(|c| !c.is_control() || *c == '\t')
                .collect::<String>();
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
                "fzf_present" => facts.fzf_present = flag == Some(true),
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

fn facts_script(terminfo: Option<&str>) -> String {
    let terminfo_line = match terminfo {
        Some(name) => format!(
            "if infocmp {} >/dev/null 2>&1; then echo terminfo 1; else echo terminfo 0; fi\n",
            sh_quote(name)
        ),
        None => String::new(),
    };
    // Safety trap: the raw string must close with ""# - a lone "# eats the shell quote.
    format!(
        r#"echo "arch $(uname -m)"
echo "linger $(loginctl show-user "$USER" --property=Linger 2>/dev/null | cut -d= -f2)"
echo "den_version $({den} --version 2>&1 | head -1)"
echo "dend_version $({dend} --version 2>&1 | head -1)"
echo "zmx_version $({zmx} version 2>&1 | head -1)"
if [ -x {den} ]; then echo "den_present 1"; else echo "den_present 0"; fi
if [ -x {dend} ]; then echo "dend_present 1"; else echo "dend_present 0"; fi
if [ -x {zmx} ] || command -v zmx >/dev/null 2>&1; then echo "zmx_present 1"; else echo "zmx_present 0"; fi
if command -v fzf >/dev/null 2>&1 || [ -x "$HOME/.local/bin/fzf" ]; then echo "fzf_present 1"; else echo "fzf_present 0"; fi
if [ -e "$HOME/.config/systemd/user/den.service" ]; then echo "unit_present 1"; else echo "unit_present 0"; fi
echo "unit_active $(systemctl --user is-active den.service 2>/dev/null | head -1)"
echo "graphical $(systemctl --user is-active graphical-session.target 2>/dev/null | head -1)"
{terminfo_line}echo "host_manifest_begin"
cat "$HOME/.local/state/den/host-add" 2>/dev/null
echo "host_manifest_end""#,
        den = "$(command -v den || echo \"$HOME/.local/bin/den\")",
        dend = "$(command -v dend || echo \"$HOME/.local/bin/dend\")",
        zmx = "$(command -v zmx || echo \"$HOME/.local/bin/zmx\")",
    )
}

const HOST_DEN_UNIT: &str = "\
[Unit]
Description=den session daemon (dend)

[Service]
Environment=PATH=%h/.local/bin:/usr/local/bin:/usr/bin:/bin
ExecStart=%h/.local/bin/dend
Restart=on-failure
RestartSec=2
# Child processes must survive a daemon restart.
KillMode=process

[Install]
WantedBy=default.target
";

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub(crate) const MANAGED_TOOLS: [&str; 4] = [
    "~/.local/bin/den",
    "~/.local/bin/dend",
    "~/.local/bin/zmx",
    "~/.config/systemd/user/den.service",
];

fn unrecorded_present(
    recorded: &std::collections::HashSet<String>,
    present: &[bool],
) -> Vec<String> {
    MANAGED_TOOLS
        .iter()
        .zip(present)
        .filter(|(path, there)| **there && !recorded.contains(**path))
        .map(|(path, _)| path.to_string())
        .collect()
}

fn apply_ownership(
    lines: &[String],
    unrecorded: &[String],
    confirmed: &std::collections::HashSet<String>,
) -> Vec<String> {
    let mut entries = parse_manifest(&lines.concat());
    for entry in entries.iter_mut() {
        if unrecorded.iter().any(|path| path == &entry.name) {
            entry.existed = !confirmed.contains(&entry.name);
        }
    }
    for path in unrecorded {
        if !entries.iter().any(|e| e.name == *path) {
            entries.push(ManifestEntry {
                kind: "file".to_string(),
                name: path.clone(),
                existed: !confirmed.contains(path),
            });
        }
    }
    entries
        .iter()
        .map(|e| manifest_line(&e.kind, &e.name, e.existed))
        .collect()
}

impl SshTransport {
    /// Without a confirmed fingerprint nothing is touched; with one, the matching
    /// key is pinned in known_hosts (ssh itself verifies a host it already knows).
    pub async fn provision(
        &self,
        host: &str,
        fingerprint: Option<&str>,
        zmx_path: Option<&str>,
        take_back: Option<&[String]>,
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
            // `UserKnownHostsFile /dev/null` leaves nowhere to pin the key and plain ssh
            // checks nothing either; that is the user's choice - den warns, never overrides.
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

        let recorded = self.recorded_tool_paths(host).await;
        let present = self.path_exists(host, &MANAGED_TOOLS).await;
        let unrecorded = unrecorded_present(&recorded, &present);
        let owned: std::collections::HashSet<String> =
            take_back.unwrap_or(&[]).iter().cloned().collect();
        if !unrecorded.is_empty() && take_back.is_none() {
            let tools = self.tool_descriptions(host, &unrecorded).await;
            return Err(RemoteError::ConfirmTools {
                message: format!("{host} has tools den has no record of installing"),
                tools,
            });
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
        if zmx.pushed || zmx_existed {
            manifest.push(manifest_line("file", "~/.local/bin/zmx", zmx_existed));
        }

        let (terminfo_pushed, terminfo_files, terminfo_existed) =
            self.push_terminfo(host, &mut warnings).await;
        for entry in terminfo_files {
            manifest.push(manifest_line("file", &entry, terminfo_existed));
        }

        let den = self.provision_den(host, &mut warnings, &mut manifest).await;

        let manifest = apply_ownership(&manifest, &unrecorded, &owned);
        let items = match self.append_manifest(host, &manifest).await {
            Ok(recorded) => parse_manifest(&recorded),
            Err(e) => {
                warnings.push(format!("{host}: could not record what was installed: {e}"));
                parse_manifest(&manifest.concat())
            }
        };

        match self
            .facts(host, crate::terminal::current().terminfo())
            .await
        {
            Ok(facts) if facts.den_present && !facts.fzf_present => warnings.push(format!(
                "no fzf on {host}: the new-workspace picker of `den ssh {host}` needs it; \
                 install fzf there"
            )),
            Ok(_) => {}
            Err(e) => warnings.push(format!(
                "{host}: could not check the installed tools: {}",
                e.message()
            )),
        }

        Ok(ProvisionInfo {
            linger,
            lingered,
            zmx_pushed: zmx.pushed,
            zmx_version: zmx.version,
            zmx_note: Some(zmx.note),
            terminfo_pushed,
            den_pushed: den.pushed,
            den_version: den.version,
            den_note: Some(den.note),
            service_installed: den.service_installed,
            service_started: den.service_started,
            warnings,
            items,
        })
    }

    /// Without linger the host's user manager (and dend) dies with the last ssh
    /// logout; report whether den turned it on so `host-remove` undoes only its own change.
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

    /// Nothing already on the host is replaced; every path written is recorded in
    /// the manifest so `undo` takes back exactly that.
    async fn provision_den(
        &self,
        host: &str,
        warnings: &mut Vec<String>,
        manifest: &mut Vec<String>,
    ) -> Install {
        let mut install = Install::default();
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
                install.pushed = true;
                install.version = Some(version);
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
                self.remote_version(host, &DEN_SPEC).await,
            ),
            false => ("none".to_string(), None),
        }
    }

    // A pin must come from this machine's own fetch of the release checksums,
    // never from a host's stdout: a hostile first host could otherwise poison
    // the pin and refuse every later install.
    async fn local_checksum_pin(&self, checksum_url: &str, asset: &str) -> Option<String> {
        for (program, args) in [
            ("curl", vec!["-fsSL", "--max-time", "30", checksum_url]),
            ("wget", vec!["-qO-", checksum_url]),
        ] {
            let mut argv = vec![program.to_string()];
            argv.extend(args.iter().map(|arg| arg.to_string()));
            let Ok(output) = self.runner.run(&argv, None).await else {
                continue;
            };
            if !output.status.success() {
                continue;
            }
            if let Some(pin) = checksum_for_asset(&String::from_utf8_lossy(&output.stdout), asset) {
                return Some(pin);
            }
        }
        None
    }

    async fn fetch_pin(&self, spec: &ReleaseSpec, version: &str, arch: &str) -> Option<String> {
        let pin_path = pin_path_in(spec, &self.cache, version, arch);
        if let Some(pin) = read_pin(&pin_path) {
            return Some(pin);
        }
        let asset = release_asset(spec, version, arch);
        let url = match spec.checksum {
            Checksum::ChecksumsTxt => format!("{}/checksums.txt", release_url(spec, version)),
            Checksum::AssetSha256 => format!("{}/{asset}.sha256", release_url(spec, version)),
        };
        let fetched = self.local_checksum_pin(&url, &asset).await;
        if let Some(pin) = &fetched
            && let Err(e) = write_pin(&pin_path, pin)
        {
            tracing::warn!("could not record the {} checksum: {e}", spec.name);
        }
        fetched
    }

    async fn fetch_den(&self, host: &str, version: &str, arch: &str) -> Result<String, String> {
        let pin = self.fetch_pin(&DEN_SPEC, version, arch).await;
        let command = fetch_command(&DEN_SPEC, version, arch, pin.as_deref());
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
        let (_, remote_version) = parse_fetch_output(&DEN_SPEC, &stdout_string(&output));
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

    pub async fn facts(
        &self,
        host: &str,
        terminfo: Option<&str>,
    ) -> Result<HostFacts, RemoteError> {
        let script = facts_script(terminfo);
        let output = self
            .must_succeed(&self.remote(host, "sh -s"), Some(script.into_bytes()))
            .await
            .map_err(|e| RemoteError::Unreachable(e.message().to_string()))?;
        let text = stdout_string(&output);
        let mut facts = HostFacts::parse(&text, terminfo.is_some());
        facts.manifest = manifest_block(&text);
        // Only `den <version>` is a version; a shell that could not run the binary answers with prose.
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

    pub async fn undo(
        &self,
        host: &str,
        take_back: Option<&[String]>,
    ) -> Result<UndoInfo, RemoteError> {
        let output = self
            .must_succeed(
                &self.remote(host, &format!("cat {HOST_MANIFEST} 2>/dev/null || true")),
                None,
            )
            .await?;
        let entries = dedupe_manifest(parse_manifest(&stdout_string(&output)));
        let files: Vec<&ManifestEntry> = entries.iter().filter(|e| e.kind == "file").collect();
        let unrecorded: Vec<String> = MANAGED_TOOLS
            .iter()
            .filter(|path| !files.iter().any(|e| e.name == **path))
            .map(|path| path.to_string())
            .collect();
        let unrecorded_refs: Vec<&str> = unrecorded.iter().map(String::as_str).collect();
        let unrecorded_there = self.path_exists(host, &unrecorded_refs).await;
        let present: Vec<String> = unrecorded
            .iter()
            .zip(&unrecorded_there)
            .filter(|(_, there)| **there)
            .map(|(path, _)| path.clone())
            .collect();
        let confirmed: std::collections::HashSet<String> =
            take_back.unwrap_or(&[]).iter().cloned().collect();
        if !present.is_empty() && take_back.is_none() {
            let tools = self.tool_descriptions(host, &present).await;
            return Err(RemoteError::ConfirmTools {
                message: format!("{host} has tools den has no record of installing"),
                tools,
            });
        }
        let mut script = undo_script(&entries);
        for path in present.iter().filter(|path| confirmed.contains(*path)) {
            if path.ends_with("den.service") {
                script.push_str(
                    "systemctl --user disable --now den.service >/dev/null 2>&1 || true
",
                );
                script.push_str(
                    "systemctl --user daemon-reload >/dev/null 2>&1 || true
",
                );
            }
            script.push_str(&format!(
                "rm -f {}
",
                sh_quote(path)
            ));
        }
        self.must_succeed(&self.remote(host, "sh -s"), Some(script.into_bytes()))
            .await
            .map_err(|e| {
                RemoteError::Failed(format!(
                    "{host}: could not undo the install: {}",
                    e.message()
                ))
            })?;

        let mut refs: Vec<&str> = files.iter().map(|e| e.name.as_str()).collect();
        refs.extend(unrecorded.iter().map(String::as_str));
        let still_there = self.path_exists(host, &refs).await;
        let mut info = UndoInfo::default();
        for (entry, there) in files.iter().zip(still_there.iter()) {
            match (entry.existed, *there) {
                (true, _) => info.kept.push(entry.name.clone()),
                (false, true) => info
                    .warnings
                    .push(format!("could not remove {}", entry.name)),
                (false, false) => info.removed.push(entry.name.clone()),
            }
        }
        for (path, there) in unrecorded.iter().zip(still_there[files.len()..].iter()) {
            let was_present = present.contains(path);
            if confirmed.contains(path) {
                if was_present && !*there {
                    info.removed.push(path.clone());
                } else if was_present {
                    info.warnings.push(format!("could not remove {path}"));
                }
                continue;
            }
            if !*there {
                continue;
            }
            let hint = if path.ends_with("den.service") {
                " Stop it with `systemctl --user disable --now den.service`."
            } else {
                ""
            };
            info.warnings.push(format!(
                "{path} is still on {host} but den has no record of installing it, so it \
                 stays.{hint} Remove it by hand if den put it there."
            ));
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

    async fn provision_zmx(&self, host: &str, explicit: Option<&str>) -> (Install, Vec<String>) {
        let local = self.local_zmx_version().await;
        let (plan, mut warnings) = self.zmx_plan(host, explicit, local.as_deref()).await;
        let (install, mut from_install) = match plan {
            ZmxPlan::Present { version } => (
                Install {
                    pushed: false,
                    version: Some(version),
                    note: "present".to_string(),
                    ..Install::default()
                },
                Vec::new(),
            ),
            ZmxPlan::Copy { path } => self.copy_zmx_onto(host, &path, local.as_deref()).await,
            ZmxPlan::Fetch { version, arch } => self.fetch_zmx(host, &version, &arch).await,
            ZmxPlan::GiveUp { note, warning } => (
                Install {
                    pushed: false,
                    version: None,
                    note: note.to_string(),
                    ..Install::default()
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
        if let Some(version) = self.remote_version(host, &ZMX_SPEC).await {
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
    ) -> (Install, Vec<String>) {
        match self.copy_zmx(host, path).await {
            Ok(()) => {
                let version = self.remote_version(host, &ZMX_SPEC).await;
                let warnings = version_gap(host, local, version.as_deref())
                    .into_iter()
                    .collect();
                (
                    Install {
                        pushed: true,
                        version,
                        note: format!("copied from {path}"),
                        ..Install::default()
                    },
                    warnings,
                )
            }
            Err(e) => (
                Install {
                    pushed: false,
                    version: None,
                    note: "copy failed".to_string(),
                    ..Install::default()
                },
                vec![format!("could not copy {path} to {host}: {e}")],
            ),
        }
    }

    async fn fetch_zmx(&self, host: &str, version: &str, arch: &str) -> (Install, Vec<String>) {
        let pin = self.fetch_pin(&ZMX_SPEC, version, arch).await;
        let command = fetch_command(&ZMX_SPEC, version, arch, pin.as_deref());
        let output = match self.must_succeed(&self.remote(host, &command), None).await {
            Ok(output) => output,
            Err(e) => {
                if let Some(pin) = &pin {
                    return (
                        Install {
                            pushed: false,
                            version: None,
                            note: "checksum mismatch".to_string(),
                            ..Install::default()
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
        let (_, remote_version) = parse_fetch_output(&ZMX_SPEC, &stdout_string(&output));
        let mut warnings = Vec::new();
        if let Some(remote_version) = &remote_version
            && remote_version != version
        {
            warnings.push(format!(
                "{host} reports zmx {remote_version} after installing {version}"
            ));
        }
        (
            Install {
                pushed: true,
                version: remote_version,
                note: format!("fetched {version} for {arch}"),
                ..Install::default()
            },
            warnings,
        )
    }

    async fn copy_zmx_instead(&self, host: &str, arch: &str, why: &str) -> (Install, Vec<String>) {
        let missing = Install {
            pushed: false,
            version: None,
            note: "missing".to_string(),
            ..Install::default()
        };
        match self.local_arch().await {
            Some(local) if release_arch(&local) == Some(arch) => {
                match self.copy_local_zmx(host).await {
                    Ok(()) => (
                        Install {
                            pushed: true,
                            version: self.remote_version(host, &ZMX_SPEC).await,
                            note: "copied (the host could not download)".to_string(),
                            ..Install::default()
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

    async fn remote_version(&self, host: &str, spec: &ReleaseSpec) -> Option<String> {
        let output = self
            .must_succeed(
                &self.remote(host, &format!("{} {}", spec.remote, spec.version_arg)),
                None,
            )
            .await
            .ok()?;
        (spec.parse_version)(&stdout_string(&output))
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

    async fn recorded_tool_paths(&self, host: &str) -> std::collections::HashSet<String> {
        let Ok(output) = self
            .must_succeed(
                &self.remote(host, &format!("cat {HOST_MANIFEST} 2>/dev/null || true")),
                None,
            )
            .await
        else {
            return Default::default();
        };
        parse_manifest(&stdout_string(&output))
            .into_iter()
            .map(|e| e.name)
            .collect()
    }

    async fn tool_descriptions(&self, host: &str, paths: &[String]) -> Vec<String> {
        if paths.is_empty() {
            return Vec::new();
        }
        let mut script = String::new();
        for path in paths {
            let arg = if path.ends_with("den.service") {
                ""
            } else if path.ends_with("/zmx") {
                " version"
            } else {
                " --version"
            };
            if arg.is_empty() {
                script.push_str(&format!("printf '%s\n' '{path}'\n"));
            } else {
                script.push_str(&format!(
                    "v=$({path}{arg} 2>&1 | head -1); printf '%s\t%s\n' '{path}' \"$v\"\n"
                ));
            }
        }
        let Ok(output) = self
            .must_succeed(&self.remote(host, "sh -s"), Some(script.into_bytes()))
            .await
        else {
            return paths.to_vec();
        };
        stdout_string(&output)
            .lines()
            .filter_map(|line| {
                let clean: String = line
                    .chars()
                    .filter(|c| !c.is_control() || *c == '\t')
                    .collect();
                let (path, version) = clean.split_once('\t').unwrap_or((clean.as_str(), ""));
                let version = version.replace('\t', " ");
                let version = version.trim();
                (!path.trim().is_empty()).then(|| {
                    if version.is_empty() {
                        path.trim().to_string()
                    } else {
                        format!("{}\t{}", path.trim(), version)
                    }
                })
            })
            .collect()
    }

    /// The script goes over stdin and runs under `sh -s`, so the host's login
    /// shell (fish, zsh) cannot change what it means.
    async fn path_exists(&self, host: &str, paths: &[&str]) -> Vec<bool> {
        if paths.is_empty() {
            return Vec::new();
        }
        let mut script = String::new();
        for path in paths {
            script.push_str(&format!(
                "if [ -e {} ]; then echo 1; else echo 0; fi\n",
                sh_quote(path)
            ));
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

    async fn append_manifest(&self, host: &str, lines: &[String]) -> Result<String, String> {
        let current = self
            .must_succeed(
                &self.remote(host, &format!("cat {HOST_MANIFEST} 2>/dev/null || true")),
                None,
            )
            .await
            .map_err(|e| e.message().to_string())?;
        let mut merged = parse_manifest(&stdout_string(&current));
        merged.extend(parse_manifest(&lines.concat()));
        let text: String = dedupe_manifest(merged)
            .iter()
            .map(|e| manifest_line(&e.kind, &e.name, e.existed))
            .collect();
        self.must_succeed(
            &self.remote(
                host,
                &format!(
                    "mkdir -p ~/.local/state/den && cat > {HOST_MANIFEST}.new \
                     && mv {HOST_MANIFEST}.new {HOST_MANIFEST}"
                ),
            ),
            Some(text.clone().into_bytes()),
        )
        .await
        .map_err(|e| e.message().to_string())?;
        Ok(text)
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

    async fn push_terminfo(
        &self,
        host: &str,
        warnings: &mut Vec<String>,
    ) -> (bool, Vec<String>, bool) {
        let Some(name) = crate::terminal::current().terminfo() else {
            return (false, Vec::new(), false);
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
                return (false, Vec::new(), false);
            }
        };
        let existed = self
            .must_succeed(
                &self.remote(host, &format!("infocmp {} >/dev/null 2>&1", sh_quote(name))),
                None,
            )
            .await
            .is_ok();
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
            return (false, Vec::new(), false);
        }
        (true, self.written_terminfo(host).await, existed)
    }

    /// `tic` reports nothing, so the marker file says which files are new.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh::testkit::MockRunner;
    use std::sync::{Arc, Mutex};

    fn joined(argv: &[String]) -> String {
        argv.join(" ")
    }

    #[test]
    fn the_fetch_command_names_the_release_this_repo_publishes() {
        let command = fetch_command(&DEN_SPEC, "0.8.1", "amd64", None);
        assert!(
            command.contains("https://github.com/pandalec/den/releases/download/v0.8.1"),
            "{command}"
        );
        assert!(
            command.contains("den-v0.8.1-linux-amd64.tar.gz"),
            "{command}"
        );
        assert!(command.contains("checksums.txt"), "{command}");
        assert_eq!(
            release_asset(&DEN_SPEC, "0.8.1", "arm64"),
            "den-v0.8.1-linux-arm64.tar.gz"
        );
        assert_eq!(den_release_arch("aarch64"), Some("arm64"));
        assert_eq!(den_release_arch("x86_64"), Some("amd64"));
        assert_eq!(den_release_arch("riscv64"), None);
        let pinned = fetch_command(&DEN_SPEC, "0.8.1", "amd64", Some("abc123"));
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
            let command = fetch_command(&ZMX_SPEC, "1.0.2", "aarch64", value);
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
        let pinned = fetch_command(&ZMX_SPEC, "1.0.2", "aarch64", Some(&pin));
        assert!(pinned.contains(&pin), "{pinned}");
        assert!(pinned.contains("checksum mismatch"), "{pinned}");
        let unpinned = fetch_command(&ZMX_SPEC, "1.0.2", "aarch64", None);
        assert!(unpinned.contains("$f.sha256"), "{unpinned}");
    }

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
        let command = fetch_command(&ZMX_SPEC, "1.0.2", arch, None);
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
        let (sha, version) = parse_fetch_output(&ZMX_SPEC, &String::from_utf8_lossy(&out.stdout));
        let sha = sha.expect("tarball hash printed");
        assert_eq!(version.as_deref(), Some("1.0.2"));
        assert!(home.join(".local/bin/zmx").is_file());
        assert!(!home.join("den").exists(), "left something behind");

        let pinned = fetch_command(&ZMX_SPEC, "1.0.2", arch, Some(&sha));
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

        let wrong = fetch_command(&ZMX_SPEC, "1.0.2", arch, Some(&"0".repeat(64)));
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
    fn the_checksum_parser_reads_release_checksum_files() {
        let hash = "a".repeat(64);
        let zmx_sha = format!("{hash}  build/zmx-1.0.2-linux-x86_64.tar.gz\n");
        assert_eq!(
            checksum_for_asset(&zmx_sha, "zmx-1.0.2-linux-x86_64.tar.gz"),
            Some(hash.clone())
        );
        let den_sums = format!(
            "{}  den-0.9.0-linux-x86_64.tar.gz\n{}  den-0.9.0-linux-aarch64.tar.gz\n",
            hash,
            "b".repeat(64)
        );
        assert_eq!(
            checksum_for_asset(&den_sums, "den-0.9.0-linux-aarch64.tar.gz"),
            Some("b".repeat(64))
        );
        assert_eq!(
            checksum_for_asset(&den_sums, "den-9.9.9-linux-x86_64.tar.gz"),
            None
        );
        assert_eq!(
            checksum_for_asset(&format!("not-a-hash  {hash}\n"), "x"),
            None
        );
    }

    #[test]
    fn the_pin_lives_under_the_cache_for_version_and_arch() {
        let path = pin_path_in(&ZMX_SPEC, Path::new("/tmp/cache/den"), "1.0.2", "aarch64");
        assert!(path.ends_with("den/zmx/1.0.2/aarch64.sha256"), "{path:?}");
        assert_eq!(
            parse_fetch_output(&ZMX_SPEC, &format!("{}\nzmx\t\t1.0.2\n", "b".repeat(64))).0,
            Some("b".repeat(64))
        );
        assert_eq!(
            parse_fetch_output(&ZMX_SPEC, "zmx\t\t1.0.2\n").1,
            Some("1.0.2".into())
        );
    }

    #[test]
    fn den_version_comes_out_of_den_version() {
        assert_eq!(parse_den_version("den 0.8.0\n"), Some("0.8.0".into()));
        assert_eq!(parse_den_version("den 0.9.1 (abc)\n"), Some("0.9.1".into()));
        assert_eq!(parse_den_version("den: not found"), None);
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

    #[test]
    fn the_facts_probe_script_passes_sh_syntax_check() {
        let dir = crate::testutil::unique_dir("facts-sh-n");
        std::fs::create_dir_all(&dir).unwrap();
        for (i, terminfo) in [None, Some("xterm-ghostty")].into_iter().enumerate() {
            let file = dir.join(format!("probe-{i}.sh"));
            std::fs::write(&file, facts_script(terminfo)).unwrap();
            let out = std::process::Command::new("sh")
                .arg("-n")
                .arg(&file)
                .output()
                .expect("sh must exist to syntax-check the facts probe");
            assert!(
                out.status.success(),
                "sh -n rejected the facts probe (terminfo={terminfo:?}): {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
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
                    return Some(match rounds {
                        1 => (0, "0\n0\n".to_string()),
                        2 => (0, String::new()),
                        _ => (0, "0\n1\n0\n0\n".to_string()),
                    });
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("undo"),
        );
        let info = remotes.undo("panda@server", None).await.unwrap();
        assert_eq!(info.removed, vec!["~/.local/bin/den"]);
        assert_eq!(info.kept, vec!["~/.local/bin/dend"]);
        assert!(info.warnings.is_empty(), "{:?}", info.warnings);
        let calls = calls.lock().unwrap().join("\n");
        assert!(calls.contains("cat ~/.local/state/den/host-add"), "{calls}");
        assert_eq!(calls.matches("sh -s").count(), 3, "{calls}");
    }

    #[tokio::test]
    async fn undo_matches_files_by_name_when_linger_leads_the_manifest() {
        let rounds = Arc::new(Mutex::new(0usize));
        let seen = rounds.clone();
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(move |argv| {
                let line = joined(argv);
                if line.contains("cat ~/.local/state/den/host-add") {
                    return Some((
                        0,
                        "linger\tuser\t0\nfile\t~/.local/bin/den\t0\n\
                         file\t~/.local/bin/dend\t1\n"
                            .to_string(),
                    ));
                }
                if line.contains("sh -s") {
                    let mut n = seen.lock().unwrap();
                    *n += 1;
                    return Some(match *n {
                        1 => (0, "0\n0\n".to_string()),
                        2 => (0, String::new()),
                        _ => (0, "0\n1\n0\n0\n".to_string()),
                    });
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("undo-linger-first"),
        );
        let info = remotes.undo("panda@server", None).await.unwrap();
        assert_eq!(
            info.removed,
            vec!["~/.local/bin/den"],
            "the linger entry must not shift the file results: {info:?}"
        );
        assert_eq!(info.kept, vec!["~/.local/bin/dend"], "{info:?}");
        assert!(info.warnings.is_empty(), "{:?}", info.warnings);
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
        let info = remotes.undo("panda@server", None).await.unwrap();
        assert!(info.removed.is_empty());
        assert!(
            info.warnings.iter().any(|w| w.contains("no record")),
            "{:?}",
            info.warnings
        );
    }

    #[tokio::test]
    async fn undo_reports_each_path_once_when_the_manifest_repeats_lines() {
        let rounds = Arc::new(Mutex::new(0usize));
        let seen = rounds.clone();
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(move |argv| {
                let line = joined(argv);
                if line.contains("cat ~/.local/state/den/host-add") {
                    return Some((
                        0,
                        "file\t~/.local/bin/den\t0\n\
                         file\t~/.config/systemd/user/den.service\t0\n\
                         file\t~/.config/systemd/user/den.service\t1\n\
                         file\t~/.terminfo/x/xterm-ghostty\t0\n\
                         file\t~/.terminfo/x/xterm-ghostty\t0\n\
                         linger\tuser\t0\n"
                            .to_string(),
                    ));
                }
                if line.contains("sh -s") {
                    let mut n = seen.lock().unwrap();
                    *n += 1;
                    return Some(match *n {
                        1 => (0, "0\n0\n".to_string()),
                        2 => (0, String::new()),
                        _ => (0, "0\n0\n0\n0\n0\n".to_string()),
                    });
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("undo-dupe"),
        );
        let info = remotes.undo("panda@server", None).await.unwrap();
        assert_eq!(
            info.removed,
            vec![
                "~/.local/bin/den".to_string(),
                "~/.config/systemd/user/den.service".to_string(),
                "~/.terminfo/x/xterm-ghostty".to_string(),
            ],
            "each path once, first record wins: {info:?}"
        );
        assert!(info.kept.is_empty(), "{info:?}");
        assert!(info.warnings.is_empty(), "{info:?}");
    }

    #[tokio::test]
    async fn undo_warns_about_declined_tools_it_has_no_record_of() {
        let rounds = Arc::new(Mutex::new(0usize));
        let seen = rounds.clone();
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(move |argv| {
                let line = joined(argv);
                if line.contains("cat ~/.local/state/den/host-add") {
                    return Some((0, "file\t~/.local/bin/den\t0\n".to_string()));
                }
                if line.contains("sh -s") {
                    let mut n = seen.lock().unwrap();
                    *n += 1;
                    return Some(match *n {
                        1 => (0, "0\n1\n0\n".to_string()),
                        2 => (0, String::new()),
                        _ => (0, "0\n0\n1\n0\n".to_string()),
                    });
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("undo-unrecorded"),
        );
        let info = remotes.undo("panda@server", Some(&[])).await.unwrap();
        assert_eq!(info.removed, vec!["~/.local/bin/den".to_string()]);
        assert!(
            info.warnings
                .iter()
                .any(|w| w.contains("~/.local/bin/zmx") && w.contains("no record")),
            "{:?}",
            info.warnings
        );
        assert!(
            !info.warnings.iter().any(|w| w.contains("dend")),
            "{:?}",
            info.warnings
        );
    }

    #[tokio::test]
    async fn undo_asks_before_touching_unrecorded_tools() {
        let rounds = Arc::new(Mutex::new(0usize));
        let seen = rounds.clone();
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(move |argv| {
                let line = joined(argv);
                if line.contains("cat ~/.local/state/den/host-add") {
                    return Some((0, "file\t~/.local/bin/den\t0\n".to_string()));
                }
                if line.contains("sh -s") {
                    let mut n = seen.lock().unwrap();
                    *n += 1;
                    return Some(match *n {
                        1 => (0, "0\n1\n0\n".to_string()),
                        _ => (0, "~/.local/bin/zmx\tzmx 1.0.2\n".to_string()),
                    });
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("undo-ask"),
        );
        let err = remotes.undo("panda@server", None).await.unwrap_err();
        let RemoteError::ConfirmTools { tools, .. } = err else {
            panic!("expected ConfirmTools, got {err:?}");
        };
        assert_eq!(tools, vec!["~/.local/bin/zmx\tzmx 1.0.2".to_string()]);
        assert_eq!(*rounds.lock().unwrap(), 2);
    }

    #[tokio::test]
    async fn undo_takes_back_confirmed_unrecorded_tools() {
        let rounds = Arc::new(Mutex::new(0usize));
        let seen = rounds.clone();
        let remotes = SshTransport::with_runner_and_cache(
            MockRunner::with(move |argv| {
                let line = joined(argv);
                if line.contains("cat ~/.local/state/den/host-add") {
                    return Some((0, "file\t~/.local/bin/den\t0\n".to_string()));
                }
                if line.contains("sh -s") {
                    let mut n = seen.lock().unwrap();
                    *n += 1;
                    return Some(match *n {
                        1 => (0, "0\n1\n0\n".to_string()),
                        2 => (0, String::new()),
                        _ => (0, "0\n0\n0\n0\n".to_string()),
                    });
                }
                Some((0, String::new()))
            }),
            crate::testutil::unique_dir("undo-confirmed"),
        );
        let confirmed = vec!["~/.local/bin/zmx".to_string()];
        let info = remotes
            .undo("panda@server", Some(&confirmed))
            .await
            .unwrap();
        assert_eq!(
            info.removed,
            vec![
                "~/.local/bin/den".to_string(),
                "~/.local/bin/zmx".to_string()
            ],
            "{info:?}"
        );
        assert!(info.warnings.is_empty(), "{info:?}");
    }

    #[test]
    fn unrecorded_present_lists_only_present_unrecorded_tools() {
        let recorded: std::collections::HashSet<String> =
            ["~/.local/bin/den".to_string()].into_iter().collect();
        let present = vec![true, false, true, false];
        assert_eq!(
            unrecorded_present(&recorded, &present),
            vec!["~/.local/bin/zmx".to_string()]
        );
        let all_recorded: std::collections::HashSet<String> =
            MANAGED_TOOLS.iter().map(|p| p.to_string()).collect();
        assert!(unrecorded_present(&all_recorded, &[true, true, true, true]).is_empty());
    }

    #[test]
    fn ownership_answers_override_and_complete_the_manifest() {
        let lines = vec![
            manifest_line("file", "~/.local/bin/den", false),
            manifest_line("file", "~/.local/bin/zmx", true),
        ];
        let unrecorded = vec![
            "~/.local/bin/zmx".to_string(),
            "~/.local/bin/dend".to_string(),
        ];
        let confirmed: std::collections::HashSet<String> = [
            "~/.local/bin/zmx".to_string(),
            "~/.local/bin/dend".to_string(),
        ]
        .into_iter()
        .collect();
        let entries = parse_manifest(&apply_ownership(&lines, &unrecorded, &confirmed).concat());
        let zmx = entries
            .iter()
            .find(|e| e.name == "~/.local/bin/zmx")
            .unwrap();
        let dend = entries
            .iter()
            .find(|e| e.name == "~/.local/bin/dend")
            .unwrap();
        assert!(!zmx.existed, "confirmed tools are den's: {entries:?}");
        assert!(!dend.existed, "confirmed tools get a line: {entries:?}");
        let entries =
            parse_manifest(&apply_ownership(&lines, &unrecorded, &Default::default()).concat());
        assert!(
            entries
                .iter()
                .filter(|e| e.name.contains("zmx") || e.name.contains("dend"))
                .all(|e| e.existed),
            "declined tools stay pre-existing: {entries:?}"
        );
    }
    #[tokio::test]
    async fn a_readd_merges_the_manifest_instead_of_duplicating_it() {
        struct Capture {
            written: Arc<Mutex<Vec<u8>>>,
        }

        #[async_trait::async_trait]
        impl crate::ssh::CommandRunner for Capture {
            async fn run(
                &self,
                argv: &[String],
                stdin: Option<Vec<u8>>,
            ) -> Result<std::process::Output, String> {
                use std::os::unix::process::ExitStatusExt;
                let line = argv.join(" ");
                let stdout = if line.contains("cat > ") {
                    *self.written.lock().unwrap() = stdin.unwrap_or_default();
                    String::new()
                } else if line.contains("cat ~/.local/state/den/host-add") {
                    "file\t~/.config/systemd/user/den.service\t0\n".to_string()
                } else {
                    String::new()
                };
                Ok(std::process::Output {
                    status: std::process::ExitStatus::from_raw(0),
                    stdout: stdout.into_bytes(),
                    stderr: Vec::new(),
                })
            }
        }

        let written = Arc::new(Mutex::new(Vec::new()));
        let remotes = SshTransport::with_runner_and_cache(
            Arc::new(Capture {
                written: written.clone(),
            }),
            crate::testutil::unique_dir("manifest-merge"),
        );
        let lines = vec![
            manifest_line("file", "~/.config/systemd/user/den.service", true),
            manifest_line("file", "~/.local/bin/zmx", false),
        ];
        let merged = remotes
            .append_manifest("panda@server", &lines)
            .await
            .unwrap();
        let text = String::from_utf8(written.lock().unwrap().clone()).unwrap();
        assert_eq!(merged, text, "the merged text is what gets written");
        let entries = parse_manifest(&text);
        assert_eq!(entries.len(), 2, "no duplicates: {entries:?}");
        assert_eq!(entries[0].name, "~/.config/systemd/user/den.service");
        assert!(
            !entries[0].existed,
            "the first record wins over the re-add's: {entries:?}"
        );
        assert_eq!(entries[1].name, "~/.local/bin/zmx");
        assert!(!entries[1].existed);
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
        assert!(install.pushed);
        assert_eq!(install.version.as_deref(), Some("0.8.1"));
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
        assert!(!install.pushed);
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
        assert!(install.pushed);
        assert_eq!(install.version.as_deref(), Some("0.8.0"));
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
        assert!(!install.pushed);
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
                    return Some((0, "0\n1\n1\n".to_string()));
                }
                if line.contains("panda@server uname -m") {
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
        assert!(install.pushed, "the deleted binary comes back");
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
fzf_present 1
unit_present 1
unit_active active
terminfo 0
";
        let facts = HostFacts::parse(text, true);
        assert_eq!(facts.arch.as_deref(), Some("aarch64"));
        assert_eq!(facts.linger, Some(true));
        assert_eq!(facts.den_version.as_deref(), Some("den 0.8.1"));
        assert_eq!(facts.zmx_version.as_deref(), Some("zmx 0.4.0"));
        assert!(facts.fzf_present);
        assert!(facts.unit_present);
        assert_eq!(facts.unit_active, Some(true));
        assert_eq!(facts.terminfo, Some(false));
        let quiet = HostFacts::parse("unit_active inactive\n", false);
        assert_eq!(quiet.unit_active, Some(false));
        assert_eq!(quiet.terminfo, None, "not asked, not answered");
        assert!(!quiet.den_present);
    }

    #[test]
    fn host_facts_strip_control_characters_from_their_values() {
        let facts = HostFacts::parse(
            "arch x86_64\x1b]52;c;evil\x07\nden_version den 0.8.1\x1b[0m\nzmx_present 1\x07\n",
            false,
        );
        assert_eq!(facts.arch.as_deref(), Some("x86_64]52;c;evil"));
        assert_eq!(facts.den_version.as_deref(), Some("den 0.8.1[0m"));
        assert!(facts.zmx_present);
        for value in [facts.arch.as_deref(), facts.den_version.as_deref()]
            .into_iter()
            .flatten()
        {
            assert!(
                !value.chars().any(char::is_control),
                "no control character survives in {value:?}"
            );
        }
    }

    #[tokio::test]
    async fn path_exists_quotes_special_characters_in_its_probe_script() {
        struct Capture {
            script: Arc<Mutex<Vec<u8>>>,
        }

        #[async_trait::async_trait]
        impl crate::ssh::CommandRunner for Capture {
            async fn run(
                &self,
                _argv: &[String],
                stdin: Option<Vec<u8>>,
            ) -> Result<std::process::Output, String> {
                if let Some(stdin) = stdin {
                    *self.script.lock().unwrap() = stdin;
                }
                use std::os::unix::process::ExitStatusExt;
                Ok(std::process::Output {
                    status: std::process::ExitStatus::from_raw(0),
                    stdout: b"0\n0\n0\n".to_vec(),
                    stderr: Vec::new(),
                })
            }
        }

        let script = Arc::new(Mutex::new(Vec::new()));
        let remotes = SshTransport::with_runner_and_cache(
            Arc::new(Capture {
                script: script.clone(),
            }),
            crate::testutil::unique_dir("path-exists-quote"),
        );
        let found = remotes
            .path_exists(
                "panda@server",
                &["~/my dir/den", "~/.local/bin/de;n", "~/.local/bin/it's"],
            )
            .await;
        assert_eq!(found, vec![false, false, false]);
        let script = String::from_utf8(script.lock().unwrap().clone()).unwrap();
        assert!(
            script.contains("if [ -e ~/'my dir/den' ]; then echo 1; else echo 0; fi\n"),
            "{script}"
        );
        assert!(
            script.contains("if [ -e ~/'.local/bin/de;n' ]; then echo 1; else echo 0; fi\n"),
            "{script}"
        );
        assert!(
            script.contains("if [ -e ~/'.local/bin/it'\"'\"'s' ]; then echo 1; else echo 0; fi\n"),
            "{script}"
        );
        let dir = crate::testutil::unique_dir("path-exists-sh-n");
        let file = dir.join("probe.sh");
        std::fs::write(&file, &script).unwrap();
        let out = std::process::Command::new("sh")
            .arg("-n")
            .arg(&file)
            .output()
            .expect("sh must exist to syntax-check the probe");
        assert!(
            out.status.success(),
            "sh -n rejected the probe: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
