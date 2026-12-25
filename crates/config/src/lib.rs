use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, expecting = "a string or an array of strings")]
pub enum CommandLine {
    Line(String),
    Argv(Vec<String>),
}

impl CommandLine {
    pub fn argv(&self) -> Vec<String> {
        match self {
            CommandLine::Line(line) => line.split_whitespace().map(str::to_string).collect(),
            CommandLine::Argv(argv) => argv.clone(),
        }
    }

    pub fn program(&self) -> Option<&str> {
        match self {
            CommandLine::Line(line) => line.split_whitespace().next(),
            CommandLine::Argv(argv) => argv.first().map(String::as_str).filter(|p| !p.is_empty()),
        }
    }

    fn is_empty(&self) -> bool {
        self.program().is_none()
    }
}

impl From<&str> for CommandLine {
    fn from(line: &str) -> Self {
        CommandLine::Line(line.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub screen: ScreenConfig,
    #[serde(default)]
    pub terminal: TerminalConfig,
    #[serde(default)]
    pub launcher: LauncherConfig,
    #[serde(default)]
    pub tab_title: TabTitleConfig,
    #[serde(default)]
    pub workspace: WorkspaceConfig,
    #[serde(default)]
    pub tools: Vec<AutostartTab>,
    #[serde(default)]
    pub remote: RemoteConfig,
    #[serde(default)]
    pub port: BTreeMap<String, PortConfig>,
    #[serde(default)]
    pub host: BTreeMap<String, HostConfig>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HostMode {
    #[default]
    Auto,
    Ssh,
    Mount,
}

impl HostMode {
    pub fn as_str(self) -> &'static str {
        match self {
            HostMode::Auto => "auto",
            HostMode::Ssh => "ssh",
            HostMode::Mount => "mount",
        }
    }
}

impl std::str::FromStr for HostMode {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "auto" => Ok(HostMode::Auto),
            "ssh" => Ok(HostMode::Ssh),
            "mount" => Ok(HostMode::Mount),
            other => Err(format!("unknown mode {other:?} (auto, ssh or mount)")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MountRoot {
    #[default]
    Home,
    Fs,
}

impl MountRoot {
    pub fn as_str(self) -> &'static str {
        match self {
            MountRoot::Home => "home",
            MountRoot::Fs => "fs",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostConfig {
    #[serde(default)]
    pub mode: HostMode,
    #[serde(default)]
    pub root: MountRoot,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RemoteConfig {
    pub colors: std::collections::BTreeMap<String, String>,
    pub clipboard: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortConfig {
    pub host: String,
    pub remote: u16,
}

impl Config {
    pub fn host_config(&self, host: &str) -> HostConfig {
        let bare = host.rsplit_once('@').map_or(host, |(_, h)| h);
        self.host
            .get(host)
            .or_else(|| self.host.get(bare))
            .cloned()
            .unwrap_or_default()
    }

    pub fn tool_named(&self, name: &str) -> Option<&AutostartTab> {
        self.tools.iter().find(|tool| tool.name == name)
    }
}

impl RemoteConfig {
    pub fn color_for(&self, host: &str) -> Option<&str> {
        let bare = host.rsplit_once('@').map_or(host, |(_, h)| h);
        self.colors
            .get(host)
            .or_else(|| self.colors.get(bare))
            .map(String::as_str)
    }
}

fn valid_color(color: &str) -> bool {
    color
        .strip_prefix('#')
        .is_some_and(|hex| matches!(hex.len(), 3 | 6) && hex.chars().all(|c| c.is_ascii_hexdigit()))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ScreenConfig {
    pub backend: Backend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    #[default]
    Auto,
    Niri,
    None,
}

impl Backend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Backend::Auto => "auto",
            Backend::Niri => "niri",
            Backend::None => "none",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct TerminalConfig {
    pub backend: TerminalBackend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TerminalBackend {
    #[default]
    Ghostty,
}

impl TerminalBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            TerminalBackend::Ghostty => "ghostty",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct TabTitleConfig {
    #[serde(default)]
    pub mode: TabTitleMode,
    #[serde(default)]
    pub icons: BTreeMap<String, String>,
    #[serde(default)]
    pub format: Option<String>,
}

impl TabTitleConfig {
    pub fn title_with_icon(&self, icon_key: &str, text: &str) -> Option<String> {
        match self.mode {
            TabTitleMode::Keep => None,
            TabTitleMode::Tab => Some(text.to_string()),
            TabTitleMode::Icon => self
                .icons
                .get(icon_key)
                .map(|icon| format!("{icon}  {text}"))
                .or_else(|| Some(text.to_string())),
        }
    }

    pub fn render_title(
        &self,
        icon_key: &str,
        tool_name: &str,
        session_name: &str,
    ) -> Option<String> {
        if self.mode == TabTitleMode::Keep {
            return None;
        }
        if let Some(format) = &self.format {
            let icon = self.icons.get(icon_key).map(String::as_str).unwrap_or("");
            let rendered = format
                .replace("{icon}", icon)
                .replace("{tool_name}", tool_name)
                .replace("{session_name}", session_name);
            if rendered.trim().is_empty() {
                return None;
            }
            return Some(rendered);
        }
        self.title_with_icon(icon_key, tool_name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TabTitleMode {
    Keep,
    #[default]
    Tab,
    Icon,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceConfig {
    #[serde(default)]
    pub autostart: Vec<AutostartTab>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutostartTab {
    pub name: String,
    pub cmd: CommandLine,
}

impl AutostartTab {
    pub fn argv_for(&self, dir: &Path, hash: &str, runtime_dir: &Path) -> Vec<String> {
        let runtime = runtime_dir.display().to_string();
        let dir = dir.display().to_string();
        self.cmd
            .argv()
            .into_iter()
            .map(|word| {
                word.replace("{dir}", &dir)
                    .replace("{hash}", hash)
                    .replace("{runtime}", &runtime)
            })
            .collect()
    }
}

pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map_or_else(|| PathBuf::from("/run"), PathBuf::from)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LauncherConfig {
    pub command: CommandLine,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            command: CommandLine::from("nvim"),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read: {source}")]
    Read { source: std::io::Error },
    #[error("{source}")]
    Toml { source: toml::de::Error },
    #[error("{0}")]
    Invalid(String),
    #[error("neither XDG_CONFIG_HOME nor HOME is set: there is no directory for den.toml")]
    NoConfigDir,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path).map_err(|source| ConfigError::Read { source })?;
        Self::parse(&raw)
    }

    pub fn parse(raw: &str) -> Result<Self, ConfigError> {
        let config: Config = toml::from_str(raw).map_err(|source| ConfigError::Toml { source })?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.launcher.command.is_empty() {
            return Err(ConfigError::Invalid(
                "[launcher] command must name a program".to_string(),
            ));
        }
        for (host, color) in &self.remote.colors {
            if !valid_color(color) {
                return Err(ConfigError::Invalid(format!(
                    "[remote.colors] {host:?}: {color:?} is not #rgb or #rrggbb"
                )));
            }
        }
        for tool in &self.workspace.autostart {
            if tool.cmd.is_empty() {
                return Err(ConfigError::Invalid(format!(
                    "[[workspace.autostart]] {:?}: cmd must name a program",
                    tool.name
                )));
            }
        }
        let mut seen_tools = std::collections::BTreeSet::new();
        for tool in &self.tools {
            if tool.name.trim().is_empty() {
                return Err(ConfigError::Invalid(format!(
                    "[[tools]] {:?}: name must not be empty",
                    tool.name
                )));
            }
            if tool.cmd.is_empty() {
                return Err(ConfigError::Invalid(format!(
                    "[[tools]] {:?}: cmd must name a program",
                    tool.name
                )));
            }
            if !seen_tools.insert(tool.name.as_str()) {
                return Err(ConfigError::Invalid(format!(
                    "[[tools]] {:?}: duplicate name",
                    tool.name
                )));
            }
        }
        for (name, port) in &self.port {
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err(ConfigError::Invalid(format!(
                    "[port] {name:?}: name must be alphanumeric or underscore (it becomes DEN_PORT_<NAME>)"
                )));
            }
            if port.host.is_empty() {
                return Err(ConfigError::Invalid(format!(
                    "[port.{name}] host must name a host"
                )));
            }
            if port.remote == 0 {
                return Err(ConfigError::Invalid(format!(
                    "[port.{name}] remote must be 1-65535"
                )));
            }
        }
        Ok(())
    }

    pub fn path() -> Result<PathBuf, ConfigError> {
        config_path(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("HOME"),
        )
    }
}

fn config_path(
    xdg_config_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Result<PathBuf, ConfigError> {
    let base = xdg_config_home
        .map(PathBuf::from)
        .or_else(|| home.map(|home| PathBuf::from(home).join(".config")))
        .ok_or(ConfigError::NoConfigDir)?;
    Ok(base.join("den").join("den.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clipboard_bridge_is_opt_in() {
        assert!(!RemoteConfig::default().clipboard);
    }

    #[test]
    fn autostart_placeholders_never_split_arguments() {
        let tool = AutostartTab {
            name: "nvim".to_string(),
            cmd: "nvim --listen {runtime}/nvim-{hash}.sock {dir}".into(),
        };
        let argv = tool.argv_for(Path::new("/home/p/My Proj"), "abcd1234", Path::new("/run"));
        assert_eq!(argv.len(), 4);
        assert_eq!(argv[3], "/home/p/My Proj");
        assert_eq!(argv[2], "/run/nvim-abcd1234.sock");
    }

    #[test]
    fn host_policy_defaults_to_auto_and_home() {
        let config = Config::parse("").unwrap();
        let policy = config.host_config("panda@server");
        assert_eq!(policy.mode, HostMode::Auto);
        assert_eq!(policy.root, MountRoot::Home);
    }

    #[test]
    fn host_policy_matches_the_full_name_then_the_bare_one() {
        let config = Config::parse(
            "[host.\"panda@server\"]\nmode = \"mount\"\nroot = \"fs\"\n\n\
             [host.\"nas\"]\nmode = \"ssh\"\n",
        )
        .unwrap();
        assert_eq!(config.host_config("panda@server").mode, HostMode::Mount);
        assert_eq!(config.host_config("panda@server").root, MountRoot::Fs);
        assert_eq!(config.host_config("nas").mode, HostMode::Ssh);
        assert_eq!(config.host_config("root@nas").mode, HostMode::Ssh);
        assert_eq!(config.host_config("unknown").mode, HostMode::Auto);
    }

    #[test]
    fn a_bad_mode_or_unknown_key_is_rejected() {
        let error = Config::parse("[host.\"x\"]\nmode = \"carrier-pigeon\"\n").unwrap_err();
        assert!(format!("{error:?}").contains("carrier-pigeon"), "{error:?}");
        let error = Config::parse("[host.\"x\"]\nmade_up = true\n").unwrap_err();
        assert!(format!("{error:?}").contains("made_up"), "{error:?}");
    }

    #[test]
    fn modes_round_trip_through_their_names() {
        for mode in [HostMode::Auto, HostMode::Ssh, HostMode::Mount] {
            assert_eq!(mode.as_str().parse::<HostMode>().unwrap(), mode);
        }
        assert!("nope".parse::<HostMode>().is_err());
    }

    #[test]
    fn remote_colors_match_host_and_reject_junk() {
        let config =
            Config::parse("[remote.colors]\n\"panda@desktop\" = \"#102030\"\nlaptop = \"#abc\"\n")
                .unwrap();
        assert_eq!(config.remote.color_for("panda@desktop"), Some("#102030"));
        assert_eq!(config.remote.color_for("me@laptop"), Some("#abc"));
        assert_eq!(config.remote.color_for("me@other"), None);
        for bad in ["red", "#12", "#12345g", "#1234567", "\u{1b}]11"] {
            let raw = format!("[remote.colors]\nh = {bad:?}\n");
            assert!(Config::parse(&raw).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn missing_file_means_defaults() {
        let config = Config::load(Path::new("/nonexistent/den-test.toml")).unwrap();
        assert_eq!(config.launcher.command.argv(), ["nvim"]);
        assert_eq!(config.screen.backend, Backend::Auto);
    }

    #[test]
    fn empty_config_is_defaults() {
        assert_eq!(Config::parse("").unwrap(), Config::default());
    }

    #[test]
    fn screen_backend_keeps_its_values_and_rejects_the_legacy_section() {
        for (raw, backend) in [
            ("auto", Backend::Auto),
            ("niri", Backend::Niri),
            ("none", Backend::None),
        ] {
            let config = Config::parse(&format!("[screen]\nbackend = \"{raw}\"\n")).unwrap();
            assert_eq!(config.screen.backend, backend, "{raw}");
            assert_eq!(backend.as_str(), raw);
        }
        assert!(Config::parse("[wm]\nbackend = \"niri\"\n").is_err());
        assert_eq!(Config::default().screen.backend, Backend::Auto);
        assert!(Config::parse("[screen]\nbackend = \"headless\"\n").is_err());
    }

    #[test]
    fn terminal_backend_parses_and_defaults_to_ghostty() {
        let config = Config::parse("[terminal]\nbackend = \"ghostty\"\n").unwrap();
        assert_eq!(config.terminal.backend, TerminalBackend::Ghostty);
        assert_eq!(config.terminal.backend.as_str(), "ghostty");
        assert_eq!(Config::default().terminal.backend, TerminalBackend::Ghostty);
        assert!(Config::parse("[terminal]\nbackend = \"alacritty\"\n").is_err());
    }

    #[test]
    fn port_section_parses_and_validates() {
        let config = Config::parse("[port.pg]\nhost = \"server\"\nremote = 5432\n").unwrap();
        assert_eq!(config.port["pg"].host, "server");
        assert_eq!(config.port["pg"].remote, 5432);
        assert!(Config::parse("[port.pg]\nhost = \"server\"\nremote = 0\n").is_err());
        assert!(Config::parse("[port.pg]\nremote = 5432\n").is_err());
        assert!(Config::parse("[port.\"bad name\"]\nhost = \"s\"\nremote = 1\n").is_err());
        assert!(Config::parse("[port.pg]\nhost = \"s\"\nremote = 5432\nextra = 1\n").is_err());
        assert!(Config::parse("[port.pg]\nhost = \"\"\nremote = 5432\n").is_err());
    }

    #[test]
    fn full_config_parses() {
        let config =
            Config::parse("[screen]\nbackend = \"niri\"\n\n[launcher]\ncommand = \"helix\"\n")
                .unwrap();
        assert_eq!(config.screen.backend, Backend::Niri);
        assert_eq!(config.launcher.command.argv(), ["helix"]);
    }

    #[test]
    fn tab_title_modes_and_icons_parse() {
        let config = Config::parse(
            "[tab_title]\nmode = \"icon\"\n\n[tab_title.icons]\nlazygit = \"\u{e70b}\"\n",
        )
        .unwrap();
        assert_eq!(config.tab_title.mode, TabTitleMode::Icon);
        assert_eq!(
            config
                .tab_title
                .title_with_icon("lazygit", "lazygit")
                .as_deref(),
            Some("\u{e70b}  lazygit")
        );
        assert_eq!(
            config.tab_title.title_with_icon("unknown", "unknown"),
            Some("unknown".to_string())
        );
    }

    #[test]
    fn tab_title_keep_mode_omits_the_title() {
        let config = Config::parse("[tab_title]\nmode = \"keep\"\n").unwrap();
        assert_eq!(config.tab_title.mode, TabTitleMode::Keep);
        assert_eq!(config.tab_title.title_with_icon("lazygit", "lazygit"), None);
    }

    #[test]
    fn tab_title_default_mode_names_the_tab() {
        let config = Config::default();
        assert_eq!(config.tab_title.mode, TabTitleMode::Tab);
        assert_eq!(
            config
                .tab_title
                .title_with_icon("lazygit", "lazygit")
                .as_deref(),
            Some("lazygit")
        );
        let config = Config::parse("[tab_title]\nmode = \"tab\"\n").unwrap();
        assert_eq!(config.tab_title.mode, TabTitleMode::Tab);
    }

    #[test]
    fn tab_title_format_replaces_all_placeholders() {
        let config = Config::parse(
            "[tab_title]\nformat = \"{icon} {tool_name} ({session_name})\"\n\n[tab_title.icons]\nneovim = \"N\"\n",
        )
        .unwrap();
        assert_eq!(
            config
                .tab_title
                .render_title("neovim", "neovim", "den")
                .as_deref(),
            Some("N neovim (den)")
        );
    }

    #[test]
    fn tab_title_format_without_icon_map_leaves_icon_empty() {
        let config = Config::parse("[tab_title]\nformat = \"{icon}{tool_name}\"\n").unwrap();
        assert_eq!(
            config
                .tab_title
                .render_title("unknown", "lazygit", "den")
                .as_deref(),
            Some("lazygit")
        );
    }

    #[test]
    fn tab_title_format_keep_mode_still_omits_title() {
        let config =
            Config::parse("[tab_title]\nmode = \"keep\"\nformat = \"{icon} {tool_name}\"\n")
                .unwrap();
        assert_eq!(config.tab_title.render_title("nvim", "nvim", "den"), None);
    }

    #[test]
    fn tab_title_format_falls_back_to_mode_when_unset() {
        let config = Config::parse(
            "[tab_title]\nmode = \"icon\"\n\n[tab_title.icons]\nlazygit = \"\u{e70b}\"\n",
        )
        .unwrap();
        assert_eq!(
            config
                .tab_title
                .render_title("lazygit", "lazygit", "den")
                .as_deref(),
            Some("\u{e70b}  lazygit")
        );
    }

    #[test]
    fn tab_title_format_empty_result_returns_none() {
        let config = Config::parse("[tab_title]\nformat = \"{icon}\"\n").unwrap();
        assert_eq!(config.tab_title.render_title("unknown", "x", "y"), None);
    }

    #[test]
    fn unknown_keys_are_errors_not_warnings() {
        let err = Config::parse("[totally_unknown]\nx = 1\n").unwrap_err();
        assert!(matches!(err, ConfigError::Toml { .. }), "{err:?}");
        assert!(err.to_string().contains("totally_unknown"), "{err}");
    }

    #[test]
    fn parse_errors_are_typed() {
        let err = Config::parse("[screen\n").unwrap_err();
        assert!(matches!(err, ConfigError::Toml { .. }), "{err:?}");
    }

    #[test]
    fn launcher_command_takes_a_line_or_an_array() {
        let line = Config::parse("[launcher]\ncommand = \"hx --config work.toml\"\n").unwrap();
        assert_eq!(
            line.launcher.command.argv(),
            ["hx", "--config", "work.toml"]
        );
        let array =
            Config::parse("[launcher]\ncommand = [\"/opt/my editor/hx\", \"a b\"]\n").unwrap();
        assert_eq!(array.launcher.command.argv(), ["/opt/my editor/hx", "a b"]);
    }

    #[test]
    fn autostart_cmd_array_keeps_spaces_and_fills_placeholders() {
        let config = Config::parse(
            "[[workspace.autostart]]\nname = \"e\"\ncmd = [\"my editor\", \"--root\", \"{dir}/src\"]\n",
        )
        .unwrap();
        let argv = config.workspace.autostart[0].argv_for(
            Path::new("/p/My Proj"),
            "abcd1234",
            Path::new("/run"),
        );
        assert_eq!(argv, ["my editor", "--root", "/p/My Proj/src"]);
    }

    #[test]
    fn tools_parse_and_tool_named_finds_them() {
        let config = Config::parse(
            "[[tools]]\nname = \"lazygit\"\ncmd = \"lazygit\"\n\n\
             [[tools]]\nname = \"editor\"\ncmd = [\"my editor\", \"{dir}\"]\n",
        )
        .unwrap();
        assert_eq!(config.tools.len(), 2);
        assert_eq!(
            config.tool_named("lazygit").map(|tool| tool.name.as_str()),
            Some("lazygit")
        );
        assert!(config.tool_named("nosuch").is_none());
        let argv = config.tool_named("editor").unwrap().argv_for(
            Path::new("/p/My Proj"),
            "abcd1234",
            Path::new("/run"),
        );
        assert_eq!(argv, ["my editor", "/p/My Proj"]);
    }

    #[test]
    fn a_missing_tools_section_means_no_tools() {
        assert!(Config::default().tools.is_empty());
        assert!(Config::parse("").unwrap().tools.is_empty());
        assert!(
            Config::parse("[[workspace.autostart]]\nname = \"e\"\ncmd = \"nvim\"\n")
                .unwrap()
                .tools
                .is_empty()
        );
    }

    #[test]
    fn tool_names_must_not_be_empty() {
        for raw in [
            "[[tools]]\nname = \"\"\ncmd = \"lazygit\"\n",
            "[[tools]]\nname = \"   \"\ncmd = \"lazygit\"\n",
        ] {
            let err = Config::parse(raw).unwrap_err();
            assert!(
                err.to_string().contains("name must not be empty"),
                "{raw}: {err}"
            );
        }
    }

    #[test]
    fn tool_cmds_must_name_a_program() {
        for raw in [
            "[[tools]]\nname = \"x\"\ncmd = \"\"\n",
            "[[tools]]\nname = \"x\"\ncmd = \"   \"\n",
            "[[tools]]\nname = \"x\"\ncmd = []\n",
        ] {
            let err = Config::parse(raw).unwrap_err();
            assert!(
                err.to_string().contains("cmd must name a program"),
                "{raw}: {err}"
            );
        }
    }

    #[test]
    fn duplicate_tool_names_are_rejected() {
        let err = Config::parse(
            "[[tools]]\nname = \"lazygit\"\ncmd = \"lazygit\"\n\n\
             [[tools]]\nname = \"lazygit\"\ncmd = \"lazygit --all\"\n",
        )
        .unwrap_err();
        assert!(err.to_string().contains("duplicate name"), "{err}");
    }

    #[test]
    fn legacy_workspace_and_tab_title_spellings_are_rejected() {
        for raw in [
            "[project]\n",
            "[[project.autostart]]\nname = \"e\"\ncmd = \"nvim {dir}\"\n",
            "[tab_title]\nmode = \"tool\"\n",
        ] {
            assert!(Config::parse(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn empty_commands_are_config_errors() {
        for bad in [
            "[launcher]\ncommand = \"\"\n",
            "[launcher]\ncommand = \"   \"\n",
            "[launcher]\ncommand = []\n",
            "[[workspace.autostart]]\nname = \"x\"\ncmd = \"\"\n",
        ] {
            let err = Config::parse(bad).unwrap_err();
            assert!(matches!(err, ConfigError::Invalid(_)), "{bad}: {err:?}");
        }
    }

    #[test]
    fn a_config_path_is_never_relative() {
        assert_eq!(
            config_path(Some("/x".into()), None).unwrap(),
            PathBuf::from("/x/den/den.toml")
        );
        assert_eq!(
            config_path(None, Some("/home/p".into())).unwrap(),
            PathBuf::from("/home/p/.config/den/den.toml")
        );
        let err = config_path(None, None).unwrap_err();
        assert!(matches!(err, ConfigError::NoConfigDir), "{err:?}");
        assert!(err.to_string().contains("XDG_CONFIG_HOME"), "{err}");
        assert!(err.to_string().contains("HOME"), "{err}");
    }

    #[test]
    fn a_wrong_command_type_says_what_is_expected() {
        let err = Config::parse("[launcher]\ncommand = 42\n").unwrap_err();
        assert!(
            err.to_string().contains("a string or an array"),
            "unhelpful message: {err}"
        );
    }
}
