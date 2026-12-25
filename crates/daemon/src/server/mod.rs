use crate::actor::RegistryActor;
use crate::bus::EventBus;
use crate::config::Config;
use crate::env::{env_args, env_for};
use crate::hosts::Hosts;
use crate::naming;
use crate::registry::{FocusDecision, ScreenId};
use crate::screen::Screen;
use crate::sessions::{Sessions, ZmxSession, ensure_socket_parents, zmx_attach_argv};
use crate::ssh::{RemoteError, SshTransport, ssh_attach_argv};
use crate::status::{StatusTracker, ZmxIpcTailSpawner};
use crate::sync::{LockExt, RwLockExt};
use den_protocol::{
    ApiError, DaemonStatusInfo, ErrorCode, Event, PROTOCOL_VERSION, Reply, Request, SessionInfo,
    SessionKind,
};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{RwLock, watch};

mod clipboard;
mod correlate;
mod handle;
mod host_registry;
mod mount_leases;
mod mounts;
mod ops;
mod port_forwards;
mod reconcile;
mod remote_driven;
mod remote_driven_client;
mod remote_driven_procfs;
mod resolve;
mod route_book;
mod screens;
mod session_table;
mod shutdown;
mod socket;
mod support;
mod tab_launcher;

pub use host_registry::HostRegistry;
pub(crate) use reconcile::{
    folds_observation_entry, folds_restore_entry, folds_session_entry, folds_spawn_entry,
    replay_restoring, snapshot_identities, snapshot_observations, snapshot_pending_closes,
    snapshot_restoring, snapshot_sessions, snapshot_spawned,
};
#[cfg(test)]
pub(crate) use reconcile::{
    replay_identities, replay_observations, replay_pending_closes, replay_sessions, replay_spawned,
};
pub(crate) use remote_driven::NextAttach;
pub(crate) use route_book::{
    folds_claim_entry, folds_opened_entry, folds_pending_entry, folds_route_entry, replay_routes,
    snapshot_claims, snapshot_opened, snapshot_pending, snapshot_routes,
};
#[cfg(test)]
pub(crate) use route_book::{replay_claims, replay_opened, replay_pending};
pub use socket::serve;
#[cfg(test)]
use socket::*;
use support::health_entry;

#[cfg(test)]
mod tests;

const FOCUS_VERIFY_TIMEOUT: Duration = Duration::from_millis(2000);

fn no_screen() -> ApiError {
    ApiError::new(
        ErrorCode::UnreachableHost,
        "the screen that shows this session did not answer; nothing was changed",
    )
}

#[derive(Clone, Debug)]
pub struct Timeouts {
    pub settle: Duration,
    pub open_settle: Duration,
    pub attach_miss: Duration,
    pub wrapper_start: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            settle: Duration::from_millis(1500),
            open_settle: Duration::from_secs(10),
            attach_miss: Duration::from_millis(1500),
            wrapper_start: if cfg!(test) {
                Duration::ZERO
            } else {
                Duration::from_millis(1500)
            },
        }
    }
}

#[cfg(test)]
impl Timeouts {
    pub fn test() -> Self {
        Self {
            settle: Duration::ZERO,
            open_settle: Duration::ZERO,
            attach_miss: Duration::from_millis(500),
            wrapper_start: Duration::ZERO,
        }
    }
}

pub(crate) const REQUEST_RELIST_WITHIN: Duration = Duration::from_millis(500);
const SUFFIX_MIN: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub host: Option<String>,
    pub session: String,
}

impl Target {
    pub fn address(&self) -> String {
        match &self.host {
            Some(host) => format!("{host}/{}", self.session),
            None => self.session.clone(),
        }
    }

