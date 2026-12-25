use crate::actor::RegistryActor;
use crate::bus::EventBus;
use crate::config::Config;
use crate::hosts::Hosts;
use crate::registry::ScreenId;
use crate::screen::Screen;
use crate::server::{ConfigSource, Daemon, HostRegistry};
use crate::sessions::{Sessions, ZmxSession};
use crate::ssh::SshTransport;
use crate::status::StatusTracker;
use den_protocol::{PROTOCOL_VERSION, Reply, Request};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::{RwLock, watch};

const ROOT_PREFIX: &str = "den-test-";

fn root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let tmp = std::env::temp_dir();
        sweep_stale_roots(&tmp);
        let root = tmp.join(format!("{ROOT_PREFIX}{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("create test root");
        root
    })
}

fn sweep_stale_roots(tmp: &Path) {
    let Ok(entries) = std::fs::read_dir(tmp) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix(ROOT_PREFIX))
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        if pid != std::process::id() && !Path::new(&format!("/proc/{pid}")).exists() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

pub(crate) fn unique_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = root().join(format!("{tag}-{n}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create test dir");
    dir
}

pub(crate) fn proc_tree_entry(root: &Path, pid: u32, ppid: u32, argv: &[&str], env: &[&str]) {
    let dir = root.join(pid.to_string());
    std::fs::create_dir_all(&dir).expect("create fake process dir");
    let joined = |items: &[&str]| -> Vec<u8> {
        items
            .iter()
            .flat_map(|item| item.as_bytes().iter().copied().chain(std::iter::once(0)))
            .collect()
    };
    std::fs::write(dir.join("cmdline"), joined(argv)).expect("write cmdline");
    std::fs::write(dir.join("environ"), joined(env)).expect("write environ");
    std::fs::write(
        dir.join("stat"),
        format!("(zmx) S {ppid} {ppid} {ppid} 0 -1 4194560 100 0 0 0 0 0 0 0 20 0 1 0 987654 0 0"),
    )
    .expect("write stat");
}

