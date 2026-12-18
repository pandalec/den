use crate::server::mounts::session_here;
use crate::server::*;
use crate::testutil::*;

#[tokio::test]
async fn a_journaled_host_keeps_its_mount_busy() {
    let (daemon, _journal) = journaled_daemon(vec![mount_session("abcd1234-proj")]).await;
    seed_mount_identity(&daemon, "abcd1234-proj", "panda@den-b");
    let identities = daemon.journal_identities().await;
    let table = daemon.table.copy().await;
    assert!(
        session_here(&identities, &table.local, "panda@den-b"),
        "the journaled host holds the mount across a poll"
    );
    assert!(
        !session_here(&identities, &table.local, "otherhost"),
        "another host's mount is not held"
    );
}

#[tokio::test]
async fn a_mount_whose_session_ended_is_not_busy() {
    let (daemon, journal) = journaled_daemon(vec![mount_session("abcd1234-proj")]).await;
    seed_mount_identity(&daemon, "abcd1234-proj", "panda@den-b");
    daemon.journal_append_entry(&crate::journal_entry::JournalEntry::SessionEnded {
        session: "abcd1234-proj".to_string(),
        origin: "den-kill".to_string(),
    });
    journal.flush().await.unwrap();
    let identities = daemon.journal_identities().await;
    let table = daemon.table.copy().await;
    assert!(
        !session_here(&identities, &table.local, "panda@den-b"),
        "an ended session no longer holds the mount, so the poll unmounts it"
    );
    assert_eq!(
        naming::mount_host(&identities, &table.local[0]),
        None,
        "an ended session has no mount host any more"
    );
}

#[tokio::test]
async fn a_mount_host_reads_the_journaled_mode_and_host() {
    let (daemon, _journal) = journaled_daemon(vec![
        mount_session("abcd1234-proj"),
        session("ssh-panda_den-b", 1),
    ])
    .await;
    seed_mount_identity(&daemon, "abcd1234-proj", "panda@den-b");
    daemon.journal_append_entry(&crate::journal_entry::JournalEntry::SessionOpened {
        session: "ssh-panda_den-b".to_string(),
        origin: "den".to_string(),
        host: Some("panda@den-b".to_string()),
        display: None,
        mode: None,
    });
    let identities = daemon.journal_identities().await;
    let table = daemon.table.copy().await;
    let mount = table
        .local
        .iter()
        .find(|s| s.name == "abcd1234-proj")
        .unwrap();
    let ssh = table
        .local
        .iter()
        .find(|s| s.name == "ssh-panda_den-b")
        .unwrap();
    assert_eq!(
        naming::mount_host(&identities, mount).as_deref(),
        Some("panda@den-b")
    );
    assert_eq!(
        naming::mount_host(&identities, ssh),
        None,
        "a plain ssh session names its host but is not a mount"
    );
}

#[tokio::test]
async fn a_legacy_escaped_host_label_survives_the_upgrade_restart() {
    let dir = crate::testutil::unique_dir("legacy-mount-restart");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("journal.log"),
        "{\"type\":\"journal_header\",\"version\":1}\n\
         {\"seq\":1,\"boot\":\"aa\",\"at\":1,\"type\":\"session_opened\",\"session\":\"abcd1234-proj\",\"origin\":\"den\"}\n",
    )
    .unwrap();
    let (daemon, _journal) = journaled_daemon_in(
        &dir,
        vec![legacy_mount_session("abcd1234-proj", "panda_40den-b")],
    )
    .await;
    for address in ["panda@den-b/abcd1234-proj", "panda@den-b/proj"] {
        let reply = ask(
            &daemon,
            Request::Focus {
                session: address.to_string(),
            },
        )
        .await;
        assert!(
            matches!(reply, Reply::Ok(_)),
            "a pre-slice mount session still resolves as host/name after the upgrade: {address}: {reply:?}"
        );
    }
    let identities = daemon.journal_identities().await;
    let table = daemon.table.copy().await;
    assert!(
        session_here(&identities, &table.local, "panda@den-b"),
        "the legacy label keeps the mount busy across the upgrade restart"
    );
    let session = &table.local[0];
    assert_eq!(
        naming::mount_host(&identities, session).as_deref(),
        Some("panda@den-b")
    );
    let info = naming::session_info(session, None, None, identities.get(&session.name));
    assert_eq!(
        info.host.as_deref(),
        Some("panda@den-b"),
        "list shows the decoded host, not the escaped label"
    );
}

#[tokio::test]
async fn the_journaled_host_wins_over_a_stale_legacy_label() {
    let (daemon, _journal) =
        journaled_daemon(vec![legacy_mount_session("abcd1234-proj", "panda_40den-b")]).await;
    seed_mount_identity(&daemon, "abcd1234-proj", "newhost");
    let identities = daemon.journal_identities().await;
    let table = daemon.table.copy().await;
    assert!(session_here(&identities, &table.local, "newhost"));
    assert!(
        !session_here(&identities, &table.local, "panda@den-b"),
        "the journal is the authority; the legacy label is only a fallback"
    );
    assert_eq!(
        naming::mount_host(&identities, &table.local[0]).as_deref(),
        Some("newhost")
    );
}