    fn local(session: String) -> Self {
        Self {
            host: None,
            session,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct Tables {
    pub local: Vec<ZmxSession>,
    pub hosts: BTreeMap<String, Vec<ZmxSession>>,
}

impl Tables {
    pub fn snapshot(&self) -> Vec<(Option<String>, ZmxSession)> {
        let mut out: Vec<(Option<String>, ZmxSession)> =
            self.local.iter().map(|s| (None, s.clone())).collect();
        for (host, sessions) in &self.hosts {
            for session in sessions {
                out.push((Some(host.clone()), session.clone()));
            }
        }
        out
    }

    pub fn iter(&self) -> impl Iterator<Item = (Option<&str>, &ZmxSession)> {
        self.local.iter().map(|s| (None, s)).chain(
            self.hosts
                .iter()
                .flat_map(|(h, sessions)| sessions.iter().map(move |s| (Some(h.as_str()), s))),
        )
    }

    fn host_table(&self, host: &str) -> Option<&Vec<ZmxSession>> {
        self.hosts.get(host)
    }
}

pub(super) struct ConfigHolder {
    config: std::sync::RwLock<Arc<Config>>,
    path: PathBuf,
}

impl ConfigHolder {
    fn new(config: Config, path: PathBuf) -> Self {
        Self {
            config: std::sync::RwLock::new(Arc::new(config)),
            path,
        }
    }

    fn get(&self) -> Arc<Config> {
        Arc::clone(&self.config.read_or_recover())
    }

    fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(test)]
    fn set_path(&mut self, path: PathBuf) {
        self.path = path;
    }

    #[cfg(test)]
    fn replace(&self, config: Config) {
        *self.config.write_or_recover() = Arc::new(config);
    }

    fn reload(&self) -> Result<Vec<String>, ApiError> {
        let fresh = Config::load(&self.path).map_err(|e| {
            ApiError::new(
                ErrorCode::InvalidArgument,
                format!("{}: {e}; keeping the current config", self.path.display()),
            )
        })?;
        let mut notes = Vec::new();
        let mut current = self.config.write_or_recover();
        if fresh.screen.backend != current.screen.backend {
            notes.push(format!(
                "screen.backend changed to {:?}: takes effect after a daemon restart",
                fresh.screen.backend.as_str()
            ));
        }
        *current = Arc::new(fresh);
        drop(current);
        tracing::info!("config reloaded from {}", self.path.display());
        Ok(notes)
    }
}

pub struct Daemon<S: Sessions> {
    screen: Arc<dyn Screen>,
    sessions: Arc<S>,
    registry: RegistryActor,
    config_holder: ConfigHolder,
    started: std::time::Instant,
    table: session_table::SessionTable,
    reconciler: tokio::sync::Mutex<reconcile::Reconciler>,
    /// Serializes every session end (poll reconciler and `den kill`) so
    /// the single cascade append path cannot interleave two of them.
    cascade: tokio::sync::Mutex<()>,
    #[cfg(test)]
    crash_before_close: std::sync::atomic::AtomicBool,
    pub bus: EventBus,
    pub host_state: HostRegistry,
    pub status: StatusTracker,
    pub clipboard: clipboard::ClipboardBridge,
    mount_leases: mount_leases::MountLeases,
    port_forwards: port_forwards::PortForwards,
    tab_launcher: tab_launcher::TabLauncher,
    restore_queue: reconcile::RestoreQueue,
    restoring: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    session_routes: route_book::RouteBook,
    pub shutdown: shutdown::Shutdown,
    notifier: Arc<dyn crate::notify::Notifier>,
    opener: Arc<dyn crate::opener::UrlOpener>,
    client_sockets: socket::ClientSockets,
    journal: Option<crate::journal::Journal>,
    pub timeouts: std::sync::RwLock<Timeouts>,
    correlate_scan: std::sync::Mutex<correlate::ScanBackoff>,
    #[cfg(test)]
    pub adopt_owner_calls: std::sync::Mutex<Vec<String>>,
    #[cfg(test)]
    pub mount_point_override: std::sync::Mutex<Option<PathBuf>>,
}

const MAX_AUTO_RESTORES_PER_POLL: usize = 8;

#[derive(Default)]
struct TabExtras {
    env: Vec<(String, String)>,
    labels: Vec<(String, String)>,
}

pub struct ConfigSource {
    pub config: Config,
    pub path: PathBuf,
}

struct WorkspaceSpawn<'a> {
    session: &'a str,
    tab_name: Option<&'a str>,
    icon: Option<&'a str>,
    dir: Option<&'a Path>,
    argv: &'a [String],
    extra: &'a TabExtras,
    host: Option<&'a str>,
    mode: Option<&'a str>,
}

impl<S: Sessions + 'static> Daemon<S> {
    pub(super) fn can_draw(&self) -> bool {
        self.screen.backend() != "none"
    }

    /// Whether `session`'s screen is open. A host without a screen never
    /// knows: `None`, never `false`, which reads as "closed, re-attach it".
    pub(super) async fn screen_alive(&self, session: &str) -> Option<bool> {
        if !self.can_draw() {
            return None;
        }
        self.registry.alive_query(session).await
    }

