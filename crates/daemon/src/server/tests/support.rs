use crate::server::*;
use crate::testutil::*;

pub(crate) async fn put_host_table(daemon: &Daemon<FakeSessions>, sessions: Vec<ZmxSession>) {
    daemon.table.replace_host("testhost", sessions).await;
}

/// The local sessions that have clients, as a list does before asking who
/// views them.
pub(crate) async fn attached_names(daemon: &Daemon<FakeSessions>) -> Vec<String> {
    daemon
        .table
        .with(|t| {
            t.local
                .iter()
                .filter(|s| s.clients > 0)
                .map(|s| s.name.clone())
                .collect()
        })
        .await
}

pub(crate) fn client_open(daemon: &Daemon<FakeSessions>, project: &str) {
    daemon.session_routes.mark_opened("testhost", project);
}
