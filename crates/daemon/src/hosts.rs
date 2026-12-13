use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Hosts {
    pub hosts: Vec<String>,
}

impl Hosts {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| toml::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let raw = toml::to_string(self).map_err(|e| e.to_string())?;
        std::fs::write(path, raw).map_err(|e| e.to_string())
    }

    pub fn add(&mut self, host: &str) -> bool {
        let host = host.trim();
        if host.is_empty() || self.contains(host) {
            return false;
        }
        self.hosts.push(host.to_string());
        true
    }

    pub fn contains(&self, host: &str) -> bool {
        self.hosts.iter().any(|h| h == host)
    }
}

pub fn hosts_path() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_default()
        .join("den")
        .join("hosts.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("den-hosts-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hosts.toml");
        std::fs::remove_file(&path).ok();
        path
    }

    #[test]
    fn round_trip_preserves_order_and_dedups() {
        let path = temp("roundtrip");
        let mut hosts = Hosts::default();
        assert!(hosts.add("pandale.de"));
        assert!(hosts.add("panda@other.host"));
        assert!(!hosts.add("pandale.de"), "duplicate add must be a no-op");
        assert!(!hosts.add("  "));
        hosts.save(&path).unwrap();

        let loaded = Hosts::load(&path);
        assert_eq!(loaded, hosts);
        assert_eq!(loaded.hosts, vec!["pandale.de", "panda@other.host"]);
        assert!(loaded.contains("pandale.de"));
    }

    #[test]
    fn missing_or_invalid_file_is_empty_registry() {
        assert_eq!(
            Hosts::load(Path::new("/nonexistent/den/hosts.toml")),
            Hosts::default()
        );
        let path = temp("invalid");
        std::fs::write(&path, "not toml {{{").unwrap();
        assert_eq!(Hosts::load(&path), Hosts::default());
    }

    #[test]
    fn wire_format_is_a_plain_array() {
        let path = temp("wire");
        let mut hosts = Hosts::default();
        hosts.add("pandale.de");
        hosts.save(&path).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert_eq!(raw.trim(), "hosts = [\"pandale.de\"]");
    }
}
