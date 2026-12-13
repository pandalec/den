use crate::bus::EventBus;
use den_protocol::Event;
use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use tokio::io::AsyncRead;
use tokio::task::JoinHandle;

const START: &[u8] = b"\x1b]7501;";
const MAX_PAYLOAD: usize = 4096;

pub fn extract_osc7501(buf: &mut Vec<u8>) -> Vec<String> {
    let mut out = Vec::new();
    loop {
        let Some(start) = find(buf, START) else {
            let keep = buf.len().min(START.len() - 1);
            buf.drain(..buf.len() - keep);
            break;
        };
        let from = start + START.len();
        let mut terminator = None;
        let mut j = from;
        while j < buf.len() {
            match buf[j] {
                0x07 => {
                    terminator = Some((j, 1));
                    break;
                }
                0x1b if j + 1 < buf.len() && buf[j + 1] == b'\\' => {
                    terminator = Some((j, 2));
                    break;
                }
                0x1b => break,
                _ => j += 1,
            }
        }
        match terminator {
            Some((end, len)) => {
                let payload = String::from_utf8_lossy(&buf[from..end]).to_string();
                buf.drain(..end + len);
                out.push(payload);
            }
            None if buf.len() - start > MAX_PAYLOAD => {
                buf.drain(..from);
            }
            None => {
                buf.drain(..start);
                break;
            }
        }
    }
    out
}

fn find(buf: &[u8], needle: &[u8]) -> Option<usize> {
    buf.windows(needle.len()).position(|w| w == needle)
}

pub struct TailStream {
    _child: tokio::process::Child,
    stdout: tokio::process::ChildStdout,
}

impl AsyncRead for TailStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stdout).poll_read(cx, buf)
    }
}

pub trait TailSpawner: Send + Sync {
    fn spawn(&self, session: &str) -> Option<Pin<Box<dyn AsyncRead + Send>>>;
}

pub struct ZmxTailSpawner;

impl TailSpawner for ZmxTailSpawner {
    fn spawn(&self, session: &str) -> Option<Pin<Box<dyn AsyncRead + Send>>> {
        let mut child = tokio::process::Command::new("zmx")
            .arg("tail")
            .arg("--raw")
            .arg(session)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let stdout = child.stdout.take()?;
        Some(Box::pin(TailStream {
            _child: child,
            stdout,
        }))
    }
}

pub struct StatusTracker {
    inner: Arc<Inner>,
}

struct Inner {
    bus: EventBus,
    spawner: Arc<dyn TailSpawner>,
    statuses: Mutex<HashMap<String, String>>,
    tails: Mutex<HashMap<String, JoinHandle<()>>>,
}

