use den_protocol::Capabilities;
use std::path::Path;

pub fn for_host(draws: bool, user_session: bool, zmx: bool) -> Capabilities {
    let mut caps = Capabilities::default();
    if draws {
        caps = caps.union(Capabilities::DRAW);
    }
    if user_session || zmx {
        caps = caps.union(Capabilities::USER_SESSION);
    }
    if zmx {
        caps = caps.union(Capabilities::ZMX).union(Capabilities::TOOLS);
    }
    caps
}

/// Whether zmx can be run here: on the PATH, or where den installs it on a
/// host (`~/.local/bin`), which a user unit's PATH does not always carry.
pub fn zmx_on_path() -> bool {
    let on_path = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("zmx").is_file()));
    if on_path {
        return true;
    }
    std::env::var_os("HOME")
        .map(|home| Path::new(&home).join(".local/bin/zmx").is_file())
        .unwrap_or(false)
}

pub fn of_this_host(draws: bool) -> Capabilities {
    for_host(
        draws,
        std::env::var("XDG_RUNTIME_DIR").is_ok_and(|dir| std::path::Path::new(&dir).is_dir()),
        zmx_on_path(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zmx_is_what_makes_tools_and_a_user_session() {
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
                .union(Capabilities::TOOLS)
                .union(Capabilities::USER_SESSION)
        );
    }
}
