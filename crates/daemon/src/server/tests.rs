use super::*;
use crate::registry::WmEvent;
use crate::ssh::CommandRunner;
use async_trait::async_trait;
use den_protocol::{CaptureFormat, Request};
use std::os::unix::process::ExitStatusExt;
use std::pin::Pin;
use std::sync::Mutex;
use std::task::{Context, Poll};
use tokio::io::AsyncRead;

fn ok_output(stdout: &str) -> std::process::Output {
    std::process::Output {
        status: std::process::ExitStatus::from_raw(0),
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
    }
}

fn fail_output(stderr: &str) -> std::process::Output {
    std::process::Output {
        status: std::process::ExitStatus::from_raw(1),
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

#[derive(Default)]
struct FakeRunner;

#[async_trait]
impl CommandRunner for FakeRunner {
    async fn run(
        &self,
        _argv: &[String],
        _stdin: Option<Vec<u8>>,
    ) -> Result<std::process::Output, String> {
        Ok(ok_output(""))
    }
}

struct FakeCoupler {
    focused: Mutex<Vec<WindowId>>,
    snap: Mutex<Vec<crate::registry::Window>>,
    on_focus: Box<dyn Fn(WindowId) + Send + Sync>,
}

#[async_trait]
impl Coupler for FakeCoupler {
    fn backend(&self) -> &'static str {
        "fake"
    }
    async fn snapshot(&self) -> Result<Vec<crate::registry::Window>, crate::coupler::CouplerError> {
        Ok(self.snap.lock().unwrap().clone())
    }
    async fn focus(&self, id: WindowId) -> Result<(), crate::coupler::CouplerError> {
        self.focused.lock().unwrap().push(id);
        (self.on_focus)(id);
        Ok(())
    }
    async fn event_loop(
        &self,
        _tx: tokio::sync::mpsc::Sender<WmEvent>,
    ) -> Result<(), crate::coupler::CouplerError> {
        Err(crate::coupler::CouplerError::Unavailable(
            "fake coupler has no event loop".into(),
        ))
    }
}

struct FakeSessions {
    table: Vec<ZmxSession>,
    launches: Mutex<Vec<Vec<String>>>,
    launch_envs: Mutex<Vec<Vec<(String, String)>>>,
    kills: Mutex<Vec<String>>,
    surface: Mutex<std::collections::HashMap<String, String>>,
    env_var_errors: Mutex<Vec<String>>,
    /// After this many listings every client has detached (a client screen
    /// whose tabs are closing).
    detach_after: Mutex<Option<usize>>,
    lists: Mutex<usize>,
}

#[async_trait]
impl Sessions for FakeSessions {
    async fn list(&self) -> Result<Vec<ZmxSession>, crate::sessions::SessionError> {
        let mut table = self.table.clone();
        let mut lists = self.lists.lock().unwrap();
        *lists += 1;
        if self
            .detach_after
            .lock()
            .unwrap()
            .is_some_and(|n| *lists > n)
        {
            for s in &mut table {
                s.clients = 0;
            }
        }
        Ok(table)
    }

    async fn env_var(
        &self,
        session: &str,
        key: &str,
    ) -> Result<Option<String>, crate::sessions::SessionError> {
        if let Some(err) = self.env_var_errors.lock().unwrap().pop() {
            return Err(crate::sessions::SessionError::Run(err.into()));
        }
        if key == "GHOSTTY_SURFACE_ID" {
            Ok(self.surface.lock().unwrap().get(session).cloned())
        } else {
            Ok(None)
        }
    }
    async fn kill(&self, names: &[String]) -> Result<(), crate::sessions::SessionError> {
        self.kills.lock().unwrap().extend(names.iter().cloned());
        Ok(())
    }
    async fn send(&self, _session: &str, _text: &str) -> Result<(), crate::sessions::SessionError> {
        Ok(())
    }
    async fn capture(
        &self,
        _session: &str,
        _screen: bool,
        _format: CaptureFormat,
    ) -> Result<String, crate::sessions::SessionError> {
        Ok("screen dump".to_string())
    }
    async fn launch(
        &self,
        _title: &str,
        _dir: Option<&Path>,
        env: &[(String, String)],
        argv: &[String],
    ) -> Result<(), crate::sessions::SessionError> {
        self.launches.lock().unwrap().push(argv.to_vec());
        self.launch_envs.lock().unwrap().push(env.to_vec());
        Ok(())
    }
}

fn session(name: &str, clients: u32) -> ZmxSession {
    ZmxSession {
        name: name.to_string(),
        clients,
        created: 1700000000,
        cwd: None,
        cmd: "fish".to_string(),
        args: String::new(),
        labels: BTreeMap::new(),
    }
}

async fn test_daemon(
    table: Vec<ZmxSession>,
    on_focus: Box<dyn Fn(WindowId) + Send + Sync>,
) -> Arc<Daemon<FakeSessions>> {
    let dir = crate::testutil::unique_dir("server");
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("registry.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, EventBus::default()).await;
    let coupler = Arc::new(FakeCoupler {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus,
    });
    let (host_tx, _) = watch::channel(vec!["testhost".to_string()]);
    Arc::new(Daemon::new(
        coupler,
        Arc::new(FakeSessions {
            table: table.clone(),
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            surface: Mutex::new(std::collections::HashMap::new()),
            env_var_errors: Mutex::new(vec![]),
            detach_after: Mutex::new(None),
            lists: Mutex::new(0),
        }),
        registry,
        ConfigSource {
            config: Config::default(),
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        table,
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts {
                hosts: vec!["testhost".to_string()],
            }),
            dir.join("hosts.toml"),
            host_tx,
        ),
    ))
}

async fn ask(daemon: &Daemon<FakeSessions>, request: Request) -> Reply {
    daemon.handle(request).await
}

struct CannedRunner {
    responses: Vec<(&'static str, std::process::Output)>,
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl CommandRunner for CannedRunner {
    async fn run(
        &self,
        argv: &[String],
        _stdin: Option<Vec<u8>>,
    ) -> Result<std::process::Output, String> {
        let joined = argv.join(" ");
        self.calls.lock().unwrap().push(joined.clone());
        for (key, output) in &self.responses {
            if joined.contains(key) {
                return Ok(output.clone());
            }
        }
        Ok(ok_output(""))
    }
}

async fn remote_daemon(
    responses: Vec<(&'static str, std::process::Output)>,
) -> Arc<Daemon<FakeSessions>> {
    remote_daemon_with_config(responses, Config::default()).await
}

async fn remote_daemon_with_config(
    responses: Vec<(&'static str, std::process::Output)>,
    config: Config,
) -> Arc<Daemon<FakeSessions>> {
    remote_daemon_with_deps(responses, config, None).await
}

async fn remote_daemon_with_deps(
    responses: Vec<(&'static str, std::process::Output)>,
    config: Config,
    clipboard: Option<Arc<dyn crate::clipboard::Clipboard>>,
) -> Arc<Daemon<FakeSessions>> {
    let dir = crate::testutil::unique_dir("remote");
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("registry.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, EventBus::default()).await;
    let runner = Arc::new(CannedRunner {
        responses,
        calls: Mutex::new(vec![]),
    });
    let (host_tx, _) = watch::channel(vec!["testhost".to_string()]);
    let daemon = Daemon::new(
        Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(|_| {}),
        }),
        Arc::new(FakeSessions {
            table: vec![],
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            surface: Mutex::new(std::collections::HashMap::new()),
            env_var_errors: Mutex::new(vec![]),
            detach_after: Mutex::new(None),
            lists: Mutex::new(0),
        }),
        registry,
        ConfigSource {
            config,
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        vec![],
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner_and_cache(runner, dir.join("cache")),
            RwLock::new(Hosts {
                hosts: vec!["testhost".to_string()],
            }),
            dir.join("hosts.toml"),
            host_tx,
        ),
    );
    let daemon = match clipboard {
        Some(clipboard) => daemon.with_clipboard(clipboard),
        None => daemon,
    };
    Arc::new(daemon)
}

/// A notifier that keeps what it was asked to show.
#[derive(Default)]
struct RecordingNotifier {
    shown: Mutex<Vec<String>>,
}

impl crate::notify::Notifier for RecordingNotifier {
    fn notify(&self, body: &str) {
        self.shown.lock().unwrap().push(body.to_string());
    }
}

/// A daemon that is a *client* screen: a host's notification for a session it
/// draws must show here, not on the host.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_notification_from_the_host_shows_on_this_screen() {
    let daemon = remote_daemon(vec![]).await;
    let notifier = Arc::new(RecordingNotifier::default());
    let daemon = Arc::new(
        Arc::try_unwrap(daemon)
            .ok()
            .expect("the daemon is not shared yet")
            .with_notifier(notifier.clone()),
    );
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::Notify {
                session: "abcd1234-den:vibe".to_string(),
                body: "build finished".to_string(),
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    crate::testutil::eventually("the notification is shown", || {
        !notifier.shown.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(
        notifier.shown.lock().unwrap().as_slice(),
        ["build finished".to_string()]
    );
}

/// A body a host could abuse: control characters are dropped and the text is
/// bounded before it reaches this machine's notifier.
#[tokio::test]
async fn a_relayed_notification_is_cleaned_before_it_is_shown() {
    let daemon = remote_daemon(vec![]).await;
    let notifier = Arc::new(RecordingNotifier::default());
    let daemon = Arc::new(
        Arc::try_unwrap(daemon)
            .ok()
            .expect("the daemon is not shared yet")
            .with_notifier(notifier.clone()),
    );
    let body = format!("a\u{7}b\u{1b}[31m {}", "x".repeat(400));
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::Notify {
                session: "abcd1234-den:vibe".to_string(),
                body,
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    crate::testutil::eventually("the notification is shown", || {
        !notifier.shown.lock().unwrap().is_empty()
    })
    .await;
    let shown = notifier.shown.lock().unwrap()[0].clone();
    assert!(!shown.chars().any(char::is_control), "{shown:?}");
    assert!(
        shown.chars().count() <= 256,
        "{} chars",
        shown.chars().count()
    );
    assert!(shown.starts_with("ab[31m"), "{shown:?}");
}

#[tokio::test]
async fn an_empty_notification_is_refused() {
    let daemon = remote_daemon(vec![]).await;
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::Notify {
                session: "abcd1234-den:vibe".to_string(),
                body: "  \u{7} ".to_string(),
            },
        )
        .await;
    assert!(reply.is_err(), "a body of control characters is no body");
}

/// A tool on the host asking for attention reaches the screen that draws its
/// session, in the shape the client understands.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_notification_of_a_viewed_session_reaches_the_screen_that_draws_it() {
    let tool = "abcd1234-den:vibe";
    let daemon = tool_daemon(
        vec![session("abcd1234-den", 1), session(tool, 1)],
        "abcd1234-den",
    )
    .await;
    let (route, seen) = fake_route("route-notify").await;
    daemon.bind_route(tool, route).await;
    Daemon::spawn_status_relay(daemon.clone());
    daemon.bus.publish(|seq| Event::Notification {
        seq,
        session: tool.to_string(),
        body: "build finished".to_string(),
    });
    crate::testutil::eventually("the notification is relayed", || {
        !seen.lock().unwrap().is_empty()
    })
    .await;
    let line = seen.lock().unwrap()[0].clone();
    let sent: den_protocol::ClientRequest = serde_json::from_str(&line).unwrap();
    assert_eq!(
        sent,
        den_protocol::ClientRequest::Notify {
            session: tool.to_string(),
            body: "build finished".to_string(),
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_notification_nobody_draws_is_dropped_quietly() {
    let tool = "abcd1234-den:vibe";
    let daemon = tool_daemon(
        vec![session("abcd1234-den", 1), session(tool, 1)],
        "abcd1234-den",
    )
    .await;
    Daemon::spawn_status_relay(daemon.clone());
    daemon.bus.publish(|seq| Event::Notification {
        seq,
        session: tool.to_string(),
        body: "build finished".to_string(),
    });
    // The relay is still alive afterwards: a later status still arrives.
    let (route, seen) = fake_route("route-notify-none").await;
    daemon.bind_route(tool, route).await;
    daemon.bus.publish(|seq| Event::StatusChanged {
        seq,
        session: tool.to_string(),
        status: "blocked".to_string(),
    });
    crate::testutil::eventually("the relay still works", || !seen.lock().unwrap().is_empty()).await;
}

const TEST_FP: &str = "SHA256:testkey";

/// Canned ssh -G / ssh-keyscan / ssh-keygen answers for host-add.
/// `known_hosts`: None = ssh already knows the host (nothing is pinned).
fn host_key_responses(known_hosts: Option<&Path>) -> Vec<(&'static str, std::process::Output)> {
    let file = known_hosts.map_or_else(
        || "/nonexistent/den-test/known_hosts".to_string(),
        |p| p.display().to_string(),
    );
    vec![
        (
            "ssh -G",
            ok_output(&format!(
                "hostname newhost.de\nport 22\nuserknownhostsfile {file}\n"
            )),
        ),
        ("ssh-keyscan", ok_output("newhost.de ssh-ed25519 AAAAkey\n")),
        (
            "ssh-keygen -lf",
            ok_output("256 SHA256:testkey newhost.de (ED25519)\n"),
        ),
        (
            "ssh-keygen -F",
            if known_hosts.is_none() {
                ok_output("# Host newhost.de found: line 1\n")
            } else {
                fail_output("")
            },
        ),
    ]
}

struct ScriptedSpawner {
    calls: Mutex<Vec<String>>,
    script: Vec<u8>,
}

#[async_trait::async_trait]
impl crate::status::TailSpawner for ScriptedSpawner {
    async fn spawn(&self, session: &str) -> Option<Pin<Box<dyn AsyncRead + Send>>> {
        self.calls.lock().unwrap().push(session.to_string());
        struct OneShot {
            data: Vec<u8>,
            sent: bool,
        }
        impl AsyncRead for OneShot {
            fn poll_read(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &mut tokio::io::ReadBuf<'_>,
            ) -> Poll<std::io::Result<()>> {
                if self.sent {
                    return Poll::Ready(Ok(()));
                }
                self.sent = true;
                buf.put_slice(&self.data);
                Poll::Ready(Ok(()))
            }
        }
        Some(Box::pin(OneShot {
            data: self.script.clone(),
            sent: false,
        }))
    }
}

fn tool_session(name: &str) -> ZmxSession {
    let mut labels = BTreeMap::new();
    labels.insert("kind".to_string(), "tool".to_string());
    ZmxSession {
        name: name.to_string(),
        clients: 1,
        created: 1700000000,
        cwd: None,
        cmd: "zmx".to_string(),
        args: String::new(),
        labels,
    }
}

#[tokio::test]
async fn status_tail_is_discounted_only_from_listings_that_saw_it() {
    let daemon =
        Arc::try_unwrap(tool_daemon(vec![session("abcd1234-den", 1)], "abcd1234-den").await)
            .ok()
            .expect("sole owner")
            .with_status_tracker(StatusTracker::new(
                EventBus::default(),
                Arc::new(crate::testutil::SilentSpawner),
            ));
    let listed_before_tail = std::time::Instant::now();
    // The tool's viewer is attached; den's tail joins it now.
    let mut tool = tool_session("abcd1234-den:vibe");
    tool.clients = 1;
    daemon.set_table(vec![tool.clone()]).await;
    assert_eq!(daemon.status.tail_count(), 1);
    assert_eq!(
        daemon.table.with(|t| t.local[0].clients).await,
        1,
        "listing ran before the tail"
    );
    // A listing started before the tail connected cannot contain it.
    daemon
        .set_listed_table(vec![tool.clone()], listed_before_tail)
        .await;
    assert_eq!(daemon.table.with(|t| t.local[0].clients).await, 1);
    // A later listing counts viewer + tail = 2; the tail is discounted.
    tool.clients = 2;
    daemon.set_table(vec![tool]).await;
    assert_eq!(daemon.table.with(|t| t.local[0].clients).await, 1);
    let reply = ask(
        &daemon,
        Request::List {
            kind: None,
            host: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("{reply:?}");
    };
    assert!(
        value
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "abcd1234-den:vibe" && s["attached"] == true)
    );
}

#[tokio::test]
async fn set_table_tails_tool_sessions_and_status_op_reports() {
    let spawner = Arc::new(ScriptedSpawner {
        calls: Mutex::new(vec![]),
        script: b"\x1b]7501;working\x07".to_vec(),
    });
    let tracker = StatusTracker::new(EventBus::default(), spawner.clone());
    let daemon = Daemon::new(
        Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(|_| {}),
        }),
        Arc::new(FakeSessions {
            table: vec![],
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            surface: Mutex::new(std::collections::HashMap::new()),
            env_var_errors: Mutex::new(vec![]),
            detach_after: Mutex::new(None),
            lists: Mutex::new(0),
        }),
        RegistryActor::start(
            {
                let dir = crate::testutil::unique_dir("status");
                std::fs::create_dir_all(&dir).unwrap();
                let state = dir.join("registry.json");
                std::fs::remove_file(&state).ok();
                state
            },
            EventBus::default(),
        )
        .await,
        ConfigSource {
            config: Config::default(),
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        vec![],
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            crate::testutil::unique_dir("status-hosts").join("hosts.toml"),
            watch::channel(Vec::<String>::new()).0,
        ),
    )
    .with_status_tracker(tracker);

    daemon
        .set_table(vec![
            session("abcd1234-den", 1),
            tool_session("abcd1234-den:vibe"),
        ])
        .await;
    assert_eq!(
        spawner.calls.lock().unwrap().clone(),
        vec!["abcd1234-den:vibe".to_string()],
        "only tool sessions get tails"
    );
    crate::testutil::eventually("tail reports working", || {
        daemon.status.get("abcd1234-den:vibe").as_deref() == Some("working")
    })
    .await;

    let reply = ask(&daemon, Request::Status { session: None }).await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    let statuses = value.as_object().expect("map of statuses");
    assert_eq!(
        statuses.get("abcd1234-den:vibe").and_then(|s| s.as_str()),
        Some("working")
    );

    let reply = ask(
        &daemon,
        Request::Status {
            session: Some("abcd1234-den:vibe".to_string()),
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["status"], "working");

    daemon.set_table(vec![session("abcd1234-den", 1)]).await;
    assert!(
        daemon.status.get("abcd1234-den:vibe").is_none(),
        "status cleared when the tool session leaves the table"
    );

    daemon
        .set_table(vec![
            session("abcd1234-den", 1),
            tool_session("abcd1234-den:vibe"),
        ])
        .await;
    assert!(!spawner.calls.lock().unwrap().is_empty());
    daemon.flush_state().await;
    assert!(
        daemon.status.tail_count() == 0,
        "shutdown tears down status tails"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_host_poll_keeps_the_table_and_reports_the_host() {
    let daemon = remote_daemon(vec![]).await;
    daemon
        .host_poll_ok("testhost", vec![session("abcd1234-den", 1)])
        .await;
    daemon.host_poll_failed("testhost", "connection timed out");
    daemon.host_poll_failed("testhost", "connection timed out");
    assert_eq!(
        daemon
            .table
            .with(|t| t.host_table("testhost").map(Vec::len))
            .await,
        Some(1),
        "sessions survive a failed poll"
    );
    let Reply::Ok(value) = ask(&daemon, Request::DaemonStatus).await else {
        panic!("expected ok");
    };
    let status: DaemonStatusInfo = serde_json::from_value(value).unwrap();
    let host = status
        .hosts
        .iter()
        .find(|h| h.host == "testhost")
        .expect("testhost is reported");
    assert!(!host.reachable);
    assert!(host.last_ok_unix.is_some());
    assert_eq!(host.error.as_deref(), Some("connection timed out"));
    daemon.host_poll_ok("testhost", vec![]).await;
    let Reply::Ok(value) = ask(&daemon, Request::DaemonStatus).await else {
        panic!("expected ok");
    };
    let status: DaemonStatusInfo = serde_json::from_value(value).unwrap();
    assert!(status.hosts[0].reachable);
    assert_eq!(status.hosts[0].error, None);
}

#[tokio::test]
async fn set_host_table_publishes_remote_address_events() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    daemon
        .set_host_table("testhost", vec![session("abcd1234-den", 1)])
        .await;
    daemon
        .set_host_table("testhost", vec![session("abcd1234-den", 2)])
        .await;
    daemon.set_host_table("testhost", vec![]).await;
    let events = daemon.bus.subscribe(Some(0));
    let sessions: Vec<String> = events
        .replay
        .iter()
        .map(|e| match e {
            Event::SessionUpdated { session, .. } | Event::SessionEnded { session, .. } => {
                session.clone()
            }
            _ => "-".to_string(),
        })
        .collect();
    assert_eq!(
        sessions,
        vec![
            "testhost/abcd1234-den".to_string(),
            "testhost/abcd1234-den".to_string(),
            "testhost/abcd1234-den".to_string()
        ]
    );
    assert!(matches!(events.replay[2], Event::SessionEnded { .. }));
}

#[tokio::test]
async fn list_merges_remote_sessions_with_host_tag() {
    let daemon = test_daemon(vec![session("aaaa1111-local", 1)], Box::new(|_| {})).await;
    daemon
        .set_host_table("testhost", vec![session("abcd1234-den", 1)])
        .await;
    let reply = ask(
        &daemon,
        Request::List {
            kind: None,
            host: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok");
    };
    let infos: Vec<SessionInfo> = serde_json::from_value(value).unwrap();
    assert_eq!(infos.len(), 2);
    let remote = infos.iter().find(|i| i.host.is_some()).unwrap();
    assert_eq!(remote.name, "abcd1234-den");
    assert_eq!(remote.host.as_deref(), Some("testhost"));
    let reply = ask(
        &daemon,
        Request::List {
            kind: None,
            host: Some("testhost".to_string()),
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok");
    };
    let only_remote: Vec<SessionInfo> = serde_json::from_value(value).unwrap();
    assert_eq!(only_remote.len(), 1);
}

#[tokio::test]
async fn resolution_local_wins_then_remote_suffix() {
    let daemon = test_daemon(vec![session("aaaa1111-lazygit", 0)], Box::new(|_| {})).await;
    daemon
        .set_host_table("testhost", vec![session("bbbb2222-lazygit", 0)])
        .await;
    let reply = daemon
        .handle(Request::Focus {
            session: "lazygit".to_string(),
        })
        .await;
    let Reply::Ok(value) = reply else {
        panic!("expected local win, got {reply:?}");
    };
    assert_eq!(value["session"], "aaaa1111-lazygit");

    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    daemon
        .set_host_table("testhost", vec![session("bbbb2222-lazygit", 0)])
        .await;
    let reply = daemon
        .handle(Request::Focus {
            session: "lazygit".to_string(),
        })
        .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["session"], "testhost/bbbb2222-lazygit");
}

#[tokio::test]
async fn focus_remote_session_reattaches_here_over_ssh() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    daemon
        .set_host_table("testhost", vec![session("abcd1234-den", 0)])
        .await;
    let reply = ask(
        &daemon,
        Request::Focus {
            session: "testhost/abcd1234-den".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    assert_eq!(argv[0], "ghostty");
    let ssh_idx = argv.iter().position(|a| a == "ssh").unwrap();
    assert_eq!(argv[ssh_idx + 1], "-t", "the tab needs a tty, got {argv:?}");
    assert!(argv.contains(&"testhost".to_string()));
    let command = argv.last().unwrap();
    assert!(
        command.ends_with("attach-session abcd1234-den"),
        "the tab attaches through the host's den, got {command}"
    );
}

#[tokio::test]
async fn kill_remote_sends_ssh_kill_and_registry_drop() {
    let daemon = remote_daemon(vec![]).await;
    daemon
        .set_host_table("testhost", vec![session("abcd1234-den", 1)])
        .await;
    let reply = ask(
        &daemon,
        Request::Kill {
            sessions: vec!["testhost/abcd1234-den".to_string()],
            project: false,
            force: true,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["killed"][0], "testhost/abcd1234-den");
    assert!(daemon.sessions.kills.lock().unwrap().is_empty());
}

#[tokio::test]
async fn ssh_to_registered_host_creates_remote_session_not_local_wrap() {
    let daemon = remote_daemon(vec![]).await;
    let reply = ask(
        &daemon,
        Request::Ssh {
            host: "testhost".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["session"], "testhost/ssh-testhost");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    assert!(argv.contains(&"ssh".to_string()));
    assert!(
        argv.last()
            .unwrap()
            .ends_with("attach-session ssh-testhost"),
        "remote attach command, got {:?}",
        argv.last().unwrap()
    );
    assert!(!argv.iter().any(|a| a == "zmx"), "no local zmx wrap");
}

#[tokio::test]
async fn open_spawns_the_autostart_tool_as_the_windows_first_tab() {
    let dir = "/home/p/x";
    let project = naming::project_name(Path::new(dir));
    let mut config = Config::default();
    config.project.autostart = vec![crate::config::AutostartTool {
        name: "neovim".to_string(),
        cmd: "nvim --listen {runtime}/nvim/{hash}.sock".into(),
    }];
    let daemon = tool_daemon_with_config(vec![], &project, config).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some(dir.to_string()),
            cmd: vec![],
            attach: false,
            mode: None,
            reopen: false,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "one window spawn");
    let argv = &launches[0];
    assert_eq!(argv[0], "ghostty");
    assert_eq!(argv[1], "+new-window");
    let session = format!("{project}:neovim");
    let idx = argv.iter().position(|a| *a == session).unwrap();
    assert!(argv[idx + 1..idx + 4].contains(&"den".to_string()));
    assert!(argv.contains(&"nvim".to_string()), "autostart argv exec");
    assert!(
        argv.iter()
            .any(|a| !a.contains("{runtime}") && a.ends_with(".sock")),
        "hash and runtime substituted: {argv:?}"
    );
    let labels_idx = argv.iter().position(|a| *a == "--labels").unwrap();
    assert!(argv[labels_idx + 1].contains("tool=neovim"));
    assert!(argv[labels_idx + 1].contains(&format!("project={project}")));
}

#[tokio::test]
async fn open_attaches_the_first_member_in_the_callers_terminal() {
    let dir = "/home/p/x";
    let project = naming::project_name(Path::new(dir));
    let tool = format!("{project}:neovim");
    let mut existing = session(&tool, 0);
    existing
        .labels
        .insert("tool".to_string(), "neovim".to_string());
    existing
        .labels
        .insert("project".to_string(), project.clone());
    let daemon = tool_daemon(vec![existing], &project).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some(dir.to_string()),
            cmd: vec![],
            attach: true,
            mode: None,
            reopen: false,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["session"].as_str().unwrap(), tool);
    assert_eq!(value["existing"], true);
    let attach = &value["attach"];
    assert_eq!(attach["session"].as_str().unwrap(), tool);
    assert!(attach["title"].as_str().unwrap().starts_with("den:"));
    let labels = attach["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap_or_default())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(labels.contains("kind=tool"));
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        launches.is_empty(),
        "no window spawn for an in-terminal attach: {launches:?}"
    );
}

fn two_autostart_tools() -> Config {
    let mut config = Config::default();
    config.project.autostart = ["editor", "files"]
        .iter()
        .map(|name| crate::config::AutostartTool {
            name: (*name).to_string(),
            cmd: (*name).into(),
        })
        .collect();
    config
}

#[tokio::test]
async fn restoring_an_empty_project_without_a_directory_is_an_error_not_a_guess() {
    // Without members and without a directory, the autostart placeholders
    // {dir} and {hash} cannot be filled in correctly; the project name must
    // not stand in for the directory.
    let project = naming::project_name(Path::new("/home/p/x"));
    let daemon = tool_daemon_with_config(vec![], &project, two_autostart_tools()).await;
    let result = daemon.restore_project(&project, None).await;
    let Err(error) = result else {
        panic!("expected an error");
    };
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert!(error.message.contains("den open"), "{}", error.message);
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn open_in_a_terminal_hands_back_only_the_first_autostart_tool() {
    let dir = "/home/p/x";
    let project = naming::project_name(Path::new(dir));
    let daemon = tool_daemon_with_config(vec![], &project, two_autostart_tools()).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some(dir.to_string()),
            cmd: vec![],
            attach: true,
            mode: None,
            reopen: false,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(
        value["attach"]["session"].as_str().unwrap(),
        format!("{project}:editor")
    );
    assert!(
        daemon.sessions.launches.lock().unwrap().is_empty(),
        "the client hosts the first tool itself; the others are not started"
    );
}

#[tokio::test]
async fn open_never_hands_a_project_to_another_machine() {
    let daemon = remote_daemon(vec![]).await;
    let name = naming::project_name(Path::new("/home/panda/git/den"));
    daemon
        .set_host_table("testhost", vec![session(&name, 1)])
        .await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("/home/panda/git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: None,
            reopen: false,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(
        value["session"],
        name.as_str(),
        "a local session, not the host's"
    );
    assert_eq!(value["host"], serde_json::Value::Null);
    assert_eq!(value["existing"], false);
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "the local window was opened");
    assert_eq!(launches[0][0], "ghostty");
}

#[tokio::test]
async fn open_rejects_relative_dirs_and_normalizes_absolute_ones() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some(".".to_string()),
            cmd: vec![],
            attach: true,
            mode: None,
            reopen: false,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("relative dir must be refused, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::NotFound);

    let session_of = |reply: Reply| match reply {
        Reply::Ok(value) => value["session"].as_str().unwrap().to_string(),
        Reply::Err(e) => panic!("expected ok, got {e:?}"),
    };
    let open = |dir: &str| Request::Open {
        dir: Some(dir.to_string()),
        cmd: vec![],
        attach: true,
        mode: None,
        reopen: false,
    };
    let plain = session_of(ask(&daemon, open("/home/p/den")).await);
    assert_eq!(plain, naming::project_name(Path::new("/home/p/den")));
    assert_eq!(session_of(ask(&daemon, open("/home/p/den/")).await), plain);
    assert_eq!(session_of(ask(&daemon, open("/home/p/./den")).await), plain);
}

#[tokio::test]
async fn open_with_host_path_creates_remote_project() {
    let command: &'static str =
        Box::leak(crate::ssh::remote_path_command("~/Git/den").into_boxed_str());
    let daemon = remote_daemon(vec![(
        command,
        ok_output("/home/panda/Git/den\n/home/panda\n\nhostbox\n"),
    )])
    .await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("testhost:~/Git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: None,
            reopen: false,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["existing"], false);
    // Named from the host's home, path and machine key, so the host's own
    // dend would choose the same name.
    let expected = naming::project_name_in(
        Path::new("/home/panda/Git/den"),
        Some(Path::new("/home/panda")),
        Some("hostbox"),
    );
    assert_eq!(
        expected,
        naming::project_name_in(
            Path::new("/Users/p/Git/den"),
            Some(Path::new("/Users/p")),
            Some("hostbox")
        )
    );
    assert_ne!(
        expected,
        naming::project_name(Path::new("/home/panda/Git/den")),
        "the local machine must never name a remote project"
    );
    assert_eq!(value["session"], format!("testhost/{expected}"));
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let command = launches[0].last().unwrap();
    assert!(
        command.starts_with("cd /home/panda/Git/den && den open . -- nvim"),
        "the tab lets the host create the project first, got {command}"
    );
    assert!(
        command.ends_with(&format!("attach-session {expected}")),
        "then attaches it through the host's den, got {command}"
    );
}

/// An unregistered host may not be written to, so ssh mode is refused with a
/// typed error that names both ways forward.
#[tokio::test]
async fn open_ssh_mode_on_an_unregistered_host_is_a_typed_error() {
    let daemon = remote_daemon(vec![]).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("other.host:~/Git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: Some(den_protocol::config::HostMode::Ssh),
            reopen: false,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error");
    };
    assert_eq!(error.code, ErrorCode::NotProvisioned);
    assert!(error.message.contains("host add"), "{}", error.message);
    assert!(error.message.contains("--mode mount"), "{}", error.message);
}

/// Without a mode an unregistered host means mount: the error then comes from
/// the mount, not from a refusal.
#[tokio::test]
async fn open_an_unregistered_host_goes_for_the_mount() {
    let daemon = remote_daemon(vec![]).await;
    let reply = ask(
        &daemon,
        Request::Open {
            dir: Some("other.host:~/Git/den".to_string()),
            cmd: vec![],
            attach: false,
            mode: None,
            reopen: false,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::UnreachableHost);
    assert!(
        error.message.contains("home directory") || error.message.contains("sshfs"),
        "{}",
        error.message
    );
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn host_add_provisions_and_registers() {
    let mut responses = host_key_responses(None);
    responses.extend([
        ("loginctl", ok_output("Linger=yes")),
        ("command -v zmx", ok_output("/usr/bin/zmx")),
    ]);
    let daemon = remote_daemon(responses).await;
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "panda@newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["linger"], true);
    assert_eq!(value["zmx_pushed"], false);
    assert_eq!(value["registered"], true);
    assert!(
        daemon
            .host_state
            .hosts
            .read()
            .await
            .contains("panda@newhost.de")
    );
    let saved = crate::hosts::Hosts::load(&daemon.host_state.hosts_file).unwrap();
    assert!(saved.contains("panda@newhost.de"));
}

#[tokio::test]
async fn host_add_refuses_to_overwrite_an_unparsable_hosts_file() {
    let mut responses = host_key_responses(None);
    responses.extend([
        ("loginctl", ok_output("Linger=yes")),
        ("command -v zmx", ok_output("/usr/bin/zmx")),
    ]);
    let daemon = remote_daemon(responses).await;
    std::fs::write(&daemon.host_state.hosts_file, "hosts = [\"keep.me\"").unwrap();
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::Io);
    assert!(error.message.contains("hosts.toml"), "{}", error.message);
    assert_eq!(
        std::fs::read_to_string(&daemon.host_state.hosts_file).unwrap(),
        "hosts = [\"keep.me\""
    );
}

#[tokio::test]
async fn host_add_keeps_hosts_added_to_the_file_since_startup() {
    let mut responses = host_key_responses(None);
    responses.extend([
        ("loginctl", ok_output("Linger=yes")),
        ("command -v zmx", ok_output("/usr/bin/zmx")),
    ]);
    let daemon = remote_daemon(responses).await;
    std::fs::write(&daemon.host_state.hosts_file, "hosts = [\"edited.in\"]").unwrap();
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let saved = crate::hosts::Hosts::load(&daemon.host_state.hosts_file).unwrap();
    assert_eq!(saved.hosts, vec!["edited.in", "newhost.de"]);
}

#[tokio::test]
async fn option_shaped_hosts_never_reach_ssh() {
    let daemon = remote_daemon(vec![]).await;
    for request in [
        Request::Ssh {
            host: "-oProxyCommand=touch /tmp/pwned".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
        Request::HostAdd {
            user_at_host: "-oProxyCommand=touch /tmp/pwned".to_string(),
            fingerprint: None,
            zmx: None,
        },
    ] {
        let Reply::Err(error) = ask(&daemon, request).await else {
            panic!("hostile host accepted");
        };
        assert_eq!(error.code, ErrorCode::InvalidArgument);
    }
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn host_add_lets_a_host_without_zmx_fetch_its_release() {
    let sha = "d".repeat(64);
    let mut responses = host_key_responses(None);
    responses.extend([
        ("sh -c zmx version", ok_output("zmx\t\t1.0.2\n")),
        (")\" version", ok_output("")),
        ("uname -s -m", ok_output("Linux aarch64")),
        (
            "releases/download",
            ok_output(&format!("{sha}\nzmx\t\t1.0.2\n")),
        ),
    ]);
    let daemon = remote_daemon(responses).await;
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["zmx_pushed"], true);
    assert_eq!(value["zmx_version"], "1.0.2");
    assert!(
        value["zmx_note"]
            .as_str()
            .is_some_and(|n| n.starts_with("fetched 1.0.2")),
        "{value}"
    );
}

/// The host is mine even when nothing can be installed there: registration
/// must not fail on a missing capability.
#[tokio::test]
async fn host_add_registers_even_when_zmx_cannot_be_installed() {
    let mut responses = host_key_responses(None);
    responses.extend([
        ("sh -c zmx version", ok_output("zmx\t\t1.0.2\n")),
        (")\" version", ok_output("")),
        ("uname -s -m", fail_output("")),
    ]);
    let daemon = remote_daemon(responses).await;
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["registered"], true);
    assert_eq!(value["zmx_pushed"], false);
    let warnings = value["warnings"].as_array().expect("warnings");
    assert!(
        warnings
            .iter()
            .filter_map(|w| w.as_str())
            .any(|w| w.contains("no zmx release")),
        "{value}"
    );
    assert!(
        daemon
            .host_state
            .hosts
            .read()
            .await
            .contains("panda@newhost.de")
            || daemon.host_state.hosts.read().await.contains("newhost.de")
    );
}

#[tokio::test]
async fn host_add_without_confirmation_returns_scanned_keys_only() {
    let daemon = remote_daemon(host_key_responses(None)).await;
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "panda@newhost.de".to_string(),
            fingerprint: None,
            zmx: None,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("unconfirmed host key must not provision, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::Unconfirmed);
    assert_eq!(
        error.matches,
        vec!["256 SHA256:testkey newhost.de (ED25519)".to_string()]
    );
    assert!(
        !daemon
            .host_state
            .hosts
            .read()
            .await
            .contains("panda@newhost.de")
    );
}

#[tokio::test]
async fn host_add_pins_the_confirmed_key_of_an_unknown_host() {
    let known_hosts = crate::testutil::unique_dir("known-hosts").join("known_hosts");
    let mut responses = host_key_responses(Some(&known_hosts));
    responses.extend([
        ("loginctl", ok_output("Linger=yes")),
        ("command -v zmx", ok_output("/usr/bin/zmx")),
    ]);
    let daemon = remote_daemon(responses).await;
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "panda@newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    assert_eq!(
        std::fs::read_to_string(&known_hosts).unwrap(),
        "newhost.de ssh-ed25519 AAAAkey\n"
    );
}

#[tokio::test]
async fn host_add_accepts_a_host_whose_ssh_config_discards_known_hosts() {
    // `UserKnownHostsFile /dev/null`: nothing to pin, nothing to fail on.
    let mut responses = host_key_responses(Some(Path::new("/dev/null")));
    responses.extend([
        ("loginctl", ok_output("Linger=yes")),
        ("command -v zmx", ok_output("/usr/bin/zmx")),
    ]);
    let daemon = remote_daemon(responses).await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "panda@newhost.de".to_string(),
            fingerprint: Some(TEST_FP.to_string()),
            zmx: None,
        },
    )
    .await
    else {
        panic!("host-add failed");
    };
    assert_eq!(value["registered"], true);
    let warnings = value["warnings"].to_string();
    assert!(warnings.contains("/dev/null"), "{warnings}");
    assert!(
        daemon
            .host_state
            .hosts
            .read()
            .await
            .contains("panda@newhost.de")
    );
}

#[tokio::test]
async fn host_add_refuses_fingerprint_mismatch() {
    let daemon = remote_daemon(host_key_responses(None)).await;
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "newhost.de".to_string(),
            fingerprint: Some("SHA256:totallydifferent".to_string()),
            zmx: None,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error");
    };
    assert_eq!(error.code, ErrorCode::NotProvisioned);
    assert!(error.message.contains("do not match"));
    assert!(!daemon.host_state.hosts.read().await.contains("newhost.de"));
}

#[tokio::test]
async fn host_add_unreachable_host_is_exit_two() {
    struct UnreachableRunner;
    #[async_trait]
    impl CommandRunner for UnreachableRunner {
        async fn run(
            &self,
            _argv: &[String],
            _stdin: Option<Vec<u8>>,
        ) -> Result<std::process::Output, String> {
            Ok(fail_output("ssh: connect to host: No route to host"))
        }
    }
    let dir = crate::testutil::unique_dir("remote");
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("registry2.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, EventBus::default()).await;
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon: Arc<Daemon<FakeSessions>> = Arc::new(Daemon::new(
        Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(|_| {}),
        }),
        Arc::new(FakeSessions {
            table: vec![],
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            surface: Mutex::new(std::collections::HashMap::new()),
            env_var_errors: Mutex::new(vec![]),
            detach_after: Mutex::new(None),
            lists: Mutex::new(0),
        }),
        registry,
        ConfigSource {
            config: Config::default(),
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        vec![],
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(UnreachableRunner)),
            RwLock::new(Hosts::default()),
            dir.join("hosts2.toml"),
            host_tx,
        ),
    ));
    let reply = ask(
        &daemon,
        Request::HostAdd {
            user_at_host: "dead.host".to_string(),
            fingerprint: None,
            zmx: None,
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error");
    };
    assert_eq!(error.code, ErrorCode::UnreachableHost);
    assert_eq!(error.exit_code(), 2);
}

#[tokio::test]
async fn send_and_capture_dispatch_to_remote() {
    let daemon = remote_daemon(vec![("--vt --screen", ok_output("remote screen dump"))]).await;
    daemon
        .set_host_table("testhost", vec![session("abcd1234-den", 1)])
        .await;
    let reply = ask(
        &daemon,
        Request::Send {
            session: "testhost/abcd1234-den".to_string(),
            text: Some("run the tests".to_string()),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let reply = ask(
        &daemon,
        Request::Capture {
            session: "testhost/abcd1234-den".to_string(),
            screen: true,
            format: CaptureFormat::Vt,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok");
    };
    assert_eq!(value["capture"], "remote screen dump");
}

#[tokio::test]
async fn list_returns_merged_table() {
    let daemon = test_daemon(vec![session("abcd1234-den", 2)], Box::new(|_| {})).await;
    let reply = ask(
        &daemon,
        Request::List {
            kind: None,
            host: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok");
    };
    let infos: Vec<SessionInfo> = serde_json::from_value(value).unwrap();
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].name, "abcd1234-den");
    assert!(infos[0].attached);
}

#[tokio::test]
async fn focus_on_live_window_focuses_via_coupler_and_verifies() {
    let dir = crate::testutil::unique_dir("focus");
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("registry.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, EventBus::default()).await;
    let reg_for_cb = registry.clone();
    let coupler = Arc::new(FakeCoupler {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus: Box::new(move |id| {
            let reg = reg_for_cb.clone();
            tokio::spawn(async move {
                reg.wm_event(WmEvent::FocusChanged { id: Some(id) }).await;
            });
        }),
    });
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(Daemon::new(
        coupler.clone(),
        Arc::new(FakeSessions {
            table: vec![session("abcd1234-den", 1)],
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            surface: Mutex::new(std::collections::HashMap::new()),
            env_var_errors: Mutex::new(vec![]),
            detach_after: Mutex::new(None),
            lists: Mutex::new(0),
        }),
        registry,
        ConfigSource {
            config: Config::default(),
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        vec![session("abcd1234-den", 1)],
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            crate::testutil::unique_dir("focus-hosts").join("hosts.toml"),
            host_tx,
        ),
    ));

    let token = daemon.registry.launch("abcd1234-den").await.unwrap();
    let title = crate::token::title_for(&token, "den");
    daemon
        .registry
        .wm_event(WmEvent::Opened(crate::registry::Window {
            id: WindowId(42),
            title,
            app_id: None,
            workspace: None,
            focused: false,
        }))
        .await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: "abcd1234-den".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)));
    let focused = coupler.focused.lock().unwrap();
    assert_eq!(*focused, vec![WindowId(42)]);
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(launches.is_empty(), "live window must not spawn a new one");
}

#[tokio::test]
async fn silent_noop_focus_action_is_a_typed_error_not_a_respawn() {
    let daemon = test_daemon(vec![session("abcd1234-den", 1)], Box::new(|_| {})).await;
    let token = daemon.registry.launch("abcd1234-den").await.unwrap();
    let title = crate::token::title_for(&token, "den");
    daemon
        .registry
        .wm_event(WmEvent::Opened(crate::registry::Window {
            id: WindowId(7),
            title,
            app_id: None,
            workspace: None,
            focused: false,
        }))
        .await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: "abcd1234-den".to_string(),
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error");
    };
    assert_eq!(error.code, ErrorCode::FocusUnverified);
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(launches.is_empty(), "live window must not be duplicated");
}

#[tokio::test]
async fn focus_verification_falls_back_to_compositor_snapshot() {
    let dir = crate::testutil::unique_dir("snap");
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("registry.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, EventBus::default()).await;
    let coupler = Arc::new(FakeCoupler {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![crate::registry::Window {
            id: WindowId(7),
            title: String::new(),
            app_id: None,
            workspace: None,
            focused: true,
        }]),
        on_focus: Box::new(|_| {}),
    });
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(Daemon::new(
        coupler.clone(),
        Arc::new(FakeSessions {
            table: vec![session("abcd1234-den", 1)],
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            surface: Mutex::new(std::collections::HashMap::new()),
            env_var_errors: Mutex::new(vec![]),
            detach_after: Mutex::new(None),
            lists: Mutex::new(0),
        }),
        registry,
        ConfigSource {
            config: Config::default(),
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        vec![session("abcd1234-den", 1)],
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            crate::testutil::unique_dir("snap-hosts").join("hosts.toml"),
            host_tx,
        ),
    ));
    let token = daemon.registry.launch("abcd1234-den").await.unwrap();
    let title = crate::token::title_for(&token, "den");
    daemon
        .registry
        .wm_event(WmEvent::Opened(crate::registry::Window {
            id: WindowId(7),
            title,
            app_id: None,
            workspace: None,
            focused: false,
        }))
        .await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: "abcd1234-den".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    assert_eq!(*coupler.focused.lock().unwrap(), vec![WindowId(7)]);
}

#[tokio::test]
async fn focus_with_no_window_reopens_via_ghostty() {
    let daemon = test_daemon(vec![session("abcd1234-den", 0)], Box::new(|_| {})).await;
    let reply = ask(
        &daemon,
        Request::Focus {
            session: "abcd1234-den".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)));
    let sessions = daemon.sessions.clone();
    let launches = sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0][0], "ghostty");
    assert_eq!(launches[0][1], "+new-window");
    assert!(!launches[0].iter().any(|a| a.starts_with("--title")));
    assert_eq!(launches[0][2], "-e");
    assert_eq!(launches[0][3], "env");
    assert!(launches[0][4].starts_with("DEN_TITLE=den:"));
    // The token is for dend; the tab shows the plain title once it is placed.
    assert_eq!(launches[0][5], "DEN_TITLE_CLEAN=den");
    // The tool process learns its own identity (survives a restarted editor).
    assert_eq!(launches[0][6], "DEN_SESSION=abcd1234-den");
    assert_eq!(launches[0][7], "DEN_PROJECT=abcd1234-den");
    assert_eq!(launches[0][8], "DEN_KIND=tool");
    assert!(
        launches[0][9].starts_with("ZMX_TRACK_ENV=")
            && launches[0][9].contains("GHOSTTY_SURFACE_ID"),
        "the tab process must carry the track list: {}",
        launches[0][9]
    );
    assert_eq!(launches[0][10], "den");
    assert_eq!(launches[0][11], "gate");
    assert_eq!(launches[0][13], "zmx");
    assert_eq!(launches[0][15], "abcd1234-den");
}

#[tokio::test]
async fn ambiguous_suffix_is_exit_three_error_with_matches() {
    let daemon = test_daemon(
        vec![
            session("aaaa1111-lazygit", 0),
            session("bbbb2222-lazygit", 0),
        ],
        Box::new(|_| {}),
    )
    .await;
    let reply = ask(
        &daemon,
        Request::Focus {
            session: "lazygit".to_string(),
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error");
    };
    assert_eq!(error.code, ErrorCode::Ambiguous);
    assert_eq!(error.matches.len(), 2);
    assert!(error.message.contains("aaaa1111-lazygit"));
    assert!(error.message.contains("bbbb2222-lazygit"));
}

#[tokio::test]
async fn ssh_creates_session_with_labels_and_env() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let reply = ask(
        &daemon,
        Request::Ssh {
            host: "pandale.de".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)));
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    assert!(argv.contains(&"zmx".to_string()));
    assert!(argv.contains(&"attach".to_string()));
    assert!(argv.contains(&"--labels".to_string()));
    let labels_idx = argv.iter().position(|a| a == "--labels").unwrap();
    assert!(argv[labels_idx + 1].starts_with("kind=ssh"));
    assert!(argv.contains(&"ssh-pandale.de".to_string()));
}

#[tokio::test]
async fn kill_resolves_and_kills() {
    let daemon = test_daemon(vec![session("abcd1234-den", 1)], Box::new(|_| {})).await;
    let reply = ask(
        &daemon,
        Request::Kill {
            sessions: vec!["abcd1234-den".to_string()],
            project: false,
            force: true,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)));
    let killed = daemon.sessions.kills.lock().unwrap();
    assert_eq!(*killed, vec!["abcd1234-den".to_string()]);
}

#[tokio::test]
async fn kill_project_expands_to_tools() {
    let daemon = test_daemon(
        vec![
            session("abcd1234-den", 1),
            session("abcd1234-den:vibe", 1),
            session("ffff9999-other", 0),
        ],
        Box::new(|_| {}),
    )
    .await;
    let reply = ask(
        &daemon,
        Request::Kill {
            sessions: vec!["abcd1234-den".to_string()],
            project: true,
            force: true,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)));
    let killed = daemon.sessions.kills.lock().unwrap();
    assert_eq!(
        *killed,
        vec!["abcd1234-den".to_string(), "abcd1234-den:vibe".to_string()]
    );
}

#[tokio::test]
async fn kill_project_of_tool_only_project_drops_its_window_entry() {
    // Autostart projects have tool tabs only: no zmx session named after
    // the project, but a registry entry for its window.
    let daemon = test_daemon(
        vec![
            session("abcd1234-den:neovim", 1),
            session("abcd1234-den:shell", 1),
        ],
        Box::new(|_| {}),
    )
    .await;
    daemon.registry.launch("abcd1234-den").await.unwrap();
    assert_eq!(daemon.registry.count().await, 1);
    let reply = ask(
        &daemon,
        Request::Kill {
            sessions: vec!["abcd1234-den".to_string()],
            project: true,
            force: true,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    assert_eq!(
        *daemon.sessions.kills.lock().unwrap(),
        vec![
            "abcd1234-den:neovim".to_string(),
            "abcd1234-den:shell".to_string()
        ]
    );
    assert_eq!(daemon.registry.count().await, 0, "no stale window entry");
}

#[tokio::test]
async fn list_projects_of_a_host_includes_projects_that_are_only_tools() {
    let daemon = remote_daemon(vec![]).await;
    daemon
        .set_host_table(
            "testhost",
            vec![
                host_tool("abcd1234-den:neovim", "abcd1234-den", 10),
                host_tool("abcd1234-den:shell", "abcd1234-den", 12),
            ],
        )
        .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::List {
            kind: Some("project".to_string()),
            host: Some("testhost".to_string()),
        },
    )
    .await
    else {
        panic!("list failed");
    };
    let projects = value.as_array().unwrap();
    assert_eq!(projects.len(), 1, "{value}");
    assert_eq!(projects[0]["name"], "abcd1234-den");
    assert_eq!(projects[0]["host"], "testhost");
    assert_eq!(projects[0]["kind"], "project");
    assert_eq!(projects[0]["created"], 10, "the oldest member's age");
}

/// A tool session with `clients` open, labeled like zmx labels it.
fn tool_with_clients(name: &str, project: &str, created: u64, clients: u32) -> ZmxSession {
    let mut s = host_tool(name, project, created);
    s.clients = clients;
    s
}

#[tokio::test]
async fn list_reports_a_project_attached_when_one_of_its_tabs_is() {
    // The project's own session has no client while only a tool tab is on
    // screen; a client that shows the project would read that as "detached".
    let daemon = remote_daemon(vec![]).await;
    daemon
        .set_host_table(
            "testhost",
            vec![
                host_session("abcd1234-den", 10, 0),
                tool_with_clients("abcd1234-den:neovim", "abcd1234-den", 11, 1),
            ],
        )
        .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::List {
            kind: Some("project".to_string()),
            host: Some("testhost".to_string()),
        },
    )
    .await
    else {
        panic!("list failed");
    };
    assert_eq!(value.as_array().unwrap().len(), 1, "{value}");
    assert_eq!(value[0]["attached"], true, "{value}");
}

#[tokio::test]
async fn list_reports_a_local_project_attached_when_one_of_its_tabs_is() {
    let project = "abcd1234-den";
    let daemon = test_daemon(
        vec![
            session(project, 0),
            tool_with_clients("abcd1234-den:neovim", project, 11, 1),
        ],
        Box::new(|_| {}),
    )
    .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::List {
            kind: Some("project".to_string()),
            host: None,
        },
    )
    .await
    else {
        panic!("list failed");
    };
    let projects: Vec<&serde_json::Value> = value
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["name"] == project)
        .collect();
    assert_eq!(projects.len(), 1, "{value}");
    assert_eq!(projects[0]["attached"], true, "{value}");
}

