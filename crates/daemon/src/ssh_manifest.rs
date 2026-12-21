use crate::ssh::sh_quote;
pub(crate) const HOST_MANIFEST: &str = "~/.local/state/den/host-add";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ManifestEntry {
    pub kind: String,
    pub name: String,
    pub existed: bool,
}

pub(crate) fn manifest_line(kind: &str, name: &str, existed: bool) -> String {
    format!(
        "{kind}\t{}\t{}\n",
        name.replace(['\t', '\n'], " "),
        u8::from(existed)
    )
}

pub fn parse_manifest(text: &str) -> Vec<ManifestEntry> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let kind = fields.next()?.trim();
            let name = fields.next()?.trim();
            let existed = fields.next()?.trim();
            let clean = |s: &str| {
                s.chars()
                    .filter(|c| !c.is_control() || *c == '\t')
                    .collect::<String>()
            };
            let kind = clean(kind);
            let name = clean(name);
            (!kind.is_empty() && !name.is_empty()).then(|| ManifestEntry {
                kind,
                name,
                existed: existed == "1",
            })
        })
        .collect()
}

/// First record of a kind and name wins: a later add that sees den's own file
/// must not turn "den created it" into "it was there before den".
pub fn dedupe_manifest(entries: Vec<ManifestEntry>) -> Vec<ManifestEntry> {
    let mut seen = std::collections::HashSet::new();
    entries
        .into_iter()
        .filter(|e| seen.insert((e.kind.clone(), e.name.clone())))
        .collect()
}

impl ManifestEntry {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "kind": self.kind,
            "name": self.name,
            "existed": self.existed,
        })
    }

    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        Some(Self {
            kind: value["kind"].as_str()?.to_string(),
            name: value["name"].as_str()?.to_string(),
            existed: value["existed"].as_bool()?,
        })
    }
}

pub fn folds_host_install_entry(entry: &serde_json::Value) -> bool {
    matches!(
        entry["type"].as_str(),
        Some("host_add_installed" | "host_manifest_snapshot")
    )
}

pub fn replay_host_installs(
    entries: &[serde_json::Value],
) -> std::collections::BTreeMap<String, Vec<ManifestEntry>> {
    crate::journal_state::JournalState::replay(entries).host_installs
}

pub fn snapshot_host_installs(
    installs: &std::collections::BTreeMap<String, Vec<ManifestEntry>>,
) -> serde_json::Value {
    let mut carried = serde_json::Map::new();
    for (host, items) in installs {
        carried.insert(
            host.clone(),
            serde_json::Value::Array(items.iter().map(ManifestEntry::to_json).collect()),
        );
    }
    serde_json::Value::Object(carried)
}

pub(crate) fn manifest_block(text: &str) -> Option<Vec<String>> {
    let mut collected = Vec::new();
    let mut in_block = false;
    let mut seen = false;
    for line in text.lines() {
        match line.trim() {
            "host_manifest_begin" => {
                in_block = true;
                seen = true;
            }
            "host_manifest_end" => in_block = false,
            _ if in_block => collected.push(line.to_string()),
            _ => {}
        }
    }
    seen.then_some(collected)
}

