//! `den tool`: a tool tab inside a project's window.

use super::super::support::local_dir;
use super::super::*;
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
    let tool_session = naming::tool_name(&project, &name);
    let command = if argv.is_empty() {
        Daemon::<S>::tool_command(&name)
    } else {
        argv.clone()
    };
    let args_label = (!argv.is_empty()).then(|| naming::argv_hash(&argv));
    let mut session_exists = daemon.exists(&tool_session).await;
    if !session_exists {
        if let Err(err) = daemon.refresh_local().await {
            tracing::warn!("tool existence refresh failed: {err}");
        }
        session_exists = daemon.exists(&tool_session).await;
    }
    if let (true, Some(want)) = (session_exists, &args_label) {
        let stale = {
            let table = daemon.table.read().await;
            table
                .local
                .iter()
                .find(|s| s.name == tool_session)
                .is_some_and(|s| s.args != *want)
        };
        if stale {
            daemon
                .sessions
                .kill(std::slice::from_ref(&tool_session))
                .await
                .map_err(|e| ApiError::new(ErrorCode::Io, e.to_string()))?;
            session_exists = false;
        }
    }
    if session_exists {
        let attached = daemon
            .table
            .read()
            .await
            .local
            .iter()
            .find(|s| s.name == tool_session)
            .is_some_and(|s| daemon.is_attached(s));
        if attached {
            daemon
                .focus_or_reopen(&Target::local(tool_session.clone()))
                .await?;
        } else {
            daemon
                .create_tab(
                    &Target::local(project.clone()),
                    &tool_session,
                    &name,
                    Some(&path),
                    &command,
                    &TabExtras::default(),
                )
                .await?;
        }
        return Ok(Reply::ok(
            serde_json::json!({ "session": tool_session, "existing": true }),
        ));
    }
    let Some(_creating) = mark(&daemon.tool_creating, &tool_session) else {
        return Ok(Reply::ok(
            serde_json::json!({ "session": tool_session, "existing": true }),
        ));
    };
    let mut extra_labels = Vec::new();
    if let Some(hash) = &args_label {
        extra_labels.push(("args".to_string(), hash.clone()));
    }
    let extra_env = env
        .iter()
        .filter_map(|kv| {
            kv.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect::<Vec<(String, String)>>();
    let created = daemon
        .create_tab(
            &Target::local(project),
            &tool_session,
            &name,
            Some(&path),
            &command,
            &TabExtras {
                env: extra_env,
                labels: extra_labels,
            },
        )
        .await;
    created?;
    Ok(Reply::ok(
        serde_json::json!({ "session": tool_session, "existing": false }),
    ))
}