#[tokio::test]
async fn list_projects_of_a_host_does_not_repeat_one_that_has_a_session() {
    let daemon = remote_daemon(vec![]).await;
    daemon
        .set_host_table(
            "testhost",
            vec![
                host_session("abcd1234-den", 10, 1),
                host_tool("abcd1234-den:yazi", "abcd1234-den", 11),
            ],
        )
        .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::List {
            kind: Some("project".to_string()),
            host: Some("testhost".to_string()),
        },
    )
    .await
    else {
        panic!("list failed");
    };
    assert_eq!(value.as_array().unwrap().len(), 1, "{value}");
}

#[tokio::test]
async fn kill_project_of_a_remote_project_that_is_only_tools() {
    let daemon = remote_daemon(vec![]).await;
    daemon
        .set_host_table(
            "testhost",
            vec![
                host_tool("abcd1234-den:neovim", "abcd1234-den", 10),
                host_tool("abcd1234-den:shell", "abcd1234-den", 11),
            ],
        )
        .await;
    let reply = ask(
        &daemon,
        Request::Kill {
            sessions: vec!["testhost/abcd1234-den".to_string()],
            project: true,
            force: true,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(
        value["killed"],
        serde_json::json!([
            "testhost/abcd1234-den:neovim",
            "testhost/abcd1234-den:shell"
        ])
    );
    assert!(
        daemon.sessions.kills.lock().unwrap().is_empty(),
        "killed on the host, not here"
    );
}

#[tokio::test]
async fn focus_opens_a_remote_project_that_is_only_tools() {
    let daemon = remote_daemon(vec![("ping --json", ok_output(&ping_json(true)))]).await;
    daemon
        .set_host_table(
            "testhost",
            vec![host_tool("abcd1234-den:neovim", "abcd1234-den", 10)],
        )
        .await;
    let reply = ask(
        &daemon,
        Request::Focus {
            session: "testhost/abcd1234-den".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    assert!(
        !daemon.sessions.launches.lock().unwrap().is_empty(),
        "the project's tabs open here"
    );
}

async fn tool_daemon(table: Vec<ZmxSession>, surface_of: &str) -> Arc<Daemon<FakeSessions>> {
    tool_daemon_with_config(table, surface_of, Config::default()).await
}

async fn tool_daemon_with_config(
    table: Vec<ZmxSession>,
    surface_of: &str,
    config: Config,
) -> Arc<Daemon<FakeSessions>> {
    let dir = crate::testutil::unique_dir("tool");
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("registry.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, EventBus::default()).await;
    let registry_cb = registry.clone();
    let coupler = Arc::new(FakeCoupler {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus: Box::new(move |id| {
            let reg = registry_cb.clone();
            tokio::spawn(async move {
                reg.wm_event(WmEvent::FocusChanged { id: Some(id) }).await;
            });
        }),
    });
    let sessions = Arc::new(FakeSessions {
        table: table.clone(),
        launches: Mutex::new(vec![]),
        launch_envs: Mutex::new(vec![]),
        kills: Mutex::new(vec![]),
        surface: Mutex::new(
            [(surface_of.to_string(), "0x1234".to_string())]
                .into_iter()
                .collect(),
        ),
        env_var_errors: Mutex::new(vec![]),
        detach_after: Mutex::new(None),
        lists: Mutex::new(0),
    });
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let dir2 = crate::testutil::unique_dir("tool-hosts");
    std::fs::create_dir_all(&dir2).unwrap();
    Arc::new(Daemon::new(
        coupler,
        sessions,
        registry,
        ConfigSource {
            config,
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        table,
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            dir2.join("hosts.toml"),
            host_tx,
        ),
    ))
}

#[tokio::test]
async fn tool_shell_execs_the_users_shell_not_the_literal_name() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "shell".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    let argv = &launches[0];
    let attach_idx = argv.iter().position(|a| a == "attach").unwrap();
    let expected = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
    let name_idx = argv
        .iter()
        .position(|a| *a == format!("{project}:shell"))
        .unwrap();
    assert_eq!(
        &argv[name_idx + 1..name_idx + 4],
        &["den".to_string(), "gate".to_string(), "--".to_string()],
        "the gate wraps session commands"
    );
    assert_eq!(
        argv[name_idx + 4],
        expected,
        "shell tool must exec $SHELL, not the literal name"
    );
    assert!(attach_idx < name_idx);
}

struct HeldSpawner {
    calls: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl crate::status::TailSpawner for HeldSpawner {
    async fn spawn(&self, session: &str) -> Option<Pin<Box<dyn AsyncRead + Send>>> {
        self.calls.lock().unwrap().push(session.to_string());
        struct Held;
        impl AsyncRead for Held {
            fn poll_read(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                _buf: &mut tokio::io::ReadBuf<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Pending
            }
        }
        Some(Box::pin(Held))
    }
}

async fn tailed_daemon(
    table: Vec<ZmxSession>,
    surface_of: &str,
) -> (Arc<Daemon<FakeSessions>>, Arc<HeldSpawner>) {
    let sdir = crate::testutil::unique_dir("tail");
    std::fs::create_dir_all(&sdir).unwrap();
    let state = sdir.join("registry.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, EventBus::default()).await;
    let spawner = Arc::new(HeldSpawner {
        calls: Mutex::new(vec![]),
    });
    let tracker = StatusTracker::new(EventBus::default(), spawner.clone());
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(
        Daemon::new(
            Arc::new(FakeCoupler {
                focused: Mutex::new(vec![]),
                snap: Mutex::new(vec![]),
                on_focus: Box::new(|_| {}),
            }),
            Arc::new(FakeSessions {
                table: table.clone(),
                launches: Mutex::new(vec![]),
                launch_envs: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                surface: Mutex::new(
                    [(surface_of.to_string(), "0x1234".to_string())]
                        .into_iter()
                        .collect(),
                ),
                env_var_errors: Mutex::new(vec![]),
                detach_after: Mutex::new(None),
                lists: Mutex::new(0),
            }),
            registry,
            ConfigSource {
                config: Config::default(),
                path: crate::testutil::unique_dir("config").join("den.toml"),
            },
            table.clone(),
            EventBus::default(),
            HostRegistry::new(
                SshTransport::with_runner(Arc::new(FakeRunner)),
                RwLock::new(Hosts::default()),
                sdir.join("hosts.toml"),
                host_tx,
            ),
        )
        .with_status_tracker(tracker),
    );
    (daemon, spawner)
}

fn mount_session(name: &str, host: &str) -> ZmxSession {
    let mut session = session(name, 0);
    session.labels = BTreeMap::from([
        ("kind".to_string(), "project".to_string()),
        ("mode".to_string(), "mount".to_string()),
        ("host".to_string(), host.to_string()),
    ]);
    session
}

/// A mount session runs here but belongs to the host, so `host/name` finds it
/// even though the host was never registered.
#[tokio::test]
async fn a_mount_session_is_addressed_by_its_host() {
    let daemon = test_daemon(
        vec![mount_session("abcd1234-proj", "fremd.example")],
        Box::new(|_| {}),
    )
    .await;
    for address in ["fremd.example/abcd1234-proj", "fremd.example/proj"] {
        let reply = ask(
            &daemon,
            Request::Focus {
                session: address.to_string(),
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "{address}: {reply:?}");
    }
}

#[tokio::test]
async fn an_unknown_mount_project_names_the_unregistered_host() {
    let daemon = test_daemon(
        vec![mount_session("abcd1234-proj", "fremd.example")],
        Box::new(|_| {}),
    )
    .await;
    let Reply::Err(error) = ask(
        &daemon,
        Request::Focus {
            session: "fremd.example/otherproj".to_string(),
        },
    )
    .await
    else {
        panic!("expected an error");
    };
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(
        error.message.contains("not registered"),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn a_filesystem_path_is_not_read_as_a_host_address() {
    let daemon = test_daemon(
        vec![mount_session("abcd1234-proj", "fremd.example")],
        Box::new(|_| {}),
    )
    .await;
    for wanted in ["/tmp/d1x", "/tmp/d1x/sub"] {
        let Reply::Err(error) = ask(
            &daemon,
            Request::Focus {
                session: wanted.to_string(),
            },
        )
        .await
        else {
            panic!("expected an error for {wanted}");
        };
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(error.message, format!("no session matches {wanted}"));
    }
}

#[tokio::test]
async fn resolve_refreshes_the_table_when_the_session_is_unknown() {
    let sdir = crate::testutil::unique_dir("resolve");
    std::fs::create_dir_all(&sdir).unwrap();
    let state = sdir.join("registry.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, EventBus::default()).await;
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(Daemon::new(
        Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(|_| {}),
        }),
        Arc::new(FakeSessions {
            table: vec![session("abcd1234-den", 0)],
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            surface: Mutex::new(std::collections::HashMap::new()),
            env_var_errors: Mutex::new(vec![]),
            detach_after: Mutex::new(None),
            lists: Mutex::new(0),
        }),
        registry,
        ConfigSource {
            config: Config::default(),
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        vec![],
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            sdir.join("hosts.toml"),
            host_tx,
        ),
    ));
    let reply = ask(
        &daemon,
        Request::Focus {
            session: "abcd1234-den".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "reattach after the refresh");
    assert_eq!(launches[0][0], "ghostty");
}

#[tokio::test]
async fn focus_tailed_but_detached_tool_reattaches_as_a_tab() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:shell");
    let table = vec![session(&project, 1), session(&tool, 1)];
    let (daemon, spawner) = tailed_daemon(table, &project).await;
    // The first listing spawns the tail; the next one sees it as the
    // tool's only client.
    for _ in 0..2 {
        daemon
            .set_table(vec![session(&project, 1), session(&tool, 1)])
            .await;
    }
    assert!(
        spawner.calls.lock().unwrap().contains(&tool),
        "tail spawned for the tool"
    );
    let reply = ask(
        &daemon,
        Request::Focus {
            session: tool.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "reattach launch");
    assert_eq!(
        launches[0][1], "+new-tab",
        "a tail-only client is not a live tab - must reattach"
    );
}

#[tokio::test]
async fn list_marks_tail_only_tool_sessions_detached() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:shell");
    let table = vec![session(&project, 1), session(&tool, 1)];
    let (daemon, _) = tailed_daemon(table, &project).await;
    for _ in 0..2 {
        daemon
            .set_table(vec![session(&project, 1), session(&tool, 1)])
            .await;
    }
    let reply = ask(
        &daemon,
        Request::List {
            kind: None,
            host: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    let infos: Vec<SessionInfo> = serde_json::from_value(value).unwrap();
    let tool_info = infos.iter().find(|i| i.name == tool).unwrap();
    assert!(
        !tool_info.attached,
        "clients=1 with dend's own tail must read as detached"
    );
}

#[tokio::test]
async fn focus_attached_tool_focuses_the_project_window_not_a_new_window() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:shell");
    let table = vec![session(&project, 1), session(&tool, 2)];
    let sdir = crate::testutil::unique_dir("tool-focus");
    std::fs::create_dir_all(&sdir).unwrap();
    let state = sdir.join("registry.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, EventBus::default()).await;
    let reg_for_cb = registry.clone();
    let coupler = Arc::new(FakeCoupler {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus: Box::new(move |id| {
            let reg = reg_for_cb.clone();
            tokio::spawn(async move {
                reg.wm_event(WmEvent::FocusChanged { id: Some(id) }).await;
            });
        }),
    });
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(Daemon::new(
        coupler.clone(),
        Arc::new(FakeSessions {
            table: table.clone(),
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            surface: Mutex::new(std::collections::HashMap::new()),
            env_var_errors: Mutex::new(vec![]),
            detach_after: Mutex::new(None),
            lists: Mutex::new(0),
        }),
        registry.clone(),
        ConfigSource {
            config: Config::default(),
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        table,
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            sdir.join("hosts.toml"),
            host_tx,
        ),
    ));
    let token = daemon.registry.launch(&project).await.unwrap();
    let title = crate::token::title_for(&token, "proj");
    daemon
        .registry
        .wm_event(WmEvent::Opened(crate::registry::Window {
            id: WindowId(42),
            title,
            app_id: None,
            workspace: None,
            focused: false,
        }))
        .await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: tool.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let focused = coupler.focused.lock().unwrap();
    assert_eq!(*focused, vec![WindowId(42)], "project window focused");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        launches.is_empty(),
        "attached tool must not spawn a new window"
    );
}

#[tokio::test]
async fn focus_detached_tool_reattaches_as_a_tab_not_a_window() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:shell");
    let daemon = tool_daemon(vec![session(&project, 1), session(&tool, 0)], &project).await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: tool.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "one reattach launch");
    let argv = &launches[0];
    assert_eq!(argv[0], "ghostty");
    assert_eq!(argv[1], "+new-tab", "reattach lands as a tab");
    assert!(argv.contains(&tool), "attach target");
}

#[tokio::test]
async fn a_focus_on_an_attached_tool_presents_its_project_not_a_new_tab() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:shell");
    let daemon = tool_daemon(vec![session(&project, 1), session(&tool, 1)], &project).await;
    let reply = ask(
        &daemon,
        Request::Focus {
            session: tool.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert_eq!(launches[0][0], "gdbus");
    assert!(
        launches[0].iter().any(|a| a.contains("0x1234")),
        "the project's own surface: {launches:?}"
    );
    assert!(!launches[0].contains(&tool), "{launches:?}");
}

#[tokio::test]
async fn tool_retries_through_transient_surface_env_not_found() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    daemon
        .sessions
        .env_var_errors
        .lock()
        .unwrap()
        .push("error: environment variable not found\n".to_string());
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "tab launch happens after the retry");
}

#[tokio::test]
async fn tool_restarts_when_the_argv_hash_changes() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:jitui-local");
    let mut stale = session(&tool, 1);
    stale.args = "00000000".to_string();
    let daemon = tool_daemon(vec![session(&project, 1), stale], &project).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "jitui-local".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec!["/home/p/dev/jitui".to_string()],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let kills = daemon.sessions.kills.lock().unwrap();
    assert_eq!(*kills, vec![tool.clone()], "stale-args session restarted");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    let labels_idx = argv.iter().position(|a| a == "--labels").unwrap();
    assert!(
        argv[labels_idx + 1].contains(&format!(
            "args={}",
            naming::argv_hash(&["/home/p/dev/jitui".to_string()])
        )),
        "creation pins the args hash: {}",
        argv[labels_idx + 1]
    );
}

#[tokio::test]
async fn tool_with_matching_argv_hash_is_presented_not_restarted() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:jitui");
    let mut existing = session(&tool, 1);
    existing.args = naming::argv_hash(&["jitui".to_string()]);
    let daemon = tool_daemon(vec![session(&project, 1), existing], &project).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "jitui".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec!["jitui".to_string()],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let kills = daemon.sessions.kills.lock().unwrap();
    assert!(kills.is_empty(), "same argv must not restart: {kills:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        !launches
            .iter()
            .any(|argv| argv.contains(&"+new-tab".to_string())),
        "attached tool is presented, not reattached as a new tab"
    );
}

#[tokio::test]
async fn tool_refreshes_the_stale_table_before_creating() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:lazygit");
    let mut existing = session(&tool, 1);
    existing.args = naming::argv_hash(&["lazygit".to_string()]);
    let daemon = tool_daemon(vec![session(&project, 1), existing], &project).await;
    daemon.table.retain_local(|s| s.name != tool).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec!["lazygit".to_string()],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let kills = daemon.sessions.kills.lock().unwrap();
    assert!(
        kills.is_empty(),
        "a session alive in zmx must not be killed or duplicated: {kills:?}"
    );
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        !launches
            .iter()
            .any(|argv| argv.contains(&"ghostty".to_string())),
        "an attached live session is focused, not respawned: {launches:?}"
    );
}

#[tokio::test]
async fn tool_create_in_flight_is_not_duplicated() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:lazygit");
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    let _marked = daemon
        .tab_launcher
        .tabs_in_flight(&tool)
        .expect("nothing marks it yet");
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec!["lazygit".to_string()],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        launches.is_empty(),
        "a create already in flight must not spawn a second tab: {launches:?}"
    );
}