pub(crate) async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !check() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for: {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

pub(crate) async fn connect(path: &Path) -> tokio::net::UnixStream {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match tokio::net::UnixStream::connect(path).await {
            Ok(stream) => return stream,
            Err(e) => {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "socket {} never came up: {e}",
                    path.display()
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    }
}

pub struct SilentSpawner;

struct Silent;

impl tokio::io::AsyncRead for Silent {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        _buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Pending
    }
}

#[async_trait::async_trait]
impl crate::status::TailSpawner for SilentSpawner {
    async fn spawn(
        &self,
        _session: &str,
    ) -> Option<std::pin::Pin<Box<dyn tokio::io::AsyncRead + Send>>> {
        Some(Box::pin(Silent))
    }
}

pub(crate) use crate::registry::ScreenEvent;
pub(crate) use crate::ssh::CommandRunner;
pub(crate) use async_trait::async_trait;
pub(crate) use den_protocol::CaptureFormat;
pub(crate) use std::os::unix::process::ExitStatusExt;
pub(crate) use std::pin::Pin;
pub(crate) use std::sync::Mutex;
pub(crate) use std::task::{Context, Poll};
pub(crate) use tokio::io::AsyncRead;

pub(crate) fn ok_output(stdout: &str) -> std::process::Output {
    std::process::Output {
        status: std::process::ExitStatus::from_raw(0),
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
    }
}

pub(crate) fn unreachable_output() -> std::process::Output {
    std::process::Output {
        status: std::process::ExitStatus::from_raw(255 << 8),
        stdout: Vec::new(),
        stderr: b"ssh: connect to host: Connection timed out".to_vec(),
    }
}

pub(crate) fn fail_output(stderr: &str) -> std::process::Output {
    std::process::Output {
        status: std::process::ExitStatus::from_raw(1),
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

#[derive(Default)]
pub(crate) struct FakeRunner;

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

pub(crate) struct FakeScreen {
    pub(crate) focused: Mutex<Vec<ScreenId>>,
    pub(crate) snap: Mutex<Vec<crate::registry::ScreenInfo>>,
    pub(crate) on_focus: Box<dyn Fn(ScreenId) + Send + Sync>,
}

#[async_trait]
impl Screen for FakeScreen {
    fn backend(&self) -> &'static str {
        "fake"
    }
    async fn snapshot(
        &self,
    ) -> Result<Vec<crate::registry::ScreenInfo>, crate::screen::ScreenError> {
        Ok(self.snap.lock().unwrap().clone())
    }
    async fn focus(&self, id: ScreenId) -> Result<(), crate::screen::ScreenError> {
        self.focused.lock().unwrap().push(id);
        (self.on_focus)(id);
        Ok(())
    }
    async fn event_loop(
        &self,
        _tx: tokio::sync::mpsc::Sender<ScreenEvent>,
    ) -> Result<(), crate::screen::ScreenError> {
        Err(crate::screen::ScreenError::Unavailable(
            "fake screen has no event loop".into(),
        ))
    }
}

pub(crate) struct FakeSessions {
    pub(crate) table: Vec<ZmxSession>,
    pub(crate) launches: Mutex<Vec<Vec<String>>>,
    pub(crate) launch_envs: Mutex<Vec<Vec<(String, String)>>>,
    pub(crate) kills: Mutex<Vec<String>>,
    pub(crate) screen: Mutex<std::collections::HashMap<String, String>>,
    pub(crate) env_var_errors: Mutex<Vec<String>>,
    pub(crate) detach_after: Mutex<Option<usize>>,
    pub(crate) lists: Mutex<usize>,
    pub(crate) fail_kill_once: Mutex<bool>,
    pub(crate) fail_launch_once: Mutex<bool>,
    pub(crate) gone_after_kill: Mutex<bool>,
}

#[async_trait]
impl Sessions for FakeSessions {
    async fn run_capture(&self, _argv: &[String]) -> Result<String, crate::sessions::SessionError> {
        Ok("(true,)".to_string())
    }

    async fn list(&self) -> Result<Vec<ZmxSession>, crate::sessions::SessionError> {
        if *self.gone_after_kill.lock().unwrap() {
            return Ok(vec![]);
        }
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
            Ok(self.screen.lock().unwrap().get(session).cloned())
        } else {
            Ok(None)
        }
    }
    async fn kill(&self, names: &[String]) -> Result<(), crate::sessions::SessionError> {
        self.kills.lock().unwrap().extend(names.iter().cloned());
        let mut fail = self.fail_kill_once.lock().unwrap();
        if *fail {
            *fail = false;
            return Err(crate::sessions::SessionError::Failed {
                command: "zmx kill".to_string(),
                status: "1".to_string(),
                stderr: "no such session".to_string(),
            });
        }
        Ok(())
    }
    async fn send(&self, _session: &str, _text: &str) -> Result<(), crate::sessions::SessionError> {
        Ok(())
    }
    async fn capture(
        &self,
        _session: &str,
        _visible: bool,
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
        let mut fail = self.fail_launch_once.lock().unwrap();
        if *fail {
            *fail = false;
            return Err(crate::sessions::SessionError::Failed {
                command: "zmx run".to_string(),
                status: "1".to_string(),
                stderr: "injected launch failure".to_string(),
            });
        }
        drop(fail);
        self.launches.lock().unwrap().push(argv.to_vec());
        self.launch_envs.lock().unwrap().push(env.to_vec());
        Ok(())
    }

    async fn launch_detached_session(
        &self,
        session: &str,
        _dir: Option<&Path>,
        env: &[(String, String)],
        labels: &[(String, String)],
        argv: &[String],
    ) -> Result<(), crate::sessions::SessionError> {
        let mut recorded = vec!["detached".to_string(), session.to_string()];
        recorded.extend(labels.iter().map(|(key, value)| format!("{key}={value}")));
        recorded.push("--".to_string());
        recorded.extend(argv.iter().cloned());
        self.launches.lock().unwrap().push(recorded);
        self.launch_envs.lock().unwrap().push(env.to_vec());
        Ok(())
    }
}

pub(crate) fn session(name: &str, clients: u32) -> ZmxSession {
    ZmxSession {
        name: name.to_string(),
        clients,
        created: 1700000000,
        pid: None,
        cwd: None,
        cmd: "fish".to_string(),
        args: String::new(),
        labels: BTreeMap::new(),
    }
}

pub(crate) async fn test_daemon(
    table: Vec<ZmxSession>,
    on_focus: Box<dyn Fn(ScreenId) + Send + Sync>,
) -> Arc<Daemon<FakeSessions>> {
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus,
    });
    daemon_with_screen(table, screen).await
}

pub(crate) async fn headless_daemon(table: Vec<ZmxSession>) -> Arc<Daemon<FakeSessions>> {
    daemon_with_screen(table, Arc::new(crate::screen::HeadlessScreen)).await
}

pub(crate) async fn daemon_with_screen(
    table: Vec<ZmxSession>,
    screen: Arc<dyn Screen>,
) -> Arc<Daemon<FakeSessions>> {
    daemon_with_optional_journal(table, screen, None).await.0
}

pub(crate) async fn daemon_with_runner(
    table: Vec<ZmxSession>,
    config: Config,
    runner: Arc<dyn CommandRunner>,
) -> Arc<Daemon<FakeSessions>> {
    let dir = crate::testutil::unique_dir("server");
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus: Box::new(|_| {}),
    });
    daemon_in_dir(&dir, table, screen, None, config, runner)
        .await
        .0
}

pub(crate) async fn journaled_daemon(
    table: Vec<ZmxSession>,
) -> (Arc<Daemon<FakeSessions>>, crate::journal::Journal) {
    let dir = crate::testutil::unique_dir("journaled");
    journaled_daemon_in(&dir, table).await
}

pub(crate) async fn journaled_daemon_in(
    dir: &std::path::Path,
    table: Vec<ZmxSession>,
) -> (Arc<Daemon<FakeSessions>>, crate::journal::Journal) {
    std::fs::create_dir_all(dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .expect("the journal starts");
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus: Box::new(|_| {}),
    });
    let (daemon, journal) = daemon_in_dir(
        dir,
        table,
        screen,
        Some(journal),
        Config::default(),
        Arc::new(FakeRunner),
    )
    .await;
    (daemon, journal.expect("the journal was passed in"))
}

