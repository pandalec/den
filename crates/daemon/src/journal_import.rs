use crate::journal::{IMPORT_ORIGIN, ImportError, Journal, LEGACY_REGISTRY_FILE, MIGRATED_TYPE};
use den_protocol::journal::JournalReadError;
use std::path::Path;

/// The `migrated` marker entry is the exactly-once guarantee; the legacy file
/// is moved aside only after the entries are fsynced, so a failed flush retries.
pub async fn import_legacy_registry(
    journal: &Journal,
    legacy_path: &Path,
) -> Result<bool, ImportError> {
    let read = match den_protocol::journal::read_journal(journal.path()) {
        Ok(read) => read,
        Err(JournalReadError::NotFound(_)) => return Ok(false),
        Err(e) => return Err(ImportError::Read(e)),
    };
    if read.entries.iter().any(|e| {
        e["type"].as_str() == Some(MIGRATED_TYPE) && e["origin"].as_str() == Some(IMPORT_ORIGIN)
    }) {
        return Ok(false);
    }
    if !legacy_path.exists() {
        return Ok(false);
    }
    let registry = match crate::registry::Registry::load(legacy_path) {
        Ok(registry) => registry,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => {
            match crate::fsutil::quarantine(legacy_path) {
                Ok(moved) => tracing::warn!(
                    "registry {} unreadable ({e}); moved to {} without importing it",
                    legacy_path.display(),
                    moved.display()
                ),
                Err(move_err) => tracing::warn!(
                    "registry {} unreadable ({e}) and could not be moved aside ({move_err})",
                    legacy_path.display()
                ),
            }
            return Ok(false);
        }
    };
    let mut imported = 0usize;
    for entry in registry.entries() {
        journal
            .append_entry_wait(&crate::journal_entry::JournalEntry::LaunchRegistered {
                session: entry.session.clone(),
                token: entry.token,
                origin: Some(IMPORT_ORIGIN.to_string()),
            })
            .await
            .map_err(|_| ImportError::Flush)?;
        if let Some(screen) = entry.screen {
            journal
                .append_entry_wait(&crate::journal_entry::JournalEntry::ScreenBound {
                    session: entry.session.clone(),
                    screen: screen.0,
                    token: Some(entry.token),
                    origin: Some(IMPORT_ORIGIN.to_string()),
                })
                .await
                .map_err(|_| ImportError::Flush)?;
        }
        imported += 1;
    }
    journal
        .append_entry_wait(&crate::journal_entry::JournalEntry::Migrated {
            origin: IMPORT_ORIGIN.to_string(),
            source: LEGACY_REGISTRY_FILE.to_string(),
            imported: imported as u64,
        })
        .await
        .map_err(|_| ImportError::Flush)?;
    journal.flush().await.map_err(|_| ImportError::Flush)?;
    match crate::fsutil::quarantine(legacy_path) {
        Ok(moved) => tracing::info!(
            "imported {imported} entries from {} into the journal; moved it to {}",
            legacy_path.display(),
            moved.display()
        ),
        Err(e) => tracing::warn!(
            "imported {imported} entries from {} but could not move it aside: {e}",
            legacy_path.display()
        ),
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::start_state;
    use crate::registry::{FocusDecision, Registry, ScreenId};
    use crate::token::Token;
    use std::path::PathBuf;

    fn seeded_registry_json(dir: &Path) -> (PathBuf, Token) {
        let legacy = dir.join(LEGACY_REGISTRY_FILE);
        let mut registry = Registry::default();
        let token = Token::generate();
        registry.register_launch("abcd1234-den", token, 1_000);
        registry.bind_launch(token, "abcd1234-den", ScreenId(5));
        registry.register_launch("bbbb2222-two", Token::generate(), 1_000);
        std::fs::write(&legacy, serde_json::to_vec_pretty(&registry).unwrap()).unwrap();
        (legacy, token)
    }

    fn quarantined_copy(dir: &Path) -> Option<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().starts_with("registry.json.corrupt-"))
                    .unwrap_or(false)
            })
    }

    #[tokio::test]
    async fn a_legacy_registry_is_imported_exactly_once() {
        let dir = crate::testutil::unique_dir("journal-import");
        let (legacy, token) = seeded_registry_json(&dir);
        let original = std::fs::read(&legacy).unwrap();
        let journal = Journal::start(dir.join("journal.log")).await.unwrap();

        assert!(import_legacy_registry(&journal, &legacy).await.unwrap());
        let read = den_protocol::journal::read_journal(journal.path()).unwrap();
        let kinds: Vec<&str> = read
            .entries
            .iter()
            .map(|e| e["type"].as_str().unwrap_or(""))
            .collect();
        let mut sorted = kinds.clone();
        sorted.sort_unstable();
        assert_eq!(
            sorted,
            vec![
                "launch_registered",
                "launch_registered",
                "migrated",
                "screen_bound"
            ]
        );
        assert_eq!(
            kinds.last(),
            Some(&"migrated"),
            "the marker is appended last"
        );
        assert!(
            read.entries
                .iter()
                .all(|e| e["origin"].as_str() == Some(IMPORT_ORIGIN))
        );
        let token_hex = token.to_string();
        let bound = read
            .entries
            .iter()
            .find(|e| e["type"].as_str() == Some("screen_bound"))
            .expect("the screen binding was imported");
        assert_eq!(bound["session"].as_str(), Some("abcd1234-den"));
        assert_eq!(bound["token"].as_str(), Some(token_hex.as_str()));
        assert_eq!(bound["screen"], 5);
        let launched = read
            .entries
            .iter()
            .filter(|e| e["type"].as_str() == Some("launch_registered"))
            .count();
        assert_eq!(launched, 2);
        let marker = read.entries.last().unwrap();
        assert_eq!(marker["imported"], 2);

        assert!(!legacy.exists(), "registry.json is moved aside");
        let moved = quarantined_copy(&dir).expect("the quarantined copy exists");
        assert_eq!(std::fs::read(&moved).unwrap(), original);

        let replayed = Registry::replay(&read.entries);
        assert_eq!(
            replayed.focus_decision_for("abcd1234-den"),
            FocusDecision::FocusScreen(ScreenId(5))
        );
        assert_eq!(
            replayed.focus_decision_for("bbbb2222-two"),
            FocusDecision::Reattach
        );

        let entries_after_first = read.entries.len();
        assert!(
            !import_legacy_registry(&journal, &legacy).await.unwrap(),
            "a second start does not re-import"
        );
        let read = den_protocol::journal::read_journal(journal.path()).unwrap();
        assert_eq!(read.entries.len(), entries_after_first);
    }

    #[tokio::test]
    async fn a_large_import_never_drops_entries() {
        let dir = crate::testutil::unique_dir("journal-import-large");
        let legacy = dir.join(LEGACY_REGISTRY_FILE);
        let mut registry = Registry::default();
        for i in 0..300u32 {
            registry.register_launch(&format!("session-{i:04}"), Token::generate(), 1_000);
        }
        std::fs::write(&legacy, serde_json::to_vec_pretty(&registry).unwrap()).unwrap();
        let journal = Journal::start(dir.join("journal.log")).await.unwrap();

        assert!(import_legacy_registry(&journal, &legacy).await.unwrap());
        let read = den_protocol::journal::read_journal(journal.path()).unwrap();
        assert_eq!(
            read.entries.len(),
            301,
            "300 launches plus the marker, more than the writer queue holds"
        );
        assert_eq!(
            read.entries
                .iter()
                .filter(|e| e["type"].as_str() == Some(MIGRATED_TYPE))
                .count(),
            1
        );
        assert_eq!(Registry::replay(&read.entries).entries().count(), 300);
        assert!(!legacy.exists());
    }

    #[tokio::test]
    async fn an_unreadable_legacy_registry_is_quarantined_without_import() {
        let dir = crate::testutil::unique_dir("journal-import-corrupt");
        let legacy = dir.join(LEGACY_REGISTRY_FILE);
        std::fs::write(&legacy, "{ truncated").unwrap();
        let journal = Journal::start(dir.join("journal.log")).await.unwrap();

        assert!(!import_legacy_registry(&journal, &legacy).await.unwrap());
        assert!(!legacy.exists());
        let moved = quarantined_copy(&dir).expect("the quarantined copy exists");
        assert_eq!(std::fs::read_to_string(&moved).unwrap(), "{ truncated");
        let read = den_protocol::journal::read_journal(journal.path()).unwrap();
        assert!(read.entries.is_empty(), "nothing was imported");
    }

    #[tokio::test]
    async fn a_marked_journal_is_never_imported_into_again() {
        let dir = crate::testutil::unique_dir("journal-import-marker");
        let (legacy, _) = seeded_registry_json(&dir);
        let journal = Journal::start(dir.join("journal.log")).await.unwrap();
        assert!(import_legacy_registry(&journal, &legacy).await.unwrap());

        std::fs::write(&legacy, "{\"entries\":{}}").unwrap();
        assert!(
            !import_legacy_registry(&journal, &legacy).await.unwrap(),
            "the migrated marker blocks a re-import even if the file reappears"
        );
        assert!(legacy.exists(), "a skipped import leaves the file alone");
        let read = den_protocol::journal::read_journal(journal.path()).unwrap();
        assert_eq!(
            read.entries
                .iter()
                .filter(|e| e["type"].as_str() == Some(MIGRATED_TYPE))
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn an_unmarked_journal_does_not_block_the_import() {
        let dir = crate::testutil::unique_dir("journal-import-unmarked");
        let (legacy, _) = seeded_registry_json(&dir);
        let journal = Journal::start(dir.join("journal.log")).await.unwrap();
        journal.append(
            "screen_bound",
            serde_json::json!({ "session": "cccc3333-three", "screen": 9 }),
        );
        journal.flush().await.unwrap();

        assert!(
            import_legacy_registry(&journal, &legacy).await.unwrap(),
            "slice-1 journals carry entries but no marker; the legacy file is newer"
        );
        assert!(!legacy.exists());
    }

    #[tokio::test]
    async fn startup_imports_a_legacy_registry() {
        let dir = crate::testutil::unique_dir("journal-start-import");
        let (legacy, _) = seeded_registry_json(&dir);
        let journal = start_state(&dir).await.unwrap();
        assert!(!legacy.exists());
        let read = den_protocol::journal::read_journal(journal.path()).unwrap();
        assert_eq!(
            read.entries
                .iter()
                .filter(|e| e["type"].as_str() == Some(MIGRATED_TYPE))
                .count(),
            1
        );
        let replayed = Registry::replay(&read.entries);
        assert_eq!(
            replayed.focus_decision_for("abcd1234-den"),
            FocusDecision::FocusScreen(ScreenId(5))
        );
    }
}