#[tokio::test]
async fn a_dropped_tool_request_does_not_leave_its_tab_marked() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    let request = || Request::Tool {
        name: "lazygit".to_string(),
        dir: Some(dir.to_string()),
        project: None,
        argv: vec!["lazygit".to_string()],
        env: vec![],
    };

    // Tab launches are serialized: holding that lock parks the request after
    // it marked the tab, and the timeout drops it like a client that hung up.
    let stalled = daemon.tab_launcher.slot().await;
    let dropped = tokio::time::timeout(
        std::time::Duration::from_millis(100),
        ask(&daemon, request()),
    )
    .await;
    assert!(
        dropped.is_err(),
        "the launch is parked behind the held lock"
    );
    drop(stalled);

    let reply = ask(&daemon, request()).await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    assert_eq!(
        daemon.sessions.launches.lock().unwrap().len(),
        1,
        "a request dropped mid-flight must not answer a later one as already created"
    );
}

#[tokio::test]
async fn tool_env_reaches_the_created_session() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "jitui".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec!["jitui".to_string()],
            env: vec!["NVIM=/run/user/1000/nvim/abcd.sock".to_string()],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    let env_idx = argv.iter().position(|a| a == "env").expect("env wrapper");
    let c_idx = argv
        .iter()
        .position(|a| a == "-C")
        .expect("cwd wrapper: ghostty tabs do not inherit the CLI cwd");
    assert_eq!(argv[c_idx + 1], dir);
    assert!(argv.contains(&"NVIM=/run/user/1000/nvim/abcd.sock".to_string()));
    let zmx_idx = argv.iter().position(|a| a == "zmx").expect("zmx after env");
    assert!(
        env_idx < zmx_idx,
        "env vars travel inside the tab command line, not the spawning process"
    );
}

