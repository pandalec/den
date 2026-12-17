//! `den list`, as the CLI and the picker read it.

use super::super::*;

/// Every session den knows, local and per host, plus the projects that exist
/// only through their tool tabs.
pub(super) async fn run<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    kind: Option<String>,
    host: Option<String>,
) -> Result<Reply, ApiError> {
    let want_kind = kind.as_deref().and_then(SessionKind::from_wire);
    let attached_local: Vec<String> = daemon
        .table
        .read()
        .await
        .local
        .iter()
        .filter(|s| s.clients > 0)
        .map(|s| s.name.clone())
        .collect();
    let viewed_from = daemon.viewed_from(&attached_local).await;
    let windows = daemon.registry.alive_all().await;
    let table = daemon.table.read().await;
    // A project is attached when any of its tabs is, here or on a
    // host: its own session has no client while only a tool tab is
    // on screen, and a client reads that as "detached".
    let attached_projects: std::collections::HashSet<(Option<&str>, String)> = table
        .iter()
        .filter(|(_, s)| s.clients > 0)
        .map(|(host, s)| (host, remote_driven::project_of(s)))
        .collect();
    let mut infos = Vec::new();
    for (host_key, session) in table.iter() {
        let alive = match host_key {
            Some(host) => windows.get(&format!("{host}/{}", session.name)),
            None => windows.get(&session.name),
        }
        .copied();
        let mut info = naming::session_info(session, alive, host_key.map(str::to_string));
        if host_key.is_none() {
            info.viewed_from = viewed_from.get(&session.name).cloned();
        }
        if info.kind == SessionKind::Project
            && attached_projects.contains(&(host_key, info.name.clone()))
        {
            info.attached = true;
        }
        infos.push(info);
    }
    let mut seen_projects: std::collections::HashSet<(Option<&str>, &str)> = infos
        .iter()
        .filter(|i| i.kind == SessionKind::Project)
        .map(|i| (i.host.as_deref(), i.name.as_str()))
        .collect();
    // Projects that exist only through their tool sessions. Their
    // age is the oldest member's, from any host: a project opened
    // here and on a host shares the name.
    let mut tool_projects: Vec<(Option<&str>, &str)> = Vec::new();
    for (host_key, s) in table.iter() {
        if naming::classify(&s.name, &s.labels, &s.cmd) == SessionKind::Tool
            && let Some(project) = s.labels.get("project")
            && !tool_projects.contains(&(host_key, project.as_str()))
        {
            tool_projects.push((host_key, project.as_str()));
        }
    }
    let mut oldest: BTreeMap<&str, u64> = BTreeMap::new();
    if !tool_projects.is_empty() {
        let wanted: std::collections::HashSet<&str> =
            tool_projects.iter().map(|(_, p)| *p).collect();
        for (_, s) in table.iter() {
            let mut candidates: Vec<&str> = vec![s.name.as_str()];
            candidates.extend(s.name.match_indices(':').map(|(i, _)| &s.name[..i]));
            candidates.extend(s.labels.get("project").map(String::as_str));
            for candidate in candidates {
                if wanted.contains(candidate) {
                    let created = oldest.entry(candidate).or_insert(u64::MAX);
                    *created = (*created).min(s.created);
                }
            }
        }
    }
    let mut project_infos = Vec::new();
    for (host_key, project) in tool_projects {
        if !seen_projects.insert((host_key, project)) {
            continue;
        }
        let created = oldest.get(project).copied().unwrap_or(u64::MAX);
        let address = match host_key {
            Some(host) => format!("{host}/{project}"),
            None => project.to_string(),
        };
        let alive = windows.get(&address).copied();
        project_infos.push(SessionInfo {
            name: project.to_string(),
            kind: SessionKind::Project,
            attached: attached_projects.contains(&(host_key, project.to_string())),
            viewed_from: match host_key {
                Some(_) => None,
                None => viewed_from
                    .iter()
                    .filter(|(s, _)| remote_driven::member_name(s, project))
                    .map(|(_, c)| c.clone())
                    .min(),
            },
            created: if created == u64::MAX { 0 } else { created },
            cwd: None,
            host: host_key.map(str::to_string),
            mode: None,
            display: naming::project_display(project).to_string(),
            project: None,
            window_alive: alive,
            labels: BTreeMap::new(),
        });
    }
    infos.extend(project_infos);
    let filtered: Vec<SessionInfo> = infos
        .into_iter()
        .filter(|info| {
            want_kind.is_none_or(|k| k == info.kind)
                && host
                    .as_deref()
                    .is_none_or(|h| info.host.as_deref() == Some(h))
        })
        .collect();
    Ok(Reply::Ok(
        serde_json::to_value(&filtered).expect("sessions serialize"),
    ))
}
