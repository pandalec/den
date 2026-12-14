//! den.toml: parsing and validation, shared by dend and `den config check`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub wm: WmConfig,
    #[serde(default)]
    pub launcher: LauncherConfig,
    #[serde(default)]
    pub tab_title: TabTitleConfig,
    #[serde(default)]
    pub project: ProjectConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct WmConfig {
    #[serde(default = "default_backend")]
    pub backend: Backend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    #[default]
    Auto,
    Niri,
}

impl Backend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Backend::Auto => "auto",
            Backend::Niri => "niri",
        }
    }
}

fn default_backend() -> Backend {
    Backend::Auto
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct TabTitleConfig {
    #[serde(default)]
    pub mode: TabTitleMode,
    #[serde(default)]
    pub icons: BTreeMap<String, String>,
}

impl TabTitleConfig {
    pub fn title_for(&self, tool: &str) -> Option<String> {
        self.title_with_icon(tool, tool)
    }

    pub fn title_with_icon(&self, icon_key: &str, text: &str) -> Option<String> {
        match self.mode {
            TabTitleMode::Keep => None,
            TabTitleMode::Tool => Some(text.to_string()),
            TabTitleMode::Icon => self
                .icons
                .get(icon_key)
                .map(|icon| format!("{icon}  {text}"))
                .or_else(|| Some(text.to_string())),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TabTitleMode {
    Keep,
    #[default]
    Tool,
    Icon,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    #[serde(default)]
    pub autostart: Vec<AutostartTool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutostartTool {
    pub name: String,
    pub cmd: String,
}

impl AutostartTool {
    /// The command line for project `dir`. The template is split into words
    /// first and placeholders are filled in per word, so a directory with
    /// spaces stays one argument.
    pub fn argv_for(&self, dir: &Path, hash: &str) -> Vec<String> {
        let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run".to_string());
        let dir = dir.display().to_string();
        self.cmd
            .split_whitespace()
            .map(|word| {
                word.replace("{dir}", &dir)
                    .replace("{hash}", hash)
                    .replace("{runtime}", &runtime)
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LauncherConfig {
    #[serde(default = "default_command")]
    pub command: String,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            command: default_command(),
        }
    }
}

fn default_command() -> String {
    "nvim".to_string()
}

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum ConfigError {
    #[error("unknown top-level key {0:?}")]
    UnknownKeys(String),
    #[error("cannot read: {0}")]
    Io(String),
    #[error("{0}")]
    Parse(String),
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path).map_err(|e| ConfigError::Io(e.to_string()))?;
        Self::parse(&raw)
    }

    pub fn parse(raw: &str) -> Result<Self, ConfigError> {
        let value: toml::Value =
            toml::from_str::<toml::Value>(raw).map_err(|e| ConfigError::Parse(e.to_string()))?;
        let known = ["wm", "launcher", "tab_title", "project"];
        if let Some(table) = value.as_table() {
            for key in table.keys() {
                if !known.contains(&key.as_str()) {
                    return Err(ConfigError::UnknownKeys(key.clone()));
                }
            }
        }
        let config: Config = value
            .try_into()
            .map_err(|e| ConfigError::Parse(e.to_string()))?;
        Ok(config)
    }

    pub fn path() -> PathBuf {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_default()
            .join("den")
            .join("den.toml")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autostart_placeholders_never_split_arguments() {
        let tool = AutostartTool {
            name: "nvim".to_string(),
            cmd: "nvim --listen {runtime}/nvim-{hash}.sock {dir}".to_string(),
        };
        let argv = tool.argv_for(Path::new("/home/p/My Proj"), "abcd1234");
        assert_eq!(argv.len(), 4);
        assert_eq!(argv[3], "/home/p/My Proj");
        assert!(argv[2].ends_with("/nvim-abcd1234.sock"));
    }

    #[test]
    fn missing_file_means_defaults() {
        let config = Config::load(Path::new("/nonexistent/den-test.toml")).unwrap();
        assert_eq!(config.launcher.command, "nvim");
        assert_eq!(config.wm.backend, Backend::Auto);
    }

    #[test]
    fn empty_config_is_defaults() {
        assert_eq!(Config::parse("").unwrap(), Config::default());
    }

    #[test]
    fn full_config_parses() {
        let config =
            Config::parse("[wm]\nbackend = \"niri\"\n\n[launcher]\ncommand = \"helix\"\n").unwrap();
        assert_eq!(config.wm.backend, Backend::Niri);
        assert_eq!(config.launcher.command, "helix");
    }

    #[test]
    fn tab_title_modes_and_icons_parse() {
        let config = Config::parse(
            "[tab_title]\nmode = \"icon\"\n\n[tab_title.icons]\nlazygit = \"\u{e70b}\"\n",
        )
        .unwrap();
        assert_eq!(config.tab_title.mode, TabTitleMode::Icon);
        assert_eq!(
            config.tab_title.title_for("lazygit").as_deref(),
            Some("\u{e70b}  lazygit")
        );
        assert_eq!(
            config.tab_title.title_for("unknown"),
            Some("unknown".to_string())
        );
    }

    #[test]
    fn tab_title_keep_mode_omits_the_title() {
        let config = Config::parse("[tab_title]\nmode = \"keep\"\n").unwrap();
        assert_eq!(config.tab_title.mode, TabTitleMode::Keep);
        assert_eq!(config.tab_title.title_for("lazygit"), None);
    }

    #[test]
    fn tab_title_defaults_to_plain_tool_name() {
        let config = Config::default();
        assert_eq!(
            config.tab_title.title_for("lazygit").as_deref(),
            Some("lazygit")
        );
    }

    #[test]
    fn unknown_keys_are_errors_not_warnings() {
        let err = Config::parse("[totally_unknown]\nx = 1\n").unwrap_err();
        assert_eq!(err, ConfigError::UnknownKeys("totally_unknown".to_string()));
    }

    #[test]
    fn parse_errors_are_typed() {
        let err = Config::parse("[wm\n").unwrap_err();
        assert!(matches!(err, ConfigError::Parse(_)));
    }
}