async fn daemon_with_optional_journal(
    table: Vec<ZmxSession>,
    screen: Arc<dyn Screen>,
    journal: Option<crate::journal::Journal>,
) -> (Arc<Daemon<FakeSessions>>, Option<crate::journal::Journal>) {
    let dir = crate::testutil::unique_dir("server");
    daemon_in_dir(
        &dir,
        table,
        screen,
        journal,
        Config::default(),
        Arc::new(FakeRunner),
    )
    .await
}

async fn daemon_in_dir(
    dir: &std::path::Path,
    table: Vec<ZmxSession>,
    screen: Arc<dyn Screen>,
    journal: Option<crate::journal::Journal>,
    config: Config,
    runner: Arc<dyn CommandRunner>,
) -> (Arc<Daemon<FakeSessions>>, Option<crate::journal::Journal>) {
    std::fs::create_dir_all(dir).unwrap();
    let registry_journal = match &journal {
        Some(journal) => journal.clone(),
        None => crate::journal::Journal::start(dir.join("journal.log"))
            .await
            .expect("the journal starts"),
    };
    let registry = RegistryActor::start(registry_journal, EventBus::default()).await;
    let (host_tx, _) = watch::channel(vec!["testhost".to_string()]);
    let daemon = Daemon::new(
        screen,
        Arc::new(FakeSessions {
            table: table.clone(),
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            screen: Mutex::new(std::collections::HashMap::new()),
            env_var_errors: Mutex::new(vec![]),
            detach_after: Mutex::new(None),
            lists: Mutex::new(0),
            fail_kill_once: Mutex::new(false),
            fail_launch_once: Mutex::new(false),
            gone_after_kill: Mutex::new(false),
        }),
        registry,
        ConfigSource {
            config,
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        table,
        EventBus::default(),
        HostRegistry::new(
            SshTransport::with_runner(runner),
            RwLock::new(Hosts {
                hosts: vec!["testhost".to_string()],
            }),
            dir.join("hosts.toml"),
            host_tx,
        ),
    )
    .with_test_timeouts();
    let daemon = match &journal {
        Some(journal) => daemon.with_journal(journal.clone()),
        None => daemon,
    };
    (Arc::new(daemon), journal)
}

pub(crate) async fn journaled_daemon_with_config(
    table: Vec<ZmxSession>,
    config: Config,
) -> (Arc<Daemon<FakeSessions>>, crate::journal::Journal) {
    let dir = crate::testutil::unique_dir("journaled-config");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .expect("the journal starts");
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus: Box::new(|_| {}),
    });
    let (daemon, journal) = daemon_in_dir(
        &dir,
        table,
        screen,
        Some(journal),
        config,
        Arc::new(FakeRunner),
    )
    .await;
    (daemon, journal.expect("the journal was passed in"))
}

pub(crate) async fn ask(daemon: &Daemon<FakeSessions>, request: Request) -> Reply {
    daemon.handle(request).await
}