#[tokio::test]
async fn tool_tab_title_respects_the_keep_mode() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let mut config = Config::default();
    config.tab_title.mode = crate::config::TabTitleMode::Keep;
    let daemon = tool_daemon_with_config(vec![session(&project, 1)], &project, config).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        !launches[0].iter().any(|a| a.starts_with("--title")),
        "keep mode must not pin a tab title"
    );
}

#[tokio::test]
async fn tool_tab_title_uses_the_icon_map() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let mut config = Config::default();
    config.tab_title.mode = crate::config::TabTitleMode::Icon;
    config
        .tab_title
        .icons
        .insert("lazygit".to_string(), "\u{e70b}".to_string());
    let daemon = tool_daemon_with_config(vec![session(&project, 1)], &project, config).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert!(
        launches[0]
            .iter()
            .any(|a| *a == "--title=\u{e70b}  lazygit"),
        "icon mode prefixes the mapped glyph"
    );
}

#[tokio::test]
async fn tool_with_explicit_argv_execs_it() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "scooter".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec![
                "scooter".to_string(),
                "--hidden".to_string(),
                "--files-to-exclude=build/**".to_string(),
            ],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    let name_idx = argv
        .iter()
        .position(|a| *a == format!("{project}:scooter"))
        .unwrap();
    assert_eq!(argv[name_idx + 1], "den", "gate wraps exec argv");
    assert_eq!(argv[name_idx + 3], "--", "gate separator");
    assert_eq!(argv[name_idx + 4], "scooter", "exec argv[0]");
    assert_eq!(argv[name_idx + 5], "--hidden", "exec argv[1]");
    assert!(
        argv.contains(&"--files-to-exclude=build/**".to_string()),
        "exec argv[2]"
    );
}

