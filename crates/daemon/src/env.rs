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
        vars.push(("DEN_PROJECT".to_string(), workspace.to_string()));
    }
    vars.push(("DEN_KIND".to_string(), kind.as_str().to_string()));
    let inherited = std::env::var("ZMX_TRACK_ENV").ok();
    vars.push(("ZMX_TRACK_ENV".to_string(), track_env(inherited.as_deref())));
    vars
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
        assert_eq!(get("DEN_PROJECT"), "abcd1234-den");
        assert_eq!(get("DEN_KIND"), "project");
    }

    #[test]
    fn ssh_env_has_no_workspace() {
        let vars = env_for("ssh-pandale.de", None, SessionKind::Ssh);
        assert!(vars.iter().all(|(k, _)| k != "DEN_PROJECT"));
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
}
