use crate::client::{exit_code, print_reply, request};
use crate::render::view_state;
use den_protocol::{Reply, Request};
use std::io::Write;

const NEW_WORKSPACE: &str = "+new";

fn new_workspace_tab_session() -> String {
    format!("ssh-newworkspace-{}", std::process::id())
}

pub(crate) fn run_pick_workspace() -> std::process::ExitCode {
    let reply = match request(Request::Dirs) {
        Ok(reply) => reply,
        Err(down) => {
            eprintln!("den: {down}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let Reply::Ok(value) = &reply else {
        print_reply(&reply, false);
        return std::process::ExitCode::from(exit_code(&reply));
    };
    let home = std::env::var("HOME").unwrap_or_default();
    let dirs = serde_json::from_value::<den_protocol::reply::DirsReply>(value.clone())
        .map(|reply| reply.dirs)
        .unwrap_or_default();
    let mut dirs: Vec<String> = dirs
        .iter()
        .filter(|d| **d != home)
        .map(|d| d.strip_prefix(&format!("{home}/")).unwrap_or(d).to_string())
        .collect();
    dirs.sort();
    let preview = format!("ls -A {home}/{{}}");
    let picked = match fzf_pick(
        &[
            "--multi",
            "--layout",
            "reverse",
            "--prompt",
            "new workspace> ",
            "--preview",
            &preview,
        ],
        &dirs,
    ) {
        Ok(lines) => lines
            .iter()
            .map(|line| format!("{home}/{line}"))
            .collect::<Vec<String>>(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("den: fzf not installed on this host (needed to pick a folder)");
            return std::process::ExitCode::FAILURE;
        }
        Err(e) => {
            eprintln!("den: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let program = std::env::current_exe().unwrap_or_else(|_| "den".into());
    let mut code = 0u8;
    for (i, dir) in picked.iter().enumerate() {
        let mut command = std::process::Command::new(&program);
        command.arg("open");
        if i > 0 {
            command.arg("--screen");
        }
        let exit = command
            .arg(dir)
            .status()
            .ok()
            .and_then(|status| status.code());
        // The code of the first failure, not 1: an unreachable host (2) or an
        // ambiguous name (3) must keep reaching the caller of the picker.
        if code == 0 {
            code = match exit {
                Some(0) => 0,
                Some(code) => u8::try_from(code).unwrap_or(1),
                None => 1,
            };
        }
    }
    std::process::ExitCode::from(code)
}

fn fzf_pick(args: &[&str], rows: &[String]) -> std::io::Result<Vec<String>> {
    let mut child = std::process::Command::new("fzf")
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        for row in rows {
            let _ = writeln!(stdin, "{row}");
        }
    }
    let output = child.wait_with_output()?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

fn fzf_available() -> bool {
    std::process::Command::new("fzf")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .stdin(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn pick_workspace(
    workspaces: &[den_protocol::reply::RemoteWorkspace],
) -> Result<Option<String>, String> {
    let mut rows = vec![format!("{NEW_WORKSPACE}\t+ new workspace")];
    for workspace in workspaces {
        let state = if workspace.attached {
            "attached"
        } else {
            "detached"
        };
        rows.push(format!(
            "{}\t{}\t{state}\t{} sessions",
            workspace.name, workspace.display, workspace.sessions
        ));
    }
    let lines = fzf_pick(
        &[
            "--delimiter",
            "\t",
            "--with-nth",
            "2..",
            "--layout",
            "reverse",
        ],
        &rows,
    )
    .map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => {
            "den ssh: fzf not installed (needed to pick a workspace)".to_string()
        }
        _ => e.to_string(),
    })?;
    Ok(lines
        .first()
        .and_then(|line| line.split('\t').next())
        .filter(|name| !name.is_empty())
        .map(str::to_string))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SshAction {
    Shell(String),
    Pick,
}

fn ssh_action(reply: &den_protocol::reply::DenModeReply, fzf: bool) -> SshAction {
    if !fzf && reply.workspaces.is_empty() {
        return SshAction::Shell(reply.shell.clone());
    }
    SshAction::Pick
}

pub(crate) fn run_ssh_den(reply: &den_protocol::reply::DenModeReply) -> std::process::ExitCode {
    use std::io::IsTerminal;
    use std::os::unix::process::CommandExt;
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        eprintln!("den: den ssh needs a terminal to pick a workspace");
        return std::process::ExitCode::FAILURE;
    }
    let host = &reply.host;
    if let SshAction::Shell(shell) = ssh_action(reply, fzf_available()) {
        if reply.workspaces.is_empty() {
            eprintln!(
                "den: fzf is not installed, so there is no picker here (a host without it cannot run `den pick-workspace` either); opening a shell instead"
            );
        }
        let program = std::env::current_exe().unwrap_or_else(|_| "den".into());
        let err = std::process::Command::new(program)
            .args(["host", "attach", host, &shell])
            .exec();
        eprintln!("den: cannot start the tab wrapper: {err}");
        return std::process::ExitCode::FAILURE;
    }
    let workspace = match pick_workspace(&reply.workspaces) {
        Ok(Some(workspace)) => workspace,
        Ok(None) => return std::process::ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("den: {message}");
            return std::process::ExitCode::FAILURE;
        }
    };
    if workspace == NEW_WORKSPACE {
        let program = std::env::current_exe().unwrap_or_else(|_| "den".into());
        let err = std::process::Command::new(program)
            .args(["host", "attach", host, &new_workspace_tab_session()])
            .exec();
        eprintln!("den: cannot start the tab wrapper: {err}");
        return std::process::ExitCode::FAILURE;
    }
    let reply = match request(Request::OpenRemoteWorkspace {
        host: host.to_string(),
        workspace,
        screen: std::env::var("GHOSTTY_SURFACE_ID")
            .ok()
            .filter(|s| !s.is_empty()),
    }) {
        Ok(reply) => reply,
        Err(down) => {
            eprintln!("den: {down}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let Reply::Ok(value) = &reply else {
        print_reply(&reply, false);
        return std::process::ExitCode::from(exit_code(&reply));
    };
    let Ok(opened) =
        serde_json::from_value::<den_protocol::reply::OpenRemoteWorkspaceReply>(value.clone())
    else {
        print_reply(&reply, false);
        return std::process::ExitCode::FAILURE;
    };
    for error in &opened.errors {
        eprintln!("den: {error}");
    }
    let Some((_, args)) = opened.attach.argv.split_first() else {
        eprintln!("den: the daemon sent no attach command");
        return std::process::ExitCode::FAILURE;
    };
    let program = std::env::current_exe().unwrap_or_else(|_| "den".into());
    let err = std::process::Command::new(program).args(args).exec();
    eprintln!("den: cannot start the tab wrapper: {err}");
    std::process::ExitCode::FAILURE
}

pub(crate) fn nested_ssh_error(den_session: Option<&str>) -> Option<String> {
    let session = den_session.filter(|s| !s.is_empty())?;
    Some(format!(
        "already inside a den workspace ({session}); open a fresh terminal and run den ssh there"
    ))
}

pub(crate) fn pick() -> Result<Option<Request>, String> {
    let reply = match request(Request::List {
        kind: None,
        host: None,
    }) {
        Ok(reply) => reply,
        Err(down) => {
            eprintln!("den: {down}");
            std::process::exit(1);
        }
    };
    let Reply::Ok(value) = reply else {
        return Ok(None);
    };
    let infos: Vec<den_protocol::SessionInfo> =
        serde_json::from_value(value).map_err(|e| e.to_string())?;
    let rows: Vec<String> = infos
        .iter()
        .map(|info| format!("{}\t{}\t{}", info.name, info.display_name, view_state(info)))
        .collect();
    let lines = match fzf_pick(
        &[
            "--delimiter",
            "\t",
            "--with-nth",
            "2..",
            "--layout",
            "reverse",
        ],
        &rows,
    ) {
        Ok(lines) => lines,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("den pick: fzf not installed");
            return Ok(None);
        }
        Err(e) => return Err(e.to_string()),
    };
    let Some(name) = lines
        .first()
        .and_then(|line| line.split('\t').next())
        .filter(|name| !name.is_empty())
    else {
        return Ok(None);
    };
    Ok(Some(Request::Focus {
        session: name.to_string(),
    }))
}

#[cfg(test)]
mod tests {

    #[test]
    fn ssh_refuses_inside_a_den_session() {
        let message = super::nested_ssh_error(Some("abc12345-den")).expect("refused");
        assert!(message.contains("abc12345-den"), "{message}");
        assert!(message.contains("fresh terminal"), "{message}");
    }

    fn den_reply(workspaces: Vec<(&str, bool)>) -> den_protocol::reply::DenModeReply {
        den_protocol::reply::DenModeReply {
            host: "testhost".to_string(),
            mode: "den".to_string(),
            workspaces: workspaces
                .into_iter()
                .map(|(name, attached)| den_protocol::reply::RemoteWorkspace {
                    name: name.to_string(),
                    display: name.to_string(),
                    attached,
                    sessions: 1,
                })
                .collect(),
            shell: "ssh-testhost".to_string(),
        }
    }

    /// A host with no workspace is a picker with its `+new` row, not a shell:
    /// a freshly added host is exactly when a new workspace is wanted.
    #[test]
    fn an_empty_host_still_gets_the_picker() {
        assert_eq!(
            super::ssh_action(&den_reply(vec![]), true),
            super::SshAction::Pick
        );
        assert_eq!(
            super::ssh_action(&den_reply(vec![("abcd1234-den", false)]), true),
            super::SshAction::Pick
        );
    }

    #[test]
    fn without_fzf_an_empty_host_falls_back_to_the_plain_session() {
        assert_eq!(
            super::ssh_action(&den_reply(vec![]), false),
            super::SshAction::Shell("ssh-testhost".to_string())
        );
        // A host with workspaces still asks the picker, which reports the
        // missing fzf itself instead of opening a shell nobody asked for.
        assert_eq!(
            super::ssh_action(&den_reply(vec![("abcd1234-den", true)]), false),
            super::SshAction::Pick
        );
    }

    #[test]
    fn ssh_is_allowed_outside_a_den_session() {
        assert_eq!(super::nested_ssh_error(None), None);
        assert_eq!(super::nested_ssh_error(Some("")), None);
    }
}
