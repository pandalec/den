//! The tabs: opening one, attaching a screen, and what a client screen's
//! own tab asks for.

use super::super::support::check_host;
use super::super::support::local_dir;
use super::super::*;
use den_protocol::reply::{ClaimReply, RemoteTabGoneReply, SessionFocus, SessionOpened};

/// What a `den tab` request resolved to before anything was opened.
struct TabSpec {
    workspace: String,
    session: String,
    name: String,
    path: PathBuf,
    command: Vec<String>,
    args_label: Option<String>,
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
        Some(workspace) => daemon.known_project(&workspace).await?,
        None => naming::project_name(&path),
    };
    let tab = TabSpec {
        session: naming::tool_name(&workspace, &name),
        command: if argv.is_empty() {
            Daemon::<S>::tool_argv(&name)
        } else {
            argv.clone()
        },
        args_label: (!argv.is_empty()).then(|| naming::argv_hash(&argv)),
        workspace,
        name,
        path,
    };
    if let Some(reply) = present_or_refresh(daemon, &tab).await? {
        return Ok(reply);
    }
    open_tab(daemon, &tab, env).await
}

/// The answer for a tab that is already there: focus it, draw it again, or
/// restart it when its `argv` no longer matches what was asked for. `None`
/// means there is no tab yet.
async fn present_or_refresh<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    tab: &TabSpec,
) -> Result<Option<Reply>, ApiError> {
    let mut session_exists = daemon.exists(&tab.session).await;
    if !session_exists {
        if let Err(err) = daemon.refresh_local().await {
            tracing::warn!("tab existence refresh failed: {err}");
        }
        session_exists = daemon.exists(&tab.session).await;
    }
    if let (true, Some(want)) = (session_exists, &tab.args_label) {
        let stale = daemon
            .table
            .with(|table| {
                table
                    .local
                    .iter()
                    .find(|s| s.name == tab.session)
                    .is_some_and(|s| s.args != *want)
            })
            .await;
        if stale {
            daemon
                .sessions
                .kill(std::slice::from_ref(&tab.session))
                .await?;
            session_exists = false;
        }
    }
    if !session_exists {
        return Ok(None);
    }
    let attached = daemon
        .table
        .with(|table| {
            table
                .local
                .iter()
                .find(|s| s.name == tab.session)
                .is_some_and(|s| daemon.is_attached(s))
        })
        .await;
    if attached {
        daemon
            .focus_or_reopen(&Target::local(tab.session.clone()))
            .await?;
    } else {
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
    daemon.attach_window(&target).await?;
    Ok(Reply::ok(SessionFocus {
        session: target.address(),
        host: target.host,
    }))
}

/// The connection is the `den attach-session` that becomes the `zmx attach`:
/// its pid is how the host can end that attach again, and only the socket
/// loop knows it.
pub(super) async fn attach_session<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    session: String,
    route: Option<String>,
    client: Option<String>,
) -> Result<Reply, ApiError> {
    daemon.attach_session(&session, route, client, None).await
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
    // A fresh open on the client screen: its tabs may attach again.
    daemon.session_routes.lift_claim(&workspace).await;
    daemon.claim_local_screen(&workspace).await;
    Ok(Reply::ok(ClaimReply { claimed: workspace }))
}

pub(super) async fn remote_tab_gone<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    host: String,
    session: String,
) -> Result<Reply, ApiError> {
    check_host(&host)?;
    daemon.forget_remote_tab(&host, &session);
    Ok(Reply::ok(RemoteTabGoneReply { forgot: true }))
}
