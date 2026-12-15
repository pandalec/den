//! Test helpers: per-test scratch directories and deterministic waits.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const ROOT_PREFIX: &str = "den-test-";

/// Per-process scratch root. Roots left behind by earlier test processes
/// that are no longer alive are removed on first use, so test runs do not
/// accumulate directories in the system temp dir.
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

/// A fresh, empty directory that no other test shares.
pub(crate) fn unique_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = root().join(format!("{tag}-{n}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create test dir");
    dir
}

/// One process in a fake `/proc` tree: a `cmdline`, an `environ` and the
/// `stat` fields the recovery reads back.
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

/// Polls `check` until it holds, failing the test after a generous timeout.
/// Replaces fixed sleeps, which are both slow and flaky under load.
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

/// Connects to a unix socket, retrying until the listener is up.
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

/// A status-tail spawner whose streams stay open without ever sending data.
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
