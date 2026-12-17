use crate::actor::RegistryActor;
use crate::bus::EventBus;
use crate::config::Config;
use crate::coupler::Coupler;
use crate::env::{env_args, env_for};
use crate::hosts::Hosts;
use crate::naming;
use crate::registry::{FocusDecision, WindowId};
use crate::remote::{RemoteError, SshRemotes, ssh_attach_argv};
use crate::sessions::{Sessions, ZmxSession, ensure_socket_parents, zmx_attach_argv};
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
mod mounts;
mod ops;
mod remote_driven;
mod resolve;
mod socket;
mod support;
mod windows;

pub use socket::serve;
#[cfg(test)]
use socket::*;
use support::{health_entry, unix_now};

#[cfg(test)]
mod tests;

const FOCUS_VERIFY_TIMEOUT: Duration = Duration::from_millis(2000);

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

#[derive(Debug, Default)]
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

pub struct HostState {
    pub remotes: SshRemotes,
    pub hosts: RwLock<Hosts>,
    pub hosts_file: PathBuf,
    pub host_watch: watch::Sender<Vec<String>>,
}

pub struct Daemon<S: Sessions> {
    coupler: Arc<dyn Coupler>,
    sessions: Arc<S>,
    registry: RegistryActor,
    /// Swapped whole on `config-reload`; readers keep the snapshot they took.
    config: std::sync::RwLock<Arc<Config>>,
    config_path: PathBuf,
    started: std::time::Instant,
    table: RwLock<Tables>,
    pub bus: EventBus,
    pub host_state: HostState,
    pub status: StatusTracker,
    /// This machine's own clipboard, for the bridge with the machines a tab
    /// connects to (see `clipboard`).
    pub clipboard: Arc<dyn crate::clipboard::Clipboard>,
    /// The last image this dend put on a clipboard or sent to another one,
    /// with when: reading it back right away must not start a loop, while a
    /// person copying the same picture again later is a new copy.
    clipboard_sent: std::sync::Mutex<Option<([u8; 32], std::time::Instant)>>,
    /// Local ends of the tabs' clipboard forwards (client side): one per
    /// open tab, removed when ssh unsockets it.
    clipboard_forwards: std::sync::Mutex<Vec<String>>,
    /// Poll results per registered host.
    host_health: std::sync::Mutex<BTreeMap<String, den_protocol::HostHealth>>,
    /// Mounts kept alive for `den path` without a session (host -> when it
    /// was last asked for). In memory only: a lease dies with the daemon.
    mount_leases: std::sync::Mutex<BTreeMap<String, std::time::Instant>>,
    /// Serializes `ghostty +new-tab` launches (see `create_tab`).
    tab_launch: tokio::sync::Mutex<()>,
    /// Held across `zmx list` and the table swap, so an older listing can
    /// never overwrite a newer one.
    refreshing: tokio::sync::Mutex<()>,
    tool_creating: std::sync::Mutex<std::collections::HashSet<String>>,
    /// When a window or tab was last created, by session address. The
    /// session table lags by up to a poll interval, so a just-created tab
    /// still looks detached; restores skip anything spawned this recently.
    spawned_at: tokio::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    /// Project addresses with a member restore in flight.
    restoring: std::sync::Mutex<std::collections::HashSet<String>>,
    /// Automatic restores (project attached, window opened) run on one
    /// background worker, off the poll loop and never two at a time.
    restore_tx: tokio::sync::mpsc::UnboundedSender<Target>,
    restore_rx: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<Target>>>,
    /// Local surfaces of the tabs of remote projects (see `remote_driven`).
    remote_tabs:
        std::sync::Mutex<std::collections::HashMap<(String, String), remote_driven::RemoteTab>>,
    /// Whether a registered host runs den, by host, with the time of asking.
    probes: tokio::sync::Mutex<
        std::collections::HashMap<String, (std::time::Instant, Option<crate::remote::DenProbe>)>,
    >,
    /// Display route (unix socket path) per session attached from a client.
    routes: tokio::sync::Mutex<std::collections::HashMap<String, String>>,
    /// Who views each session that a client screen attached: the connection
    /// the host can end, and the client's name for listings.
    viewers: tokio::sync::Mutex<std::collections::HashMap<String, remote_driven::Viewer>>,
    /// Projects taken over here since their client screen last opened them:
    /// that screen's tabs must not reattach by themselves.
    taken_back: tokio::sync::Mutex<std::collections::HashSet<String>>,
    /// Sessions created on behalf of a routed request: what the next
    /// `attach-session` of that name starts (only names cross the route).
    pending: std::sync::Mutex<std::collections::HashMap<String, remote_driven::PendingSpec>>,
    /// (host, project) pairs this dend opened: the only ones a host may
    /// add tabs to through its route.
    opened: std::sync::Mutex<std::collections::HashSet<(String, String)>>,
    /// The per-host client socket paths already bound.
    client_sockets: std::sync::Mutex<std::collections::HashMap<String, PathBuf>>,
    /// Serializes binding a client socket, which is probed and replaced
    /// without holding a lock across the probe.
    client_bind: tokio::sync::Mutex<()>,
    /// When each host last opened tabs here (see `spend_client_budget`).
    client_budget: std::sync::Mutex<
        std::collections::HashMap<String, std::collections::VecDeque<std::time::Instant>>,
    >,
    /// The directory of the socket this dend serves; client sockets live
    /// beside it. Empty until `serve` has bound it.
    socket_dir: std::sync::OnceLock<PathBuf>,
    client_tx: tokio::sync::mpsc::UnboundedSender<(String, UnixListener)>,
    client_rx:
        std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<(String, UnixListener)>>>,
}

