use den_protocol::SessionKind;

pub fn env_for(session: &str, project: Option<&str>, kind: SessionKind) -> Vec<(String, String)> {
    let mut vars = vec![("DEN_SESSION".to_string(), session.to_string())];
    if let Some(project) = project {
        vars.push(("DEN_PROJECT".to_string(), project.to_string()));
    }
    vars.push((
        "DEN_KIND".to_string(),
        match kind {
            SessionKind::Project => "project",
            SessionKind::Tool => "tool",
            SessionKind::Ssh => "ssh",
            SessionKind::Other => "other",
        }
        .to_string(),
    ));
    vars
}

/// `KEY=value` arguments for `env(1)`, so the variables reach the process
/// started inside the terminal and not only the launcher.
pub fn env_args(vars: &[(String, String)]) -> Vec<String> {
    vars.iter().map(|(k, v)| format!("{k}={v}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_env() {
        let vars = env_for("abcd1234-den", Some("abcd1234-den"), SessionKind::Project);
        let get = |k: &str| {
            vars.iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
                .unwrap()
        };
        assert_eq!(get("DEN_SESSION"), "abcd1234-den");
        assert_eq!(get("DEN_PROJECT"), "abcd1234-den");
        assert_eq!(get("DEN_KIND"), "project");
    }

    #[test]
    fn ssh_env_has_no_project() {
        let vars = env_for("ssh-pandale.de", None, SessionKind::Ssh);
        assert!(vars.iter().all(|(k, _)| k != "DEN_PROJECT"));
        assert_eq!(vars.iter().find(|(k, _)| k == "DEN_KIND").unwrap().1, "ssh");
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