    /// Liveness of every registered session's screen; empty when this machine
    /// cannot tell, so every listing reports it as unknown instead of closed.
    pub(super) async fn alive_all(&self) -> std::collections::HashMap<String, bool> {
        if !self.can_draw() {
            return std::collections::HashMap::new();
        }
        self.registry.alive_all().await
    }

    pub fn new(
        screen: Arc<dyn Screen>,
        sessions: Arc<S>,
        registry: RegistryActor,
        config: ConfigSource,
        table: Vec<ZmxSession>,
        bus: EventBus,
        host_state: HostRegistry,
    ) -> Self {
        let client_sockets = socket::ClientSockets::new();
        let restore_queue = reconcile::RestoreQueue::new();
        let ConfigSource {
            config,
            path: config_path,
        } = config;
        let config_holder = ConfigHolder::new(config, config_path);
        Self {
            screen,
            sessions,
            registry,
            config_holder,
            started: std::time::Instant::now(),
            table: session_table::SessionTable::new(table),
            reconciler: tokio::sync::Mutex::new(reconcile::Reconciler::default()),
            cascade: tokio::sync::Mutex::new(()),
            #[cfg(test)]
            crash_before_close: std::sync::atomic::AtomicBool::new(false),
            bus: bus.clone(),
            host_state,
            status: StatusTracker::new(bus, Arc::new(ZmxIpcTailSpawner)),
            clipboard: clipboard::ClipboardBridge::new(Arc::new(crate::clipboard::WlClipboard)),
            mount_leases: mount_leases::MountLeases::default(),
            port_forwards: port_forwards::PortForwards::default(),
            tab_launcher: tab_launcher::TabLauncher::default(),
            restore_queue,
            restoring: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
            session_routes: route_book::RouteBook::new(),
            shutdown: shutdown::Shutdown::new(),
            notifier: Arc::new(crate::notify::DesktopNotifier),
            opener: Arc::new(crate::opener::DesktopOpener),
            client_sockets,
            journal: None,
            timeouts: std::sync::RwLock::new(Timeouts::default()),
            correlate_scan: std::sync::Mutex::new(correlate::ScanBackoff::new()),
            #[cfg(test)]
            adopt_owner_calls: std::sync::Mutex::new(Vec::new()),
            #[cfg(test)]
            mount_point_override: std::sync::Mutex::new(None),
        }
    }

    pub fn start_background(self: &Arc<Self>) {
        if let Some(mut clients) = self.client_sockets.take_rx() {
            let daemon = Arc::clone(self);
            let mut stopping = self.shutdown.stopping();
            tokio::spawn(async move {
                loop {
                    let next = tokio::select! {
                        next = clients.recv() => next,
                        _ = stopping.wait() => return,
                    };
                    let Some((host, listener)) = next else {
                        return;
                    };
                    let daemon = Arc::clone(&daemon);
                    tokio::spawn(async move {
                        // A dead acceptor must not leave a socket that only
                        // refuses connections behind it.
                        let served = tokio::spawn(remote_driven_client::serve_client_socket(
                            Arc::clone(&daemon),
                            host.clone(),
                            listener,
                        ))
                        .await;
                        tracing::warn!("client socket for {host} stopped: {served:?}");
                        let mut wait = Duration::from_millis(50);
                        for _ in 0..5 {
                            tokio::time::sleep(wait).await;
                            if daemon.rebind_client_socket(&host).await {
                                return;
                            }
                            wait = (wait * 2).min(Duration::from_secs(2));
                        }
                        tracing::error!(
                            "client socket for {host} could not be bound again; \
                             the next remote open of that host will retry"
                        );
                    });
                }
            });
        }
        self.start_restore_worker();
    }

    fn queue_restore(&self, target: Target) {
        self.restore_queue.send(target);
    }