/// A marker in a busy set, held while the work it marks is in flight. A
/// request future that is dropped (the client hung up) unmarks on the way
/// out: the next request then must not see work that never happened.
pub(super) struct Marked<'a> {
    set: &'a std::sync::Mutex<std::collections::HashSet<String>>,
    key: String,
}

impl Drop for Marked<'_> {
    fn drop(&mut self) {
        self.set.lock_or_recover().remove(&self.key);
    }
}

/// Marks `key` busy, or `None` when it already is.
pub(super) fn mark<'a>(
    set: &'a std::sync::Mutex<std::collections::HashSet<String>>,
    key: &str,
) -> Option<Marked<'a>> {
    let mut busy = set.lock_or_recover();
    busy.insert(key.to_string()).then(|| Marked {
        set,
        key: key.to_string(),
    })
}

/// Upper bound of automatic restores queued by one table update.
const MAX_AUTO_RESTORES_PER_POLL: usize = 8;

const RECENT_SPAWN: Duration = Duration::from_secs(5);

#[derive(Default)]
struct TabExtras {
    env: Vec<(String, String)>,
    labels: Vec<(String, String)>,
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
    pub fn new(
        coupler: Arc<dyn Coupler>,
        sessions: Arc<S>,
        registry: RegistryActor,
        config: Config,
        table: Vec<ZmxSession>,
        bus: EventBus,
        host_state: HostState,
    ) -> Self {
        let (restore_tx, restore_rx) = tokio::sync::mpsc::unbounded_channel();
        let (client_tx, client_rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            coupler,
            sessions,
            registry,
            config: std::sync::RwLock::new(Arc::new(config)),
            config_path: Config::path(),
            started: std::time::Instant::now(),
            table: RwLock::new(Tables {
                local: table,
                hosts: BTreeMap::new(),
            }),
            bus: bus.clone(),
            host_state,
            status: StatusTracker::new(bus, Arc::new(ZmxIpcTailSpawner)),
            clipboard: Arc::new(crate::clipboard::WlClipboard),
            clipboard_sent: std::sync::Mutex::new(None),
            clipboard_forwards: std::sync::Mutex::new(Vec::new()),
            host_health: std::sync::Mutex::new(BTreeMap::new()),
            mount_leases: std::sync::Mutex::new(BTreeMap::new()),
            tab_launch: tokio::sync::Mutex::new(()),
            refreshing: tokio::sync::Mutex::new(()),
            tool_creating: std::sync::Mutex::new(std::collections::HashSet::new()),
            spawned_at: tokio::sync::Mutex::new(std::collections::HashMap::new()),
            restoring: std::sync::Mutex::new(std::collections::HashSet::new()),
            restore_tx,
            restore_rx: std::sync::Mutex::new(Some(restore_rx)),
            remote_tabs: std::sync::Mutex::new(std::collections::HashMap::new()),
            probes: tokio::sync::Mutex::new(std::collections::HashMap::new()),
            routes: tokio::sync::Mutex::new(std::collections::HashMap::new()),
            viewers: tokio::sync::Mutex::new(std::collections::HashMap::new()),
            taken_back: tokio::sync::Mutex::new(std::collections::HashSet::new()),
            pending: std::sync::Mutex::new(std::collections::HashMap::new()),
            opened: std::sync::Mutex::new(std::collections::HashSet::new()),
            client_sockets: std::sync::Mutex::new(std::collections::HashMap::new()),
            client_bind: tokio::sync::Mutex::new(()),
            client_budget: std::sync::Mutex::new(std::collections::HashMap::new()),
            socket_dir: std::sync::OnceLock::new(),
            client_tx,
            client_rx: std::sync::Mutex::new(Some(client_rx)),
        }
    }