impl StatusTracker {
    pub fn new(bus: EventBus, spawner: Arc<dyn TailSpawner>) -> Self {
        Self {
            inner: Arc::new(Inner {
                bus,
                spawner,
                statuses: Mutex::new(HashMap::new()),
                tails: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn update_table(&self, tool_sessions: Vec<String>) {
        let inner = self.inner.clone();
        let mut tails = inner.tails.lock().expect("tails lock");
        for name in tool_sessions.iter() {
            if !tails.contains_key(name) {
                let Some(stream) = inner.spawner.spawn(name) else {
                    continue;
                };
                let task_inner = inner.clone();
                let task_name = name.clone();
                let handle = tokio::spawn(async move {
                    StatusTracker::tail_loop(task_inner, stream, &task_name).await;
                });
                tails.insert(name.clone(), handle);
            }
        }
        let mut statuses = inner.statuses.lock().expect("statuses lock");
        statuses.retain(|name, _| tool_sessions.contains(name));
        tails.retain(|name, handle| {
            if tool_sessions.contains(name) {
                true
            } else {
                handle.abort();
                false
            }
        });
    }

    pub fn get(&self, session: &str) -> Option<String> {
        self.inner
            .statuses
            .lock()
            .expect("statuses lock")
            .get(session)
            .cloned()
    }

    pub fn all(&self) -> std::collections::BTreeMap<String, String> {
        self.inner
            .statuses
            .lock()
            .expect("statuses lock")
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    async fn tail_loop(
        inner: Arc<Inner>,
        mut stream: Pin<Box<dyn AsyncRead + Send>>,
        session: &str,
    ) {
        use tokio::io::AsyncReadExt;
        let mut raw = [0u8; 4096];
        let mut buf: Vec<u8> = Vec::new();
        loop {
            match stream.read(&mut raw).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    buf.extend_from_slice(&raw[..n]);
                    for status in extract_osc7501(&mut buf) {
                        let changed = {
                            let mut statuses = inner.statuses.lock().expect("statuses lock");
                            if statuses.get(session) == Some(&status) {
                                false
                            } else {
                                statuses.insert(session.to_string(), status.clone());
                                true
                            }
                        };
                        if changed {
                            inner.bus.publish(|seq| Event::StatusChanged {
                                seq,
                                session: session.to_string(),
                                status: status.clone(),
                            });
                        }
                    }
                }
            }
        }
        inner.tails.lock().expect("tails lock").remove(session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn extract(buf: &mut Vec<u8>) -> Vec<String> {
        let mut out = Vec::new();
        let mut chunk = buf.clone();
        buf.clear();
        out.extend(extract_osc7501(&mut chunk));
        buf.extend(chunk);
        out
    }

    #[test]
    fn parses_bel_terminated_status() {
        let mut buf = b"garbage before \x1b]7501;working\x07 after".to_vec();
        assert_eq!(extract(&mut buf), vec!["working".to_string()]);
        assert_eq!(extract(&mut buf), Vec::<String>::new());
    }

    #[test]
    fn parses_st_terminated_status() {
        let mut buf = b"\x1b]7501;blocked\x1b\\".to_vec();
        assert_eq!(extract(&mut buf), vec!["blocked".to_string()]);
    }

    #[test]
    fn sequence_split_across_reads_survives() {
        let mut buf = b"\x1b]75".to_vec();
        assert_eq!(extract(&mut buf), Vec::<String>::new());
        buf.extend_from_slice(b"01;idle\x07");
        assert_eq!(extract(&mut buf), vec!["idle".to_string()]);
    }

    #[test]
    fn terminator_only_counts_when_complete() {
        let mut buf = b"\x1b]7501;wor".to_vec();
        assert_eq!(extract(&mut buf), Vec::<String>::new());
        buf.extend_from_slice(b"king\x07tail");
        assert_eq!(extract(&mut buf), vec!["working".to_string()]);
    }

    #[test]
    fn two_statuses_in_one_buffer() {
        let mut buf = b"\x1b]7501;idle\x07\x1b]7501;working\x07".to_vec();
        assert_eq!(
            extract(&mut buf),
            vec!["idle".to_string(), "working".to_string()]
        );
    }

    #[test]
    fn bare_7501_text_without_escape_is_ignored() {
        let mut buf = b"]7501;working\x07 plain".to_vec();
        assert_eq!(extract(&mut buf), Vec::<String>::new());
    }

    #[test]
    fn runaway_garbage_without_terminator_is_dropped() {
        let mut buf = b"\x1b]7501;".to_vec();
        buf.extend(vec![b'x'; MAX_PAYLOAD + 100]);
        assert_eq!(extract(&mut buf), Vec::<String>::new());
        assert!(buf.len() <= MAX_PAYLOAD + 100);
    }

    #[test]
    fn empty_payload_is_a_valid_clear() {
        let mut buf = b"\x1b]7501;\x07".to_vec();
        assert_eq!(extract(&mut buf), vec![String::new()]);
    }

    struct FakeStream {
        chunks: VecDeque<Vec<u8>>,
    }

    impl AsyncRead for FakeStream {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            match self.chunks.pop_front() {
                Some(chunk) => {
                    buf.put_slice(&chunk);
                    Poll::Ready(Ok(()))
                }
                None => Poll::Ready(Ok(())),
            }
        }
    }

    struct FakeSpawner {
        calls: Mutex<Vec<String>>,
        scripts: Mutex<VecDeque<Vec<u8>>>,
    }

    impl TailSpawner for FakeSpawner {
        fn spawn(&self, session: &str) -> Option<Pin<Box<dyn AsyncRead + Send>>> {
            self.calls.lock().unwrap().push(session.to_string());
            let chunks: VecDeque<Vec<u8>> = self
                .scripts
                .lock()
                .unwrap()
                .pop_front()
                .map(|script| script.split(|b| *b == b'|').map(|c| c.to_vec()).collect())
                .unwrap_or_default();
            Some(Box::pin(FakeStream { chunks }))
        }
    }

    fn tracker_with(spawner: FakeSpawner) -> (StatusTracker, Arc<FakeSpawner>) {
        let spawner = Arc::new(spawner);
        let tracker = StatusTracker::new(EventBus::new(64, 64), spawner.clone());
        (tracker, spawner)
    }

    #[tokio::test]
    async fn tail_publishes_status_changed_and_dedupes() {
        let spawner = FakeSpawner {
            calls: Mutex::new(vec![]),
            scripts: Mutex::new(VecDeque::from([
                b"\x1b]7501;working\x07|\x1b]7501;working\x07|\x1b]7501;blocked\x07".to_vec(),
            ])),
        };
        let (tracker, fake) = tracker_with(spawner);
        tracker.update_table(vec!["abcd1234-den:vibe".to_string()]);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            fake.calls.lock().unwrap().clone(),
            vec!["abcd1234-den:vibe".to_string()]
        );
        assert_eq!(tracker.get("abcd1234-den:vibe").as_deref(), Some("blocked"));
        let events = tracker.inner.bus.subscribe(None);
        let statuses: Vec<(String, String)> = events
            .replay
            .iter()
            .filter_map(|e| match e {
                Event::StatusChanged {
                    session, status, ..
                } => Some((session.clone(), status.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            statuses,
            vec![
                ("abcd1234-den:vibe".to_string(), "working".to_string()),
                ("abcd1234-den:vibe".to_string(), "blocked".to_string()),
            ]
        );
    }

    #[tokio::test]
    async fn ended_stream_removes_tail_and_respawns_on_next_table() {
        let spawner = FakeSpawner {
            calls: Mutex::new(vec![]),
            scripts: Mutex::new(VecDeque::from([
                b"\x1b]7501;working\x07".to_vec(),
                b"".to_vec(),
            ])),
        };
        let (tracker, fake) = tracker_with(spawner);
        tracker.update_table(vec!["abcd1234-den:vibe".to_string()]);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(fake.calls.lock().unwrap().len(), 1);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            tracker.inner.tails.lock().unwrap().is_empty(),
            "tail self-removes when the stream ends"
        );
        tracker.update_table(vec!["abcd1234-den:vibe".to_string()]);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            fake.calls.lock().unwrap().len(),
            2,
            "dead tail is respawned"
        );
    }

    #[tokio::test]
    async fn removed_session_clears_status() {
        let spawner = FakeSpawner {
            calls: Mutex::new(vec![]),
            scripts: Mutex::new(VecDeque::from([
                b"\x1b]7501;working\x07|stays open".to_vec()
            ])),
        };
        let (tracker, _fake) = tracker_with(spawner);
        tracker.update_table(vec!["abcd1234-den:vibe".to_string()]);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(tracker.get("abcd1234-den:vibe").is_some());
        tracker.update_table(vec![]);
        assert!(tracker.get("abcd1234-den:vibe").is_none());
        assert!(tracker.inner.tails.lock().unwrap().is_empty());
    }
}
