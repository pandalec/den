use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Hosts {
    pub hosts: Vec<String>,
}

impl Hosts {
    /// Reads the host registry. A missing file is an empty registry; an
    /// unreadable or unparsable one is an error, never silently empty: the
    /// next save would otherwise overwrite every host the user had.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        match Self::read(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            other => other,
        }
    }

    /// Like [`Hosts::load`], but a missing file is `NotFound`.
    pub fn read(path: &Path) -> std::io::Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        let hosts: Self = toml::from_str(&raw)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        // The file may be synced from elsewhere: an entry like
        // `-oProxyCommand=...` must never reach ssh's argv.
        for host in &hosts.hosts {
            den_protocol::validate_host(host)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        }
        Ok(hosts)
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let raw = toml::to_string(self).map_err(std::io::Error::other)?;
        crate::fsutil::write_atomic(path, raw.as_bytes())
    }

    pub fn add(&mut self, host: &str) -> bool {
        let host = host.trim();
        if den_protocol::validate_host(host).is_err() || self.contains(host) {
            return false;
        }
        self.hosts.push(host.to_string());
        true
    }

    pub fn remove(&mut self, host: &str) -> bool {
        let before = self.hosts.len();
        self.hosts.retain(|h| h != host.trim());
        self.hosts.len() != before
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
        crate::testutil::unique_dir(&format!("hosts-{name}")).join("hosts.toml")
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

        let loaded = Hosts::load(&path).unwrap();
        assert_eq!(loaded, hosts);
        assert_eq!(loaded.hosts, vec!["pandale.de", "panda@other.host"]);
        assert!(loaded.contains("pandale.de"));
    }

    #[test]
    fn missing_file_is_empty_but_invalid_file_is_an_error() {
        assert_eq!(
            Hosts::load(Path::new("/nonexistent/den/hosts.toml")).unwrap(),
            Hosts::default()
        );
        let path = temp("invalid");
        std::fs::write(&path, "not toml {{{").unwrap();
        let err = Hosts::load(&path).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not toml {{{");
    }

    #[test]
    fn option_shaped_hosts_are_refused() {
        let mut hosts = Hosts::default();
        assert!(!hosts.add("-oProxyCommand=touch /tmp/pwned"));
        let path = temp("hostile");
        std::fs::write(&path, "hosts = [\"-oProxyCommand=x\"]").unwrap();
        assert_eq!(
            Hosts::load(&path).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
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