#[tokio::test]
async fn a_tool_without_a_name_is_refused() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    for name in ["", "   "] {
        let Reply::Err(error) = ask(
            &daemon,
            Request::Tool {
                name: name.to_string(),
                dir: Some(dir.to_string()),
                project: None,
                argv: vec![],
                env: vec![],
            },
        )
        .await
        else {
            panic!("expected an error for {name:?}");
        };
        assert_eq!(error.code, ErrorCode::InvalidArgument, "{name:?}");
        assert!(error.message.contains("needs a name"), "{}", error.message);
    }
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn focus_attached_tool_presents_its_tab() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let tool = format!("{project}:shell");
    let table = vec![session(&project, 1), session(&tool, 2)];
    let sdir = crate::testutil::unique_dir("present");
    std::fs::create_dir_all(&sdir).unwrap();
    let state = sdir.join("registry.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, EventBus::default()).await;
    let reg_for_cb = registry.clone();
    let coupler = Arc::new(FakeCoupler {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus: Box::new(move |id| {
            let reg = reg_for_cb.clone();
            tokio::spawn(async move {
                reg.wm_event(WmEvent::FocusChanged { id: Some(id) }).await;
            });
        }),
    });
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let mut surfaces = std::collections::HashMap::new();
    surfaces.insert(project.clone(), "0x1234".to_string());
    surfaces.insert(tool.clone(), "0xabcd".to_string());
    let daemon = Arc::new(Daemon::new(
        coupler,
        Arc::new(FakeSessions {
            table: table.clone(),
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            surface: Mutex::new(surfaces),
            env_var_errors: Mutex::new(vec![]),
            detach_after: Mutex::new(None),
            lists: Mutex::new(0),
        }),
        registry,
        ConfigSource {
            config: Config::default(),
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        table,
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            sdir.join("hosts.toml"),
            host_tx,
        ),
    ));
    let token = daemon.registry.launch(&project).await.unwrap();
    let title = crate::token::title_for(&token, "proj");
    daemon
        .registry
        .wm_event(WmEvent::Opened(crate::registry::Window {
            id: WindowId(42),
            title,
            app_id: None,
            workspace: None,
            focused: false,
        }))
        .await;

    let reply = ask(
        &daemon,
        Request::Focus {
            session: tool.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "best-effort present-surface launch");
    let argv = &launches[0];
    assert_eq!(argv[0], "gdbus");
    assert!(argv.contains(&"present-surface".to_string()));
    assert!(
        argv.contains(&"[<uint64 0xabcd>]".to_string()),
        "presents the tool tab surface"
    );
}

#[tokio::test]
async fn tool_creates_tab_in_project_window() {
    let dir = "/home/p/x";
    let project = naming::project_name(std::path::Path::new(dir));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "lazygit".to_string(),
            dir: Some(dir.to_string()),
            project: None,
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    let argv = &launches[0];
    assert_eq!(argv[0], "ghostty");
    assert_eq!(argv[1], "+new-tab");
    assert_eq!(argv[2], "--surface-id=0x1234");
    assert!(
        argv.contains(&format!("{project}:lazygit")),
        "attach target"
    );
    let labels_idx = argv.iter().position(|a| a == "--labels").unwrap();
    assert!(argv[labels_idx + 1].starts_with("kind=tool"));
}

#[tokio::test]
async fn tool_without_surface_is_a_typed_error() {
    let daemon = tool_daemon(vec![session("abcd1234-den", 1)], "other-session").await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "lazygit".to_string(),
            dir: Some("/home/p/x".to_string()),
            project: None,
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    let Reply::Err(error) = reply else {
        panic!("expected error, got ok");
    };
    assert_eq!(error.code, ErrorCode::SpawnFailed);
    assert!(error.message.contains("no window"));
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn restore_reopens_project_and_its_tools() {
    let daemon = tool_daemon(
        vec![
            session("abcd1234-den", 0),
            session("abcd1234-den:lazygit", 0),
            session("abcd1234-den:vibe", 0),
            session("ffff0000-other", 0),
        ],
        "abcd1234-den",
    )
    .await;
    let reply = ask(
        &daemon,
        Request::Restore {
            project: Some("abcd1234-den".to_string()),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 3, "window + two tabs");
    assert_eq!(launches[0][1], "+new-window");
    assert!(launches[1][1] == "+new-tab" && launches[2][1] == "+new-tab");
    assert!(launches[1].contains(&"abcd1234-den:lazygit".to_string()));
    assert!(launches[2].contains(&"abcd1234-den:vibe".to_string()));
}

fn starts_in(argv: &[String], dir: &Path) -> bool {
    let dir = dir.display().to_string();
    argv.iter()
        .any(|a| *a == dir || a.ends_with(&format!("={dir}")))
}

#[tokio::test]
async fn a_restore_of_members_puts_the_first_in_a_window_and_the_rest_in_tabs() {
    let daemon = tool_daemon(
        vec![
            session("abcd1234-den", 0),
            session("abcd1234-den:lazygit", 0),
        ],
        "abcd1234-den",
    )
    .await;
    let (restored, errors) = daemon
        .restore_project("abcd1234-den", None)
        .await
        .expect("restore");
    assert_eq!(
        restored,
        vec![
            "abcd1234-den".to_string(),
            "abcd1234-den:lazygit".to_string()
        ]
    );
    assert!(errors.is_empty(), "{errors:?}");
    let launches = daemon.sessions.launches.lock().unwrap().clone();
    assert_eq!(launches.len(), 2, "{launches:?}");
    assert_eq!(launches[0][1], "+new-window");
    assert!(
        launches[0].contains(&"abcd1234-den".to_string()),
        "{launches:?}"
    );
    assert_eq!(launches[1][1], "+new-tab");
    assert!(
        launches[1].contains(&"abcd1234-den:lazygit".to_string()),
        "{launches:?}"
    );
}

#[tokio::test]
async fn a_restore_without_members_opens_the_first_autostart_tool_here() {
    let dir = Path::new("/home/p/x");
    let project = naming::project_name(dir);
    let mut config = Config::default();
    config.project.autostart = vec![crate::config::AutostartTool {
        name: "editor".to_string(),
        cmd: "hx {dir}".into(),
    }];
    let daemon = tool_daemon_with_config(vec![], &project, config).await;
    let (restored, errors) = daemon
        .restore_project(&project, Some(dir))
        .await
        .expect("restore");
    assert!(restored.is_empty(), "{restored:?}");
    assert!(errors.is_empty(), "{errors:?}");
    let launches = daemon.sessions.launches.lock().unwrap().clone();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert_eq!(launches[0][1], "+new-window");
    assert!(
        launches[0].contains(&format!("{project}:editor")),
        "{launches:?}"
    );
    assert!(launches[0].contains(&"hx".to_string()), "{launches:?}");
    assert!(starts_in(&launches[0], dir), "{launches:?}");
}

#[tokio::test]
async fn a_restore_without_members_or_autostart_opens_the_project_itself() {
    let dir = Path::new("/home/p/x");
    let project = naming::project_name(dir);
    let daemon = tool_daemon_with_config(vec![], &project, Config::default()).await;
    let (restored, errors) = daemon
        .restore_project(&project, Some(dir))
        .await
        .expect("restore");
    assert!(restored.is_empty(), "{restored:?}");
    assert!(errors.is_empty(), "{errors:?}");
    let launches = daemon.sessions.launches.lock().unwrap().clone();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert_eq!(launches[0][1], "+new-window");
    assert!(launches[0].contains(&project.to_string()), "{launches:?}");
    assert!(launches[0].contains(&"nvim".to_string()), "{launches:?}");
    assert!(starts_in(&launches[0], dir), "{launches:?}");
}

#[tokio::test]
async fn set_table_auto_restores_detached_tools_when_project_attaches() {
    let daemon = tool_daemon(
        vec![
            session("abcd1234-den", 0),
            session("abcd1234-den:lazygit", 0),
        ],
        "abcd1234-den",
    )
    .await;
    daemon.start_background();
    daemon
        .set_table(vec![
            session("abcd1234-den", 0),
            session("abcd1234-den:lazygit", 0),
        ])
        .await;
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    daemon
        .set_table(vec![
            session("abcd1234-den", 1),
            session("abcd1234-den:lazygit", 0),
        ])
        .await;
    crate::testutil::eventually("restore worker opens the tab", || {
        !daemon.sessions.launches.lock().unwrap().is_empty()
    })
    .await;
    {
        let launches = daemon.sessions.launches.lock().unwrap();
        assert_eq!(launches.len(), 1, "one tab for the detached member");
        assert_eq!(launches[0][1], "+new-tab");
        assert!(launches[0].contains(&"abcd1234-den:lazygit".to_string()));
    }
    daemon
        .set_table(vec![
            session("abcd1234-den", 1),
            session("abcd1234-den:lazygit", 0),
        ])
        .await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        daemon.sessions.launches.lock().unwrap().len(),
        1,
        "no duplicate restore while the project stays attached"
    );
}

#[tokio::test]
async fn overlapping_and_repeated_restores_open_one_tab() {
    let table = vec![
        session("abcd1234-den", 1),
        session("abcd1234-den:lazygit", 0),
    ];
    let daemon = tool_daemon(table, "abcd1234-den").await;
    tokio::join!(
        daemon.restore_members(None, "abcd1234-den"),
        daemon.restore_members(None, "abcd1234-den")
    );
    // The table still says detached (no poll yet): the fresh tab must
    // not be opened a second time.
    daemon.restore_members(None, "abcd1234-den").await;
    assert_eq!(daemon.sessions.launches.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_dropped_restore_does_not_block_the_next_one() {
    let table = vec![
        session("abcd1234-den", 1),
        session("abcd1234-den:lazygit", 0),
    ];
    let daemon = tool_daemon(table, "abcd1234-den").await;

    // The member tab launch is serialized: holding that lock parks the
    // restore after it marked the project, and the timeout drops it.
    let stalled = daemon.tab_launcher.slot().await;
    let dropped = tokio::time::timeout(
        std::time::Duration::from_millis(100),
        daemon.restore_members(None, "abcd1234-den"),
    )
    .await;
    assert!(
        dropped.is_err(),
        "the restore is parked behind the held lock"
    );
    drop(stalled);

    let (members, errors) = daemon.restore_members(None, "abcd1234-den").await;
    assert_eq!(
        members,
        vec![
            "abcd1234-den".to_string(),
            "abcd1234-den:lazygit".to_string()
        ]
    );
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(
        daemon.sessions.launches.lock().unwrap().len(),
        1,
        "a restore dropped mid-flight must not leave its project marked"
    );
}

#[tokio::test]
async fn set_table_auto_restore_skips_attached_members_and_detached_projects() {
    let daemon = tool_daemon(
        vec![
            session("abcd1234-den", 0),
            session("abcd1234-den:lazygit", 0),
        ],
        "abcd1234-den",
    )
    .await;
    daemon.start_background();
    daemon
        .set_table(vec![
            session("abcd1234-den", 1),
            session("abcd1234-den:lazygit", 1),
        ])
        .await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(
        daemon.sessions.launches.lock().unwrap().is_empty(),
        "attached member must not get a second tab"
    );
    daemon
        .set_table(vec![
            session("abcd1234-den", 0),
            session("abcd1234-den:lazygit", 0),
        ])
        .await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(
        daemon.sessions.launches.lock().unwrap().is_empty(),
        "detached project must not trigger restore"
    );
}

#[tokio::test]
async fn config_reload_swaps_valid_config_and_keeps_it_on_errors() {
    let dir = crate::testutil::unique_dir("config-reload");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.toml");
    let daemon = Arc::try_unwrap(tool_daemon(vec![], "x").await)
        .ok()
        .expect("sole owner")
        .with_config_path(path.clone());
    std::fs::write(&path, "[launcher]\ncommand = \"helix\"\n").unwrap();
    let reply = ask(&daemon, Request::ConfigReload).await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    assert_eq!(daemon.config().launcher.command.words(), ["helix"]);

    std::fs::write(&path, "[launcher]\ncomand = \"vim\"\n").unwrap();
    let Reply::Err(error) = ask(&daemon, Request::ConfigReload).await else {
        panic!("a broken config must be refused");
    };
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert!(error.message.contains("keeping the current config"));
    assert_eq!(daemon.config().launcher.command.words(), ["helix"]);

    std::fs::write(&path, "[wm]\nbackend = \"niri\"\n").unwrap();
    let Reply::Ok(value) = ask(&daemon, Request::ConfigReload).await else {
        panic!("expected ok");
    };
    assert!(value["notes"][0].as_str().unwrap().contains("restart"));
}

#[tokio::test]
async fn daemon_status_reports_backend_and_counts() {
    let daemon = test_daemon(vec![session("abcd1234-den", 0)], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(&daemon, Request::DaemonStatus).await else {
        panic!("expected ok");
    };
    let status: DaemonStatusInfo = serde_json::from_value(value).unwrap();
    assert_eq!(status.backend, "fake");
    assert_eq!(status.sessions, 1);
    assert_eq!(status.protocol_version, PROTOCOL_VERSION);
}

#[tokio::test]
async fn the_daemon_status_reply_keeps_its_shape() {
    // Moving the state this reply is assembled from must not change a byte of
    // it: it already exposes nearly all of it.
    let daemon = test_daemon(vec![session("abcd1234-den", 1)], Box::new(|_| {})).await;
    {
        let mut health = daemon.host_state.health.lock().unwrap();
        let entry = health_entry(&mut health, "desk");
        entry.error = Some("no route to host".to_string());
    }
    let Reply::Ok(mut value) = ask(&daemon, Request::DaemonStatus).await else {
        panic!("expected ok");
    };
    value["uptime_secs"] = serde_json::json!(0);
    value["version"] = serde_json::json!("x");
    let json = serde_json::to_string_pretty(&value).unwrap();
    assert_eq!(
        json,
        r#"{
  "backend": "fake",
  "hosts": [
    {
      "client_socket_bound": false,
      "error": "no route to host",
      "host": "desk",
      "last_ok_unix": null,
      "mount": "absent",
      "reachable": false
    }
  ],
  "last_reconcile_unix": null,
  "protocol_version": 1,
  "registry_size": 0,
  "sessions": 1,
  "uptime_secs": 0,
  "version": "x"
}"#
    );
}

#[tokio::test]
async fn set_table_publishes_session_lifecycle_events() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let sub = daemon.bus.subscribe(None);
    assert!(sub.replay.is_empty());

    daemon.set_table(vec![session("abcd1234-den", 0)]).await;
    daemon.set_table(vec![session("abcd1234-den", 1)]).await;
    daemon.set_table(vec![session("abcd1234-den", 1)]).await;
    daemon.set_table(vec![]).await;

    let events = daemon.bus.subscribe(Some(0));
    let kinds: Vec<&str> = events
        .replay
        .iter()
        .map(|e| match e {
            Event::SessionUpdated { session, .. } => {
                assert_eq!(session, "abcd1234-den");
                "updated"
            }
            Event::SessionEnded { session, .. } => {
                assert_eq!(session, "abcd1234-den");
                "ended"
            }
            other => panic!("unexpected event {other:?}"),
        })
        .collect();
    assert_eq!(kinds, vec!["updated", "updated", "ended"]);
    let seqs: Vec<u64> = events.replay.iter().map(Event::seq).collect();
    assert_eq!(seqs, vec![1, 2, 3]);
}

#[tokio::test]
async fn list_synthesizes_tool_only_projects_with_their_oldest_member() {
    let project = "abcd1234-den";
    let tool = |name: &str, created: u64, by_label_only: bool| {
        let mut s = session(name, 0);
        s.created = created;
        s.labels.insert("kind".to_string(), "tool".to_string());
        s.labels.insert("project".to_string(), project.to_string());
        if by_label_only {
            s.cmd = "nvim".to_string();
        }
        s
    };
    let daemon = test_daemon(
        vec![
            tool("abcd1234-den:neovim", 200, false),
            tool("renamed-tab", 100, true),
            session("unrelated-proj", 1),
        ],
        Box::new(|_| {}),
    )
    .await;
    // A member on a host counts for the project's oldest creation time too.
    let mut remote = session(project, 0);
    remote.created = 50;
    daemon.set_host_table("box", vec![remote]).await;
    let reply = ask(
        &daemon,
        Request::List {
            kind: Some("project".to_string()),
            host: None,
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("{reply:?}");
    };
    let synthesized: Vec<&serde_json::Value> = value
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["name"] == project && s["host"].is_null())
        .collect();
    assert_eq!(synthesized.len(), 1, "{value}");
    assert_eq!(synthesized[0]["created"], 50);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_table_cannot_queue_unbounded_auto_restores() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let mut rx = daemon.restores.take_worker().expect("worker not started");
    let hostile: Vec<ZmxSession> = (0..50)
        .map(|i| {
            let mut s = session(&format!("abcd{i:04}-den"), 1);
            s.labels.insert("kind".to_string(), "project".to_string());
            s
        })
        .collect();
    daemon.set_host_table("box", hostile).await;
    let mut queued = 0;
    while rx.try_recv().is_ok() {
        queued += 1;
    }
    assert_eq!(queued, MAX_AUTO_RESTORES_PER_POLL);
}

#[tokio::test]
async fn set_host_table_publishes_only_real_changes() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    daemon
        .set_host_table("box", vec![session("abcd1234-den", 0)])
        .await;
    daemon
        .set_host_table("box", vec![session("abcd1234-den", 0)])
        .await;
    daemon.set_host_table("box", vec![]).await;
    let events = daemon.bus.subscribe(Some(0));
    let names: Vec<String> = events
        .replay
        .iter()
        .map(|e| match e {
            Event::SessionUpdated { session, .. } => format!("updated {session}"),
            Event::SessionEnded { session, .. } => format!("ended {session}"),
            other => panic!("unexpected event {other:?}"),
        })
        .collect();
    assert_eq!(
        names,
        vec!["updated box/abcd1234-den", "ended box/abcd1234-den"]
    );
}

#[tokio::test]
async fn events_stream_replays_then_tails_over_socket() {
    let dir = crate::testutil::unique_dir("sock-events");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.sock");
    std::fs::remove_file(&path).ok();
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    daemon.bus.publish(|seq| Event::SessionUpdated {
        seq,
        session: "abcd1234-den".to_string(),
    });
    let server = tokio::spawn(serve(path.clone(), daemon.clone()));
    drop(crate::testutil::connect(&path).await);

    let mut stream = crate::testutil::connect(&path).await;
    let request = serde_json::to_string(&Request::Events { since: Some(0) }).unwrap();
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let mut lines = BufReader::new(stream).lines();
    let first: Event = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(
        first,
        Event::SessionUpdated {
            seq: 1,
            session: "abcd1234-den".to_string()
        }
    );
    let second: Event = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert!(matches!(second, Event::DaemonStarted { .. }));

    daemon.bus.publish(|seq| Event::SessionEnded {
        seq,
        session: "abcd1234-den".to_string(),
    });
    let third: Event = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(third.seq(), 3);
    server.abort();
}

#[tokio::test]
async fn events_gap_on_ring_overflow_over_socket() {
    let dir = crate::testutil::unique_dir("sock-gap");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.sock");
    std::fs::remove_file(&path).ok();
    let bus = crate::bus::EventBus::new(2, 64);
    let dir2 = crate::testutil::unique_dir("gap-actor");
    std::fs::create_dir_all(&dir2).unwrap();
    let state = dir2.join("registry.json");
    std::fs::remove_file(&state).ok();
    let registry = RegistryActor::start(state, bus.clone()).await;
    let daemon = Arc::new(Daemon::new(
        Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(|_| {}),
        }),
        Arc::new(FakeSessions {
            table: vec![],
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            surface: Mutex::new(std::collections::HashMap::new()),
            env_var_errors: Mutex::new(vec![]),
            detach_after: Mutex::new(None),
            lists: Mutex::new(0),
        }),
        registry,
        ConfigSource {
            config: Config::default(),
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        vec![],
        bus,
        HostRegistry::new(
            SshTransport::with_runner(Arc::new(FakeRunner)),
            RwLock::new(Hosts::default()),
            dir2.join("hosts.toml"),
            watch::channel(Vec::<String>::new()).0,
        ),
    ));
    let server = tokio::spawn(serve(path.clone(), daemon.clone()));
    drop(crate::testutil::connect(&path).await);

    for i in 0..3 {
        daemon.bus.publish(|seq| Event::StatusChanged {
            seq,
            session: format!("abcd1234-den-{i}"),
            status: "ok".to_string(),
        });
    }

    let mut stream = crate::testutil::connect(&path).await;
    let request = serde_json::to_string(&Request::Events { since: Some(0) }).unwrap();
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let mut lines = BufReader::new(stream).lines();
    let first: Event = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(
        first,
        Event::Gap {
            seq: 1,
            last_contiguous: 0
        }
    );
    let seqs: Vec<u64> = [
        lines.next_line().await.unwrap().unwrap(),
        lines.next_line().await.unwrap().unwrap(),
    ]
    .iter()
    .map(|l| serde_json::from_str::<Event>(l).unwrap().seq())
    .collect();
    assert_eq!(seqs, vec![3, 4]);
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn window_open_restore_survives_a_lagging_subscription() {
    let mut detached = tool_session("abcd1234-den:lazygit");
    detached.clients = 0;
    let daemon = tool_daemon(vec![session("abcd1234-den", 1), detached], "abcd1234-den").await;
    daemon.start_background();
    let task = spawn_window_open_restore(daemon.clone());
    // The task has not run yet (current-thread runtime): overflow its
    // subscription before it reads anything.
    for _ in 0..(crate::bus::LIVE_CAPACITY + 50) {
        daemon.bus.publish(|seq| Event::SessionUpdated {
            seq,
            session: "noise".to_string(),
        });
    }
    daemon.bus.publish(|seq| Event::WindowOpened {
        seq,
        session: "abcd1234-den".to_string(),
    });
    crate::testutil::eventually("detached tool tab restored", || {
        !daemon.sessions.launches.lock().unwrap().is_empty()
    })
    .await;
    assert!(!task.is_finished());
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn socket_round_trip_and_permissions() {
    let dir = crate::testutil::unique_dir("sock");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.sock");
    std::fs::remove_file(&path).ok();
    let daemon = test_daemon(vec![session("abcd1234-den", 0)], Box::new(|_| {})).await;
    let server = tokio::spawn(serve(path.clone(), daemon.clone()));

    let mut stream = crate::testutil::connect(&path).await;
    let request = serde_json::to_string(&Request::DaemonStatus).unwrap();
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let reply_line = BufReader::new(stream)
        .lines()
        .next_line()
        .await
        .unwrap()
        .unwrap();
    let reply: Reply = serde_json::from_str(&reply_line).unwrap();
    assert!(matches!(reply, Reply::Ok(_)));
    // A reply means the accept loop runs, so the chmod after bind is done.
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    server.abort();
}

/// The stop signal is the whole shutdown: the accept loop ends, `serve`
/// returns, and the sockets this run bound go with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_signal_ends_the_accept_loop_and_takes_its_sockets() {
    let dir = crate::testutil::unique_dir("stop");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.sock");
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let server = tokio::spawn(serve(path.clone(), daemon.clone()));
    drop(crate::testutil::connect(&path).await);
    assert!(path.exists(), "the loop is serving");

    daemon.shutdown.stop();
    let finished = tokio::time::timeout(Duration::from_secs(5), server).await;
    assert!(
        finished.is_ok(),
        "the accept loop must end on a stop signal"
    );
    assert!(!path.exists(), "the socket of this run must not outlive it");
}

/// The tasks `serve` starts stop too, rather than being dropped mid-work.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_signal_ends_the_restore_task() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let restore = spawn_window_open_restore(daemon.clone());
    daemon.shutdown.stop();
    let finished = tokio::time::timeout(Duration::from_secs(5), restore).await;
    assert!(
        finished.is_ok(),
        "the restore task must end on a stop signal"
    );
}

/// A backend whose listing never answers: the request behind it must not
/// wait, and the daemon must stay usable.
struct HungListSessions;

#[async_trait]
impl Sessions for HungListSessions {
    async fn list(&self) -> Result<Vec<ZmxSession>, crate::sessions::SessionError> {
        std::future::pending().await
    }
    async fn env_var(
        &self,
        _session: &str,
        _key: &str,
    ) -> Result<Option<String>, crate::sessions::SessionError> {
        Ok(None)
    }
    async fn kill(&self, _names: &[String]) -> Result<(), crate::sessions::SessionError> {
        Ok(())
    }
    async fn send(&self, _session: &str, _text: &str) -> Result<(), crate::sessions::SessionError> {
        Ok(())
    }
    async fn capture(
        &self,
        _session: &str,
        _screen: bool,
        _format: den_protocol::CaptureFormat,
    ) -> Result<String, crate::sessions::SessionError> {
        Ok(String::new())
    }
    async fn launch(
        &self,
        _title: &str,
        _dir: Option<&std::path::Path>,
        _env: &[(String, String)],
        _argv: &[String],
    ) -> Result<(), crate::sessions::SessionError> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_listing_that_never_answers_does_not_block_resolve() {
    let bus = EventBus::new(64, 64);
    let hosts = Hosts::default();
    let (host_tx, _host_rx) = tokio::sync::watch::channel(hosts.hosts.clone());
    let daemon = Arc::new(Daemon::new(
        Arc::new(FakeCoupler {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(|_| {}),
        }),
        Arc::new(HungListSessions),
        RegistryActor::start(
            crate::testutil::unique_dir("hung-registry").join("registry.json"),
            bus.clone(),
        )
        .await,
        ConfigSource {
            config: Config::default(),
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        vec![],
        bus,
        HostRegistry::new(
            SshTransport::new(),
            tokio::sync::RwLock::new(hosts),
            crate::testutil::unique_dir("hung-hosts").join("hosts.toml"),
            host_tx,
        ),
    ));
    // A listing that never answers holds the refresh latch.
    let hung = {
        let daemon = daemon.clone();
        tokio::spawn(async move { daemon.refresh_local().await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;

    let asked = tokio::time::timeout(Duration::from_secs(5), daemon.resolve("nosuch")).await;
    assert!(asked.is_ok(), "resolve must not sit behind a listing");
    assert!(asked.unwrap().is_err(), "there is no such session");
    hung.abort();
}

/// A route whose screen takes the request and never answers it.
async fn silent_route(name: &str) -> String {
    let dir = crate::testutil::unique_dir(name);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("route.sock");
    let listener = UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            held.push(stream);
        }
    });
    path.display().to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_route_that_never_answers_does_not_hold_the_status_relay() {
    let hung_session = "abcd1234-den:slow";
    let live_session = "abcd1234-den:vibe";
    let daemon = tool_daemon(
        vec![
            session("abcd1234-den", 1),
            session(hung_session, 1),
            session(live_session, 1),
        ],
        "abcd1234-den",
    )
    .await;
    let hung_route = silent_route("route-silent").await;
    daemon.bind_route(hung_session, hung_route).await;
    let (live_route, seen) = fake_route("route-live").await;
    daemon.bind_route(live_session, live_route).await;
    Daemon::spawn_status_relay(daemon.clone());

    // The silent screen is asked first, and the live one must not wait for it.
    for (session, status) in [(hung_session, "working"), (live_session, "blocked")] {
        daemon.bus.publish(|seq| Event::StatusChanged {
            seq,
            session: session.to_string(),
            status: status.to_string(),
        });
    }
    let relayed = tokio::time::timeout(Duration::from_secs(3), async {
        crate::testutil::eventually("the live route sees its status", || {
            !seen.lock().unwrap().is_empty()
        })
        .await;
    })
    .await;
    assert!(
        relayed.is_ok(),
        "a silent screen must not hold another session's status"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn second_daemon_refuses_takeover() {
    let dir = crate::testutil::unique_dir("take");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.sock");
    std::fs::remove_file(&path).ok();
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let server = tokio::spawn(serve(path.clone(), daemon.clone()));
    drop(crate::testutil::connect(&path).await);

    let daemon2 = test_daemon(vec![], Box::new(|_| {})).await;
    let result = serve(path.clone(), daemon2).await;
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("refusing takeover")
    );
    server.abort();
}

use std::collections::BTreeMap;

#[tokio::test]
async fn tool_with_explicit_project_uses_it_not_dir() {
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    let reply = ask(
        &daemon,
        Request::Tool {
            name: "yazi".to_string(),
            dir: Some("/home/p/x/docs".to_string()),
            project: Some(project.clone()),
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "got {reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    let argv = &launches[0];
    assert!(argv.contains(&format!("{project}:yazi")), "{argv:?}");
    assert!(argv.contains(&format!("DEN_PROJECT={project}")), "{argv:?}");
    assert!(
        argv.contains(&format!("DEN_SESSION={project}:yazi")),
        "{argv:?}"
    );
    let c = argv.iter().position(|a| a == "-C").unwrap();
    assert_eq!(argv[c + 1], "/home/p/x/docs");
}

#[tokio::test]
async fn tool_with_unknown_or_hostile_project_fails_closed() {
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    for bad in ["f47a304a-docs", "../x", "a:b", "a\nb", ""] {
        let reply = ask(
            &daemon,
            Request::Tool {
                name: "yazi".to_string(),
                dir: Some("/home/p/x".to_string()),
                project: Some(bad.to_string()),
                argv: vec![],
                env: vec![],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Err(_)), "{bad:?}: {reply:?}");
    }
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn every_label_den_writes_survives_zmx_validation() {
    // zmx refuses an attach whose label value has anything but [a-zA-Z0-9-_.],
    // and the tab then dies instead of drawing: no user input may reach it raw.
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let daemon = tool_daemon(vec![session(&project, 1)], &project).await;
    for name in ["a; rm -rf /", "/etc/passwd", "panda@den-b", "two words"] {
        let reply = ask(
            &daemon,
            Request::Tool {
                name: name.to_string(),
                dir: Some("/home/p/x".to_string()),
                project: None,
                argv: vec![],
                env: vec![],
            },
        )
        .await;
        assert!(matches!(reply, Reply::Ok(_)), "{name:?}: {reply:?}");
        let launches = daemon.sessions.launches.lock().unwrap();
        let argv = launches.last().expect("a launch");
        let at = argv.iter().position(|a| a == "--labels").expect("labels");
        for pair in argv[at + 1].split(' ') {
            let (_, value) = pair.split_once('=').expect("k=v");
            assert!(
                value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')),
                "{name:?} left {value:?} in the labels"
            );
        }
    }
}

// --- remote-driven mode ---

fn host_session(name: &str, created: u64, clients: u32) -> ZmxSession {
    let mut s = session(name, clients);
    s.created = created;
    s
}

fn host_tool(name: &str, project: &str, created: u64) -> ZmxSession {
    let mut s = host_session(name, created, 0);
    s.labels.insert("kind".to_string(), "tool".to_string());
    s.labels.insert("project".to_string(), project.to_string());
    s
}

fn ping_json(compositor: bool) -> String {
    format!(
        "{{\"protocol_version\":{PROTOCOL_VERSION},\"version\":\"x\",\"compositor\":{compositor},\"runtime_dir\":\"/run/user/1000\"}}"
    )
}

async fn put_host_table(daemon: &Daemon<FakeSessions>, sessions: Vec<ZmxSession>) {
    daemon.table.replace_host("testhost", sessions).await;
}

#[tokio::test]
async fn ping_reports_protocol_version_and_compositor() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(&daemon, Request::Ping).await else {
        panic!("ping failed");
    };
    assert_eq!(value["protocol_version"], PROTOCOL_VERSION);
    assert_eq!(value["compositor"], true);
}

#[tokio::test]
async fn attach_session_of_an_existing_session_carries_the_den_env() {
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let tool = naming::tool_name(&project, "lazygit");
    let daemon = test_daemon(
        vec![session(&project, 1), session(&tool, 0)],
        Box::new(|_| {}),
    )
    .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::AttachSession {
            session: tool.clone(),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session failed");
    };
    assert_eq!(value["existing"], true);
    let env: Vec<&str> = value["attach"]["env"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        env.contains(&format!("DEN_SESSION={tool}").as_str()),
        "{env:?}"
    );
    assert!(
        env.contains(&format!("DEN_PROJECT={project}").as_str()),
        "{env:?}"
    );
}

#[tokio::test]
async fn attach_session_creates_a_missing_tool_from_the_hosts_own_config() {
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&project, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master], Box::new(|_| {})).await;
    let tool = naming::tool_name(&project, "lazygit");
    let Reply::Ok(value) = ask(
        &daemon,
        Request::AttachSession {
            session: tool.clone(),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session failed");
    };
    assert_eq!(value["existing"], false);
    assert_eq!(value["attach"]["argv"], serde_json::json!(["lazygit"]));
    assert_eq!(value["attach"]["dir"], "/home/p/x");
    let labels = value["attach"]["labels"].to_string();
    assert!(labels.contains("kind=tool") && labels.contains(&format!("project={project}")));
}

#[tokio::test]
async fn attach_session_refuses_what_it_cannot_derive_from_a_name() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    for bad in [
        "",
        "..",
        "a/b",
        "-x",
        "a\nb",
        "nosuch",
        "abcd1234-nosuch:tool",
    ] {
        let reply = ask(
            &daemon,
            Request::AttachSession {
                session: bad.to_string(),
                route: None,
                client: None,
            },
        )
        .await;
        assert!(matches!(reply, Reply::Err(_)), "{bad:?}: {reply:?}");
    }
}

#[tokio::test]
async fn ssh_to_a_den_host_offers_its_projects_and_nothing_else() {
    let daemon = remote_daemon(vec![("ping --json", ok_output(&ping_json(true)))]).await;
    put_host_table(
        &daemon,
        vec![
            host_session("abcd1234-den", 10, 1),
            host_session("abcd1234-den:yazi", 11, 0),
            host_session("ssh-other", 5, 0),
            host_session("scratch", 6, 0),
        ],
    )
    .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::Ssh {
            host: "testhost".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await
    else {
        panic!("ssh failed");
    };
    assert_eq!(value["mode"], "den");
    let projects = value["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 1, "{projects:?}");
    assert_eq!(projects[0]["name"], "abcd1234-den");
    assert_eq!(projects[0]["attached"], true);
    assert_eq!(projects[0]["sessions"], 2);
}

#[tokio::test]
async fn ssh_to_a_host_never_polled_still_offers_its_projects() {
    // `den ssh` right after `den host add` beats the poller's first pass; a
    // table with no entry for the host is "not known yet", not "no projects".
    let daemon = remote_daemon(vec![
        ("ping --json", ok_output(&ping_json(true))),
        (
            "zmx",
            ok_output(
                "name=abcd1234-den\tclients=1\tcreated=10\tcwd=file:///home/p\tcmd=nvim\tkind=project\tdir=/home/p\n",
            ),
        ),
    ])
    .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::Ssh {
            host: "testhost".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await
    else {
        panic!("ssh failed");
    };
    assert_eq!(value["mode"], "den");
    let projects = value["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 1, "{projects:?}");
    assert_eq!(projects[0]["name"], "abcd1234-den");
    assert_eq!(projects[0]["sessions"], 1);
}

#[tokio::test]
async fn ssh_to_an_unregistered_host_attaches_in_the_callers_terminal() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::Ssh {
            host: "otherhost".to_string(),
            args: vec![],
            plain: false,
            attach: true,
        },
    )
    .await
    else {
        panic!("ssh failed");
    };
    assert_eq!(value["session"], "ssh-otherhost");
    assert_eq!(value["existing"], false);
    assert_eq!(value["attach"]["session"], "ssh-otherhost");
    assert_eq!(
        value["attach"]["argv"],
        serde_json::json!(["ssh", "otherhost"])
    );
    let labels = value["attach"]["labels"].to_string();
    assert!(labels.contains("kind=ssh"), "{labels}");
    let hint = value["hint"].as_str().unwrap();
    assert!(hint.contains("den host add otherhost"), "{hint}");
    assert!(hint.contains("den open otherhost:<path>"), "{hint}");
    assert!(
        daemon.sessions.launches.lock().unwrap().is_empty(),
        "the terminal takes it, no window"
    );
}

#[tokio::test]
async fn ssh_to_an_unregistered_host_attaches_an_existing_shell_without_a_command() {
    let daemon = test_daemon(vec![session("ssh-otherhost", 0)], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::Ssh {
            host: "otherhost".to_string(),
            args: vec![],
            plain: false,
            attach: true,
        },
    )
    .await
    else {
        panic!("ssh failed");
    };
    assert_eq!(value["existing"], true);
    assert_eq!(value["attach"]["session"], "ssh-otherhost");
    assert_eq!(value["attach"]["argv"], serde_json::json!([]));
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn ssh_to_an_unregistered_host_opens_a_window_without_a_terminal() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::Ssh {
            host: "otherhost".to_string(),
            args: vec![],
            plain: true,
            attach: false,
        },
    )
    .await
    else {
        panic!("ssh failed");
    };
    assert!(value.get("attach").is_none(), "{value}");
    assert_eq!(daemon.sessions.launches.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn ssh_falls_back_to_the_plain_session_without_den_or_projects_or_when_asked() {
    // No den on the host (the probe command fails).
    let daemon = remote_daemon(vec![("ping --json", fail_output("den: not found"))]).await;
    put_host_table(&daemon, vec![host_session("abcd1234-den", 10, 1)]).await;
    let req = |plain| Request::Ssh {
        host: "testhost".to_string(),
        args: vec![],
        plain,
        attach: false,
    };
    let reply = ask(&daemon, req(false)).await;
    assert!(
        !matches!(&reply, Reply::Ok(v) if v.get("mode").is_some()),
        "{reply:?}"
    );
    // den, but no projects to pick from: a shell that keeps its route.
    let daemon = remote_daemon(vec![("ping --json", ok_output(&ping_json(true)))]).await;
    let Reply::Ok(value) = ask(&daemon, req(false)).await else {
        panic!("ssh failed");
    };
    assert_eq!(value["mode"], "den");
    assert_eq!(value["projects"], serde_json::json!([]));
    assert_eq!(value["shell"], "ssh-testhost");
    // den without a compositor: not remote-driven yet.
    let daemon = remote_daemon(vec![("ping --json", ok_output(&ping_json(false)))]).await;
    put_host_table(&daemon, vec![host_session("abcd1234-den", 10, 1)]).await;
    let reply = ask(&daemon, req(false)).await;
    assert!(
        !matches!(&reply, Reply::Ok(v) if v.get("mode").is_some()),
        "{reply:?}"
    );
    // --plain-style request.
    let daemon = remote_daemon(vec![("ping --json", ok_output(&ping_json(true)))]).await;
    put_host_table(&daemon, vec![host_session("abcd1234-den", 10, 1)]).await;
    let reply = ask(&daemon, req(true)).await;
    assert!(
        !matches!(&reply, Reply::Ok(v) if v.get("mode").is_some()),
        "{reply:?}"
    );
}

#[tokio::test]
async fn opening_a_remote_project_adds_tabs_to_the_calling_terminals_window() {
    let daemon = remote_daemon(vec![]).await;
    put_host_table(
        &daemon,
        vec![
            host_session("abcd1234-den:yazi", 12, 0),
            host_session("abcd1234-den", 10, 0),
            host_session("abcd1234-den:lazygit", 11, 0),
            host_session("ffff0000-other", 9, 0),
        ],
    )
    .await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::OpenRemoteProject {
            host: "testhost".to_string(),
            project: "abcd1234-den".to_string(),
            surface: Some("0xabc".to_string()),
        },
    )
    .await
    else {
        panic!("open failed");
    };
    assert_eq!(
        value["attach"]["argv"],
        serde_json::json!(["den", "remote-attach", "testhost", "abcd1234-den"])
    );
    assert_eq!(
        value["tabs"],
        serde_json::json!(["abcd1234-den:lazygit", "abcd1234-den:yazi"])
    );
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 2, "{launches:?}");
    for (argv, tool) in launches.iter().zip(["lazygit", "yazi"]) {
        assert!(argv.contains(&"--surface-id=0xabc".to_string()), "{argv:?}");
        assert!(argv.contains(&format!("abcd1234-den:{tool}")), "{argv:?}");
        assert!(argv.contains(&"remote-attach".to_string()), "{argv:?}");
        // Only names cross to the tab: no ssh, no command line of the host.
        assert!(!argv.iter().any(|a| a == "ssh"), "{argv:?}");
    }
}

#[tokio::test]
async fn opening_a_remote_project_without_a_surface_opens_windows_not_tabs() {
    let daemon = remote_daemon(vec![]).await;
    put_host_table(
        &daemon,
        vec![
            host_session("abcd1234-den", 10, 0),
            host_session("abcd1234-den:yazi", 12, 0),
        ],
    )
    .await;
    let reply = ask(
        &daemon,
        Request::OpenRemoteProject {
            host: "testhost".to_string(),
            project: "abcd1234-den".to_string(),
            surface: None,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1);
    assert!(!launches[0].iter().any(|a| a.starts_with("--surface-id")));
}

#[tokio::test]
async fn opening_a_remote_project_refuses_unknown_hosts_projects_and_surfaces() {
    let daemon = remote_daemon(vec![]).await;
    put_host_table(&daemon, vec![host_session("abcd1234-den", 10, 0)]).await;
    for (host, project, surface) in [
        ("stranger", "abcd1234-den", None),
        ("testhost", "ffff0000-none", None),
        ("testhost", "abcd1234-den", Some("0x1; rm -rf ~")),
    ] {
        let reply = ask(
            &daemon,
            Request::OpenRemoteProject {
                host: host.to_string(),
                project: project.to_string(),
                surface: surface.map(str::to_string),
            },
        )
        .await;
        assert!(
            matches!(reply, Reply::Err(_)),
            "{host} {project}: {reply:?}"
        );
    }
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn remote_argv_registers_the_tabs_surface_and_builds_a_name_only_ssh() {
    let daemon = remote_daemon(vec![]).await;
    put_host_table(&daemon, vec![host_session("abcd1234-den:yazi", 12, 0)]).await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::RemoteArgv {
            host: "testhost".to_string(),
            session: "abcd1234-den:yazi".to_string(),
            surface: Some("0x77".to_string()),
            pid: None,
        },
    )
    .await
    else {
        panic!("remote-argv failed");
    };
    let argv: Vec<&str> = value["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(argv[0], "ssh");
    assert!(argv.contains(&"-t"));
    assert!(
        argv.last()
            .unwrap()
            .ends_with("attach-session abcd1234-den:yazi")
    );
    assert_eq!(
        daemon.remote_project_surface("testhost", "abcd1234-den"),
        Some("0x77".to_string())
    );
    // Gone: the surface is forgotten.
    let reply = ask(
        &daemon,
        Request::RemoteTabGone {
            host: "testhost".to_string(),
            session: "abcd1234-den:yazi".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)));
    assert_eq!(
        daemon.remote_project_surface("testhost", "abcd1234-den"),
        None
    );
}

#[tokio::test]
async fn remote_argv_refuses_unregistered_hosts_and_hostile_input() {
    let daemon = remote_daemon(vec![]).await;
    for (host, session, surface) in [
        ("stranger", "abcd1234-den", None),
        ("testhost", "../x", None),
        ("testhost", "-oProxyCommand=x", None),
        ("testhost", "abcd1234-den", Some("$(x)")),
    ] {
        let reply = ask(
            &daemon,
            Request::RemoteArgv {
                host: host.to_string(),
                session: session.to_string(),
                surface: surface.map(str::to_string),
                pid: None,
            },
        )
        .await;
        assert!(
            matches!(reply, Reply::Err(_)),
            "{host} {session}: {reply:?}"
        );
    }
}

// --- client screen: the reverse route ---

fn client_open(daemon: &Daemon<FakeSessions>, project: &str) {
    daemon.session_routes.mark_opened("testhost", project);
}

#[tokio::test]
async fn client_open_project_makes_a_window_and_remembers_the_project() {
    let daemon = remote_daemon(vec![]).await;
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::OpenProject {
                project: "abcd1234-den".to_string(),
                members: vec!["abcd1234-den:nvim".to_string()],
                from: None,
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert!(launches[0].contains(&"remote-attach".to_string()));
    assert!(!launches[0].iter().any(|a| a == "ssh"));
    drop(launches);
    assert!(daemon.session_routes.is_opened("testhost", "abcd1234-den"));
}

fn icon_config() -> Config {
    let mut config = Config::default();
    config.tab_title.mode = crate::config::TabTitleMode::Icon;
    config
        .tab_title
        .icons
        .insert("neovim".to_string(), "\u{e7b5}".to_string());
    config
}

#[tokio::test]
async fn client_open_project_reuses_the_window_of_the_asking_tab() {
    let daemon = remote_daemon(vec![]).await;
    put_host_table(&daemon, vec![host_session("abcd1234-den:neovim", 10, 0)]).await;
    let reply = ask(
        &daemon,
        Request::RemoteArgv {
            host: "testhost".to_string(),
            session: "ssh-desktop".to_string(),
            surface: Some("0xabc".to_string()),
            pid: None,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::OpenProject {
                project: "abcd1234-den".to_string(),
                members: vec!["abcd1234-den:neovim".to_string()],
                from: Some("ssh-desktop".to_string()),
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert!(
        launches[0].contains(&"--surface-id=0xabc".to_string()),
        "{launches:?}"
    );
    assert!(
        !launches[0].contains(&"+new-window".to_string()),
        "{launches:?}"
    );
    assert!(launches[0].contains(&"abcd1234-den:neovim".to_string()));
}

#[tokio::test]
async fn client_open_project_asks_for_a_window_when_the_asking_tab_is_unknown() {
    let daemon = remote_daemon_with_config(vec![], icon_config()).await;
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::OpenProject {
                project: "abcd1234-den".to_string(),
                members: vec!["abcd1234-den:neovim".to_string()],
                from: Some("ssh-newproject-123".to_string()),
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let launches = daemon.sessions.launches.lock().unwrap();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert!(
        launches[0].contains(&"+new-window".to_string()),
        "{launches:?}"
    );
    let title = launches[0]
        .iter()
        .find(|a| a.starts_with("--title="))
        .expect("window title");
    assert!(title.starts_with("--title=den:"), "{title}");
    assert!(title.contains("\u{e7b5}  neovim"), "{title}");
}

#[tokio::test]
async fn client_open_project_refuses_a_hostile_asking_tab() {
    let daemon = remote_daemon(vec![]).await;
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::OpenProject {
                project: "abcd1234-den".to_string(),
                members: vec!["abcd1234-den:neovim".to_string()],
                from: Some("../x".to_string()),
            },
        )
        .await;
    assert!(reply.is_err(), "{reply:?}");
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn client_requests_cannot_name_other_hosts_projects_or_foreign_sessions() {
    use den_protocol::ClientRequest as C;
    let daemon = remote_daemon(vec![]).await;
    // An unregistered host: nothing happens.
    let r = daemon
        .handle_client(
            "stranger",
            C::OpenProject {
                project: "abcd1234-den".to_string(),
                members: vec!["abcd1234-den".to_string()],
                from: None,
            },
        )
        .await;
    assert!(r.is_err(), "{r:?}");
    // Members of another project, hostile names, too many, none.
    for members in [
        vec!["ffff0000-other".to_string()],
        vec!["abcd1234-den:x/../y".to_string()],
        vec!["abcd1234-den;rm".to_string()],
        vec![],
        (0..40).map(|i| format!("abcd1234-den:t{i}")).collect(),
    ] {
        let r = daemon
            .handle_client(
                "testhost",
                C::OpenProject {
                    project: "abcd1234-den".to_string(),
                    members: members.clone(),
                    from: None,
                },
            )
            .await;
        assert!(r.is_err(), "{members:?}: {r:?}");
    }
    // A tab for a project that was never opened from this host.
    let r = daemon
        .handle_client(
            "testhost",
            C::EnsureTab {
                project: "abcd1234-den".to_string(),
                session: "abcd1234-den:yazi".to_string(),
            },
        )
        .await;
    assert!(r.is_err(), "{r:?}");
    // An opened project, but a session that is not its own.
    client_open(&daemon, "abcd1234-den");
    for session in ["ffff0000-other:yazi", "abcd1234-denx", "abcd1234-den:"] {
        let r = daemon
            .handle_client(
                "testhost",
                C::EnsureTab {
                    project: "abcd1234-den".to_string(),
                    session: session.to_string(),
                },
            )
            .await;
        assert!(r.is_err(), "{session:?}: {r:?}");
    }
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

/// A process whose argv tail is `den remote-attach <host> <session>`, the
/// shape a tab wrapper has, that keeps running until it is dropped.
struct FakeWrapper(std::process::Child);

impl FakeWrapper {
    fn start(host: &str, session: &str, surface: &str) -> Self {
        Self(
            std::process::Command::new("yes")
                .args(["remote-attach", host, session])
                .env("GHOSTTY_SURFACE_ID", surface)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawn a fake tab wrapper"),
        )
    }
}

impl Drop for FakeWrapper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn a_tab_that_is_on_screen_reopens_its_project_after_a_dend_restart() {
    use den_protocol::ClientRequest as C;
    // The upgrade restarts dend: the opened set and the tab table are empty
    // while the tabs are still there, and their wrappers do not ask again.
    let daemon = remote_daemon(vec![]).await;
    let _wrapper = FakeWrapper::start("testhost", "abcd1234-den:neovim", "0xabc123");
    let reply = daemon
        .handle_client(
            "testhost",
            C::EnsureTab {
                project: "abcd1234-den".to_string(),
                session: "abcd1234-den:yazi".to_string(),
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    assert_eq!(
        daemon.remote_session_surface("testhost", "abcd1234-den:neovim"),
        Some("0xabc123".to_string()),
        "the wrapper's own surface is known again"
    );
}

#[tokio::test]
async fn focus_brings_a_tab_forward_that_a_restarted_dend_forgot() {
    use den_protocol::ClientRequest as C;
    let daemon = remote_daemon(vec![]).await;
    let _wrapper = FakeWrapper::start("testhost", "abcd1234-den:neovim", "0xabc123");
    let reply = daemon
        .handle_client(
            "testhost",
            C::FocusTab {
                session: "abcd1234-den:neovim".to_string(),
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    assert!(!daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn client_ensure_tab_opens_a_tab_in_the_projects_window_and_focus_brings_it_forward() {
    use den_protocol::ClientRequest as C;
    let daemon = remote_daemon(vec![]).await;
    client_open(&daemon, "abcd1234-den");
    daemon
        .register_remote_tab("testhost", "abcd1234-den:nvim", "0x5", None)
        .await;
    let r = daemon
        .handle_client(
            "testhost",
            C::EnsureTab {
                project: "abcd1234-den".to_string(),
                session: "abcd1234-den:lazygit".to_string(),
            },
        )
        .await;
    assert!(r.is_ok(), "{r:?}");
    {
        let launches = daemon.sessions.launches.lock().unwrap();
        assert!(
            launches[0].contains(&"--surface-id=0x5".to_string()),
            "{launches:?}"
        );
        assert!(launches[0].contains(&"abcd1234-den:lazygit".to_string()));
    }
    // The tab of nvim is brought forward from its own registered surface.
    let r = daemon
        .handle_client(
            "testhost",
            C::FocusTab {
                session: "abcd1234-den:nvim".to_string(),
            },
        )
        .await;
    assert!(r.is_ok(), "{r:?}");
    {
        let launches = daemon.sessions.launches.lock().unwrap();
        assert!(
            launches[1].iter().any(|a| a.contains("present-surface"))
                || launches[1].iter().any(|a| a.contains("0x5")),
            "{:?}",
            launches[1]
        );
    }
    // No tab of a session that never registered one.
    let r = daemon
        .handle_client(
            "testhost",
            C::FocusTab {
                session: "abcd1234-den:yazi".to_string(),
            },
        )
        .await;
    assert!(r.is_err(), "{r:?}");
}

/// A route socket that answers every request with `reply` and records them.
async fn fake_route_saying(name: &str, reply: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    let dir = crate::testutil::unique_dir(name);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("route.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let recorded = recorded.clone();
            tokio::spawn(async move {
                let (rd, mut wr) = stream.into_split();
                let mut lines = BufReader::new(rd).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    recorded.lock().unwrap().push(line);
                    let _ = wr.write_all(reply.as_bytes()).await;
                    let _ = wr.write_all(b"\n").await;
                }
            });
        }
    });
    (path.display().to_string(), seen)
}

/// A route socket that answers every request with `ok` and records them.
async fn fake_route(name: &str) -> (String, Arc<Mutex<Vec<String>>>) {
    fake_route_saying(name, "{\"ok\":{}}").await
}

async fn routed_tool_request(daemon: &Daemon<FakeSessions>, from: &str, project: &str) -> Reply {
    ask(
        daemon,
        Request::Routed {
            from: from.to_string(),
            request: Box::new(Request::Tool {
                name: "lazygit".to_string(),
                dir: Some("/home/p/x".to_string()),
                project: Some(project.to_string()),
                argv: vec![],
                env: vec![],
            }),
        },
    )
    .await
}

#[tokio::test]
async fn a_routed_tool_is_drawn_on_the_client_screen_not_here() {
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&project, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master], Box::new(|_| {})).await;
    let (route, seen) = fake_route("route-tool").await;
    daemon.bind_route(&project, route).await;

    let reply = routed_tool_request(&daemon, &project, &project).await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{seen:?}");
    let request: den_protocol::ClientRequest = serde_json::from_str(&seen[0]).unwrap();
    assert_eq!(
        request,
        den_protocol::ClientRequest::EnsureTab {
            project: project.clone(),
            session: format!("{project}:lazygit"),
        }
    );
    // Nothing was drawn on this machine.
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    // And only a name crossed: the host keeps the command for itself.
    assert!(!seen[0].contains("lazygit\"]"), "{seen:?}");
    let Reply::Ok(attach) = ask(
        &daemon,
        Request::AttachSession {
            session: format!("{project}:lazygit"),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session failed");
    };
    assert_eq!(attach["attach"]["argv"], serde_json::json!(["lazygit"]));
}

#[tokio::test]
async fn a_tool_whose_screen_has_nothing_of_the_project_is_drawn_here() {
    // The client screen answers "not open from ... here": its dend restarted
    // and no tab of the project is left there. The user asked for a tool in
    // this session, so it opens on this screen instead of failing.
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&project, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master], Box::new(|_| {})).await;
    let (route, seen) = fake_route_saying(
        "route-lost-project",
        "{\"err\":{\"code\":\"not-found\",\"message\":\"project is not open from testhost here\"}}",
    )
    .await;
    daemon.bind_route(&project, route).await;

    let reply = routed_tool_request(&daemon, &project, &project).await;
    assert_eq!(seen.lock().unwrap().len(), 1, "the screen was asked first");
    match reply {
        // The refusal was not passed on: the tool ran here, where this dend
        // has no window for the project yet (its own error, not the client's).
        Reply::Err(error) => {
            assert_eq!(
                error.code,
                den_protocol::ErrorCode::SpawnFailed,
                "{error:?}"
            );
            assert!(error.message.contains("den open first"), "{error:?}");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_routed_tool_that_is_already_attached_is_only_focused() {
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let tool = naming::tool_name(&project, "lazygit");
    let mut master = session(&project, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master, session(&tool, 1)], Box::new(|_| {})).await;
    let (route, seen) = fake_route("route-focus").await;
    daemon.bind_route(&project, route).await;
    let reply = routed_tool_request(&daemon, &project, &project).await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let request: den_protocol::ClientRequest =
        serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
    assert_eq!(
        request,
        den_protocol::ClientRequest::FocusTab { session: tool }
    );
}

#[tokio::test]
async fn a_dead_route_is_dropped_and_the_action_falls_back_to_this_screen() {
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&project, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master], Box::new(|_| {})).await;
    daemon
        .bind_route(&project, "/nonexistent/den/route.sock".to_string())
        .await;
    let reply = routed_tool_request(&daemon, &project, &project).await;
    // The local path answers (it has no window to add a tab to here, which
    // is an error of its own); what matters is the route is gone.
    let _ = reply;
    assert!(daemon.session_routes.routes_empty().await);
}

#[tokio::test]
async fn a_caller_without_a_route_is_handled_as_if_it_were_not_routed() {
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let daemon = test_daemon(vec![session(&project, 1)], Box::new(|_| {})).await;
    let routed = routed_tool_request(&daemon, "nobody", &project).await;
    let plain = ask(
        &daemon,
        Request::Tool {
            name: "lazygit".to_string(),
            dir: Some("/home/p/x".to_string()),
            project: Some(project.clone()),
            argv: vec![],
            env: vec![],
        },
    )
    .await;
    assert_eq!(routed, plain);
}

#[tokio::test]
async fn a_routed_open_of_a_new_project_plans_its_sessions_and_hands_them_to_the_client() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let (route, seen) = fake_route("route-open").await;
    daemon.bind_route("shell", route).await;
    let reply = ask(
        &daemon,
        Request::Routed {
            from: "shell".to_string(),
            request: Box::new(Request::Open {
                dir: Some("/home/p/newproj".to_string()),
                cmd: vec![],
                attach: false,
                mode: None,
                reopen: false,
            }),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let name = naming::project_name(std::path::Path::new("/home/p/newproj"));
    let request: den_protocol::ClientRequest =
        serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
    let den_protocol::ClientRequest::OpenProject {
        project,
        members,
        from,
    } = request
    else {
        panic!("expected open-project");
    };
    assert_eq!(project, name);
    assert!(!members.is_empty());
    assert_eq!(from, None, "an open that does not attach opens a window");
    // Each planned member is created by the host's own attach-session.
    let Reply::Ok(attach) = ask(
        &daemon,
        Request::AttachSession {
            session: members[0].clone(),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session of a planned session failed");
    };
    assert_eq!(attach["existing"], false);
    assert_eq!(attach["attach"]["dir"], "/home/p/newproj");
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_routed_open_that_attaches_names_the_asking_tab() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let (route, seen) = fake_route("route-open-attach").await;
    daemon.bind_route("ssh-newproject-123", route).await;
    let reply = ask(
        &daemon,
        Request::Routed {
            from: "ssh-newproject-123".to_string(),
            request: Box::new(Request::Open {
                dir: Some("/home/p/newproj".to_string()),
                cmd: vec![],
                attach: true,
                mode: None,
                reopen: false,
            }),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let request: den_protocol::ClientRequest =
        serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
    assert_eq!(
        request,
        den_protocol::ClientRequest::OpenProject {
            project: naming::project_name(std::path::Path::new("/home/p/newproj")),
            members: vec![naming::project_name(std::path::Path::new(
                "/home/p/newproj"
            ))],
            from: Some("ssh-newproject-123".to_string()),
        }
    );
}

#[tokio::test]
async fn opening_a_project_here_takes_it_back_from_the_client_screen() {
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let mut master = session(&project, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master], Box::new(|_| {})).await;
    let (route, seen) = fake_route("route-back").await;
    daemon.bind_route(&project, route).await;
    daemon.take_back(&project).await;
    let request: den_protocol::ClientRequest =
        serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
    assert_eq!(
        request,
        den_protocol::ClientRequest::Close {
            project: project.clone()
        }
    );
    assert!(daemon.session_routes.routes_empty().await);
}

/// The local sessions that have clients, as a list does before asking who
/// views them.
async fn attached_names(daemon: &Daemon<FakeSessions>) -> Vec<String> {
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

/// A process whose command line is `<sh> <dir>/zmx attach <session> ...`:
/// what the host sees of a client screen's attach.
fn fake_zmx_attach(session: &str) -> std::process::Child {
    let dir = crate::testutil::unique_dir("fake-zmx");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("zmx");
    std::fs::write(&script, "#!/bin/sh\nwhile :; do sleep 1; done\n").unwrap();
    let mut child = std::process::Command::new("sh")
        .arg(&script)
        .args(["attach", session, "den", "gate", "--", "x"])
        .spawn()
        .unwrap();
    // The command line is only the script's once the shell has exec'd.
    let cmdline = format!("/proc/{}/cmdline", child.id());
    for _ in 0..200 {
        let raw = std::fs::read(&cmdline).unwrap_or_default();
        if raw.windows(session.len()).any(|w| w == session.as_bytes()) {
            return child;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    child.kill().ok();
    let _ = child.wait();
    panic!("the fake zmx attach never showed its command line");
}

/// Waits for `child` to exit, killing it and failing if it does not: a
/// regression must fail the test, not hang it.
fn exit_within(child: &mut std::process::Child, secs: u64) -> std::process::ExitStatus {
    for _ in 0..secs * 20 {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    child.kill().ok();
    let _ = child.wait();
    panic!("the process was not ended");
}

#[tokio::test]
async fn take_back_ends_the_client_attach_and_refuses_a_reconnect() {
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let tool = format!("{project}:lazygit");
    let mut master = session(&project, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master, session(&tool, 1)], Box::new(|_| {})).await;
    let mut attach = fake_zmx_attach(&tool);
    let (route, _seen) = fake_route("route-end").await;
    daemon
        .attach_session(
            &tool,
            Some(route),
            Some("notebook".to_string()),
            Some(attach.id()),
        )
        .await
        .unwrap();
    // While the client views it, listings say where from.
    let viewed = daemon.viewed_from(&attached_names(&daemon).await).await;
    assert_eq!(viewed.get(&tool).map(String::as_str), Some("notebook"));

    daemon.take_back(&project).await;

    // The host ended the attach itself, with the client never answering.
    let status = exit_within(&mut attach, 5);
    assert!(!status.success(), "the attach should have been signalled");
    assert!(daemon.session_routes.viewers_empty().await);
    assert!(
        daemon
            .viewed_from(&attached_names(&daemon).await)
            .await
            .is_empty()
    );
    // A tab of that screen that reconnects by itself is refused, with a
    // code the wrapper does not retry.
    let (again, _s) = fake_route("route-again").await;
    let refused = daemon
        .attach_session(&tool, Some(again.clone()), None, None)
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::TakenOver);
    assert_ne!(refused.exit_code(), 255);
    // Opening the project afresh on that screen (its claim) lifts it.
    let reply = ask(
        &daemon,
        Request::Claim {
            project: project.clone(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    assert!(
        daemon
            .attach_session(&tool, Some(again), None, None)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn tools_are_restored_here_right_after_a_take_over() {
    // The client's attaches end asynchronously. The host must see its tool
    // sessions free before it restores the project, or it skips every tool
    // as "attached" and opens a single tab.
    let tool = "abcd1234-den:lazygit";
    let daemon = tool_daemon(
        vec![session("abcd1234-den", 1), session(tool, 1)],
        "abcd1234-den",
    )
    .await;
    *daemon.sessions.detach_after.lock().unwrap() = Some(0);
    let mut attach = fake_zmx_attach(tool);
    let (route, _seen) = fake_route("route-restore").await;
    daemon
        .attach_session(tool, Some(route), None, Some(attach.id()))
        .await
        .unwrap();
    daemon.take_back("abcd1234-den").await;
    exit_within(&mut attach, 5);
    let (_, errors) = daemon.restore_members(None, "abcd1234-den").await;
    assert!(errors.is_empty(), "{errors:?}");
    // One tab, for the tool: the project's own session gets none.
    let launches = daemon.sessions.launches.lock().unwrap().clone();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert!(
        launches[0].iter().any(|a| a.contains("lazygit")),
        "{launches:?}"
    );
}

#[tokio::test]
async fn a_project_the_host_draws_again_lifts_the_take_over() {
    // After a take-over, `n` or `den tool` on the client screen makes the
    // host open tabs there: those must not be refused.
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let tool = naming::tool_name(&project, "lazygit");
    let daemon = test_daemon(vec![session(&tool, 1)], Box::new(|_| {})).await;
    daemon.session_routes.mark_taken_back(&project).await;
    let (route, _seen) = fake_route("route-lift").await;
    daemon
        .send_route(
            &route,
            &den_protocol::ClientRequest::EnsureTab {
                project: project.clone(),
                session: tool.clone(),
            },
        )
        .await
        .ok();
    assert!(daemon.session_routes.taken_back_empty().await);
    assert!(
        daemon
            .attach_session(&tool, Some("/run/x/r.sock".to_string()), None, None)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn focusing_a_session_a_client_views_takes_the_project_back() {
    let tool = "abcd1234-den:lazygit";
    let daemon = tool_daemon(
        vec![session("abcd1234-den", 1), session(tool, 1)],
        "abcd1234-den",
    )
    .await;
    let mut attach = fake_zmx_attach(tool);
    let (route, _seen) = fake_route("route-focus").await;
    daemon
        .attach_session(
            tool,
            Some(route),
            Some("notebook".into()),
            Some(attach.id()),
        )
        .await
        .unwrap();
    let reply = ask(
        &daemon,
        Request::Focus {
            session: tool.to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    exit_within(&mut attach, 5);
    assert!(!daemon.has_viewers("abcd1234-den").await);
}

/// A client screen's tab: the `zmx attach` its ssh turned into, with the
/// reverse-forwarded route in the command that started it.
fn fake_client_tab(session: &str, client: &str, route: &str) -> std::process::Child {
    let dir = crate::testutil::unique_dir("fake-client");
    let script = dir.join("zmx");
    std::fs::write(&script, "#!/bin/sh\nwhile :; do sleep 1; done\n").unwrap();
    let mut child = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!(
            "DEN_ROUTE={route} sh {} attach {session} den gate -- x",
            script.display()
        ))
        .env("DEN_SESSION", session)
        .env("DEN_CLIENT", client)
        .spawn()
        .unwrap();
    let cmdline = format!("/proc/{}/cmdline", child.id());
    for _ in 0..200 {
        let raw = std::fs::read(&cmdline).unwrap_or_default();
        if raw.windows(session.len()).any(|w| w == session.as_bytes()) {
            return child;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    child.kill().ok();
    let _ = child.wait();
    panic!("the fake client tab never showed its command line");
}

#[tokio::test]
async fn a_client_screen_that_outlived_a_restart_shows_up_again() {
    // An upgrade restarts dend while the client's tabs keep their ssh: the
    // listing has to name the screen that draws them, and the route has to
    // come back, or images and routed requests have nowhere to go.
    let project = "abcd1234-den";
    let tool = "abcd1234-den:lazygit";
    let mut master = session(project, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master, session(tool, 1)], Box::new(|_| {})).await;
    let (route, _seen) = fake_route("route-restart").await;
    let mut tab = fake_client_tab(tool, "notebook", &route);
    assert!(
        daemon
            .viewed_from(&attached_names(&daemon).await)
            .await
            .is_empty()
    );
    daemon.recover_viewers().await;
    let viewed = daemon.viewed_from(&attached_names(&daemon).await).await;
    assert_eq!(viewed.get(tool).map(String::as_str), Some("notebook"));
    assert_eq!(
        daemon.session_routes.route(tool).await.as_deref(),
        Some(route.as_str())
    );
    assert!(daemon.remote_owned(None, project).await);
    tab.kill().unwrap();
    let _ = tab.wait();
}

#[tokio::test]
async fn a_viewer_recorded_by_an_attach_is_not_replaced_by_the_scan() {
    let tool = "abcd1234-den:lazygit";
    let daemon = test_daemon(vec![session(tool, 1)], Box::new(|_| {})).await;
    let mut attach = fake_zmx_attach(tool);
    let (route, _seen) = fake_route("route-recorded").await;
    daemon
        .attach_session(
            tool,
            Some(route.clone()),
            Some("notebook".into()),
            Some(attach.id()),
        )
        .await
        .unwrap();
    let (other, _seen) = fake_route("route-scan").await;
    let mut tab = fake_client_tab(tool, "elsewhere", &other);
    daemon.recover_viewers().await;
    let viewed = daemon.viewed_from(&attached_names(&daemon).await).await;
    assert_eq!(viewed.get(tool).map(String::as_str), Some("notebook"));
    assert_eq!(
        daemon.session_routes.route(tool).await.as_deref(),
        Some(route.as_str())
    );
    tab.kill().unwrap();
    let _ = tab.wait();
    attach.kill().unwrap();
    let _ = attach.wait();
}

#[tokio::test]
async fn a_viewer_whose_attach_is_gone_is_forgotten() {
    // The client detached on its own: nothing marks the session as viewed
    // any more, and the binding does not pile up.
    let tool = "abcd1234-den:lazygit";
    let daemon = test_daemon(vec![session(tool, 1)], Box::new(|_| {})).await;
    let mut attach = fake_zmx_attach(tool);
    let (route, _seen) = fake_route("route-gone").await;
    daemon
        .attach_session(
            tool,
            Some(route),
            Some("notebook".into()),
            Some(attach.id()),
        )
        .await
        .unwrap();
    let local = attached_names(&daemon).await;
    assert_eq!(daemon.viewed_from(&local).await.len(), 1);
    attach.kill().unwrap();
    let _ = attach.wait();
    assert!(daemon.viewed_from(&local).await.is_empty());
    assert!(daemon.session_routes.viewers_empty().await);
    assert!(daemon.session_routes.routes_empty().await);
}

#[tokio::test]
async fn the_sweep_forgets_a_dead_viewer_without_a_listing() {
    // `attach_session` sweeps through this, and it has no attached list to
    // pass: the sweep must not depend on one.
    let tool = "abcd1234-den:lazygit";
    let daemon = test_daemon(vec![session(tool, 1)], Box::new(|_| {})).await;
    let mut attach = fake_zmx_attach(tool);
    let (route, _seen) = fake_route("route-sweep").await;
    daemon
        .attach_session(
            tool,
            Some(route),
            Some("notebook".into()),
            Some(attach.id()),
        )
        .await
        .unwrap();
    assert_eq!(daemon.session_routes.viewer_count().await, 1);
    attach.kill().unwrap();
    let _ = attach.wait();
    daemon.sweep_dead_viewers().await;
    assert!(daemon.session_routes.viewers_empty().await);
    assert!(daemon.session_routes.routes_empty().await);
}

#[tokio::test]
async fn a_tab_left_open_across_a_restart_still_carries_its_clipboard() {
    // The forwards of attached tabs are in memory only, and an upgrade
    // restarts dend while the tabs keep their ssh: their sockets are on disk,
    // so the bridge finds them again instead of staying silent.
    let daemon = remote_daemon(vec![]).await;
    let dir = crate::testutil::unique_dir("clip-forwards");
    std::fs::create_dir_all(&dir).unwrap();
    daemon.socket_dir.set(dir.clone()).unwrap();
    let tab = dir.join("clip-0123abcd-00000000000000ff.sock");
    let _live = UnixListener::bind(&tab).unwrap();
    let not_a_tab = dir.join("client-0123abcd.sock");
    let _other = UnixListener::bind(&not_a_tab).unwrap();

    let forwards = daemon.clipboard_forwards();
    assert_eq!(forwards, vec![tab.display().to_string()], "{forwards:?}");
}

#[tokio::test]
async fn a_route_of_a_tab_still_attached_survives_a_restart() {
    // `attach-session` hands the session to zmx, which keeps no DEN_ROUTE:
    // after a restart the route is only in this dend's own notes.
    let dir = crate::testutil::unique_dir("routes-restart");
    std::fs::create_dir_all(&dir).unwrap();
    let (route, seen) = fake_route("route-restart").await;
    let before = remote_daemon(vec![]).await;
    before.socket_dir.set(dir.clone()).unwrap();
    before.bind_route("sess", route).await;

    let after = remote_daemon(vec![]).await;
    after.socket_dir.set(dir.clone()).unwrap();
    after.recover_routes().await;
    after.push_clipboard(&image("image/png", b"png")).await;
    crate::testutil::eventually("the image went over the recovered route", || {
        !seen.lock().unwrap().is_empty()
    })
    .await;
}

#[tokio::test]
async fn a_route_whose_socket_is_gone_is_forgotten() {
    let dir = crate::testutil::unique_dir("routes-gone");
    std::fs::create_dir_all(&dir).unwrap();
    let gone = dir.join("nobody-listens.sock");
    std::fs::write(
        dir.join("den-routes"),
        format!("sess\t{}\n", gone.display()),
    )
    .unwrap();
    let daemon = remote_daemon(vec![]).await;
    daemon.socket_dir.set(dir.clone()).unwrap();
    daemon.recover_routes().await;
    assert!(daemon.session_routes.routes_empty().await);
    assert_eq!(std::fs::read_to_string(dir.join("den-routes")).unwrap(), "");
}

#[tokio::test]
async fn a_registered_host_has_its_client_socket_without_any_open() {
    // A tab left open on that host keeps a route to this socket; a `den tool`
    // inside it must not find a dead file after this dend restarted.
    let daemon = remote_daemon(vec![]).await;
    let dir = crate::testutil::unique_dir("client-sockets");
    std::fs::create_dir_all(&dir).unwrap();
    daemon.socket_dir.set(dir.clone()).unwrap();
    daemon.bind_client_sockets().await;
    let (path, listening) = daemon.client_socket_state("testhost").await;
    let path = path.expect("a socket path");
    assert!(path.starts_with(&dir), "bound outside the runtime dir");
    assert!(path.exists(), "not bound");
    assert!(listening, "nothing listens on {}", path.display());
    daemon.bind_client_sockets().await;
    assert_eq!(
        daemon.session_routes.client_socket_count(),
        1,
        "bound twice"
    );
}

#[tokio::test]
async fn a_route_with_no_listener_counts_as_nothing_sent() {
    let daemon = remote_daemon(vec![]).await;
    let dead = crate::testutil::unique_dir("route-missing").join("nobody.sock");
    let fail = daemon
        .send_route_within(
            &dead.display().to_string(),
            &den_protocol::ClientRequest::FocusTab {
                session: "abcd1234-den".to_string(),
            },
            std::time::Duration::from_millis(200),
        )
        .await;
    assert!(
        matches!(
            fail,
            Err(crate::server::remote_driven::RouteFail::ConnectFailed(_))
        ),
        "a missing socket is retried, not reported: {fail:?}"
    );
}

#[tokio::test]
async fn a_route_that_closes_without_answering_is_gone() {
    let daemon = remote_daemon(vec![]).await;
    let dir = crate::testutil::unique_dir("route-closed");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("route.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            drop(stream);
        }
    });
    let fail = daemon
        .send_route_within(
            &path.display().to_string(),
            &den_protocol::ClientRequest::FocusTab {
                session: "abcd1234-den".to_string(),
            },
            std::time::Duration::from_millis(200),
        )
        .await;
    assert!(
        matches!(
            fail,
            Err(crate::server::remote_driven::RouteFail::Dropped(_))
        ),
        "a closed route is gone, not slow: {fail:?}"
    );
}

#[tokio::test]
async fn a_route_that_stays_silent_is_only_down() {
    let daemon = remote_daemon(vec![]).await;
    let dir = crate::testutil::unique_dir("route-silent");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("route.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            std::mem::forget(stream);
        }
    });
    let fail = daemon
        .send_route_within(
            &path.display().to_string(),
            &den_protocol::ClientRequest::FocusTab {
                session: "abcd1234-den".to_string(),
            },
            std::time::Duration::from_millis(100),
        )
        .await;
    assert!(
        matches!(
            fail,
            Err(crate::server::remote_driven::RouteFail::NoReply(_))
        ),
        "a slow screen keeps its route: {fail:?}"
    );
}

#[tokio::test]
async fn an_unanswered_route_does_not_take_the_project_from_its_own_screen() {
    // `den focus` runs inside a tab shown on a client screen (den.nvim does
    // it on every edit). A hiccup on that screen's route must neither draw
    // on this screen nor take the project back from the screen asking.
    let tool = "abcd1234-den:lazygit";
    let daemon = tool_daemon(
        vec![session("abcd1234-den", 1), session(tool, 1)],
        "abcd1234-den",
    )
    .await;
    let mut attach = fake_zmx_attach(tool);
    let dead = crate::testutil::unique_dir("dead-route").join("nobody.sock");
    daemon
        .attach_session(
            tool,
            Some(dead.display().to_string()),
            Some("notebook".into()),
            Some(attach.id()),
        )
        .await
        .unwrap();
    for (request, drawn_on_the_route) in [
        (
            Request::Focus {
                session: tool.to_string(),
            },
            true,
        ),
        (
            Request::Restore {
                project: Some("abcd1234-den".to_string()),
            },
            false,
        ),
    ] {
        let reply = ask(
            &daemon,
            Request::Routed {
                from: tool.to_string(),
                request: Box::new(request),
            },
        )
        .await;
        if drawn_on_the_route {
            let Reply::Err(error) = &reply else {
                panic!("a viewed screen keeps its project: {reply:?}");
            };
            assert_eq!(error.code, ErrorCode::UnreachableHost, "{reply:?}");
        } else {
            assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
        }
    }
    assert!(attach.try_wait().unwrap().is_none(), "the attach was ended");
    assert!(daemon.session_routes.taken_back_empty().await);
    assert!(
        daemon.has_viewers("abcd1234-den").await,
        "the viewer was dropped"
    );
    assert!(
        daemon.session_routes.route(tool).await.is_some(),
        "the route was dropped"
    );
    attach.kill().unwrap();
    let _ = attach.wait();
}

#[tokio::test]
async fn a_reused_pid_is_not_signalled() {
    // The recorded pid now belongs to another process (here: the viewer's
    // start time no longer matches): it is not a viewer and is left alone.
    let tool = "abcd1234-den:lazygit";
    let daemon = test_daemon(vec![session(tool, 1)], Box::new(|_| {})).await;
    let mut attach = fake_zmx_attach(tool);
    let (route, _seen) = fake_route("route-reuse").await;
    daemon
        .attach_session(tool, Some(route), None, Some(attach.id()))
        .await
        .unwrap();
    daemon.session_routes.set_viewer_start(tool, Some(1)).await;
    daemon.take_back("abcd1234-den").await;
    assert!(
        attach.try_wait().unwrap().is_none(),
        "a reused pid was signalled"
    );
    attach.kill().unwrap();
    let _ = attach.wait();
}

#[tokio::test]
async fn a_failed_open_keeps_the_take_over_mark() {
    let tool = "abcd1234-den:lazygit";
    let daemon = test_daemon(vec![session(tool, 1)], Box::new(|_| {})).await;
    daemon.session_routes.mark_taken_back("abcd1234-den").await;
    let dead = crate::testutil::unique_dir("dead-open").join("nobody.sock");
    let sent = daemon
        .send_route(
            &dead.display().to_string(),
            &den_protocol::ClientRequest::EnsureTab {
                project: "abcd1234-den".to_string(),
                session: tool.to_string(),
            },
        )
        .await;
    assert!(sent.is_err());
    assert!(daemon.session_routes.is_taken_back("abcd1234-den").await);
}

#[tokio::test]
async fn take_back_signals_only_a_real_zmx_attach() {
    // Pids are reused: a recorded pid that is some other process is left alone.
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let tool = format!("{project}:lazygit");
    let daemon = test_daemon(vec![session(&tool, 1)], Box::new(|_| {})).await;
    let mut bystander = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let (route, _seen) = fake_route("route-bystander").await;
    daemon
        .attach_session(&tool, Some(route), None, Some(bystander.id()))
        .await
        .unwrap();
    daemon.take_back(&project).await;
    assert!(
        bystander.try_wait().unwrap().is_none(),
        "bystander was killed"
    );
    bystander.kill().unwrap();
    let _ = bystander.wait();
}

#[tokio::test]
async fn list_names_the_screen_that_views_a_session() {
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let tool = format!("{project}:lazygit");
    let mut member = session(&tool, 1);
    member.labels.insert("project".to_string(), project.clone());
    member.labels.insert("kind".to_string(), "tool".to_string());
    let daemon = test_daemon(vec![member], Box::new(|_| {})).await;
    let (route, _seen) = fake_route("route-list").await;
    let mut attach = fake_zmx_attach(&tool);
    daemon
        .attach_session(
            &tool,
            Some(route),
            Some("notebook".to_string()),
            Some(attach.id()),
        )
        .await
        .unwrap();
    let Reply::Ok(list) = ask(
        &daemon,
        Request::List {
            kind: None,
            host: None,
        },
    )
    .await
    else {
        panic!("list failed");
    };
    let infos: Vec<den_protocol::SessionInfo> = serde_json::from_value(list).unwrap();
    let by_name = |n: &str| infos.iter().find(|i| i.name == n).unwrap().clone();
    assert_eq!(by_name(&tool).viewed_from.as_deref(), Some("notebook"));
    // The project has no window here, but is shown as living on the notebook.
    let project_info = by_name(&project);
    assert_eq!(project_info.viewed_from.as_deref(), Some("notebook"));
    attach.kill().unwrap();
    let _ = attach.wait();
}

#[test]
fn client_names_are_plain_host_names() {
    use super::remote_driven::clean_client;
    assert_eq!(
        clean_client(Some("notebook".into())).as_deref(),
        Some("notebook")
    );
    assert_eq!(clean_client(Some("a b".into())), None);
    assert_eq!(clean_client(Some("x;rm".into())), None);
    assert_eq!(clean_client(Some(String::new())), None);
    assert_eq!(clean_client(Some("x".repeat(65))), None);
    assert_eq!(clean_client(None), None);
}

#[tokio::test]
async fn claim_closes_only_a_window_this_machine_has() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let reply = ask(
        &daemon,
        Request::Claim {
            project: "abcd1234-den".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let reply = ask(
        &daemon,
        Request::Claim {
            project: "../x".to_string(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Err(_)), "{reply:?}");
}

#[tokio::test]
async fn attach_session_makes_the_landing_shell_of_a_host() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::AttachSession {
            session: "ssh-laptop".to_string(),
            route: None,
            client: None,
        },
    )
    .await
    else {
        panic!("attach-session failed");
    };
    assert_eq!(value["attach"]["labels"], serde_json::json!(["kind=ssh"]));
    assert_eq!(value["attach"]["argv"].as_array().unwrap().len(), 1);
    assert!(
        value["attach"]["argv"][0]
            .as_str()
            .unwrap()
            .starts_with('/')
    );
}

#[tokio::test]
async fn a_project_drawn_on_another_screen_is_not_auto_restored() {
    // Host side: a bound route.
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let tool = naming::tool_name(&project, "lazygit");
    let mut master = session(&project, 1);
    master.cwd = Some("file:///home/p/x".to_string());
    let daemon = test_daemon(vec![master, session(&tool, 0)], Box::new(|_| {})).await;
    daemon
        .bind_route(&tool, "/run/x/route.sock".to_string())
        .await;
    let (restored, errors) = daemon.restore_members(None, &project).await;
    assert!(restored.is_empty() && errors.is_empty());
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
    // Client side: a project this dend opened from the host.
    let daemon = remote_daemon(vec![]).await;
    client_open(&daemon, "abcd1234-den");
    let (restored, errors) = daemon
        .restore_members(Some("testhost"), "abcd1234-den")
        .await;
    assert!(restored.is_empty() && errors.is_empty());
    assert!(daemon.sessions.launches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_host_cannot_open_more_than_its_budget_of_tabs_per_minute() {
    use den_protocol::ClientRequest as C;
    let daemon = remote_daemon(vec![]).await;
    client_open(&daemon, "abcd1234-den");
    let mut refused = false;
    for i in 0..70 {
        let r = daemon
            .handle_client(
                "testhost",
                C::EnsureTab {
                    project: "abcd1234-den".to_string(),
                    session: format!("abcd1234-den:t{i}"),
                },
            )
            .await;
        if r.is_err() {
            refused = true;
            assert!(i >= 60, "refused too early at {i}");
            break;
        }
    }
    assert!(refused, "no limit");
    assert!(daemon.sessions.launches.lock().unwrap().len() <= 60);
}

#[tokio::test]
async fn a_registered_tab_keeps_its_project_addressable_after_a_dend_restart() {
    use den_protocol::ClientRequest as C;
    let daemon = remote_daemon(vec![]).await;
    // `opened` is empty (a fresh dend); a wrapper registers its tab.
    let reply = ask(
        &daemon,
        Request::RemoteArgv {
            host: "testhost".to_string(),
            session: "abcd1234-den:nvim".to_string(),
            surface: Some("0x9".to_string()),
            pid: None,
        },
    )
    .await;
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
    let r = daemon
        .handle_client(
            "testhost",
            C::EnsureTab {
                project: "abcd1234-den".to_string(),
                session: "abcd1234-den:lazygit".to_string(),
            },
        )
        .await;
    assert!(r.is_ok(), "{r:?}");
}

#[tokio::test]
async fn ssh_on_an_unregistered_host_says_how_to_register_it() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(
        &daemon,
        Request::Ssh {
            host: "stranger.example".to_string(),
            args: vec![],
            plain: false,
            attach: false,
        },
    )
    .await
    else {
        panic!("ssh failed");
    };
    assert!(value["hint"].as_str().unwrap().contains("den host add"));
}

#[tokio::test]
async fn a_status_change_of_a_viewed_session_is_relayed_to_its_screen() {
    let tool = "abcd1234-den:vibe";
    let daemon = tool_daemon(
        vec![session("abcd1234-den", 1), session(tool, 1)],
        "abcd1234-den",
    )
    .await;
    let mut attach = fake_zmx_attach(tool);
    let (route, seen) = fake_route("route-status").await;
    daemon
        .attach_session(
            tool,
            Some(route),
            Some("notebook".into()),
            Some(attach.id()),
        )
        .await
        .unwrap();
    Daemon::spawn_status_relay(daemon.clone());
    daemon.bus.publish(|seq| Event::StatusChanged {
        seq,
        session: tool.to_string(),
        status: "blocked".to_string(),
    });
    crate::testutil::eventually("status relayed", || {
        seen.lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("\"op\":\"status\""))
    })
    .await;
    let line = seen.lock().unwrap()[0].clone();
    assert_eq!(
        serde_json::from_str::<den_protocol::ClientRequest>(&line).unwrap(),
        den_protocol::ClientRequest::Status {
            session: tool.to_string(),
            status: "blocked".to_string(),
        }
    );
    attach.kill().ok();
    let _ = attach.wait();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_relay_survives_a_status_nobody_views() {
    // A session no client screen shows has no route: there is nothing to
    // send it to, and a failed send must not end the relay task.
    let tool = "abcd1234-den:vibe";
    let daemon = tool_daemon(
        vec![session("abcd1234-den", 1), session(tool, 1)],
        "abcd1234-den",
    )
    .await;
    Daemon::spawn_status_relay(daemon.clone());
    for status in ["working", "blocked"] {
        daemon.bus.publish(|seq| Event::StatusChanged {
            seq,
            session: tool.to_string(),
            status: status.to_string(),
        });
    }
    // The relay is still alive after events it could not place.
    let (route, seen) = fake_route("route-status-clear").await;
    daemon.bind_route(tool, route).await;
    daemon.bus.publish(|seq| Event::StatusChanged {
        seq,
        session: tool.to_string(),
        status: "blocked".to_string(),
    });
    crate::testutil::eventually("status relayed", || !seen.lock().unwrap().is_empty()).await;
}

#[tokio::test]
async fn a_relayed_status_is_kept_as_the_remote_address() {
    let daemon = remote_daemon(vec![]).await;
    let mut live = daemon.bus.live();
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::Status {
                session: "abcd1234-den:vibe".to_string(),
                // A remote status is written to this terminal too.
                status: "blocked\u{1b}[31m".to_string(),
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    assert_eq!(
        daemon.status.get("testhost/abcd1234-den:vibe").as_deref(),
        Some("blocked[31m")
    );
    match live.try_recv() {
        Ok(Event::StatusChanged {
            session, status, ..
        }) => {
            assert_eq!(session, "testhost/abcd1234-den:vibe");
            assert_eq!(status, "blocked[31m");
        }
        other => panic!("expected a status event, got {other:?}"),
    }
}

#[tokio::test]
async fn a_relayed_status_needs_a_plain_session_name() {
    let daemon = remote_daemon(vec![]).await;
    for bad in ["../x", "a/b", "-rf", "a\u{1b}[31m"] {
        let reply = daemon
            .handle_client(
                "testhost",
                den_protocol::ClientRequest::Status {
                    session: bad.to_string(),
                    status: "blocked".to_string(),
                },
            )
            .await;
        assert!(reply.is_err(), "{bad:?} was accepted");
    }
}

#[tokio::test]
async fn a_relayed_status_survives_local_refreshes_and_goes_with_its_session() {
    let daemon = remote_daemon(vec![]).await;
    let address = "testhost/abcd1234-den:vibe";
    daemon
        .set_host_table("testhost", vec![host_session("abcd1234-den:vibe", 10, 1)])
        .await;
    daemon.status.relay(address, "blocked");
    daemon
        .set_table(vec![tool_session("abcd1234-den:vibe")])
        .await;
    assert_eq!(
        daemon.status.get(address).as_deref(),
        Some("blocked"),
        "a local table refresh must not drop a remote status"
    );
    let reply = ask(
        &daemon,
        Request::Status {
            session: Some(address.to_string()),
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["session"], address);
    assert_eq!(value["status"], "blocked");

    daemon.set_host_table("testhost", vec![]).await;
    assert!(
        daemon.status.get(address).is_none(),
        "the status goes when its session leaves the host's table"
    );
}

// --- the clipboard bridge ---

#[derive(Default)]
struct FakeClipboard {
    writes: Mutex<Vec<crate::clipboard::Image>>,
    feed: Mutex<Option<tokio::sync::mpsc::UnboundedSender<crate::clipboard::Image>>>,
    broken: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl crate::clipboard::Clipboard for FakeClipboard {
    async fn watch(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<crate::clipboard::Image>> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        *self.feed.lock().unwrap() = Some(tx);
        Some(rx)
    }

    async fn write(&self, image: &crate::clipboard::Image) -> Result<(), String> {
        if self.broken.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("no clipboard".to_string());
        }
        self.writes.lock().unwrap().push(image.clone());
        Ok(())
    }
}

fn image(mime: &str, data: &[u8]) -> crate::clipboard::Image {
    crate::clipboard::Image {
        mime: mime.to_string(),
        data: data.to_vec(),
    }
}

async fn clipboard_daemon(
    config: Config,
    clipboard: Arc<FakeClipboard>,
) -> Arc<Daemon<FakeSessions>> {
    remote_daemon_with_deps(vec![], config, Some(clipboard)).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_image_copied_here_goes_to_the_host_the_tab_views() {
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let (sock, seen) = fake_route("clip-forward").await;
    daemon.clipboard.add_forward(sock);
    let png = image("image/png", b"\x89PNG not really");
    daemon.push_clipboard(&png).await;
    let request: Request = serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
    assert_eq!(
        request,
        Request::Clipboard {
            mime: "image/png".to_string(),
            data: crate::clipboard::encode_base64(&png.data),
        }
    );
    // The same image read again is not sent again: it is already there.
    daemon.push_clipboard(&png).await;
    assert_eq!(seen.lock().unwrap().len(), 1, "sent twice");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_image_copied_here_goes_to_every_screen_that_views_a_session() {
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let (first, first_seen) = fake_route("clip-view-1").await;
    let (second, second_seen) = fake_route("clip-view-2").await;
    daemon.bind_route("abcd1234-den:vibe", first).await;
    daemon.bind_route("abcd1234-den", second).await;
    daemon.push_clipboard(&image("image/png", b"png")).await;
    for seen in [first_seen, second_seen] {
        let lines = seen.lock().unwrap().clone();
        assert_eq!(lines.len(), 1, "{lines:?}");
        let request: den_protocol::ClientRequest = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(
            request,
            den_protocol::ClientRequest::Clipboard {
                mime: "image/png".to_string(),
                data: crate::clipboard::encode_base64(b"png"),
            }
        );
    }
}

#[tokio::test]
async fn the_clipboard_watch_feeds_the_bridge() {
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let (sock, seen) = fake_route("clip-watch").await;
    daemon.clipboard.add_forward(sock);
    Daemon::spawn_clipboard(daemon.clone());
    crate::testutil::eventually("watch started", || clipboard.feed.lock().unwrap().is_some()).await;
    clipboard
        .feed
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .send(image("image/png", b"png"))
        .unwrap();
    crate::testutil::eventually("image pushed", || !seen.lock().unwrap().is_empty()).await;
}

#[tokio::test]
async fn a_hosts_image_lands_on_this_clipboard() {
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let data = crate::clipboard::encode_base64(b"\x89PNG host side");
    let reply = daemon
        .handle_client(
            "testhost",
            den_protocol::ClientRequest::Clipboard {
                mime: "image/png".to_string(),
                data,
            },
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    assert_eq!(
        clipboard.writes.lock().unwrap().as_slice(),
        [image("image/png", b"\x89PNG host side")]
    );
    // What was just written is not pushed back to the host that sent it.
    let (sock, seen) = fake_route("clip-echo").await;
    daemon.clipboard.add_forward(sock);
    daemon
        .push_clipboard(&image("image/png", b"\x89PNG host side"))
        .await;
    assert!(seen.lock().unwrap().is_empty(), "echoed an image back");
}

#[tokio::test]
async fn a_clipboard_request_writes_the_image_here() {
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let reply = ask(
        &daemon,
        Request::Clipboard {
            mime: "image/png".to_string(),
            data: crate::clipboard::encode_base64(b"png"),
        },
    )
    .await;
    let Reply::Ok(value) = reply else {
        panic!("expected ok, got {reply:?}");
    };
    assert_eq!(value["bytes"], 3);
    assert_eq!(clipboard.writes.lock().unwrap().len(), 1);
    // The screen sending the same image twice must not rewrite it: the
    // second write would drop whatever was copied here in between.
    let _ = ask(
        &daemon,
        Request::Clipboard {
            mime: "image/png".to_string(),
            data: crate::clipboard::encode_base64(b"png"),
        },
    )
    .await;
    assert_eq!(clipboard.writes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_same_image_copied_again_later_is_written_again() {
    // A clip the user emptied in between must fill up again when the other
    // screen copies the very same picture once more.
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let request = Request::Clipboard {
        mime: "image/png".to_string(),
        data: crate::clipboard::encode_base64(b"png"),
    };
    assert!(matches!(ask(&daemon, request.clone()).await, Reply::Ok(_)));
    daemon.clipboard.claim_at(
        image("image/png", b"png").fingerprint(),
        std::time::Instant::now() - Duration::from_secs(3600),
    );
    assert!(matches!(ask(&daemon, request).await, Reply::Ok(_)));
    assert_eq!(clipboard.writes.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn an_image_whose_write_failed_is_taken_again() {
    // A machine without a clipboard answers with an error; the same image
    // arriving once more must be written, not skipped as "already there".
    let clipboard = Arc::new(FakeClipboard::default());
    clipboard
        .broken
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let request = Request::Clipboard {
        mime: "image/png".to_string(),
        data: crate::clipboard::encode_base64(b"png"),
    };
    assert!(matches!(ask(&daemon, request.clone()).await, Reply::Err(_)));
    clipboard
        .broken
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(matches!(ask(&daemon, request).await, Reply::Ok(_)));
    assert_eq!(clipboard.writes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_forward_of_a_closed_tab_is_forgotten() {
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let (sock, _seen) = fake_route("clip-closed").await;
    daemon.clipboard.add_forward(sock.clone());
    assert_eq!(daemon.clipboard_forwards().len(), 1);
    std::fs::remove_file(&sock).unwrap();
    assert!(daemon.clipboard_forwards().is_empty());
}

#[tokio::test]
async fn only_carried_images_are_written_to_the_clipboard() {
    let clipboard = Arc::new(FakeClipboard::default());
    let daemon = clipboard_daemon(Config::default(), clipboard.clone()).await;
    let huge = vec![b'x'; crate::clipboard::MAX_IMAGE_BYTES + 1];
    for (mime, data) in [
        ("text/plain", crate::clipboard::encode_base64(b"hi")),
        (
            "image/png; rm -rf ~",
            crate::clipboard::encode_base64(b"hi"),
        ),
        ("image/png", "not base64!".to_string()),
        ("image/png", String::new()),
        ("image/png", crate::clipboard::encode_base64(&huge)),
    ] {
        let reply = ask(
            &daemon,
            Request::Clipboard {
                mime: mime.to_string(),
                data,
            },
        )
        .await;
        assert!(matches!(reply, Reply::Err(_)), "{mime} was accepted");
    }
    assert!(clipboard.writes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_turned_off_bridge_writes_nothing() {
    let clipboard = Arc::new(FakeClipboard::default());
    let mut config = Config::default();
    config.remote.clipboard = false;
    let daemon = clipboard_daemon(config, clipboard.clone()).await;
    let reply = ask(
        &daemon,
        Request::Clipboard {
            mime: "image/png".to_string(),
            data: crate::clipboard::encode_base64(b"png"),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Err(_)), "{reply:?}");
    assert!(clipboard.writes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_screen_that_attaches_late_learns_the_status_that_is_already_there() {
    // The tool spoke before the tab attached; the relay loop was not
    // listening for it. Attaching sends the status the table holds now, or
    // `den status` here would show nothing until the tool speaks again.
    let tool = "abcd1234-den:vibe";
    let daemon = tool_daemon(
        vec![session("abcd1234-den", 1), session(tool, 1)],
        "abcd1234-den",
    )
    .await;
    daemon.status.relay(tool, "blocked");
    let mut attach = fake_zmx_attach(tool);
    let (route, seen) = fake_route("route-snapshot").await;
    daemon
        .attach_session(tool, Some(route.clone()), None, Some(attach.id()))
        .await
        .unwrap();
    Daemon::spawn_status_snapshot(daemon.clone(), route, tool.to_string());
    crate::testutil::eventually("status snapshot", || !seen.lock().unwrap().is_empty()).await;
    let request: den_protocol::ClientRequest =
        serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
    assert_eq!(
        request,
        den_protocol::ClientRequest::Status {
            session: tool.to_string(),
            status: "blocked".to_string(),
        }
    );
    attach.kill().ok();
    let _ = attach.wait();
}

#[tokio::test]
async fn a_screen_that_attaches_to_a_silent_session_gets_nothing() {
    let tool = "abcd1234-den:vibe";
    let daemon = tool_daemon(
        vec![session("abcd1234-den", 1), session(tool, 1)],
        "abcd1234-den",
    )
    .await;
    let mut attach = fake_zmx_attach(tool);
    let (route, seen) = fake_route("route-snapshot-empty").await;
    daemon
        .attach_session(tool, Some(route.clone()), None, Some(attach.id()))
        .await
        .unwrap();
    Daemon::spawn_status_snapshot(daemon.clone(), route, tool.to_string());
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        seen.lock().unwrap().is_empty(),
        "{:?}",
        seen.lock().unwrap()
    );
    attach.kill().ok();
    let _ = attach.wait();
}

const PING_VERSION_MARK: &str = "VERSION";
const PING_RUNTIME_DIR_MARK: &str = "RUNTIME_DIR";
const CONFIG_PATH_MARK: &str = "CONFIG_PATH";

fn mask_value(text: &mut String, key: &str, mark: &str) {
    let prefix = format!("\"{key}\": \"");
    let Some(start) = text.find(&prefix) else {
        return;
    };
    let start = start + prefix.len();
    let end = start + text[start..].find('"').expect("a closing quote");
    text.replace_range(start..end, mark);
}

fn ok_shape(label: &str, reply: &Reply) -> String {
    let Reply::Ok(value) = reply else {
        panic!("{label}: expected ok, got {reply:?}");
    };
    let mut text = serde_json::to_string_pretty(value).unwrap();
    match label {
        "config-reload" => mask_value(&mut text, "path", CONFIG_PATH_MARK),
        "ping" => {
            mask_value(&mut text, "version", PING_VERSION_MARK);
            mask_value(&mut text, "runtime_dir", PING_RUNTIME_DIR_MARK);
        }
        _ => {}
    }
    format!("{label}\n{text}")
}

fn join_shapes(shapes: Vec<(&str, String)>) -> String {
    shapes
        .into_iter()
        .map(|(_, text)| text)
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn every_data_bearing_reply_keeps_its_shape() {
    let daemon = test_daemon(vec![session("abcd1234-den", 1)], Box::new(|_| {})).await;
    let mut local = Vec::new();
    for (label, request) in [
        (
            "list",
            Request::List {
                kind: None,
                host: None,
            },
        ),
        ("status-all", Request::Status { session: None }),
        (
            "status-one",
            Request::Status {
                session: Some("abcd1234-den".to_string()),
            },
        ),
        (
            "send",
            Request::Send {
                session: "abcd1234-den".to_string(),
                text: Some("hi".to_string()),
            },
        ),
        (
            "capture",
            Request::Capture {
                session: "abcd1234-den".to_string(),
                screen: true,
                format: CaptureFormat::Vt,
            },
        ),
        (
            "env",
            Request::Env {
                session: "abcd1234-den".to_string(),
                key: "FOO".to_string(),
            },
        ),
        (
            "focus",
            Request::Focus {
                session: "abcd1234-den".to_string(),
            },
        ),
        (
            "attach",
            Request::Attach {
                session: "abcd1234-den".to_string(),
            },
        ),
        (
            "claim",
            Request::Claim {
                project: "abcd1234-den".to_string(),
            },
        ),
        (
            "kill",
            Request::Kill {
                sessions: vec!["abcd1234-den".to_string()],
                project: false,
                force: true,
            },
        ),
        (
            "restore",
            Request::Restore {
                project: Some("abcd1234-den".to_string()),
            },
        ),
        (
            "open-local",
            Request::Open {
                dir: Some("/tmp/proj".to_string()),
                cmd: vec![],
                attach: false,
                mode: None,
                reopen: false,
            },
        ),
        ("config-reload", Request::ConfigReload),
        (
            "remote-tab-gone",
            Request::RemoteTabGone {
                host: "testhost".to_string(),
                session: "abcd1234-den".to_string(),
            },
        ),
        ("ping", Request::Ping),
    ] {
        local.push((label, ok_shape(label, &ask(&daemon, request).await)));
    }
    let mut responses = host_key_responses(None);
    responses.extend([
        ("loginctl", ok_output("Linger=yes")),
        ("command -v zmx", ok_output("/usr/bin/zmx")),
        ("pwd -P", ok_output("/home/p/Git/den\n/home/p\nbox\n")),
        ("ping --json", fail_output("den: not found")),
    ]);
    let remote = remote_daemon(responses).await;
    put_host_table(&remote, vec![host_session("abcd1234-den", 10, 1)]).await;
    for (label, request) in [
        (
            "open-remote-ssh",
            Request::Open {
                dir: Some("testhost:/home/p/Git/den".to_string()),
                cmd: vec![],
                attach: false,
                mode: None,
                reopen: false,
            },
        ),
        (
            "ssh-plain-new",
            Request::Ssh {
                host: "testhost".to_string(),
                args: vec![],
                plain: true,
                attach: false,
            },
        ),
        (
            "remote-argv",
            Request::RemoteArgv {
                host: "testhost".to_string(),
                session: "abcd1234-den".to_string(),
                surface: None,
                pid: None,
            },
        ),
        (
            "open-remote-project",
            Request::OpenRemoteProject {
                host: "testhost".to_string(),
                project: "abcd1234-den".to_string(),
                surface: None,
            },
        ),
        (
            "host-add",
            Request::HostAdd {
                user_at_host: "panda@newhost.de".to_string(),
                fingerprint: Some(TEST_FP.to_string()),
                zmx: None,
            },
        ),
    ] {
        local.push((label, ok_shape(label, &ask(&remote, request).await)));
    }
    let project = naming::project_name(std::path::Path::new("/home/p/x"));
    let tool = tool_daemon(vec![session(&project, 1)], &project).await;
    local.push((
        "tool",
        ok_shape(
            "tool",
            &ask(
                &tool,
                Request::Tool {
                    name: "shell".to_string(),
                    dir: Some("/home/p/x".to_string()),
                    project: None,
                    argv: vec![],
                    env: vec![],
                },
            )
            .await,
        ),
    ));
    let mut member = session("abcd1234-den:yazi", 1);
    member.cwd = Some("file:///home/p/x".to_string());
    let attached = test_daemon(vec![member], Box::new(|_| {})).await;
    local.push((
        "attach-session",
        ok_shape(
            "attach-session",
            &ask(
                &attached,
                Request::AttachSession {
                    session: "abcd1234-den:yazi".to_string(),
                    route: None,
                    client: None,
                },
            )
            .await,
        ),
    ));
    let clip = remote_daemon_with_deps(
        vec![],
        Config::default(),
        Some(Arc::new(FakeClipboard {
            writes: Mutex::new(vec![]),
            feed: Mutex::new(None),
            broken: std::sync::atomic::AtomicBool::new(false),
        })),
    )
    .await;
    local.push((
        "clipboard",
        ok_shape(
            "clipboard",
            &ask(
                &clip,
                Request::Clipboard {
                    mime: "image/png".to_string(),
                    data: "aGk=".to_string(),
                },
            )
            .await,
        ),
    ));
    let plain_host = test_daemon(vec![session("ssh-otherhost", 0)], Box::new(|_| {})).await;
    for (label, request) in [
        (
            "ssh-attach-existing",
            Request::Ssh {
                host: "otherhost".to_string(),
                args: vec![],
                plain: false,
                attach: true,
            },
        ),
        (
            "ssh-attach-new",
            Request::Ssh {
                host: "freshhost".to_string(),
                args: vec!["uptime".to_string()],
                plain: false,
                attach: true,
            },
        ),
    ] {
        local.push((label, ok_shape(label, &ask(&plain_host, request).await)));
    }
    let mut den_responses = host_key_responses(None);
    den_responses.extend([
        ("ping --json", ok_output(&ping_json(true))),
        (
            "zmx",
            ok_output(
                "name=abcd1234-den\tclients=1\tcreated=10\tcwd=file:///home/p\tcmd=nvim\tkind=project\tdir=/home/p\n",
            ),
        ),
    ]);
    let den_host = remote_daemon(den_responses).await;
    local.push((
        "ssh-den-mode",
        ok_shape(
            "ssh-den-mode",
            &ask(
                &den_host,
                Request::Ssh {
                    host: "testhost".to_string(),
                    args: vec![],
                    plain: false,
                    attach: false,
                },
            )
            .await,
        ),
    ));
    assert_eq!(join_shapes(local), GOLDEN_REPLY_SHAPES);
}

const GOLDEN_REPLY_SHAPES: &str = r#"list
[
  {
    "attached": true,
    "created": 1700000000,
    "display": "den",
    "kind": "project",
    "name": "abcd1234-den"
  }
]
status-all
{}
status-one
{
  "session": "abcd1234-den",
  "status": null
}
send
{
  "sent": true
}
capture
{
  "capture": "screen dump"
}
env
{
  "value": null
}
focus
{
  "host": null,
  "session": "abcd1234-den"
}
attach
{
  "host": null,
  "session": "abcd1234-den"
}
claim
{
  "claimed": "abcd1234-den"
}
kill
{
  "killed": [
    "abcd1234-den"
  ]
}
restore
{
  "errors": [],
  "restored": [
    "abcd1234-den"
  ]
}
open-local
{
  "existing": false,
  "session": "e44b16a9-proj"
}
config-reload
{
  "notes": [],
  "path": "CONFIG_PATH"
}
remote-tab-gone
{
  "forgot": true
}
ping
{
  "backend": "fake",
  "compositor": true,
  "protocol_version": 1,
  "runtime_dir": "RUNTIME_DIR",
  "version": "VERSION"
}
open-remote-ssh
{
  "existing": false,
  "mode": "ssh",
  "session": "testhost/453a484a-den"
}
ssh-plain-new
{
  "existing": false,
  "session": "testhost/ssh-testhost"
}
remote-argv
{
  "argv": [
    "ssh",
    "-t",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=5",
    "-o",
    "ServerAliveInterval=5",
    "-o",
    "ServerAliveCountMax=3",
    "-o",
    "ControlPath=none",
    "--",
    "testhost",
    "env \"$(command -v den || echo $HOME/.local/bin/den)\" attach-session abcd1234-den"
  ]
}
open-remote-project
{
  "attach": {
    "argv": [
      "den",
      "remote-attach",
      "testhost",
      "abcd1234-den"
    ]
  },
  "errors": [],
  "session": "testhost/abcd1234-den",
  "tabs": []
}
host-add
{
  "host": "panda@newhost.de",
  "linger": true,
  "registered": true,
  "terminfo_pushed": true,
  "warnings": [
    "panda@newhost.de has no zmx and this machine has none to offer: sessions there will not survive your laptop (install zmx on both)"
  ],
  "zmx_note": "missing",
  "zmx_pushed": false,
  "zmx_version": null
}
tool
{
  "existing": false,
  "session": "152fa4fd-x:shell"
}
attach-session
{
  "attach": {
    "argv": [],
    "env": [
      "DEN_SESSION=abcd1234-den:yazi",
      "DEN_PROJECT=abcd1234-den",
      "DEN_KIND=tool",
      "ZMX_TRACK_ENV=GHOSTTY_SURFACE_ID,WAYLAND_DISPLAY,DISPLAY,SSH_AUTH_SOCK"
    ],
    "labels": [],
    "session": "abcd1234-den:yazi"
  },
  "existing": true,
  "session": "abcd1234-den:yazi"
}
clipboard
{
  "bytes": 2
}
ssh-attach-existing
{
  "attach": {
    "argv": [],
    "env": [
      "DEN_SESSION=ssh-otherhost",
      "DEN_KIND=ssh",
      "ZMX_TRACK_ENV=GHOSTTY_SURFACE_ID,WAYLAND_DISPLAY,DISPLAY,SSH_AUTH_SOCK"
    ],
    "labels": [],
    "session": "ssh-otherhost"
  },
  "existing": true,
  "hint": "otherhost is not registered: a plain `ssh` inside a zmx session, so it survives the window. `den host add otherhost` adds projects and tabs on this screen; `den open otherhost:<path>` mounts files instead",
  "session": "ssh-otherhost"
}
ssh-attach-new
{
  "attach": {
    "argv": [
      "ssh",
      "freshhost",
      "uptime"
    ],
    "env": [
      "DEN_SESSION=ssh-freshhost",
      "DEN_KIND=ssh",
      "ZMX_TRACK_ENV=GHOSTTY_SURFACE_ID,WAYLAND_DISPLAY,DISPLAY,SSH_AUTH_SOCK"
    ],
    "labels": [
      "kind=ssh",
      "host=freshhost"
    ],
    "session": "ssh-freshhost"
  },
  "existing": false,
  "hint": "freshhost is not registered: a plain `ssh` inside a zmx session, so it survives the window. `den host add freshhost` adds projects and tabs on this screen; `den open freshhost:<path>` mounts files instead",
  "session": "ssh-freshhost"
}
ssh-den-mode
{
  "host": "testhost",
  "mode": "den",
  "projects": [
    {
      "attached": true,
      "display": "den",
      "name": "abcd1234-den",
      "sessions": 1
    }
  ],
  "shell": "ssh-testhost"
}"#;

#[tokio::test]
async fn the_dirs_reply_carries_one_list_of_paths() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let Reply::Ok(value) = ask(&daemon, Request::Dirs).await else {
        panic!("expected ok");
    };
    let object = value.as_object().expect("an object");
    assert_eq!(object.len(), 1, "{value}");
    assert!(object["dirs"].is_array(), "{value}");
}