    /// Starts the background restore worker (once; later calls are no-ops).
    pub fn start_background(self: &Arc<Self>) {
        if let Some(mut clients) = self.client_rx.lock_or_recover().take() {
            let daemon = Arc::clone(self);
            tokio::spawn(async move {
                while let Some((host, listener)) = clients.recv().await {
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
        let Some(mut rx) = self.restore_rx.lock_or_recover().take() else {
            return;
        };
        let daemon = Arc::clone(self);
        tokio::spawn(async move {
            while let Some(first) = rx.recv().await {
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
        let _ = self.restore_tx.send(target);
    }

    async fn mark_spawned(&self, address: &str) {
        self.spawned_at
            .lock()
            .await
            .insert(address.to_string(), std::time::Instant::now());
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
        tracing::info!("config reloaded from {}", self.config_path.display());
        Ok(notes)
    }

    #[cfg(test)]
    pub fn with_status_tracker(mut self, status: StatusTracker) -> Self {
        self.status = status;
        self
    }

    #[cfg(test)]
    pub fn with_clipboard(mut self, clipboard: Arc<dyn crate::clipboard::Clipboard>) -> Self {
        self.clipboard = clipboard;
        self
    }

    pub async fn shutdown(&self) {
        self.status.update_table(Vec::new()).await;
        if let Err(e) = self.registry.flush().await {
            tracing::warn!("registry state left unsaved: {e}");
        }
    }

    /// Blocks until the local listing agrees with `wanted`, so a command that
    /// reports success has left that state visible to the next command. The
    /// poll loop alone would leave up to its interval in between.
    pub async fn settle_local(&self, wanted: &[(String, bool)]) -> bool {
        let deadline = std::time::Instant::now() + settle_timeout();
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
            tokio::time::sleep(left.min(Duration::from_millis(25))).await;
        }
    }

    async fn listing_matches(&self, wanted: &[(String, bool)]) -> bool {
        let table = self.table.read().await;
        wanted
            .iter()
            .all(|(name, present)| table.local.iter().any(|s| &s.name == name) == *present)
    }

    /// Re-lists local zmx sessions and swaps the table in. Every refresh
    /// (poll loop, request handlers) goes through here.
    pub async fn refresh_local(&self) -> Result<(), crate::sessions::SessionError> {
        let _serialized = self.refreshing.lock().await;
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
        let old = {
            let mut current = self.table.write().await;
            if current.local == table {
                None
            } else {
                Some(std::mem::replace(&mut current.local, table.clone()))
            }
        };
        // An unchanged listing (the common case) skips the diff and restore
        // checks; the tail update below still runs to retry failed tails.
        let changed = old.is_some();
        let old = old.unwrap_or_default();
        if changed {
            self.publish_table_diff(None, &old, &table);
        }
        let tools: Vec<String> = table
            .iter()
            .filter(|s| naming::classify(&s.name, &s.labels, &s.cmd) == SessionKind::Tool)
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
    pub async fn host_poll_ok(&self, host: &str, sessions: Vec<ZmxSession>) {
        let recovered = {
            let mut health = self.host_health.lock_or_recover();
            let entry = health_entry(&mut health, host);
            let recovered = !entry.reachable && entry.error.is_some();
            entry.reachable = true;
            entry.last_ok_unix = Some(unix_now());
            entry.error = None;
            recovered
        };
        if recovered {
            tracing::info!("host {host} is reachable again");
        }
        self.set_host_table(host, sessions).await;
    }

    /// A failed poll of `host`. The last known table stays: a network
    /// blip must not make the host's sessions vanish (and reappear as
    /// "new" a poll later); `daemon status` reports the host unreachable.
    pub fn host_poll_failed(&self, host: &str, error: &str) {
        let first = {
            let mut health = self.host_health.lock_or_recover();
            let entry = health_entry(&mut health, host);
            let first = entry.error.is_none();
            entry.reachable = false;
            entry.error = Some(error.to_string());
            first
        };
        if first {
            tracing::warn!("host {host} poll failed: {error}; keeping its last session list");
        } else {
            tracing::debug!("host {host} still unreachable: {error}");
        }
    }

    pub async fn set_host_table(&self, host: &str, sessions: Vec<ZmxSession>) {
        let old = {
            let mut current = self.table.write().await;
            let slot = current.hosts.entry(host.to_string()).or_default();
            if *slot == sessions {
                return;
            }
            std::mem::replace(slot, sessions.clone())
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
