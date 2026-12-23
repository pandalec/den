use den_protocol::Capabilities;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

pub fn for_host(draws: bool, user_session: bool, zmx: bool) -> Capabilities {
    let mut caps = Capabilities::default();
    if draws {
        caps = caps.union(Capabilities::DRAW);
    }
    if user_session || zmx {
        caps = caps.union(Capabilities::USER_SESSION);
    }
    if zmx {
        caps = caps.union(Capabilities::ZMX).union(Capabilities::TABS);
    }
    caps
}

/// First match on the PATH, then ~/.local/bin, which a user unit's PATH does
/// not always carry.
fn find_tool(name: &str, path: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(path) = path {
        for dir in std::env::split_paths(path) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    home.map(|home| Path::new(home).join(".local/bin").join(name))
        .filter(|candidate| candidate.is_file())
}

fn tool_on_path(name: &str) -> bool {
    find_tool(
        name,
        std::env::var_os("PATH").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
    .is_some()
}

/// On the PATH, or in ~/.local/bin, which a user unit's PATH does not always carry.
pub fn zmx_on_path() -> bool {
    tool_on_path("zmx")
}

pub fn fzf_on_path() -> bool {
    tool_on_path("fzf")
}

pub(crate) fn with_local_bin(path: Option<&OsStr>, home: Option<&OsStr>) -> Option<OsString> {
    let bin = Path::new(home?).join(".local/bin");
    if !bin.is_dir() {
        return None;
    }
    let current = path.unwrap_or_default();
    if std::env::split_paths(current).any(|dir| dir == bin) {
        return None;
    }
    let mut paths: Vec<PathBuf> = std::env::split_paths(current).collect();
    paths.push(bin);
    std::env::join_paths(paths).ok()
}

pub fn of_this_host(draws: bool) -> Capabilities {
    for_host(
        draws,
        std::env::var("XDG_RUNTIME_DIR").is_ok_and(|dir| std::path::Path::new(&dir).is_dir()),
        zmx_on_path(),
    )
    .union(Capabilities::ATTACH_EXISTING)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn zmx_is_what_makes_tabs_and_a_user_session() {
        assert_eq!(for_host(false, false, false), Capabilities::default());
        assert_eq!(for_host(true, false, false), Capabilities::DRAW);
        assert_eq!(
            for_host(false, true, false),
            Capabilities::USER_SESSION,
            "a logged-in user session alone"
        );
        assert_eq!(
            for_host(true, false, true),
            Capabilities::DRAW
                .union(Capabilities::ZMX)
                .union(Capabilities::TABS)
                .union(Capabilities::USER_SESSION)
        );
    }

    #[test]
    fn this_host_advertises_attach_existing() {
        let caps = of_this_host(false);
        assert!(caps.contains(Capabilities::ATTACH_EXISTING));
        assert_eq!(Capabilities::ATTACH_EXISTING.0, 16);
    }

    #[test]
    fn a_tool_is_found_on_the_path_then_in_local_bin() {
        let dir = crate::testutil::unique_dir("caps-tools");
        let path_dir = dir.join("path");
        let home = dir.join("home");
        std::fs::create_dir_all(&path_dir).unwrap();
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        std::fs::write(path_dir.join("zmx"), b"").unwrap();
        std::fs::write(home.join(".local/bin/fzf"), b"").unwrap();
        let path = std::env::join_paths([&path_dir]).unwrap();
        let home_os = home.as_os_str();
        assert_eq!(
            find_tool("zmx", Some(&path), Some(home_os)).as_deref(),
            Some(path_dir.join("zmx").as_path())
        );
        assert_eq!(
            find_tool("fzf", Some(&path), Some(home_os)).as_deref(),
            Some(home.join(".local/bin/fzf").as_path())
        );
        assert_eq!(find_tool("missing", Some(&path), Some(home_os)), None);
        assert!(
            find_tool("zmx", None, Some(home_os)).is_none(),
            "zmx is not in ~/.local/bin here"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_bin_is_appended_once_and_only_when_it_exists() {
        let dir = crate::testutil::unique_dir("caps-path");
        let home = dir.join("home");
        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let home = home.as_os_str();
        let path = OsStr::new("/usr/bin");
        let joined = with_local_bin(Some(path), Some(home)).expect("appended");
        let dirs: Vec<_> = std::env::split_paths(&joined).collect();
        assert_eq!(dirs, vec![PathBuf::from("/usr/bin"), bin.clone()]);
        assert_eq!(
            with_local_bin(Some(&joined), Some(home)),
            None,
            "already there"
        );
        let empty_home = dir.join("empty");
        assert_eq!(
            with_local_bin(Some(path), Some(empty_home.as_os_str())),
            None,
            "no .local/bin, no change"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
