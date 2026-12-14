use den_daemon::actor::RegistryActor;
use den_daemon::bus::EventBus;
use den_daemon::config::Config;
use den_daemon::coupler::{Coupler, NiriCoupler};
use den_daemon::hosts::{Hosts, hosts_path};
use den_daemon::remote::SshRemotes;
use den_daemon::server::{Daemon, serve};
use den_daemon::sessions::{Sessions, ZmxSessions};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

fn poll_interval(host: &str) -> Duration {
    let jitter = host
        .bytes()
        .map(u64::from)
        .reduce(|a, b| a.wrapping_mul(31).wrapping_add(b))
        .unwrap_or(0)
        % 1500;
    Duration::from_secs(5) + Duration::from_millis(jitter)
}

fn state_path() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_default();
    base.join("den").join("registry.json")
}

fn socket_path() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    runtime.join("den.sock")
}

async fn run() -> Result<(), String> {
    let config = Config::load(&Config::path()).map_err(|e| format!("config: {e:?}"))?;
    let socket = socket_path();

    if socket.exists() && UnixStream::connect(&socket).is_ok() {
        return Err(format!(
            "socket {} answers — another dend is running; refusing takeover",
            socket.display()
        ));
    }

    let coupler: Arc<dyn Coupler> = match NiriCoupler::from_env() {
        Ok(c) => Arc::new(c),
        Err(e) => return Err(format!("coupler: {e}")),
    };

    let bus = EventBus::default();
    let registry = RegistryActor::spawn(state_path(), bus.clone()).await;
    let hosts = Hosts::load(&hosts_path()).map_err(|e| {
        format!(
            "hosts {}: {e} (fix the file or move it away)",
            hosts_path().display()
        )
    })?;
    let (host_tx, host_rx) = tokio::sync::watch::channel(hosts.hosts.clone());

    match coupler.snapshot().await {
        Ok(windows) => registry.reconcile(windows).await,
        Err(e) => {
            tracing::warn!("no compositor snapshot: {e}; reconnect loop will reconcile");
        }
    }

    let sessions: Arc<ZmxSessions> = Arc::new(ZmxSessions);
    let initial = sessions.list().await.unwrap_or_default();
    let daemon: Arc<Daemon<ZmxSessions>> = Arc::new(Daemon::new(
        coupler.clone(),
        sessions.clone(),
        registry.clone(),
        config,
        initial,
        bus,
        den_daemon::server::HostState {
            remotes: SshRemotes::new(),
            hosts: tokio::sync::RwLock::new(hosts),
            hosts_file: hosts_path(),
            host_watch: host_tx,
        },
    ));

    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let coupler_for_loop = coupler.clone();
    let registry_for_disconnect = registry.clone();
    let coupler_for_disconnect = coupler.clone();
    tokio::spawn(async move {
        let _ = coupler_for_loop
            .event_loop(
                event_tx,
                Box::new(move || {
                    let registry = registry_for_disconnect.clone();
                    let coupler = coupler_for_disconnect.clone();
                    tokio::spawn(async move {
                        if let Ok(windows) = coupler.snapshot().await {
                            registry.reconcile(windows).await;
                        }
                    });
                }),
            )
            .await;
    });
    let registry_for_events = registry.clone();
    tokio::spawn(async move {
        while let Some(event) = event_rx.recv().await {
            registry_for_events.wm_event(event).await;
        }
    });

    let daemon_for_poll = daemon.clone();
    tokio::spawn(async move {
        loop {
            match sessions.list().await {
                Ok(table) => daemon_for_poll.set_table(table).await,
                Err(e) => tracing::warn!("zmx poll failed: {e}"),
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });

    let daemon_for_shutdown = daemon.clone();
    tokio::spawn(async move {
        let sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate());
        let sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt());
        let (mut sigterm, mut sigint) = match (sigterm, sigint) {
            (Ok(t), Ok(i)) => (t, i),
            _ => return,
        };
        tokio::select! {
            _ = sigterm.recv() => {}
            _ = sigint.recv() => {}
        }
        daemon_for_shutdown.shutdown().await;
        std::process::exit(0);
    });

    std::fs::create_dir_all(den_daemon::remote::ssh_cache_dir()).ok();
    let mut host_rx = host_rx;
    let daemon_for_hosts = daemon.clone();
    tokio::spawn(async move {
        let daemon = daemon_for_hosts;
        let mut pollers: std::collections::HashMap<String, tokio::task::JoinHandle<()>> =
            std::collections::HashMap::new();
        loop {
            let current = host_rx.borrow().clone();
            pollers.retain(|host, task| {
                if current.contains(host) {
                    true
                } else {
                    task.abort();
                    false
                }
            });
            for host in &current {
                if !pollers.contains_key(host) {
                    let daemon = daemon.clone();
                    let host = host.clone();
                    let rx = host_rx.clone();
                    pollers.insert(
                        host.clone(),
                        tokio::spawn(async move {
                            let interval = poll_interval(&host);
                            loop {
                                if !rx.borrow().contains(&host) {
                                    return;
                                }
                                match daemon.host_state.remotes.list(&host).await {
                                    Ok(sessions) => daemon.set_host_table(&host, sessions).await,
                                    Err(e) => {
                                        tracing::warn!("host {host} poll failed: {}", e.message());
                                        daemon.set_host_table(&host, Vec::new()).await;
                                    }
                                }
                                tokio::time::sleep(interval).await;
                            }
                        }),
                    );
                }
            }
            if host_rx.changed().await.is_err() {
                return;
            }
        }
    });

    tracing::info!(
        "dend serving {} (backend {})",
        socket.display(),
        coupler.backend()
    );
    serve(socket, daemon).await
}

fn main() -> std::process::ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    match runtime.block_on(run()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("dend: {message}");
            std::process::ExitCode::FAILURE
        }
    }
}