pub(crate) struct CannedRunner {
    pub(crate) responses: Vec<(&'static str, std::process::Output)>,
    pub(crate) calls: Mutex<Vec<String>>,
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

pub(crate) async fn remote_daemon(
    responses: Vec<(&'static str, std::process::Output)>,
) -> Arc<Daemon<FakeSessions>> {
    remote_daemon_with_config(responses, Config::default()).await
}

pub(crate) async fn remote_daemon_with_config(
    responses: Vec<(&'static str, std::process::Output)>,
    config: Config,
) -> Arc<Daemon<FakeSessions>> {
    remote_daemon_with_deps(responses, config, None).await
}

pub(crate) async fn remote_daemon_with_deps(
    responses: Vec<(&'static str, std::process::Output)>,
    config: Config,
    clipboard: Option<Arc<dyn crate::clipboard::Clipboard>>,
) -> Arc<Daemon<FakeSessions>> {
    remote_daemon_inner(responses, config, clipboard, vec![], None)
        .await
        .0
}

pub(crate) async fn remote_journaled_daemon(
    responses: Vec<(&'static str, std::process::Output)>,
) -> (Arc<Daemon<FakeSessions>>, crate::journal::Journal) {
    let dir = crate::testutil::unique_dir("remote-journaled");
    remote_journaled_daemon_in(&dir, responses).await
}

pub(crate) async fn remote_journaled_daemon_in(
    dir: &std::path::Path,
    responses: Vec<(&'static str, std::process::Output)>,
) -> (Arc<Daemon<FakeSessions>>, crate::journal::Journal) {
    std::fs::create_dir_all(dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .expect("the journal starts");
    let (daemon, journal) =
        remote_daemon_inner(responses, Config::default(), None, vec![], Some(journal)).await;
    (daemon, journal.expect("the journal was passed in"))
}

pub(crate) async fn remote_daemon_with_sessions(
    responses: Vec<(&'static str, std::process::Output)>,
    table: Vec<ZmxSession>,
) -> Arc<Daemon<FakeSessions>> {
    remote_daemon_inner(responses, Config::default(), None, table, None)
        .await
        .0
}

async fn remote_daemon_inner(
    responses: Vec<(&'static str, std::process::Output)>,
    config: Config,
    clipboard: Option<Arc<dyn crate::clipboard::Clipboard>>,
    table: Vec<ZmxSession>,
    journal: Option<crate::journal::Journal>,
) -> (Arc<Daemon<FakeSessions>>, Option<crate::journal::Journal>) {
    let dir = crate::testutil::unique_dir("remote");
    std::fs::create_dir_all(&dir).unwrap();
    let registry_journal = match &journal {
        Some(journal) => journal.clone(),
        None => crate::journal::Journal::start(dir.join("journal.log"))
            .await
            .expect("the journal starts"),
    };
    let registry = RegistryActor::start(registry_journal, EventBus::default()).await;
    let runner = Arc::new(CannedRunner {
        responses,
        calls: Mutex::new(vec![]),
    });
    let (host_tx, _) = watch::channel(vec!["testhost".to_string()]);
    let daemon = Daemon::new(
        Arc::new(FakeScreen {
            focused: Mutex::new(vec![]),
            snap: Mutex::new(vec![]),
            on_focus: Box::new(|_| {}),
        }),
        Arc::new(FakeSessions {
            table: table.clone(),
            launches: Mutex::new(vec![]),
            launch_envs: Mutex::new(vec![]),
            kills: Mutex::new(vec![]),
            screen: Mutex::new(std::collections::HashMap::new()),
            env_var_errors: Mutex::new(vec![]),
            detach_after: Mutex::new(None),
            lists: Mutex::new(0),
            fail_kill_once: Mutex::new(false),
            fail_launch_once: Mutex::new(false),
            gone_after_kill: Mutex::new(false),
        }),
        registry,
        ConfigSource {
            config,
            path: crate::testutil::unique_dir("config").join("den.toml"),
        },
        table,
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
    let daemon = match &journal {
        Some(journal) => daemon.with_journal(journal.clone()),
        None => daemon,
    };
    (Arc::new(daemon), journal)
}

#[derive(Default)]
pub(crate) struct RecordingNotifier {
    pub(crate) shown: Mutex<Vec<String>>,
}

impl crate::notify::Notifier for RecordingNotifier {
    fn notify(&self, body: &str) {
        self.shown.lock().unwrap().push(body.to_string());
    }
}

#[derive(Default)]
pub(crate) struct RecordingOpener {
    pub(crate) opened: Mutex<Vec<String>>,
}

impl crate::opener::UrlOpener for RecordingOpener {
    fn open(&self, url: &str) {
        self.opened.lock().unwrap().push(url.to_string());
    }
}

pub(crate) const TEST_FP: &str = "SHA256:testkey";

pub(crate) const HOST_MANIFEST_SHAPE: &str = "file\t~/.local/bin/den\t0\n\
file\t~/.local/bin/dend\t0\n\
file\t~/.config/systemd/user/den.service\t0\n\
linger\tuser\t0\n";

pub(crate) fn host_key_responses(
    known_hosts: Option<&Path>,
) -> Vec<(&'static str, std::process::Output)> {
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

pub(crate) struct ScriptedSpawner {
    pub(crate) calls: Mutex<Vec<String>>,
    pub(crate) script: Vec<u8>,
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

pub(crate) fn tab_session(name: &str) -> ZmxSession {
    let mut labels = BTreeMap::new();
    labels.insert("kind".to_string(), "tab".to_string());
    ZmxSession {
        name: name.to_string(),
        clients: 1,
        created: 1700000000,
        pid: None,
        cwd: None,
        cmd: "zmx".to_string(),
        args: String::new(),
        labels,
    }
}

pub(crate) fn two_autostart_tabs() -> Config {
    let mut config = Config::default();
    config.workspace.autostart = ["editor", "files"]
        .iter()
        .map(|name| crate::config::AutostartTab {
            name: (*name).to_string(),
            cmd: (*name).into(),
        })
        .collect();
    config
}

pub(crate) fn tab_with_clients(
    name: &str,
    workspace: &str,
    created: u64,
    clients: u32,
) -> ZmxSession {
    let mut s = host_tab(name, workspace, created);
    s.clients = clients;
    s
}

pub(crate) async fn tab_daemon(
    table: Vec<ZmxSession>,
    screen_of: &str,
) -> Arc<Daemon<FakeSessions>> {
    tab_daemon_with_config(table, screen_of, Config::default()).await
}

pub(crate) async fn tab_daemon_with_config(
    table: Vec<ZmxSession>,
    screen_of: &str,
    config: Config,
) -> Arc<Daemon<FakeSessions>> {
    let dir = crate::testutil::unique_dir("tool");
    std::fs::create_dir_all(&dir).unwrap();
    let journal = crate::journal::Journal::start(dir.join("journal.log"))
        .await
        .expect("the journal starts");
    let registry = RegistryActor::start(journal.clone(), EventBus::default()).await;
    let registry_cb = registry.clone();
    let screen = Arc::new(FakeScreen {
        focused: Mutex::new(vec![]),
        snap: Mutex::new(vec![]),
        on_focus: Box::new(move |id| {
            let reg = registry_cb.clone();
            tokio::spawn(async move {
                reg.screen_event(ScreenEvent::FocusChanged { id: Some(id) })
                    .await;
            });
        }),
    });
    let sessions = Arc::new(FakeSessions {
        table: table.clone(),
        launches: Mutex::new(vec![]),
        launch_envs: Mutex::new(vec![]),
        kills: Mutex::new(vec![]),
        screen: Mutex::new(
            [(screen_of.to_string(), "0x1234".to_string())]
                .into_iter()
                .collect(),
        ),
        env_var_errors: Mutex::new(vec![]),
        detach_after: Mutex::new(None),
        lists: Mutex::new(0),
        fail_kill_once: Mutex::new(false),
        fail_launch_once: Mutex::new(false),
        gone_after_kill: Mutex::new(false),
    });
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let dir2 = crate::testutil::unique_dir("tab-hosts");
    std::fs::create_dir_all(&dir2).unwrap();
    Arc::new(
        Daemon::new(
            screen,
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
        )
        .with_journal(journal),
    )
}

pub(crate) struct HeldSpawner {
    pub(crate) calls: Mutex<Vec<String>>,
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

pub(crate) async fn tailed_daemon(
    table: Vec<ZmxSession>,
    screen_of: &str,
) -> (Arc<Daemon<FakeSessions>>, Arc<HeldSpawner>) {
    let sdir = crate::testutil::unique_dir("tail");
    std::fs::create_dir_all(&sdir).unwrap();
    let journal = crate::journal::Journal::start(sdir.join("journal.log"))
        .await
        .expect("the journal starts");
    let registry = RegistryActor::start(journal, EventBus::default()).await;
    let spawner = Arc::new(HeldSpawner {
        calls: Mutex::new(vec![]),
    });
    let tracker = StatusTracker::new(EventBus::default(), spawner.clone());
    let (host_tx, _) = watch::channel(Vec::<String>::new());
    let daemon = Arc::new(
        Daemon::new(
            Arc::new(FakeScreen {
                focused: Mutex::new(vec![]),
                snap: Mutex::new(vec![]),
                on_focus: Box::new(|_| {}),
            }),
            Arc::new(FakeSessions {
                table: table.clone(),
                launches: Mutex::new(vec![]),
                launch_envs: Mutex::new(vec![]),
                kills: Mutex::new(vec![]),
                screen: Mutex::new(
                    [(screen_of.to_string(), "0x1234".to_string())]
                        .into_iter()
                        .collect(),
                ),
                env_var_errors: Mutex::new(vec![]),
                detach_after: Mutex::new(None),
                lists: Mutex::new(0),
                fail_kill_once: Mutex::new(false),
                fail_launch_once: Mutex::new(false),
                gone_after_kill: Mutex::new(false),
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

pub(crate) fn mount_session(name: &str) -> ZmxSession {
    let mut session = session(name, 0);
    session.labels = BTreeMap::from([
        ("kind".to_string(), "workspace".to_string()),
        ("mode".to_string(), "mount".to_string()),
    ]);
    session
}

pub(crate) fn seed_mount_identity(daemon: &Daemon<FakeSessions>, name: &str, host: &str) {
    daemon.journal_append_entry(&crate::journal_entry::JournalEntry::SessionOpened {
        session: name.to_string(),
        origin: "den".to_string(),
        host: Some(host.to_string()),
        display: None,
        mode: Some("mount".to_string()),
    });
}

pub(crate) fn legacy_mount_session(name: &str, escaped_host: &str) -> ZmxSession {
    let mut session = mount_session(name);
    session
        .labels
        .insert("host".to_string(), escaped_host.to_string());
    session
}

pub(crate) fn starts_in(argv: &[String], dir: &Path) -> bool {
    let dir = dir.display().to_string();
    argv.iter()
        .any(|a| *a == dir || a.ends_with(&format!("={dir}")))
}

pub(crate) struct HungListSessions;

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
        _visible: bool,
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

pub(crate) async fn silent_route(name: &str) -> String {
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

pub(crate) fn host_session(name: &str, created: u64, clients: u32) -> ZmxSession {
    let mut s = session(name, clients);
    s.created = created;
    s
}

pub(crate) fn host_tab(name: &str, workspace: &str, created: u64) -> ZmxSession {
    let mut s = host_session(name, created, 0);
    s.labels.insert("kind".to_string(), "tab".to_string());
    s.labels
        .insert("workspace".to_string(), workspace.to_string());
    s
}

pub(crate) fn ping_json(compositor: bool) -> String {
    format!(
        "{{\"protocol_version\":{PROTOCOL_VERSION},\"version\":\"x\",\"compositor\":{compositor},\"runtime_dir\":\"/run/user/1000\"}}"
    )
}

pub(crate) fn ping_json_caps(compositor: bool, caps: den_protocol::Capabilities) -> String {
    format!(
        "{{\"protocol_version\":{PROTOCOL_VERSION},\"protocol_min\":{},\"version\":\"x\",\"compositor\":{compositor},\"runtime_dir\":\"/run/user/1000\",\"capabilities\":{},\"arch\":\"{}\"}}",
        den_protocol::PROTOCOL_MIN,
        caps.0,
        std::env::consts::ARCH
    )
}

pub(crate) fn ping_json_range(min: u32, max: u32, caps: den_protocol::Capabilities) -> String {
    format!(
        "{{\"protocol_version\":{max},\"protocol_min\":{min},\"version\":\"x\",\"compositor\":false,\"runtime_dir\":\"/run/user/1000\",\"capabilities\":{},\"arch\":\"{}\"}}",
        caps.0,
        std::env::consts::ARCH
    )
}

pub(crate) fn icon_config() -> Config {
    let mut config = Config::default();
    config.tab_title.mode = crate::config::TabTitleMode::Icon;
    config
        .tab_title
        .icons
        .insert("neovim".to_string(), "\u{e7b5}".to_string());
    config
}

pub(crate) static WRAPPER_SCAN: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

pub(crate) struct FakeWrapper(std::process::Child);

impl FakeWrapper {
    pub(crate) fn start(host: &str, session: &str, screen: &str) -> Self {
        Self::start_inner(host, session, Some(screen), None)
    }

    pub(crate) fn start_without_screen(host: &str, session: &str) -> Self {
        Self::start_inner(host, session, None, None)
    }

    pub(crate) fn start_with_token(host: &str, session: &str, screen: &str, token: &str) -> Self {
        Self::start_inner(host, session, Some(screen), Some(token))
    }

    fn start_inner(host: &str, session: &str, screen: Option<&str>, token: Option<&str>) -> Self {
        use std::os::unix::process::CommandExt;
        let mut command = std::process::Command::new("yes");
        command
            .arg0("den")
            .args(["host", "attach", host, session])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if let Some(screen) = screen {
            command.env("GHOSTTY_SURFACE_ID", screen);
        } else {
            command.env_remove("GHOSTTY_SURFACE_ID");
        }
        if let Some(token) = token {
            command.env("DEN_LAUNCH", token);
        } else {
            command.env_remove("DEN_LAUNCH");
        }
        let wrapper = Self(command.spawn().expect("spawn a fake tab wrapper"));
        Self::wait(
            wrapper,
            format!("den\0host\0attach\0{host}\0{session}\0"),
            screen,
            token,
        )
    }

    pub(crate) fn start_direct(host: &str, session: &str, screen: &str) -> Self {
        use std::os::unix::process::CommandExt;
        let mut command = std::process::Command::new("yes");
        command
            .arg0("ssh")
            .args(["--", host, "attach-session", session])
            .env("DEN_REMOTE_HOST", host)
            .env("DEN_REMOTE_SESSION", session)
            .env_remove("DEN_LAUNCH")
            .env("GHOSTTY_SURFACE_ID", screen)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let wrapper = Self(command.spawn().expect("spawn a fake direct ssh wrapper"));
        Self::wait(
            wrapper,
            format!("ssh\0--\0{host}\0attach-session\0{session}\0"),
            Some(screen),
            None,
        )
    }

    pub(crate) fn id(&self) -> u32 {
        self.0.id()
    }

    pub(crate) fn child_mut(&mut self) -> &mut std::process::Child {
        &mut self.0
    }

    fn wait(
        mut wrapper: Self,
        expected: String,
        screen: Option<&str>,
        token: Option<&str>,
    ) -> Self {
        let pid = wrapper.0.id();
        let screen_env = screen.map(|screen| format!("GHOSTTY_SURFACE_ID={screen}"));
        let token_env = token.map(|token| format!("DEN_LAUNCH={token}"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(status) = wrapper.0.try_wait().expect("poll the fake tab wrapper") {
                panic!("fake tab wrapper {pid} exited before exec: {status}");
            }
            let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
            let screen_ok = match &screen_env {
                Some(expected) => environ
                    .split(|byte| *byte == 0)
                    .any(|entry| entry == expected.as_bytes()),
                None => !environ
                    .split(|byte| *byte == 0)
                    .any(|entry| entry.starts_with(b"GHOSTTY_SURFACE_ID=")),
            };
            let token_ok = match &token_env {
                Some(expected) => environ
                    .split(|byte| *byte == 0)
                    .any(|entry| entry == expected.as_bytes()),
                None => !environ
                    .split(|byte| *byte == 0)
                    .any(|entry| entry.starts_with(b"DEN_LAUNCH=")),
            };
            if cmdline == expected.as_bytes() && screen_ok && token_ok {
                return wrapper;
            }
            if std::time::Instant::now() >= deadline {
                panic!(
                    "fake tab wrapper {pid} did not exec: {}",
                    String::from_utf8_lossy(&cmdline)
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

impl Drop for FakeWrapper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(crate) async fn fake_route_saying(
    name: &str,
    reply: &'static str,
) -> (String, Arc<Mutex<Vec<String>>>) {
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

pub(crate) async fn fake_route(name: &str) -> (String, Arc<Mutex<Vec<String>>>) {
    fake_route_saying(name, "{\"ok\":{}}").await
}

pub(crate) async fn routed_tab_request(
    daemon: &Daemon<FakeSessions>,
    from: &str,
    workspace: &str,
) -> Reply {
    ask(
        daemon,
        Request::Routed {
            from: from.to_string(),
            request: Box::new(Request::Tab {
                name: "lazygit".to_string(),
                dir: Some("/home/p/x".to_string()),
                workspace: Some(workspace.to_string()),
                argv: vec![],
                env: vec![],
            }),
        },
    )
    .await
}

const FAKE_ZMX_SCRIPT: &str = r#"#!/bin/sh
set -f
check=0
if [ "${1:-}" = "check" ]; then
    check=1
    shift
fi
while [ $# -gt 0 ]; do
    case "$1" in
        --labels)
            shift
            if [ $# -eq 0 ]; then
                exit 3
            fi
            for pair in $1; do
                case "$pair" in
                    *=*) value=${pair#*=} ;;
                    *) exit 3 ;;
                esac
                case "$value" in
                    *[!A-Za-z0-9._-]*) exit 3 ;;
                esac
            done
            ;;
    esac
    shift
done
if [ "$check" = 1 ]; then
    exit 0
fi
while :; do sleep 1; done
"#;

pub(crate) fn fake_zmx_label_check(labels: &str) -> bool {
    let dir = crate::testutil::unique_dir("fake-zmx-check");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("zmx");
    std::fs::write(&script, FAKE_ZMX_SCRIPT).unwrap();
    std::process::Command::new("sh")
        .arg(&script)
        .args(["check", "attach", "--labels", labels, "session"])
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

pub(crate) fn fake_zmx_attach(session: &str) -> std::process::Child {
    let dir = crate::testutil::unique_dir("fake-zmx");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("zmx");
    std::fs::write(&script, FAKE_ZMX_SCRIPT).unwrap();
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

pub(crate) fn exit_within(child: &mut std::process::Child, secs: u64) -> std::process::ExitStatus {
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

pub(crate) fn fake_client_tab(session: &str, client: &str, route: &str) -> std::process::Child {
    let dir = crate::testutil::unique_dir("fake-client");
    let script = dir.join("zmx");
    std::fs::write(&script, "#!/bin/sh\nwhile :; do sleep 1; done\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // Spawn the script directly: a `sh -c` wrapper forks on some shells, and
    // the outer process then carries DEN_ROUTE only in its command text, so a
    // /proc scan can miss the tab between the two execs.
    let mut child = std::process::Command::new(&script)
        .args(["attach", session, "den", "gate", "--", "x"])
        .env("DEN_ROUTE", route)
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

#[derive(Default)]
pub(crate) struct FakeClipboard {
    pub(crate) writes: Mutex<Vec<crate::clipboard::Image>>,
    pub(crate) feed: Mutex<Option<tokio::sync::mpsc::UnboundedSender<crate::clipboard::Image>>>,
    pub(crate) broken: std::sync::atomic::AtomicBool,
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

pub(crate) fn image(mime: &str, data: &[u8]) -> crate::clipboard::Image {
    crate::clipboard::Image {
        mime: mime.to_string(),
        data: data.to_vec(),
    }
}

pub(crate) async fn clipboard_daemon(
    config: Config,
    clipboard: Arc<FakeClipboard>,
) -> Arc<Daemon<FakeSessions>> {
    remote_daemon_with_deps(vec![], config, Some(clipboard)).await
}

pub(crate) const PING_VERSION_MARK: &str = "VERSION";

pub(crate) const PING_RUNTIME_DIR_MARK: &str = "RUNTIME_DIR";

pub(crate) const PING_ARCH_MARK: &str = "ARCH";

pub(crate) const DEN_NOTE_MARK: &str = "DEN_NOTE";

pub(crate) const PING_CAPS_MARK: &str = "CAPS";

fn capabilities_bits() -> u32 {
    crate::caps::of_this_host(true).0
}

pub(crate) const CONFIG_PATH_MARK: &str = "CONFIG_PATH";

pub(crate) fn mask_value(text: &mut String, key: &str, mark: &str) {
    let prefix = format!("\"{key}\": \"");
    let Some(start) = text.find(&prefix) else {
        return;
    };
    let start = start + prefix.len();
    let end = start + text[start..].find('"').expect("a closing quote");
    text.replace_range(start..end, mark);
}

pub(crate) const SESSION_HASH_MARK: &str = "HASH";

pub(crate) fn mask_session_hash(text: &mut String, key: &str, suffix: &str) {
    let needle = format!("\"{key}\": \"");
    let Some(start) = text.find(&needle).map(|i| i + needle.len()) else {
        return;
    };
    let Some(end) = text[start..].find('"').map(|i| start + i) else {
        return;
    };
    let value = &text[start..end];
    if !value.ends_with(suffix) {
        return;
    }
    let head = &value[..value.len() - suffix.len()];
    if head.len() == 8 && head.chars().all(|c| c.is_ascii_hexdigit()) {
        text.replace_range(start..start + 8, SESSION_HASH_MARK);
    }
}

pub(crate) fn ok_shape(label: &str, reply: &Reply) -> String {
    let Reply::Ok(value) = reply else {
        panic!("{label}: expected ok, got {reply:?}");
    };
    let mut text = serde_json::to_string_pretty(value).unwrap();
    match label {
        "config-reload" => mask_value(&mut text, "path", CONFIG_PATH_MARK),
        "ping" => {
            mask_value(&mut text, "version", PING_VERSION_MARK);
            mask_value(&mut text, "runtime_dir", PING_RUNTIME_DIR_MARK);
            mask_value(&mut text, "arch", PING_ARCH_MARK);
            text = text.replace(
                &format!("\"capabilities\": {}", capabilities_bits()),
                &format!("\"capabilities\": {PING_CAPS_MARK}"),
            );
        }
        "host-add" => mask_value(&mut text, "den_note", DEN_NOTE_MARK),
        "open-local" => mask_session_hash(&mut text, "session", "-proj"),
        "tab" => mask_session_hash(&mut text, "session", "-x:shell"),
        _ => {}
    }
    format!("{label}\n{text}")
}

pub(crate) fn join_shapes(shapes: Vec<(&str, String)>) -> String {
    shapes
        .into_iter()
        .map(|(_, text)| text)
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) const GOLDEN_REPLY_SHAPES: &str = r#"list
[
  {
    "attached": true,
    "created": 1700000000,
    "display": "den",
    "kind": "workspace",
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
  "session": "HASH-proj"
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
  "arch": "ARCH",
  "backend": "fake",
  "capabilities": CAPS,
  "compositor": true,
  "protocol_min": 2,
  "protocol_version": 2,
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
  "hint": "no den on testhost: `den host add testhost` installs it. This shell is a plain ssh, wrapped in zmx so it survives the screen",
  "session": "ssh-testhost"
}
remote-argv
{
  "argv": [
    "env",
    "DEN_REMOTE_HOST=testhost",
    "DEN_REMOTE_SESSION=abcd1234-den",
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
    "sh -c 'env \"$(command -v den || echo $HOME/.local/bin/den)\" attach-session abcd1234-den || { code=$?; case $code in 126|127|255) printf '\"'\"''\"\\\\\"'n[den] the remote command could not start (exit %s); press enter to close'\"\\\\\"'n'\"'\"' \"$code\"; read -r _ || true ;; esac; }'"
  ],
  "existing": false
}
open-remote-workspace
{
  "attach": {
    "argv": [
      "den",
      "host",
      "attach",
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
  "den_note": "DEN_NOTE",
  "den_pushed": true,
  "den_version": "0.8.0",
  "host": "panda@newhost.de",
  "linger": true,
  "lingered": false,
  "registered": true,
  "service_installed": true,
  "service_started": true,
  "terminfo_pushed": true,
  "warnings": [
    "panda@newhost.de has no zmx and this machine has none to offer: sessions there will not survive your laptop (install zmx on both)"
  ],
  "zmx_note": "missing",
  "zmx_pushed": false,
  "zmx_version": null
}
host-remove
{
  "host": "panda@newhost.de",
  "kept": [],
  "removed": [
    "~/.local/bin/den",
    "~/.local/bin/dend",
    "~/.config/systemd/user/den.service"
  ],
  "unregistered": true,
  "warnings": []
}
tab
{
  "existing": false,
  "session": "HASH-x:shell"
}
attach-session
{
  "attach": {
    "argv": [],
    "env": [
      "DEN_SESSION=abcd1234-den:yazi",
      "DEN_WORKSPACE=abcd1234-den",
      "DEN_KIND=tab",
      "ZMX_TRACK_ENV=GHOSTTY_SURFACE_ID,WAYLAND_DISPLAY,DISPLAY,SSH_AUTH_SOCK,DEN_LAUNCH"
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
      "ZMX_TRACK_ENV=GHOSTTY_SURFACE_ID,WAYLAND_DISPLAY,DISPLAY,SSH_AUTH_SOCK,DEN_LAUNCH"
    ],
    "labels": [],
    "session": "ssh-otherhost"
  },
  "existing": true,
  "hint": "otherhost is not registered: a plain `ssh` inside a zmx session, so it survives the screen. `den host add otherhost` adds workspaces and tabs on this screen; `den open otherhost:<path>` mounts files instead",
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
      "ZMX_TRACK_ENV=GHOSTTY_SURFACE_ID,WAYLAND_DISPLAY,DISPLAY,SSH_AUTH_SOCK,DEN_LAUNCH"
    ],
    "labels": [
      "kind=ssh"
    ],
    "session": "ssh-freshhost"
  },
  "existing": false,
  "hint": "freshhost is not registered: a plain `ssh` inside a zmx session, so it survives the screen. `den host add freshhost` adds workspaces and tabs on this screen; `den open freshhost:<path>` mounts files instead",
  "session": "ssh-freshhost"
}
ssh-den-mode
{
  "host": "testhost",
  "mode": "den",
  "shell": "ssh-testhost",
  "workspaces": [
    {
      "attached": true,
      "display": "den",
      "name": "abcd1234-den",
      "sessions": 1
    }
  ]
}"#;
