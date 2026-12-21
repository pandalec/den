use den_daemon::actor::RegistryActor;
use den_daemon::bus::EventBus;
use den_daemon::config::Config;
use den_daemon::hosts::{Hosts, hosts_path};
use den_daemon::screen::Screen;
use den_daemon::server::{Daemon, serve};
use den_daemon::sessions::{Sessions, ZmxCli};
use den_daemon::ssh::SshTransport;
use std::os::unix::net::UnixStream;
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

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    // State, config and ssh sockets live under $HOME: without an absolute
    // one they would land relative to whatever directory dend started in.
    if std::env::var_os("HOME").is_none_or(|h| !std::path::Path::new(&h).is_absolute()) {
        return Err("HOME is not set to an absolute path".into());
    }
    let config_path = Config::path().map_err(|e| format!("config: {e}"))?;
    let config =
        Config::load(&config_path).map_err(|e| format!("config {}: {e}", config_path.display()))?;
    let socket = den_socket::socket_path().map_err(|e| format!("socket: {e}"))?;
    den_socket::prepare_socket_dir(&socket).map_err(|e| format!("socket: {e}"))?;

    if socket.exists() && UnixStream::connect(&socket).is_ok() {
        return Err(format!(
            "socket {} answers - another dend is running; refusing to claim it",
            socket.display()
        )
        .into());
    }

    let screen: Arc<dyn Screen> = den_daemon::screen::for_backend(config.screen.backend)
        .map_err(|e| format!("screen: {e}"))?;
    den_daemon::terminal::init(config.terminal.backend);

    let bus = EventBus::default();
    let journal = den_daemon::journal::start_state(&den_journal::state_dir())
        .await
        .map_err(|e| format!("{e}"))?;
    let registry = RegistryActor::start(journal.clone(), bus.clone()).await;
    let hosts = Hosts::load(&hosts_path()).map_err(|e| {
        format!(
            "hosts {}: {e} (fix the file or move it away)",
            hosts_path().display()
        )
    })?;
    let (host_tx, host_rx) = tokio::sync::watch::channel(hosts.hosts.clone());

    match screen.snapshot().await {
        Ok(screens) => registry.reconcile(screens).await,
        Err(e) => {
            tracing::warn!("no compositor snapshot: {e}; reconnect loop will reconcile");
        }
    }

    let sessions: Arc<ZmxCli> = Arc::new(ZmxCli);
    let initial = sessions.list().await.unwrap_or_default();
    let daemon = Daemon::new(
        screen.clone(),
        sessions.clone(),
        registry.clone(),
        den_daemon::server::ConfigSource {
            config,
            path: config_path,
        },
        initial,
        bus,
        den_daemon::server::HostRegistry::new(
            SshTransport::new(),
            tokio::sync::RwLock::new(hosts),
            hosts_path(),
            host_tx,
        ),
    )
    .with_journal(journal);
    let daemon: Arc<Daemon<ZmxCli>> = Arc::new(daemon);
    daemon.reclose_ended_screens().await;
    let adopted = daemon.adopt_orphaned_screens().await;
    if adopted > 0 {
        tracing::info!("adopted {adopted} orphaned screen owner(s) from before the restart");
    }

    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let screen_for_loop = screen.clone();
    tokio::spawn(async move {
        let _ = screen_for_loop.event_loop(event_tx).await;
    });
    let registry_for_events = registry.clone();
    tokio::spawn(async move {
        while let Some(event) = event_rx.recv().await {
            registry_for_events.screen_event(event).await;
        }
    });

    let daemon_for_poll = daemon.clone();
    let mut stop_polling = daemon.shutdown.stopping();
    tokio::spawn(async move {
        loop {
            if !daemon_for_poll.shutdown.stopped() && !daemon_for_poll.critical_tasks_alive() {
                tracing::error!(
                    "a critical daemon task died; stopping so the service manager can restart it"
                );
                daemon_for_poll.shutdown.stop();
                return;
            }
            if let Err(e) = daemon_for_poll.refresh_local().await {
                tracing::warn!("zmx poll failed: {e}");
            }
            daemon_for_poll.reconcile_mounts().await;
            daemon_for_poll.correlate_launches().await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                _ = stop_polling.wait() => return,
            }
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
        // Stopping here lets the runtime drop what is left, which is what kills
        // the children; they would otherwise outlive the daemon.
        tracing::info!("stopping on a signal");
        daemon_for_shutdown.shutdown.stop();
    });

    den_daemon::fsutil::ensure_private_dir(&den_daemon::ssh::ssh_cache_dir()).ok();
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
                            let base = poll_interval(&host);
                            let mut interval = base;
                            loop {
                                if !rx.borrow().contains(&host) {
                                    return;
                                }
                                let listed_at = std::time::Instant::now();
                                match daemon.host_state.remotes.list(&host).await {
                                    Ok(sessions) => {
                                        daemon.host_poll_ok(&host, sessions, listed_at).await;
                                        interval = base;
                                    }
                                    Err(e) => {
                                        daemon.host_poll_failed(&host, e.message());
                                        interval = (interval * 2).min(Duration::from_secs(60));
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
        screen.backend()
    );
    serve(socket, daemon).await?;
    Ok(())
}

fn main() -> std::process::ExitCode {
    // `den host status` asks a host what dend it has; without this, running
    // `dend --version` there would try to start a second daemon instead.
    if let Some(arg) = std::env::args().nth(1)
        && (arg == "--version" || arg == "-V")
    {
        println!("dend {}", env!("CARGO_PKG_VERSION"));
        return std::process::ExitCode::SUCCESS;
    }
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
