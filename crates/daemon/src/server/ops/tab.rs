use super::super::support::check_host;
use super::super::support::local_dir;
use super::super::*;
use den_protocol::reply::{ClaimReply, RemoteTabGoneReply, SessionFocus, SessionOpened};

struct TabSpec {
    workspace: String,
    session: String,
    name: String,
    path: PathBuf,
    command: Vec<String>,
    args_label: Option<String>,
    derived: bool,
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

fn program_runs_in(program: &str, path: &std::ffi::OsStr, cwd: &Path) -> bool {
    let resolve = |candidate: PathBuf| {
        if candidate.is_absolute() {
            candidate
        } else {
            cwd.join(candidate)
        }
    };
    if program.contains('/') {
        return is_executable(&resolve(PathBuf::from(program)));
    }
    std::env::split_paths(path).any(|dir| is_executable(&resolve(dir.join(program))))
}

fn program_runs(program: &str, cwd: &Path) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    program_runs_in(program, &path, cwd)
}

fn ensure_runs(tab: &TabSpec) -> Result<(), ApiError> {
    if !tab.derived {
        return Ok(());
    }
    let Some(program) = tab.command.first() else {
        return Ok(());
    };
    if program_runs(program, &tab.path) {
        return Ok(());
    }
    Err(ApiError::new(
        ErrorCode::InvalidArgument,
        format!(
            "{:?} is not an executable program - with no -- argv the tab name is the command; pass -- <argv> to choose one",
            tab.name
        ),
    ))
}

pub(super) async fn run<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    name: String,
    dir: Option<String>,
    workspace: Option<String>,
    argv: Vec<String>,
    env: Vec<String>,
) -> Result<Reply, ApiError> {
    if name.trim().is_empty() || naming::slug(&name).is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidArgument,
            "a tab needs a name: den tab <name> <dir> [-- argv]",
        ));
    }
    let dir = dir.ok_or_else(|| ApiError::new(ErrorCode::Io, "tab requires a directory"))?;
    let path = local_dir(&dir)?;
    let workspace = match workspace {
        Some(workspace) => daemon.known_workspace(&workspace).await?,
        None => naming::workspace_name(&path),
    };
    let derived = argv.is_empty();
    let tab = TabSpec {
        session: naming::tab_name(&workspace, &name),
        command: if derived {
            daemon
                .tool_argv(&name, &path, &workspace)
                .unwrap_or_else(|| Daemon::<S>::tab_argv(&name))
        } else {
            argv.clone()
        },
        args_label: (!derived).then(|| naming::argv_hash(&argv)),
        derived,
        workspace,
        name,
        path,
    };
    if let Some(reply) = present_or_refresh(daemon, &tab).await? {
        return Ok(reply);
    }
    open_tab(daemon, &tab, env).await
}

async fn present_or_refresh<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    tab: &TabSpec,
) -> Result<Option<Reply>, ApiError> {
    let found = daemon
        .table
        .with(|table| table.local.iter().find(|s| s.name == tab.session).cloned())
        .await;
    let Some(found) = found else {
        // Journal-expected but unlisted: den spawned it and no listing has
        // caught up; answering without action avoids a duplicate tab.
        if daemon.journal_expects(&tab.session).await {
            return Ok(Some(Reply::ok(SessionOpened::new(&tab.session, true))));
        }
        return Ok(None);
    };
    if let Some(want) = &tab.args_label
        && found.args != *want
    {
        daemon
            .sessions
            .kill(std::slice::from_ref(&tab.session))
            .await?;
        return Ok(None);
    }
    if !daemon.can_draw() {
        return Ok(Some(Reply::ok(SessionOpened::new(&tab.session, true))));
    }
    if daemon.is_attached(&found) {
        daemon
            .focus_or_reopen(&Target::local(tab.session.clone()))
            .await?;
    } else {
        ensure_runs(tab)?;
        daemon
            .create_tab(
                &Target::local(tab.workspace.clone()),
                &tab.session,
                &tab.name,
                Some(&tab.path),
                &tab.command,
                &TabExtras::default(),
            )
            .await?;
    }
    Ok(Some(Reply::ok(SessionOpened::new(&tab.session, true))))
}