/// Deletes only the files `host-add` created and turns linger off only if den
/// was the one turning it on; anything the host had before is left in place.
pub(crate) fn undo_script(entries: &[ManifestEntry]) -> String {
    let mut script = String::new();
    for entry in entries {
        match entry.kind.as_str() {
            "linger" if !entry.existed => {
                script.push_str("loginctl disable-linger >/dev/null 2>&1 || true\n");
            }
            "file" => {
                if entry.name.ends_with("den.service") {
                    script.push_str(
                        "systemctl --user disable --now den.service >/dev/null 2>&1 || true\n",
                    );
                    script.push_str("systemctl --user daemon-reload >/dev/null 2>&1 || true\n");
                }
                if !entry.existed {
                    script.push_str(&format!("rm -f {}\n", sh_quote(&entry.name)));
                }
            }
            _ => {}
        }
    }
    script.push_str(&format!("rm -f {HOST_MANIFEST}\n"));
    script.push_str("rmdir ~/.local/state/den ~/.local/bin 2>/dev/null || true\n");
    script
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UndoInfo {
    pub removed: Vec<String>,
    pub kept: Vec<String>,
    pub warnings: Vec<String>,
    pub manifest: Vec<ManifestEntry>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_lines_round_trip() {
        let text = manifest_line("file", "~/.local/bin/den", false)
            + &manifest_line("file", "~/.local/bin/dend", true)
            + &manifest_line("linger", "user", false);
        assert_eq!(
            parse_manifest(&text),
            vec![
                ManifestEntry {
                    kind: "file".into(),
                    name: "~/.local/bin/den".into(),
                    existed: false,
                },
                ManifestEntry {
                    kind: "file".into(),
                    name: "~/.local/bin/dend".into(),
                    existed: true,
                },
                ManifestEntry {
                    kind: "linger".into(),
                    name: "user".into(),
                    existed: false,
                },
            ]
        );
        assert!(parse_manifest("").is_empty());
        assert!(parse_manifest("garbage\n\n").is_empty());
    }

    #[test]
    fn dedupe_keeps_the_first_record_of_each_item() {
        let entries = parse_manifest(
            "file\t~/.local/bin/den\t0\nfile\t~/.config/systemd/user/den.service\t0\n\
             file\t~/.config/systemd/user/den.service\t1\nfile\t~/.local/bin/den\t1\n\
             linger\tuser\t0\n",
        );
        let deduped = dedupe_manifest(entries);
        assert_eq!(
            deduped,
            vec![
                ManifestEntry {
                    kind: "file".into(),
                    name: "~/.local/bin/den".into(),
                    existed: false,
                },
                ManifestEntry {
                    kind: "file".into(),
                    name: "~/.config/systemd/user/den.service".into(),
                    existed: false,
                },
                ManifestEntry {
                    kind: "linger".into(),
                    name: "user".into(),
                    existed: false,
                },
            ],
            "the first record wins, order is kept: {deduped:?}"
        );
    }

    #[test]
    fn host_installs_fold_and_snapshot_round_trip() {
        let entries = vec![
            serde_json::json!({
                "type": "host_add_installed",
                "host": "panda@server",
                "origin": "host-add",
                "items": [
                    {"kind": "file", "name": "~/.local/bin/den", "existed": false},
                    {"kind": "linger", "name": "user", "existed": false}
                ]
            }),
            serde_json::json!({
                "type": "host_add_installed",
                "host": "panda@server",
                "origin": "host-add",
                "items": [{"kind": "file", "name": "~/.local/bin/dend", "existed": true}]
            }),
            serde_json::json!({
                "type": "host_add_installed",
                "host": "other",
                "origin": "migrated:host-add",
                "items": []
            }),
        ];
        let installs = replay_host_installs(&entries);
        assert_eq!(installs.len(), 2);
        let server = &installs["panda@server"];
        assert_eq!(server.len(), 3, "entries accumulate in order: {server:?}");
        assert_eq!(server[0].name, "~/.local/bin/den");
        assert!(!server[0].existed);
        assert_eq!(server[2].name, "~/.local/bin/dend");
        assert!(server[2].existed);
        assert!(installs["other"].is_empty());

        let carried = snapshot_host_installs(&installs);
        let snapshot = serde_json::json!({
            "type": "snapshot",
            "entries": [],
            "host_installs": carried
        });
        let mut compacted = vec![snapshot];
        compacted.push(serde_json::json!({
            "type": "host_add_installed",
            "host": "panda@server",
            "items": [{"kind": "file", "name": "~/.local/bin/zmx", "existed": false}]
        }));
        let after = replay_host_installs(&compacted);
        assert_eq!(after["panda@server"].len(), 4);
        assert_eq!(after["panda@server"][3].name, "~/.local/bin/zmx");
        assert!(
            after["other"].is_empty(),
            "the snapshot carries the empty record too"
        );

        let slice2_snapshot = serde_json::json!({"type": "snapshot", "entries": []});
        assert_eq!(
            replay_host_installs(&[slice2_snapshot, entries[0].clone()])["panda@server"].len(),
            2,
            "a snapshot without host_installs leaves the fold to the entries after it"
        );
        assert!(folds_host_install_entry(&entries[0]));
        assert!(folds_host_install_entry(&serde_json::json!({
            "type": "host_manifest_snapshot"
        })));
        assert!(!folds_host_install_entry(
            &serde_json::json!({"type": "host_registered"})
        ));
        assert!(!folds_host_install_entry(
            &serde_json::json!({"type": "snapshot"})
        ));
    }

    #[test]
    fn a_manifest_snapshot_replaces_the_hosts_record() {
        let entries = vec![
            serde_json::json!({
                "type": "host_add_installed",
                "host": "panda@server",
                "items": [
                    {"kind": "file", "name": "~/.local/bin/den", "existed": false},
                    {"kind": "file", "name": "~/.local/bin/dend", "existed": false}
                ]
            }),
            serde_json::json!({
                "type": "host_manifest_snapshot",
                "host": "panda@server",
                "items": [{"kind": "file", "name": "~/.local/bin/den", "existed": false}]
            }),
        ];
        let installs = replay_host_installs(&entries);
        assert_eq!(
            installs["panda@server"].len(),
            1,
            "the snapshot replaces, it does not extend: {installs:?}"
        );
        assert_eq!(installs["panda@server"][0].name, "~/.local/bin/den");

        let re_add = vec![
            entries[1].clone(),
            serde_json::json!({
                "type": "host_manifest_snapshot",
                "host": "panda@server",
                "items": [
                    {"kind": "file", "name": "~/.local/bin/den", "existed": false},
                    {"kind": "file", "name": "~/.local/bin/zmx", "existed": false}
                ]
            }),
        ];
        let after = replay_host_installs(&re_add);
        assert_eq!(
            after["panda@server"].len(),
            2,
            "a re-add after a remove records only the new manifest: {after:?}"
        );
    }

    #[test]
    fn the_undo_script_leaves_what_was_there_before() {
        let entries = parse_manifest(
            "file\t~/.local/bin/den\t0\nfile\t~/.local/bin/dend\t1\n\
             file\t~/.config/systemd/user/den.service\t0\nlinger\tuser\t0\n",
        );
        let script = undo_script(&entries);
        assert!(script.contains("rm -f ~/.local/bin/den\n"), "{script}");
        assert!(!script.contains("rm -f ~/.local/bin/dend"), "{script}");
        assert!(
            script.contains("systemctl --user disable --now den.service"),
            "{script}"
        );
        assert!(
            script.contains("rm -f ~/.config/systemd/user/den.service"),
            "{script}"
        );
        assert!(script.contains("loginctl disable-linger"), "{script}");
        assert!(
            script.contains("rm -f ~/.local/state/den/host-add"),
            "{script}"
        );

        let kept = undo_script(&parse_manifest("linger\tuser\t1\n"));
        assert!(!kept.contains("disable-linger"), "{kept}");
    }

    #[test]
    fn manifest_fields_are_stripped_of_control_characters() {
        let entries = parse_manifest(
            "file\t~/.local/bin/de\x1bn\x07\t0\nli\x1bnger\tus\x07er\t0\nfile\t\x1b\x07\t0\n",
        );
        assert_eq!(
            entries,
            vec![
                ManifestEntry {
                    kind: "file".into(),
                    name: "~/.local/bin/den".into(),
                    existed: false,
                },
                ManifestEntry {
                    kind: "linger".into(),
                    name: "user".into(),
                    existed: false,
                },
            ],
            "control characters are stripped and a name left empty drops the line: {entries:?}"
        );
    }
}
