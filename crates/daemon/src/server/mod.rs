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
use crate::sync::LockExt;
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
mod handle;
mod host_registry;
mod mount_leases;
mod mounts;
mod ops;
mod reconcile;
mod remote_driven;
mod resolve;
mod restore_queue;
mod route_book;
mod session_table;
mod shutdown;
mod socket;
mod support;
mod tab_launcher;
mod windows;

pub use host_registry::HostRegistry;
pub(crate) use reconcile::{
    folds_observation_entry, folds_session_entry, replay_observations, replay_pending_closes,
    replay_sessions, snapshot_observations, snapshot_pending_closes, snapshot_sessions,
};
pub(crate) use route_book::{folds_route_entry, replay_routes, snapshot_routes};
pub use socket::serve;
#[cfg(test)]
use socket::*;
use support::health_entry;

#[cfg(test)]
mod tests;

const FOCUS_VERIFY_TIMEOUT: Duration = Duration::from_millis(2000);

/// The refusal of every action that would have to draw on this machine: a
/// daemon on backend `none` has no screen, and a route that leads nowhere is
/// the same case seen from the other side.
fn no_screen() -> ApiError {
    ApiError::new(
        ErrorCode::UnreachableHost,
        "the screen that shows this session did not answer; nothing was changed",
    )
}

/// How long a mutating request waits for the listing to agree with it. Tests
/// use zero: their session fake never gains the session, so waiting would only
/// slow them down.
fn settle_timeout() -> Duration {
    if cfg!(test) {
        Duration::ZERO
    } else {
        Duration::from_millis(1500)
    }
}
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

    /// Every session with its host (`None` = local), by reference.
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

pub struct Daemon<S: Sessions> {
    screen: Arc<dyn Screen>,
    sessions: Arc<S>,
    registry: RegistryActor,
    /// Swapped whole on `config-reload`; readers keep the snapshot they took.
    config: std::sync::RwLock<Arc<Config>>,
    config_path: PathBuf,
    started: std::time::Instant,
    /// The sessions den knows: local, and one listing per host.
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
    /// This machine's clipboard and the tabs' forwards (see `clipboard`).
    pub clipboard: clipboard::ClipboardBridge,
    /// Mounts kept alive for `den mount` without a session.
    mount_leases: mount_leases::MountLeases,
    /// The terminal's tab slot, and the names whose tab is being created.
    tab_launcher: tab_launcher::TabLauncher,
    /// Automatic restores: one worker, one restore per workspace.
    restores: restore_queue::RestoreQueue,
    /// The screens at both ends of every route (see `route_book`).
    session_routes: route_book::RouteBook,
    /// Tells every long-lived task, and the accept loops, to stop.
    pub shutdown: shutdown::Shutdown,
    /// Shows the notifications a host relays here (this screen's own).
    notifier: Arc<dyn crate::notify::Notifier>,
    /// The directory of the socket this dend serves; client sockets live
    /// beside it. Empty until `serve` has bound it.
    socket_dir: std::sync::OnceLock<PathBuf>,
    client_tx: tokio::sync::mpsc::UnboundedSender<(String, UnixListener)>,
    client_rx:
        std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<(String, UnixListener)>>>,
    journal: Option<crate::journal::Journal>,
}

/// Upper bound of automatic restores queued by one table update.
const MAX_AUTO_RESTORES_PER_POLL: usize = 8;

/// How long a caller waits for the listing in flight before answering from
/// the table it has: a request must never sit behind a `zmx list`.
const REFRESH_LATCH_WITHIN: Duration = Duration::from_millis(1500);

#[derive(Default)]
struct TabExtras {
    env: Vec<(String, String)>,
    labels: Vec<(String, String)>,
}

pub struct ConfigSource {
    pub config: Config,
    pub path: PathBuf,
}

struct ProjectSpawn<'a> {
    session: &'a str,
    tool_name: Option<&'a str>,
    icon: Option<&'a str>,
    dir: Option<&'a Path>,
    argv: &'a [String],
    extra: &'a TabExtras,
}