async fn open_tab<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    tab: &TabSpec,
    env: Vec<String>,
) -> Result<Reply, ApiError> {
    let Some(_creating) = daemon.tab_launcher.tabs_in_flight(&tab.session) else {
        return Ok(Reply::ok(SessionOpened::new(&tab.session, true)));
    };
    ensure_runs(tab)?;
    let mut extra_labels = Vec::new();
    if let Some(hash) = &tab.args_label {
        extra_labels.push(("args".to_string(), hash.clone()));
    }
    let extra_env = env
        .iter()
        .filter_map(|kv| {
            kv.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect::<Vec<(String, String)>>();
    daemon
        .create_tab(
            &Target::local(tab.workspace.clone()),
            &tab.session,
            &tab.name,
            Some(&tab.path),
            &tab.command,
            &TabExtras {
                env: extra_env,
                labels: extra_labels,
            },
        )
        .await?;
    Ok(Reply::ok(SessionOpened::new(&tab.session, false)))
}

pub(super) async fn attach<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    session: String,
) -> Result<Reply, ApiError> {
    let target = daemon.resolve(&session).await?;
    daemon.attach_screen(&target).await?;
    Ok(Reply::ok(SessionFocus {
        session: target.address(),
        host: target.host,
    }))
}

pub(super) async fn attach_session<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    session: String,
    route: Option<String>,
    client: Option<String>,
) -> Result<Reply, ApiError> {
    daemon.attach_session(&session, route, client, None).await
}

pub(super) async fn attach_existing<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    session: String,
    created: u64,
    pid: u32,
    route: Option<String>,
    client: Option<String>,
) -> Result<Reply, ApiError> {
    daemon
        .attach_existing_session(&session, created, pid, route, client, None)
        .await
}

pub(super) async fn detach_viewer<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    session: String,
    route: String,
) -> Result<Reply, ApiError> {
    daemon.detach_viewer(&session, &route).await
}

pub(super) async fn remote_argv<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    host: String,
    session: String,
    screen: Option<String>,
    pid: Option<u32>,
) -> Result<Reply, ApiError> {
    daemon
        .remote_argv(&host, &session, screen.as_deref(), pid)
        .await
}

pub(super) async fn claim<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    workspace: String,
) -> Result<Reply, ApiError> {
    remote_driven::check_session_name(&workspace)?;
    daemon.session_routes.lift_claim(&workspace).await;
    daemon.claim_local_screen(&workspace).await;
    Ok(Reply::ok(ClaimReply { claimed: workspace }))
}

pub(super) async fn remote_tab_gone<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    host: String,
    session: String,
    pid: Option<u32>,
    start: Option<u64>,
) -> Result<Reply, ApiError> {
    check_host(&host)?;
    let forgot = daemon.forget_remote_tab(&host, &session, pid, start);
    Ok(Reply::ok(RemoteTabGoneReply { forgot }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tab_dir() -> std::path::PathBuf {
        let dir = crate::testutil::unique_dir("tab-program");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_program_on_path_runs() {
        let dir = tab_dir();
        let tab = dir.join("tool");
        std::fs::write(&tab, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&tab, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(program_runs_in("tool", dir.as_os_str(), &dir));
        assert!(!program_runs_in("missing", dir.as_os_str(), &dir));
    }

    #[test]
    fn a_non_executable_file_does_not_run() {
        let dir = tab_dir();
        let tab = dir.join("tool");
        std::fs::write(&tab, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&tab, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!program_runs_in("tool", dir.as_os_str(), &dir));
        assert!(!program_runs_in(
            tab.to_str().unwrap(),
            dir.as_os_str(),
            &dir
        ));
    }

    #[test]
    fn a_path_program_resolves_against_the_tab_directory() {
        let dir = tab_dir();
        let tab = dir.join("tool");
        std::fs::write(&tab, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&tab, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(program_runs_in("./tool", dir.as_os_str(), &dir));
        assert!(program_runs_in("tool", dir.as_os_str(), &dir));
        let other = tab_dir();
        assert!(!program_runs_in("./tool", other.as_os_str(), &other));
        assert!(program_runs_in(
            tab.to_str().unwrap(),
            other.as_os_str(),
            &other
        ));
    }
}
