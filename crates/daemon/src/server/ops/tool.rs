//! `den tool`: a tool tab inside a project's window.

use super::super::support::local_dir;
use super::super::*;

/// What a `den tool` request resolved to before anything was opened.
struct ToolTab {
    project: String,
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
    project: Option<String>,
    argv: Vec<String>,
    env: Vec<String>,
) -> Result<Reply, ApiError> {
    if name.trim().is_empty() || naming::slug(&name).is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidArgument,
            "a tool needs a name: den tool <name> <dir> [-- argv]",
        ));
    }
    let dir = dir.ok_or_else(|| ApiError::new(ErrorCode::Io, "tool requires a directory"))?;
    let path = local_dir(&dir)?;
    let project = match project {
        Some(project) => daemon.known_project(&project).await?,
        None => naming::project_name(&path),
    };
    let tab = ToolTab {
        session: naming::tool_name(&project, &name),
        command: if argv.is_empty() {
            Daemon::<S>::tool_command(&name)
        } else {
            argv.clone()
        },
        args_label: (!argv.is_empty()).then(|| naming::argv_hash(&argv)),
        project,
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
    tab: &ToolTab,
) -> Result<Option<Reply>, ApiError> {
    let mut session_exists = daemon.exists(&tab.session).await;
    if !session_exists {
        if let Err(err) = daemon.refresh_local().await {
            tracing::warn!("tool existence refresh failed: {err}");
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
                .await
                .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?;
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
                &Target::local(tab.project.clone()),
                &tab.session,
                &tab.name,
                Some(&tab.path),
                &tab.command,
                &TabExtras::default(),
            )
            .await?;
    }
    Ok(Some(Reply::ok(
        serde_json::json!({ "session": tab.session, "existing": true }),
    )))
}

async fn open_tab<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    tab: &ToolTab,
    env: Vec<String>,
) -> Result<Reply, ApiError> {
    let Some(_creating) = daemon.tab_launcher.creating(&tab.session) else {
        return Ok(Reply::ok(
            serde_json::json!({ "session": tab.session, "existing": true }),
        ));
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
            &Target::local(tab.project.clone()),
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
    Ok(Reply::ok(
        serde_json::json!({ "session": tab.session, "existing": false }),
    ))
}