    #[cfg(test)]
    pub fn take_restore_worker(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<Target>> {
        self.restore_queue.take_rx()
    }

    async fn mark_spawned(&self, address: &str) {
        self.journal_append_entry(&crate::journal_entry::JournalEntry::TabSpawned {
            session: address.to_string(),
        });
    }

    #[cfg(test)]
    pub fn with_config_path(mut self, path: PathBuf) -> Self {
        self.config_holder.set_path(path);
        self
    }

    fn config(&self) -> Arc<Config> {
        self.config_holder.get()
    }

    fn config_path(&self) -> &Path {
        self.config_holder.path()
    }

    #[cfg(test)]
    pub fn replace_config(&self, config: Config) {
        self.config_holder.replace(config);
    }

    fn reload_config(&self) -> Result<Vec<String>, ApiError> {
        self.config_holder.reload()
    }

    #[cfg(test)]
    pub fn with_status_tracker(mut self, status: StatusTracker) -> Self {
        self.status = status;
        self
    }

    #[cfg(test)]
    pub fn set_crash_before_close(&self, crashed: bool) {
        self.crash_before_close
            .store(crashed, std::sync::atomic::Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn with_notifier(mut self, notifier: Arc<dyn crate::notify::Notifier>) -> Self {
        self.notifier = notifier;
        self
    }

    #[cfg(test)]
    pub fn with_opener(mut self, opener: Arc<dyn crate::opener::UrlOpener>) -> Self {
        self.opener = opener;
        self
    }

    #[cfg(test)]
    pub fn with_test_timeouts(self) -> Self {
        *self.timeouts.write_or_recover() = Timeouts::test();
        self
    }

    pub fn with_clipboard(mut self, clipboard: Arc<dyn crate::clipboard::Clipboard>) -> Self {
        self.clipboard = clipboard::ClipboardBridge::new(clipboard);
        self
    }

    pub fn with_journal(mut self, journal: crate::journal::Journal) -> Self {
        self.session_routes.set_journal(journal.clone());
        self.clear_dangling_restores(&journal);
        self.journal = Some(journal);
        self
    }

    /// A crash mid-restore leaves a `restore_started` without its finish; after a
    /// restart nothing is in flight, so each dangling mark is cleared, not resumed.
    fn clear_dangling_restores(&self, journal: &crate::journal::Journal) {
        let Ok(read) = den_journal::read_journal(journal.path()) else {
            return;
        };
        for workspace in replay_restoring(&read.entries) {
            journal.append_entry(&crate::journal_entry::JournalEntry::RestoreFinished {
                workspace,
                origin: Some("startup".to_string()),
            });
        }
    }

    pub(crate) fn journal_append_entry(&self, entry: &crate::journal_entry::JournalEntry) {
        if let Some(journal) = &self.journal {
            journal.append_entry(entry);
        }
    }

    pub(super) async fn journal_identities(&self) -> BTreeMap<String, naming::SessionIdentity> {
        match &self.journal {
            Some(journal) => journal.query_identities().await.unwrap_or_default(),
            None => BTreeMap::new(),
        }
    }

    pub async fn flush_state(&self) {
        self.status.update_table(Vec::new()).await;
        if let Err(e) = self.registry.flush().await {
            tracing::warn!("the journal could not be flushed: {e}");
        }
    }

    pub fn critical_tasks_alive(&self) -> bool {
        if self.registry.is_stopped() {
            return false;
        }
        !self
            .journal
            .as_ref()
            .is_some_and(|journal| journal.writer_dead())
    }

    pub async fn settle_local(&self, wanted: &[(String, bool)]) -> bool {
        let deadline = std::time::Instant::now() + self.timeouts.read_or_recover().settle;
        let mut wait = Duration::from_millis(25);
        loop {
            if self.listing_matches(wanted).await {
                return true;
            }
            let _ = tokio::time::timeout(REQUEST_RELIST_WITHIN, self.refresh_local()).await;
            if self.listing_matches(wanted).await {
                return true;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return false;
            }
            tokio::time::sleep(left.min(wait)).await;
            wait = (wait * 2).min(Duration::from_millis(400));
        }
    }

    async fn listing_matches(&self, wanted: &[(String, bool)]) -> bool {
        self.table
            .with(|table| {
                wanted
                    .iter()
                    .all(|(name, present)| table.local.iter().any(|s| &s.name == name) == *present)
            })
            .await
    }

    // The launched command creates the session only after the launch returns,
    // so an open that answers immediately races any kill issued right after it.
    pub async fn settle_open_local(&self, name: &str) {
        let deadline = std::time::Instant::now() + self.timeouts.read_or_recover().open_settle;
        let mut wait = Duration::from_millis(25);
        loop {
            // Refresh first: the table can still hold the session a reopen
            // just ended, and only a fresh listing tells them apart.
            let _ = tokio::time::timeout(REQUEST_RELIST_WITHIN, self.refresh_local()).await;
            if self.open_listed_local(name).await {
                return;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                tracing::warn!("open {name}: still not listed after the settle; answering anyway");
                return;
            }
            tokio::time::sleep(left.min(wait)).await;
            wait = (wait * 2).min(Duration::from_millis(400));
        }
    }

    async fn open_listed_local(&self, name: &str) -> bool {
        self.table
            .with(|table| {
                table
                    .local
                    .iter()
                    .any(|s| crate::naming::is_member(s, name))
            })
            .await
    }

    pub async fn settle_open_host(&self, host: &str, name: &str) {
        let deadline = std::time::Instant::now() + self.timeouts.read_or_recover().open_settle;
        let mut wait = Duration::from_millis(50);
        loop {
            // Ask the host, never the table: after a reopen the table still
            // holds the session the kill leg just ended.
            let listed_at = std::time::Instant::now();
            if let Ok(sessions) = self.host_state.remotes.list(host).await
                && sessions.iter().any(|s| crate::naming::is_member(s, name))
            {
                // Apply only a listing that shows the awaited session: the
                // answer then reads a fresh table, so a kill right after the
                // open resolves instead of missing. Anything else (a stale or
                // scripted listing) is left for the regular poll.
                self.host_poll_ok(host, sessions, listed_at).await;
                return;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                tracing::warn!(
                    "open {host}/{name}: the host still lists no session after the settle; answering anyway"
                );
                return;
            }
            tokio::time::sleep(left.min(wait)).await;
            wait = (wait * 2).min(Duration::from_millis(400));
        }
    }

    pub async fn refresh_local(&self) -> Result<(), crate::sessions::SessionError> {
        let listed_at = std::time::Instant::now();
        let table = self.sessions.list().await?;
        self.set_listed_table(table, listed_at).await;
        self.reap_port_forwards().await;
        Ok(())
    }

    #[cfg(test)]
    pub async fn set_table(&self, table: Vec<ZmxSession>) {
        self.set_listed_table(table, std::time::Instant::now())
            .await;
    }

    /// den's status tails are zmx clients too; subtracting a tail that connected
    /// after the listing started would make an attached session look detached.
    async fn set_listed_table(&self, mut table: Vec<ZmxSession>, listed_at: std::time::Instant) {
        for session in &mut table {
            if self.status.counted_in_listing(&session.name, listed_at) {
                session.clients = session.clients.saturating_sub(1);
            }
        }
        let tabs: Vec<String> = table
            .iter()
            .filter(|s| naming::classify(&s.name, &s.labels, &s.cmd) == SessionKind::Tab)
            .map(|s| s.name.clone())
            .collect();
        match self.apply_listing(None, listed_at, &table).await {
            reconcile::Applied::Changed(_) => {
                self.status.update_table(tabs).await;
            }
            reconcile::Applied::Unchanged => {
                self.status.update_table(tabs).await;
            }
            reconcile::Applied::Discarded => {}
        }
    }

    pub async fn host_poll_ok(
        &self,
        host: &str,
        sessions: Vec<ZmxSession>,
        listed_at: std::time::Instant,
    ) {
        if self.host_state.poll_ok(host) {
            tracing::info!("host {host} is reachable again");
            self.journal_append_entry(&crate::journal_entry::JournalEntry::Observation {
                channel: host.to_string(),
                reachable: true,
                error: None,
            });
        }
        self.set_host_table_at(host, sessions, listed_at).await;
    }

    /// A failed poll of `host`: the last known table stays - a network blip must
    /// not make the host's sessions vanish (and reappear as "new" a poll later).
    pub fn host_poll_failed(&self, host: &str, error: &str) {
        if self.host_state.poll_failed(host, error) {
            tracing::warn!("host {host} poll failed: {error}; keeping its last session list");
            self.journal_append_entry(&crate::journal_entry::JournalEntry::Observation {
                channel: host.to_string(),
                reachable: false,
                error: Some(error.to_string()),
            });
        } else {
            tracing::debug!("host {host} still unreachable: {error}");
        }
    }

    pub async fn set_host_table(&self, host: &str, sessions: Vec<ZmxSession>) {
        self.set_host_table_at(host, sessions, std::time::Instant::now())
            .await;
    }

    async fn set_host_table_at(
        &self,
        host: &str,
        sessions: Vec<ZmxSession>,
        listed_at: std::time::Instant,
    ) {
        if let reconcile::Applied::Changed(old) =
            self.apply_listing(Some(host), listed_at, &sessions).await
        {
            for gone in &old {
                if !sessions.iter().any(|s| s.name == gone.name) {
                    self.status.forget(&format!("{host}/{}", gone.name));
                }
            }
        }
    }
}
