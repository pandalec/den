use crate::ssh::{den_remote_command, sh_quote};
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteForward {
    pub remote_sock: String,
    pub local_sock: String,
}

pub struct ClipboardForward {
    pub local_sock: String,
    pub remote_sock: String,
}

/// No ControlMaster: a `-R` forward registered on a shared master would outlive
/// the tab. No command line crosses the wire; the host's den builds it from its own config.
pub fn ssh_tab_argv(
    host: &str,
    session: &str,
    route: Option<&RouteForward>,
    clipboard: Option<&ClipboardForward>,
) -> Vec<String> {
    let mut argv = vec!["ssh".to_string(), "-t".to_string()];
    for opt in [
        "BatchMode=yes",
        "ConnectTimeout=5",
        "ServerAliveInterval=5",
        "ServerAliveCountMax=3",
        "ControlPath=none",
    ] {
        argv.push("-o".to_string());
        argv.push(opt.to_string());
    }
    if let Some(clipboard) = clipboard {
        argv.push("-o".to_string());
        argv.push("StreamLocalBindUnlink=yes".to_string());
        argv.push("-L".to_string());
        argv.push(format!(
            "{}:{}",
            clipboard.local_sock, clipboard.remote_sock
        ));
    }
    let mut command = den_remote_command(&["attach-session", session]);
    if let Some(route) = route {
        argv.push("-R".to_string());
        argv.push(format!("{}:{}", route.remote_sock, route.local_sock));
        let client = crate::env::hostname().to_string();
        let client = if !client.is_empty()
            && client
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            format!(" DEN_CLIENT={client}")
        } else {
            String::new()
        };
        command = format!(
            "DEN_ROUTE={}{client} {command}",
            sh_quote(&route.remote_sock)
        );
    }
    argv.push("--".to_string());
    argv.push(host.to_string());
    argv.push(remote_tab_command(&command));
    argv
}

/// A tab that cannot even start keeps its reason on screen until a key is
/// pressed, instead of closing on its way out and showing nothing.
pub fn remote_tab_command(command: &str) -> String {
    format!(
        "sh -c {}",
        sh_quote(&format!(
            "{command} || {{ code=$?; case $code in 126|127|255) printf '\\n[den] the remote \
             command could not start (exit %s); press enter to close\\n' \"$code\"; read -r _ \
             || true ;; esac; }}"
        ))
    )
}

