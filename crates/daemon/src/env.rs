use den_protocol::SessionKind;

pub fn hostname() -> &'static str {
    static HOSTNAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HOSTNAME.get_or_init(|| {
        std::fs::read_to_string("/proc/sys/kernel/hostname")
            .unwrap_or_default()
            .trim()
            .to_string()
    })
}

/// zmx records only these variables, and only when the spawning process
/// carries this list; without it a new tab has no screen id to join.
const TRACKED: [&str; 5] = [
    "GHOSTTY_SURFACE_ID",
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "SSH_AUTH_SOCK",
    "DEN_LAUNCH",
];

fn track_env(inherited: Option<&str>) -> String {
    let mut vars: Vec<String> = inherited
        .map(|v| {
            v.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    for want in TRACKED {
        if !vars.iter().any(|v| v == want) {
            vars.push(want.to_string());
        }
    }
    vars.join(",")
}

pub fn env_for(session: &str, workspace: Option<&str>, kind: SessionKind) -> Vec<(String, String)> {
    let mut vars = vec![("DEN_SESSION".to_string(), session.to_string())];
    if let Some(workspace) = workspace {
        vars.push(("DEN_WORKSPACE".to_string(), workspace.to_string()));
    }
    vars.push(("DEN_KIND".to_string(), kind.env_str().to_string()));
    let inherited = std::env::var("ZMX_TRACK_ENV").ok();
    vars.push(("ZMX_TRACK_ENV".to_string(), track_env(inherited.as_deref())));
    let home = std::env::var_os("HOME");
    if let Some(browser) = browser_env(
        std::env::var("BROWSER").ok().as_deref(),
        std::env::current_exe().ok().as_deref(),
        home.as_deref().map(std::path::Path::new),
    ) {
        vars.push(browser);
    }
    vars
}

fn browser_env(
    inherited: Option<&str>,
    exe: Option<&std::path::Path>,
    home: Option<&std::path::Path>,
) -> Option<(String, String)> {
    if inherited.is_some() {
        return None;
    }
    let den = den_binary(exe?, home)?;
    Some(("BROWSER".to_string(), format!("{} open-url", den.display())))
}

fn den_binary(exe: &std::path::Path, home: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let sibling = exe.parent()?.join("den");
    if sibling.is_file() {
        return Some(sibling);
    }
    let fallback = home?.join(".local/bin/den");
    fallback.is_file().then_some(fallback)
}

pub fn env_args(vars: &[(String, String)]) -> Vec<String> {
    vars.iter().map(|(k, v)| format!("{k}={v}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_env() {
        let vars = env_for("abcd1234-den", Some("abcd1234-den"), SessionKind::Workspace);
        let get = |k: &str| {
            vars.iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
                .unwrap()
        };
        assert_eq!(get("DEN_SESSION"), "abcd1234-den");
        assert_eq!(get("DEN_WORKSPACE"), "abcd1234-den");
        assert_eq!(get("DEN_KIND"), "workspace");
    }

    #[test]
    fn ssh_env_has_no_workspace() {
        let vars = env_for("ssh-pandale.de", None, SessionKind::Ssh);
        assert!(vars.iter().all(|(k, _)| k != "DEN_WORKSPACE"));
        assert_eq!(vars.iter().find(|(k, _)| k == "DEN_KIND").unwrap().1, "ssh");
    }

    #[test]
    fn the_terminal_gets_a_tracked_screen_var() {
        let vars = env_for("abcd1234-den", Some("abcd1234-den"), SessionKind::Workspace);
        let track = vars
            .iter()
            .find(|(k, _)| k == "ZMX_TRACK_ENV")
            .expect("ZMX_TRACK_ENV is set")
            .1
            .clone();
        assert!(
            track.split(',').any(|v| v == "GHOSTTY_SURFACE_ID"),
            "{track}"
        );
        assert!(track.split(',').any(|v| v == "WAYLAND_DISPLAY"), "{track}");
    }

    #[test]
    fn an_inherited_track_list_is_kept() {
        let track = track_env(Some("GHOSTTY_SURFACE_ID, MY_VAR"));
        let parts: Vec<&str> = track.split(',').collect();
        assert!(parts.contains(&"MY_VAR"));
        assert_eq!(
            parts.iter().filter(|v| **v == "GHOSTTY_SURFACE_ID").count(),
            1
        );
        assert!(parts.contains(&"SSH_AUTH_SOCK"));
    }

    #[test]
    fn hostile_session_name_is_passed_verbatim() {
        let vars = env_for("name; rm -rf", None, SessionKind::Other);
        assert_eq!(
            vars[0],
            ("DEN_SESSION".to_string(), "name; rm -rf".to_string())
        );
    }

    fn fake_exe(dir: &std::path::Path) -> std::path::PathBuf {
        let exe = dir.join("dend");
        std::fs::write(&exe, b"").unwrap();
        exe
    }

    #[test]
    fn browser_is_set_when_the_inherited_env_lacks_it() {
        let dir = crate::testutil::unique_dir("browser-sibling");
        let exe = fake_exe(&dir);
        let den = dir.join("den");
        std::fs::write(&den, b"").unwrap();
        let var = browser_env(None, Some(&exe), None).expect("BROWSER is set");
        assert_eq!(var.0, "BROWSER");
        assert_eq!(var.1, format!("{} open-url", den.display()));
        let words: Vec<&str> = var.1.split_whitespace().collect();
        assert_eq!(words.len(), 2, "{words:?}");
        assert_eq!(words[1], "open-url");
    }

    #[test]
    fn an_inherited_browser_is_kept() {
        let dir = crate::testutil::unique_dir("browser-inherited");
        let exe = fake_exe(&dir);
        std::fs::write(dir.join("den"), b"").unwrap();
        assert_eq!(browser_env(Some("firefox"), Some(&exe), None), None);
        assert_eq!(browser_env(Some(""), Some(&exe), None), None);
    }

    #[test]
    fn the_den_binary_is_the_exe_sibling_then_the_home_fallback() {
        let dir = crate::testutil::unique_dir("browser-resolution");
        let exe = fake_exe(&dir);
        let home = dir.join("home");
        let fallback = home.join(".local/bin/den");
        std::fs::create_dir_all(fallback.parent().unwrap()).unwrap();

        assert_eq!(browser_env(None, Some(&exe), Some(&home)), None);
        assert_eq!(browser_env(None, Some(&exe), None), None);
        assert_eq!(browser_env(None, None, Some(&home)), None);

        std::fs::write(&fallback, b"").unwrap();
        assert_eq!(
            browser_env(None, Some(&exe), Some(&home)),
            Some((
                "BROWSER".to_string(),
                format!("{} open-url", fallback.display())
            ))
        );

        let sibling = dir.join("den");
        std::fs::write(&sibling, b"").unwrap();
        assert_eq!(
            browser_env(None, Some(&exe), Some(&home)),
            Some((
                "BROWSER".to_string(),
                format!("{} open-url", sibling.display())
            ))
        );

        std::fs::remove_file(&sibling).unwrap();
        std::fs::remove_file(&fallback).unwrap();
        assert_eq!(browser_env(None, Some(&exe), Some(&home)), None);
    }
}
