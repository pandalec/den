use std::path::{Component, Path, PathBuf};

pub fn validate_host(host: &str) -> Result<(), String> {
    if host.is_empty() {
        return Err("host is empty".to_string());
    }
    if host.starts_with('-') {
        return Err(format!("host must not start with '-': {host:?}"));
    }
    if let Some(c) = host
        .chars()
        .find(|c| c.is_whitespace() || c.is_control() || *c == '/')
    {
        return Err(format!("host contains {c:?}: {host:?}"));
    }
    Ok(())
}

pub fn split_remote_dir(dir: &str) -> Option<(&str, &str)> {
    let (host, path) = dir.split_once(':')?;
    let local = host.is_empty() || host.contains('/') || path.is_empty() || path.starts_with("//");
    (!local).then_some((host, path))
}

pub fn normalize_dir(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_dirs_split_only_on_a_host_prefix() {
        assert_eq!(
            split_remote_dir("pandale.de:~/Git/den"),
            Some(("pandale.de", "~/Git/den"))
        );
        assert_eq!(split_remote_dir("/tmp/a:b"), None);
        assert_eq!(split_remote_dir("/home/p/den"), None);
        assert_eq!(split_remote_dir(":x"), None);
        assert_eq!(split_remote_dir("host:"), None);
        assert_eq!(split_remote_dir("https://example"), None);
    }

    #[test]
    fn hostile_hosts_are_rejected() {
        assert!(validate_host("pandale.de").is_ok());
        assert!(validate_host("panda@pandale.de").is_ok());
        for bad in [
            "",
            "-oProxyCommand=touch /tmp/x",
            "a b",
            "a\nb",
            "host/x",
            "a\u{1b}b",
        ] {
            assert!(validate_host(bad).is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn validate_host_never_panics_on_arbitrary_input() {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        for seed in 0..10_000u64 {
            let mut hasher = DefaultHasher::new();
            seed.hash(&mut hasher);
            let mut state = hasher.finish();

            let len = (state % 64) as usize;
            let mut input = String::new();
            for _ in 0..len {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let byte = (state >> 33) as u8;
                input.push(byte as char);
            }

            let result = std::panic::catch_unwind(|| validate_host(&input));
            assert!(result.is_ok(), "validate_host panicked on {input:?}");

            if let Ok(Ok(())) = result {
                assert!(!input.is_empty(), "empty host accepted");
                assert!(
                    !input.starts_with('-'),
                    "dash-prefixed host accepted: {input:?}"
                );
                assert!(
                    !input
                        .chars()
                        .any(|c| c.is_whitespace() || c.is_control() || c == '/'),
                    "host with whitespace/control/slash accepted: {input:?}"
                );
            }
        }
    }

    #[test]
    fn normalize_dir_is_lexical_and_absolute_only() {
        let n = |p: &str| normalize_dir(Path::new(p)).map(|p| p.display().to_string());
        assert_eq!(n("/a/den/").as_deref(), Some("/a/den"));
        assert_eq!(n("/a/./den//").as_deref(), Some("/a/den"));
        assert_eq!(n("/a/b/../den").as_deref(), Some("/a/den"));
        assert_eq!(n("/..").as_deref(), Some("/"));
        assert_eq!(n("."), None);
        assert_eq!(n("den"), None);
    }
}