pub fn ssh_open_tab_argv(
    host: &str,
    dir: &str,
    session: &str,
    route: Option<&RouteForward>,
    clipboard: Option<&ClipboardForward>,
    cmd: &[String],
) -> Vec<String> {
    let mut argv = ssh_tab_argv(host, session, route, clipboard);
    let mut open_args = vec!["open-detached", "."];
    if !cmd.is_empty() {
        open_args.push("--");
        open_args.extend(cmd.iter().map(String::as_str));
    }
    let open = crate::ssh::den_remote_command(&open_args);
    if let Some(command) = argv.pop() {
        argv.push(format!(
            "cd {} && {open} >/dev/null && {command}",
            sh_quote(dir)
        ));
    }
    argv
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_shell(command: &str) -> (i32, String, String) {
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("sh runs");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    #[test]
    fn a_tab_command_that_cannot_start_says_why_and_waits() {
        let (code, stdout, stderr) = run_shell(&remote_tab_command("sh -c 'exit 127'"));
        assert_eq!(code, 0, "the wrapper itself must not fail: {stderr}");
        assert!(stdout.contains("could not start (exit 127)"), "{stdout:?}");

        let (code, stdout, _) = run_shell(&remote_tab_command("printf 'it worked'"));
        assert_eq!(code, 0);
        assert_eq!(stdout, "it worked", "a working command is untouched");
    }

    #[test]
    fn a_tab_command_that_ran_and_failed_keeps_its_exit_code() {
        let (code, stdout, _) = run_shell(&remote_tab_command(
            "printf 'den: claimed by another screen'; exit 2",
        ));
        assert_eq!(code, 2);
        assert_eq!(stdout, "den: claimed by another screen");
    }

    #[test]
    fn a_tab_command_survives_quotes_and_dollars() {
        let inner = "printf '%s' \"a b\" ; printf '%s' \"$HOME\" >/dev/null";
        let (code, stdout, stderr) = run_shell(&remote_tab_command(inner));
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(stdout, "a b");
    }

    #[test]
    fn tab_argv_has_a_tty_no_shared_master_and_only_a_session_name() {
        let argv = ssh_tab_argv("p@desktop", "abcd1234-den:lazygit", None, None);
        assert_eq!(argv[0], "ssh");
        assert!(argv.contains(&"-t".to_string()));
        assert!(argv.contains(&"BatchMode=yes".to_string()));
        assert!(argv.contains(&"ControlPath=none".to_string()));
        assert!(
            !argv
                .iter()
                .any(|a| a.contains("StrictHostKeyChecking") || a.contains("UserKnownHostsFile"))
        );
        let dash = argv.iter().position(|a| a == "--").unwrap();
        assert_eq!(argv[dash + 1], "p@desktop");
        let command = argv.last().unwrap();
        assert!(command.starts_with("sh -c "), "{command}");
        assert!(
            command.contains(
                "env \"$(command -v den || echo $HOME/.local/bin/den)\" \
                 attach-session abcd1234-den:lazygit"
            ),
            "{command}"
        );
        assert!(command.contains("read -r _ || true"), "{command}");
    }

    #[test]
    fn tab_argv_forwards_the_route_and_quotes_hostile_names() {
        let route = RouteForward {
            remote_sock: "/run/user/1000/den/client-ab12.sock".to_string(),
            local_sock: "/run/user/1000/den-client.sock".to_string(),
        };
        let argv = ssh_tab_argv("p@desktop", "x; rm -rf ~", Some(&route), None);
        let r = argv.iter().position(|a| a == "-R").unwrap();
        assert_eq!(
            argv[r + 1],
            "/run/user/1000/den/client-ab12.sock:/run/user/1000/den-client.sock"
        );
        let command = argv.last().unwrap();
        assert!(command.starts_with("sh -c "), "{command}");
        assert!(
            command.contains("DEN_ROUTE=/run/user/1000/den/client-ab12.sock "),
            "{command}"
        );
        assert!(command.contains("attach-session"), "{command}");
        assert!(command.contains("x; rm -rf ~"), "{command}");
        assert!(
            command.ends_with("esac; }'"),
            "the tab keeps its wrapper: {command}"
        );
    }

    #[test]
    fn tab_argv_forwards_the_clipboard_socket_to_the_hosts_own() {
        let clipboard = ClipboardForward {
            local_sock: "/run/user/1000/den/clip-ab12.sock".to_string(),
            remote_sock: "/run/user/1000/den.sock".to_string(),
        };
        let argv = ssh_tab_argv("p@desktop", "abcd1234-den", None, Some(&clipboard));
        let l = argv.iter().position(|a| a == "-L").unwrap();
        assert_eq!(
            argv[l + 1],
            "/run/user/1000/den/clip-ab12.sock:/run/user/1000/den.sock"
        );
        assert!(
            argv.iter().any(|a| a == "StreamLocalBindUnlink=yes"),
            "a stale socket file would keep the second tab from binding: {argv:?}"
        );
    }

    #[test]
    fn open_tab_uses_the_remote_den_and_attaches_only_after_creation() {
        let argv = ssh_open_tab_argv(
            "p@desktop",
            "/tmp/a dir",
            "abcd1234-den",
            None,
            None,
            &["sh".to_string(), "-c".to_string(), "sleep 30".to_string()],
        );
        let command = argv.last().unwrap();
        assert!(
            command.contains(
                "cd '/tmp/a dir' && env \"$(command -v den || echo $HOME/.local/bin/den)\" open-detached . -- sh -c 'sleep 30' >/dev/null && "
            ),
            "{command}"
        );
        assert!(
            command.contains(
                "env \"$(command -v den || echo $HOME/.local/bin/den)\" attach-session abcd1234-den"
            ),
            "{command}"
        );
        assert!(!command.contains(">/dev/null 2>&1;"), "{command}");
    }
}
