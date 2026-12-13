use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub wm: WmConfig,
    #[serde(default)]
    pub launcher: LauncherConfig,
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

#[derive(Debug, PartialEq)]
pub enum ConfigError {
    UnknownKeys(String),
    Io(String),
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
        let known = ["wm", "launcher"];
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