impl<S: Sessions + 'static> Daemon<S> {
    /// Whether this machine has a screen to draw on.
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
        let (client_tx, client_rx) = tokio::sync::mpsc::unbounded_channel();
        let ConfigSource {
            config,
            path: config_path,
        } = config;
        Self {
            screen,
            sessions,
            registry,
            config: std::sync::RwLock::new(Arc::new(config)),
            config_path,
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
            tab_launcher: tab_launcher::TabLauncher::default(),
            restores: restore_queue::RestoreQueue::default(),
            session_routes: route_book::RouteBook::new(),
            shutdown: shutdown::Shutdown::new(),
            notifier: Arc::new(crate::notify::DesktopNotifier),
            socket_dir: std::sync::OnceLock::new(),
            client_tx,
            client_rx: std::sync::Mutex::new(Some(client_rx)),
            journal: None,
        }
    }

    /// Starts the background restore worker (once; later calls are no-ops).
    pub fn start_background(self: &Arc<Self>) {
        if let Some(mut clients) = self.client_rx.lock_or_recover().take() {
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
                        let served = tokio::spawn(remote_driven::serve_client_socket(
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
        let Some(mut rx) = self.restores.take_worker() else {
            return;
        };
        let daemon = Arc::clone(self);
        let mut stopping = self.shutdown.stopping();
        tokio::spawn(async move {
            loop {
                let first = tokio::select! {
                    first = rx.recv() => first,
                    _ = stopping.wait() => return,
                };
                let Some(first) = first else {
                    return;
                };
                let mut batch = vec![first];
                while let Ok(more) = rx.try_recv() {
                    if !batch.contains(&more) {
                        batch.push(more);
                    }
                }
                for target in batch {
                    let address = target.address();
                    tracing::info!("auto-restoring members of {address}");
                    let (_, errors) = daemon
                        .restore_members(target.host.as_deref(), &target.session)
                        .await;
                    for error in errors {
                        tracing::warn!("auto-restore {address}: {error}");
                    }
                }
            }
        });
    }

    fn queue_restore(&self, target: Target) {
        self.restores.queue(target);
    }

    async fn mark_spawned(&self, address: &str) {
        self.restores.mark_spawned(address).await;
    }

    /// Where `config-reload` reads from (default: Config::path()).
    #[cfg(test)]
    pub fn with_config_path(mut self, path: PathBuf) -> Self {
        self.config_path = path;
        self
    }

    fn config(&self) -> Arc<Config> {
        Arc::clone(&self.config.read().expect("config lock"))
    }

    /// Re-reads the config file and swaps it in. Running sessions keep what
    /// they were started with; settings read at startup only are named.
    fn reload_config(&self) -> Result<Vec<String>, ApiError> {
        let fresh = Config::load(&self.config_path).map_err(|e| {
            ApiError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "{}: {e}; keeping the current config",
                    self.config_path.display()
                ),
            )
        })?;
        let mut notes = Vec::new();
        let mut current = self.config.write().expect("config lock");
        if fresh.wm.backend != current.wm.backend {
            notes.push(format!(
                "wm.backend changed to {:?}: takes effect after a daemon restart",
                fresh.wm.backend.as_str()
            ));
        }
        *current = Arc::new(fresh);
        drop(current);
        tracing::info!("config reloaded from {}", self.config_path.display());
        Ok(notes)
    }

    #[cfg(test)]
    pub fn with_status_tracker(mut self, status: StatusTracker) -> Self {
        self.status = status;
        self
    }

    /// Test handle for the crash window between the cascade batch and the
    /// compositor close: the batch lands, the close does not.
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

    pub fn with_clipboard(mut self, clipboard: Arc<dyn crate::clipboard::Clipboard>) -> Self {
        self.clipboard = clipboard::ClipboardBridge::new(clipboard);
        self
    }

    pub fn with_journal(mut self, journal: crate::journal::Journal) -> Self {
        self.session_routes.set_journal(journal.clone());
        self.journal = Some(journal);
        self
    }

    pub(crate) fn journal_append(&self, kind: &str, payload: serde_json::Value) {
        if let Some(journal) = &self.journal {
            journal.append(kind, payload);
        }
    }

    /// Flushes the journal before the process goes.
    pub async fn flush_state(&self) {
        self.status.update_table(Vec::new()).await;
        if let Err(e) = self.registry.flush().await {
            tracing::warn!("the journal could not be flushed: {e}");
        }
    }

    /// Blocks until the local listing agrees with `wanted`, so a command that
    /// reports success has left that state visible to the next command. The
    /// poll loop alone would leave up to its interval in between.
    pub async fn settle_local(&self, wanted: &[(String, bool)]) -> bool {
        let deadline = std::time::Instant::now() + settle_timeout();
        let mut wait = Duration::from_millis(25);
        loop {
            if self.listing_matches(wanted).await {
                return true;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return false;
            }
            if let Err(err) = self.refresh_local().await {
                tracing::warn!("settle refresh failed: {err}");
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

    /// Re-lists local zmx sessions and swaps the table in. Every refresh
    /// (poll loop, request handlers) goes through here.
    pub async fn refresh_local(&self) -> Result<(), crate::sessions::SessionError> {
        // A listing that has been running this long is not going to answer
        // soon: its caller publishes whatever it finds, so waiting here would
        // only hold this request behind it.
        let Ok(_serialized) =
            tokio::time::timeout(REFRESH_LATCH_WITHIN, self.table.refreshing()).await
        else {
            tracing::debug!("a listing is already in flight; not waiting for it");
            return Ok(());
        };
        let listed_at = std::time::Instant::now();
        let table = self.sessions.list().await?;
        self.set_listed_table(table, listed_at).await;
        Ok(())
    }

    /// Swaps in a local table listed just now.
    #[cfg(test)]
    pub async fn set_table(&self, table: Vec<ZmxSession>) {
        self.set_listed_table(table, std::time::Instant::now())
            .await;
    }

    /// Swaps in a local table whose `zmx list` started at `listed_at`. den's
    /// status tails are zmx clients too; each is taken out of the client
    /// count when the listing could have seen it, so `clients` counts real
    /// viewers. Subtracting a tail that connected after the listing started
    /// would make an attached session look detached (and get a second tab).
    async fn set_listed_table(&self, mut table: Vec<ZmxSession>, listed_at: std::time::Instant) {
        for session in &mut table {
            if self.status.counted_in_listing(&session.name, listed_at) {
                session.clients = session.clients.saturating_sub(1);
            }
        }
        let old = self.table.replace_local(table.clone()).await;
        // An unchanged listing (the common case) skips the diff and restore
        // checks; the tail update below still runs to retry failed tails.
        let changed = old.is_some();
        let old = old.unwrap_or_default();
        if changed {
            self.publish_table_diff(None, &old, &table);
        }
        self.reconcile_observation(None, listed_at, &table).await;
        let tools: Vec<String> = table
            .iter()
            .filter(|s| naming::classify(&s.name, &s.labels, &s.cmd) == SessionKind::Tab)
            .map(|s| s.name.clone())
            .collect();
        self.status.update_table(tools).await;
        if changed {
            self.auto_restore_attached(None, &old, &table);
        }
    }

    /// Publishes `SessionEnded` / `SessionUpdated` for what differs between
    /// two listings (one pass over each, by name).
    fn publish_table_diff(&self, host: Option<&str>, old: &[ZmxSession], new: &[ZmxSession]) {
        let address = |name: &str| match host {
            Some(host) => format!("{host}/{name}"),
            None => name.to_string(),
        };
        let old_by_name: std::collections::HashMap<&str, &ZmxSession> =
            old.iter().map(|s| (s.name.as_str(), s)).collect();
        let new_names: std::collections::HashSet<&str> =
            new.iter().map(|s| s.name.as_str()).collect();
        for session in old {
            if !new_names.contains(session.name.as_str()) {
                self.bus.publish(|seq| Event::SessionEnded {
                    seq,
                    session: address(&session.name),
                });
            }
        }
        for session in new {
            if old_by_name.get(session.name.as_str()) != Some(&session) {
                self.bus.publish(|seq| Event::SessionUpdated {
                    seq,
                    session: address(&session.name),
                });
            }
        }
    }

    /// A successful poll of `host`.
    pub async fn host_poll_ok(
        &self,
        host: &str,
        sessions: Vec<ZmxSession>,
        listed_at: std::time::Instant,
    ) {
        if self.host_state.poll_ok(host) {
            tracing::info!("host {host} is reachable again");
            self.journal_append(
                "observation",
                serde_json::json!({ "channel": host, "reachable": true }),
            );
        }
        self.set_host_table_at(host, sessions, listed_at).await;
    }

    /// A failed poll of `host`. The last known table stays: a network
    /// blip must not make the host's sessions vanish (and reappear as
    /// "new" a poll later); `daemon status` reports the host unreachable.
    pub fn host_poll_failed(&self, host: &str, error: &str) {
        if self.host_state.poll_failed(host, error) {
            tracing::warn!("host {host} poll failed: {error}; keeping its last session list");
            self.journal_append(
                "observation",
                serde_json::json!({ "channel": host, "reachable": false, "error": error }),
            );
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
        self.reconcile_observation(Some(host), listed_at, &sessions)
            .await;
        let Some(old) = self.table.replace_host(host, sessions.clone()).await else {
            return;
        };
        self.publish_table_diff(Some(host), &old, &sessions);
        self.auto_restore_attached(Some(host), &old, &sessions);
        for gone in &old {
            if !sessions.iter().any(|s| s.name == gone.name) {
                self.status.forget(&format!("{host}/{}", gone.name));
            }
        }
    }
}
