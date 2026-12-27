use super::super::*;

pub(super) async fn run<S: Sessions + 'static>(
    daemon: &Daemon<S>,
    kind: Option<String>,
    host: Option<String>,
) -> Result<Reply, ApiError> {
    let want_kind = match kind.as_deref() {
        Some(word) => Some(SessionKind::from_wire(word).ok_or_else(|| {
            ApiError::new(
                ErrorCode::InvalidArgument,
                format!("unknown kind {word:?} (workspace, tab, ssh or other)"),
            )
        })?),
        None => None,
    };
    let attached_local: Vec<String> = daemon
        .table
        .with(|table| {
            table
                .local
                .iter()
                .filter(|s| s.clients > 0)
                .map(|s| s.name.clone())
                .collect()
        })
        .await;
    let viewed_from = daemon.viewed_from(&attached_local).await;
    let screens = daemon.alive_all().await;
    let identities = daemon.journal_identities().await;
    let filtered: Vec<SessionInfo> = daemon
        .table
        .with(|table| {
            // A workspace is attached when any of its tabs is: its own session has no
            // client while only a tab is on screen, and a client reads that as "detached".
            let attached_workspaces: std::collections::HashSet<(Option<&str>, String)> = table
                .iter()
                .filter(|(_, s)| s.clients > 0)
                .map(|(host, s)| (host, remote_driven::workspace_of(s)))
                .collect();
            let mut infos = Vec::new();
            for (host_key, session) in table.iter() {
                let alive = match host_key {
                    Some(host) => screens.get(&format!("{host}/{}", session.name)),
                    None => screens.get(&session.name),
                }
                .copied();
                let address = match host_key {
                    Some(host) => format!("{host}/{}", session.name),
                    None => session.name.clone(),
                };
                let mut info = naming::session_info(
                    session,
                    alive,
                    host_key.map(str::to_string),
                    identities.get(&address),
                );
                if host_key.is_none() {
                    info.viewed_from = viewed_from.get(&session.name).cloned();
                }
                if info.kind == SessionKind::Workspace
                    && attached_workspaces.contains(&(host_key, info.name.clone()))
                {
                    info.attached = true;
                }
                infos.push(info);
            }
            let mut seen_workspaces: std::collections::HashSet<(Option<&str>, &str)> = infos
                .iter()
                .filter(|i| i.kind == SessionKind::Workspace)
                .map(|i| (i.host.as_deref(), i.name.as_str()))
                .collect();
            let tab_workspaces = tab_only_workspaces(table);
            let oldest = oldest_member(table, &tab_workspaces);
            infos.extend(synthetic_workspaces(
                tab_workspaces,
                &oldest,
                &screens,
                &viewed_from,
                &attached_workspaces,
                &mut seen_workspaces,
            ));
            infos
                .into_iter()
                .filter(|info| {
                    want_kind.is_none_or(|k| k == info.kind)
                        && host
                            .as_deref()
                            .is_none_or(|h| info.host.as_deref() == Some(h))
                })
                .collect()
        })
        .await;
    Ok(Reply::Ok(
        serde_json::to_value(&filtered).expect("sessions serialize"),
    ))
}

fn tab_only_workspaces(table: &Tables) -> Vec<(Option<&str>, &str)> {
    let mut tab_workspaces: Vec<(Option<&str>, &str)> = Vec::new();
    for (host_key, s) in table.iter() {
        if naming::classify(&s.name, &s.labels, &s.cmd) == SessionKind::Tab
            && let Some(workspace) =
                naming::workspace_of_tab(&s.name).or_else(|| naming::label_workspace(&s.labels))
            && !tab_workspaces.contains(&(host_key, workspace))
        {
            tab_workspaces.push((host_key, workspace));
        }
    }
    tab_workspaces
}

fn oldest_member<'a>(
    table: &'a Tables,
    tab_workspaces: &[(Option<&'a str>, &'a str)],
) -> BTreeMap<&'a str, u64> {
    let mut oldest: BTreeMap<&str, u64> = BTreeMap::new();
    if !tab_workspaces.is_empty() {
        let wanted: std::collections::HashSet<&str> =
            tab_workspaces.iter().map(|(_, p)| *p).collect();
        for (_, s) in table.iter() {
            let mut candidates: Vec<&str> = vec![s.name.as_str()];
            candidates.extend(s.name.match_indices(':').map(|(i, _)| &s.name[..i]));
            candidates.extend(naming::label_workspace(&s.labels));
            for candidate in candidates {
                if wanted.contains(candidate) {
                    let created = oldest.entry(candidate).or_insert(u64::MAX);
                    *created = (*created).min(s.created);
                }
            }
        }
    }
    oldest
}

fn synthetic_workspaces<'a>(
    tab_workspaces: Vec<(Option<&'a str>, &'a str)>,
    oldest: &BTreeMap<&'a str, u64>,
    screens: &std::collections::HashMap<String, bool>,
    viewed_from: &std::collections::HashMap<String, String>,
    attached_workspaces: &std::collections::HashSet<(Option<&str>, String)>,
    seen_workspaces: &mut std::collections::HashSet<(Option<&'a str>, &'a str)>,
) -> Vec<SessionInfo> {
    let mut workspace_infos = Vec::new();
    for (host_key, workspace) in tab_workspaces {
        if !seen_workspaces.insert((host_key, workspace)) {
            continue;
        }
        let created = oldest.get(workspace).copied().unwrap_or(u64::MAX);
        let address = match host_key {
            Some(host) => format!("{host}/{workspace}"),
            None => workspace.to_string(),
        };
        let alive = screens.get(&address).copied();
        workspace_infos.push(SessionInfo {
            name: workspace.to_string(),
            kind: SessionKind::Workspace,
            attached: attached_workspaces.contains(&(host_key, workspace.to_string())),
            viewed_from: match host_key {
                Some(_) => None,
                None => viewed_from
                    .iter()
                    .filter(|(s, _)| remote_driven::member_name(s, workspace))
                    .map(|(_, c)| c.clone())
                    .min(),
            },
            created: if created == u64::MAX { 0 } else { created },
            pid: None,
            cwd: None,
            host: host_key.map(str::to_string),
            remote: host_key.is_some(),
            mode: None,
            display_name: naming::workspace_display(workspace).to_string(),
            workspace: None,
            screen_alive: alive,
            labels: BTreeMap::new(),
        });
    }
    workspace_infos
}
