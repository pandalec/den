use crate::bus::EventBus;
use crate::sync::LockExt;
use async_trait::async_trait;
use den_protocol::Event;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncRead;
use tokio::task::JoinHandle;

/// OSC introducer (`ESC ]`). Every OSC is scanned; only the status-bearing
/// ones are kept (see [`status_from_osc`]).
const OSC_START: &[u8] = b"\x1b]";
const MAX_PAYLOAD: usize = 4096;
/// Read size for tail streams: heavy output arrives in few large reads.
const READ_CHUNK: usize = 32 * 1024;

/// Status a tab reports while it needs the user (a desktop notification).
pub const STATUS_BLOCKED: &str = "blocked";

/// Pulls every status signal out of a PTY output buffer. Complete sequences
/// are consumed; an incomplete trailing sequence stays in `buf` until more
/// output arrives.
#[cfg(test)]
pub fn extract_statuses(buf: &mut Vec<u8>) -> Vec<String> {
    extract_found(buf).statuses
}

/// What one pass over a chunk of terminal output found.
#[derive(Default, Debug)]
pub struct Found {
    pub statuses: Vec<String>,
    /// The text of the notification escapes (OSC 9, OSC 777): a tab asking
    /// for attention, which belongs on the screen the user is looking at.
    pub notifications: Vec<String>,
}

pub fn extract_found(buf: &mut Vec<u8>) -> Found {
    let mut found = Found::default();
    extract_osc(buf, |payload| {
        if let Some(status) = status_from_osc(payload) {
            found.statuses.push(status);
        }
        if let Some(body) = notification_from_osc(payload) {
            found.notifications.push(body);
        }
    });
    found
}

/// Longest notification text carried, in characters: it crosses a socket and
/// ends up in another machine's notification daemon.
const MAX_NOTIFICATION_CHARS: usize = 256;

/// The notification a payload asks for, if any: what a tab prints when it
/// wants the user, minus everything that is not text.
pub fn notification_from_osc(payload: &[u8]) -> Option<String> {
    let sep = memchr::memchr(b';', payload)?;
    let (code, rest) = (&payload[..sep], &payload[sep + 1..]);
    let text = match code {
        b"9" => {
            let rest = std::str::from_utf8(rest).ok()?;
            // `9;4;<state>` is progress, not an ask.
            if rest.starts_with("4;") {
                return None;
            }
            rest.to_string()
        }
        b"777" => {
            let rest = std::str::from_utf8(rest).ok()?;
            // `777;notify;<title>;<body>`
            let rest = rest.strip_prefix("notify;")?;
            rest.replacen(';', ": ", 1)
        }
        _ => return None,
    };
    let cleaned = clean_notification(&text);
    (!cleaned.is_empty()).then_some(cleaned)
}

/// A notification's text, as it may be shown: no control characters, bounded,
/// trimmed.
pub fn clean_notification(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_NOTIFICATION_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Maps one OSC payload (without introducer and terminator) to a status:
///
/// - `7501;<status>`: den's own status sequence, verbatim (empty = clear)
/// - `9;4;<state>[;<pct>]`: ConEmu/Ghostty progress, emitted by Claude Code
///   and others: 0 idle, 1 and 3 working, 2 error, 4 paused
/// - `9;<text>` and `777;notify;...`: desktop notifications, which agents send
///   when they wait for the user: blocked
pub fn status_from_osc(payload: &[u8]) -> Option<String> {
    status_from_osc_raw(payload).map(clean_status)
}

/// Longest status kept, in characters.
const MAX_STATUS_CHARS: usize = 64;

/// Any program in a tab session can print this sequence, and the status
/// is later written to other terminals (`den status`, `den events`): drop
/// control characters and bound the length.
pub(crate) fn clean_status(status: String) -> String {
    status
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_STATUS_CHARS)
        .collect()
}

fn status_from_osc_raw(payload: &[u8]) -> Option<String> {
    // Most OSCs (titles, cwd reports) are not status-bearing: reject them on
    // the raw bytes before any UTF-8 decoding or allocation.
    let sep = memchr::memchr(b';', payload)?;
    let (code, rest) = (&payload[..sep], &payload[sep + 1..]);
    match code {
        b"7501" => Some(String::from_utf8_lossy(rest).into_owned()),
        b"9" => match rest.strip_prefix(b"4;") {
            Some(progress) => {
                progress_status(&String::from_utf8_lossy(progress)).map(str::to_string)
            }
            None => Some(STATUS_BLOCKED.to_string()),
        },
        b"777" => rest
            .starts_with(b"notify;")
            .then(|| STATUS_BLOCKED.to_string()),
        _ => None,
    }
}

fn progress_status(progress: &str) -> Option<&'static str> {
    match progress.split(';').next()? {
        "0" => Some("idle"),
        "1" | "3" => Some("working"),
        "2" => Some("error"),
        "4" => Some("paused"),
        _ => None,
    }
}

/// Calls `found` with every complete OSC payload in `buf` (borrowed, no
/// copy) and removes what was consumed.
fn extract_osc(buf: &mut Vec<u8>, mut found: impl FnMut(&[u8])) {
    let mut at = 0;
    loop {
        let Some(start) = find_osc_start(&buf[at..]).map(|i| at + i) else {
            // A lone trailing ESC may be the first half of an introducer.
            let keep = usize::from(buf.last() == Some(&0x1b));
            at = buf.len() - keep;
            break;
        };
        let from = start + OSC_START.len();
        let mut terminator = None;
        let mut aborted = None;
        if let Some(i) = memchr::memchr2(0x07, 0x1b, &buf[from..]) {
            let j = from + i;
            if buf[j] == 0x07 {
                terminator = Some((j, 1));
            } else if j + 1 == buf.len() {
                // A trailing ESC may be the first half of ST: wait for more bytes.
            } else if buf[j + 1] == b'\\' {
                terminator = Some((j, 2));
            } else {
                // Any other escape cancels the OSC; the escape starts new output.
                aborted = Some(j);
            }
        }
        if let Some(abort_at) = aborted {
            at = abort_at;
            continue;
        }
        match terminator {
            Some((end, len)) => {
                found(&buf[from..end]);
                at = end + len;
            }
            None if buf.len() - start > MAX_PAYLOAD => at = from,
            None => {
                at = start;
                break;
            }
        }
    }
    // One move for everything consumed.
    buf.drain(..at);
}

fn find_osc_start(buf: &[u8]) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = memchr::memchr(0x1b, &buf[from..]) {
        let at = from + i;
        if buf.get(at + 1) == Some(&b']') {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

/// A status key that names a session on another machine (`host/session`):
/// neither a host nor a session name contains a `/`.
fn is_address(key: &str) -> bool {
    key.contains('/')
}

#[async_trait]
pub trait TailSpawner: Send + Sync {
    async fn spawn(&self, session: &str) -> Option<Pin<Box<dyn AsyncRead + Send>>>;
}

#[derive(Default)]
pub struct ZmxIpcTailSpawner;

#[async_trait]
impl TailSpawner for ZmxIpcTailSpawner {
    async fn spawn(&self, session: &str) -> Option<Pin<Box<dyn AsyncRead + Send>>> {
        let stream = crate::zmx_ipc::subscribe_tail(session).await?;
        Some(Box::pin(stream))
    }
}

pub struct StatusTracker {
    inner: Arc<StatusState>,
}

struct StatusState {
    bus: EventBus,
    spawner: Arc<dyn TailSpawner>,
    statuses: Mutex<HashMap<String, String>>,
    tails: Mutex<HashMap<String, Tail>>,
    /// Serializes `update_table`: concurrent table refreshes must not both
    /// see a session untailed and spawn two tails for it.
    updating: tokio::sync::Mutex<()>,
    next_tail_id: std::sync::atomic::AtomicU64,
}

struct Tail {
    generation: u64,
    /// Taken right after the tail's socket connected.
    connected_at: std::time::Instant,
    handle: JoinHandle<()>,
}

impl StatusState {
    /// Stores `status` for `session` and publishes the change, unless it is
    /// the status already stored.
    /// A tab in `session` asked for attention.
    fn announce(&self, session: &str, body: String) {
        self.bus.publish(|seq| Event::Notification {
            seq,
            session: session.to_string(),
            body,
        });
    }

    fn record(&self, session: &str, status: String) {
        let changed = {
            let mut statuses = self.statuses.lock_or_recover();
            if statuses.get(session) == Some(&status) {
                false
            } else {
                statuses.insert(session.to_string(), status.clone());
                true
            }
        };
        if changed {
            self.bus.publish(|seq| Event::StatusChanged {
                seq,
                session: session.to_string(),
                status,
            });
        }
    }
}

impl StatusTracker {
    pub fn new(bus: EventBus, spawner: Arc<dyn TailSpawner>) -> Self {
        Self {
            inner: Arc::new(StatusState {
                bus,
                spawner,
                statuses: Mutex::new(HashMap::new()),
                tails: Mutex::new(HashMap::new()),
                updating: tokio::sync::Mutex::new(()),
                next_tail_id: std::sync::atomic::AtomicU64::new(0),
            }),
        }
    }

    pub async fn update_table(&self, tool_sessions: Vec<String>) {
        let inner = self.inner.clone();
        let _serialized = inner.updating.lock().await;
        let wanted: std::collections::HashSet<&str> =
            tool_sessions.iter().map(String::as_str).collect();
        for name in tool_sessions.iter() {
            if inner.tails.lock_or_recover().contains_key(name) {
                continue;
            }
            let Some(stream) = inner.spawner.spawn(name).await else {
                continue;
            };
            let connected_at = std::time::Instant::now();
            let id = inner
                .next_tail_id
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // The tail starts only once it is registered, so a stream that
            // ends at once still finds (and removes) its own entry.
            let (registered, wait_registered) = tokio::sync::oneshot::channel::<()>();
            let task_inner = inner.clone();
            let task_name = name.clone();
            let handle = tokio::spawn(async move {
                if wait_registered.await.is_ok() {
                    StatusTracker::tail_loop(task_inner, stream, &task_name, id).await;
                }
            });
            inner.tails.lock_or_recover().insert(
                name.clone(),
                Tail {
                    generation: id,
                    connected_at,
                    handle,
                },
            );
            let _ = registered.send(());
        }
        inner
            .statuses
            .lock_or_recover()
            .retain(|name, _| wanted.contains(name.as_str()) || is_address(name));
        let mut tails = inner.tails.lock_or_recover();
        tails.retain(|name, tail| {
            if wanted.contains(name.as_str()) {
                true
            } else {
                tail.handle.abort();
                false
            }
        });
    }

    /// Records a status a host relayed for `host/session`. Those are not
    /// tailed here (the host tails them), so they outlive local table
    /// refreshes and go when their session leaves the host's table.
    pub fn relay(&self, address: &str, status: &str) {
        self.inner.record(address, clean_status(status.to_string()));
    }

    /// Forgets a relayed status: its session is gone from the host's table.
    pub fn forget(&self, address: &str) {
        self.inner.statuses.lock_or_recover().remove(address);
    }

    /// Ends status tracking for `address`: its tail (a local tool session)
    /// stops and any recorded status is forgotten.
    pub fn end(&self, address: &str) {
        if let Some(tail) = self.inner.tails.lock_or_recover().remove(address) {
            tail.handle.abort();
        }
        self.forget(address);
    }

    pub fn get(&self, session: &str) -> Option<String> {
        self.inner.statuses.lock_or_recover().get(session).cloned()
    }

    /// Whether a `zmx list` started at `listed_at` counted den's own tail of
    /// `session` among its clients: only a tail connected before the listing
    /// started can be in it.
    pub fn counted_in_listing(&self, session: &str, listed_at: std::time::Instant) -> bool {
        self.inner
            .tails
            .lock_or_recover()
            .get(session)
            .is_some_and(|tail| tail.connected_at <= listed_at)
    }

    #[cfg(test)]
    pub fn tail_count(&self) -> usize {
        self.inner.tails.lock_or_recover().len()
    }

    pub fn all(&self) -> std::collections::BTreeMap<String, String> {
        self.inner
            .statuses
            .lock_or_recover()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    async fn tail_loop(
        inner: Arc<StatusState>,
        mut stream: Pin<Box<dyn AsyncRead + Send>>,
        session: &str,
        id: u64,
    ) {
        use tokio::io::AsyncReadExt;
        let mut raw = vec![0u8; READ_CHUNK];
        let mut buf: Vec<u8> = Vec::new();
        loop {
            match stream.read(&mut raw).await {
                Ok(0) | Err(_) => {
                    break;
                }
                Ok(n) => {
                    buf.extend_from_slice(&raw[..n]);
                    let found = extract_found(&mut buf);
                    for body in found.notifications {
                        inner.announce(session, body);
                    }
                    for status in found.statuses {
                        inner.record(session, status);
                    }
                }
            }
        }
        let mut tails = inner.tails.lock_or_recover();
        // Only remove our own entry: a newer tail may have replaced it.
        if tails.get(session).is_some_and(|t| t.generation == id) {
            tails.remove(session);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::io;
    use std::task::{Context, Poll};

    fn extract(buf: &mut Vec<u8>) -> Vec<String> {
        let mut out = Vec::new();
        let mut chunk = buf.clone();
        buf.clear();
        out.extend(extract_statuses(&mut chunk));
        buf.extend(chunk);
        out
    }

    #[test]
    fn unterminated_osc_never_grows_the_buffer_unbounded() {
        let mut buf = Vec::new();
        for _ in 0..100 {
            buf.extend_from_slice(b"\x1b]7501;");
            buf.extend_from_slice(&[b'a'; 1024]);
            let _ = extract_statuses(&mut buf);
            assert!(buf.len() <= 2 * MAX_PAYLOAD, "buffer grew to {}", buf.len());
        }
        let mut buf = b"\x1b]7501;".to_vec();
        for _ in 0..100 {
            buf.extend_from_slice(&[b'a'; 1024]);
            let _ = extract_statuses(&mut buf);
            assert!(buf.len() <= 2 * MAX_PAYLOAD, "buffer grew to {}", buf.len());
        }
    }

    #[test]
    fn statuses_are_stripped_of_control_characters_and_bounded() {
        let mut buf = b"\x1b]7501;wor\r\nk\x08ing\x07".to_vec();
        assert_eq!(extract(&mut buf), vec!["working".to_string()]);
        let long = format!("\x1b]7501;{}\x07", "a".repeat(3000));
        let mut buf = long.into_bytes();
        let statuses = extract(&mut buf);
        assert_eq!(statuses[0].chars().count(), MAX_STATUS_CHARS);
    }

    #[test]
    fn introducer_split_after_the_escape_survives() {
        let mut buf = b"output \x1b".to_vec();
        assert_eq!(extract(&mut buf), Vec::<String>::new());
        buf.extend_from_slice(b"]7501;idle\x07");
        assert_eq!(extract(&mut buf), vec!["idle".to_string()]);
    }

    #[test]
    fn non_status_osc_and_plain_escapes_are_skipped() {
        let mut buf =
            b"\x1b[31mred\x1b[0m\x1b]0;title\x07\x1b]7;file:///x\x07\x1b]7501;idle\x07".to_vec();
        assert_eq!(extract(&mut buf), vec!["idle".to_string()]);
        assert!(buf.is_empty());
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
    fn aborted_sequence_does_not_hide_the_next_status() {
        let mut buf = b"\x1b]7501;abc\x1b[0m plain output \x1b]7501;idle\x07".to_vec();
        assert_eq!(extract(&mut buf), vec!["idle".to_string()]);
    }

    #[test]
    fn trailing_escape_waits_for_string_terminator() {
        let mut buf = b"\x1b]7501;blocked\x1b".to_vec();
        assert_eq!(extract(&mut buf), Vec::<String>::new());
        buf.extend_from_slice(b"\\");
        assert_eq!(extract(&mut buf), vec!["blocked".to_string()]);
    }

    #[test]
    fn progress_sequences_map_to_statuses() {
        let mut buf = b"\x1b]9;4;3;\x07".to_vec();
        assert_eq!(extract(&mut buf), vec!["working".to_string()]);
        let mut buf = b"\x1b]9;4;1;42\x1b\\\x1b]9;4;0;\x07".to_vec();
        assert_eq!(
            extract(&mut buf),
            vec!["working".to_string(), "idle".to_string()]
        );
        let mut buf = b"\x1b]9;4;2\x07\x1b]9;4;4\x07\x1b]9;4;7\x07".to_vec();
        assert_eq!(
            extract(&mut buf),
            vec!["error".to_string(), "paused".to_string()]
        );
    }

    #[test]
    fn a_notification_escape_carries_its_text() {
        assert_eq!(
            notification_from_osc(b"9;build finished").as_deref(),
            Some("build finished")
        );
        assert_eq!(
            notification_from_osc(b"777;notify;vibe;build finished").as_deref(),
            Some("vibe: build finished")
        );
        // Progress is not an ask, and titles and cwd reports are not ours.
        assert_eq!(notification_from_osc(b"9;4;1;50"), None);
        assert_eq!(notification_from_osc(b"9;"), None);
        assert_eq!(notification_from_osc(b"0;title"), None);
        // Control characters never reach a notifier.
        assert_eq!(
            notification_from_osc(b"9;a\x1b]0;b").as_deref(),
            Some("a]0;b")
        );
    }

    #[test]
    fn notifications_mean_blocked() {
        let mut buf = b"\x1b]9;Claude needs your permission\x07".to_vec();
        assert_eq!(extract(&mut buf), vec![STATUS_BLOCKED.to_string()]);
        let mut buf = b"\x1b]777;notify;Claude;waiting\x07".to_vec();
        assert_eq!(extract(&mut buf), vec![STATUS_BLOCKED.to_string()]);
    }

    #[test]
    fn titles_and_other_oscs_are_ignored() {
        let mut buf = b"\x1b]0;spinner task\x07\x1b]7;file:///tmp\x07\x1b]9;4;3;\x07".to_vec();
        assert_eq!(extract(&mut buf), vec!["working".to_string()]);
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

    #[async_trait]
    impl TailSpawner for FakeSpawner {
        async fn spawn(&self, session: &str) -> Option<Pin<Box<dyn AsyncRead + Send>>> {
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
        tracker
            .update_table(vec!["abcd1234-den:vibe".to_string()])
            .await;
        crate::testutil::eventually("tail ends", || tracker.tail_count() == 0).await;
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
        tracker
            .update_table(vec!["abcd1234-den:vibe".to_string()])
            .await;
        assert_eq!(fake.calls.lock().unwrap().len(), 1);
        crate::testutil::eventually("tail self-removes when the stream ends", || {
            tracker.inner.tails.lock().unwrap().is_empty()
        })
        .await;
        tracker
            .update_table(vec!["abcd1234-den:vibe".to_string()])
            .await;
        assert_eq!(
            fake.calls.lock().unwrap().len(),
            2,
            "dead tail is respawned"
        );
    }

    /// Yields inside `spawn`, which is where concurrent updates interleave.
    /// Its streams end at once (`ends`) or stay open without data.
    struct YieldingSpawner {
        calls: std::sync::atomic::AtomicUsize,
        ends: bool,
    }

    struct Silent;

    impl AsyncRead for Silent {
        fn poll_read(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _buf: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Poll::Pending
        }
    }

    #[async_trait]
    impl TailSpawner for YieldingSpawner {
        async fn spawn(&self, _session: &str) -> Option<Pin<Box<dyn AsyncRead + Send>>> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::task::yield_now().await;
            if self.ends {
                Some(Box::pin(tokio::io::empty()))
            } else {
                Some(Box::pin(Silent))
            }
        }
    }

    #[tokio::test]
    async fn concurrent_updates_spawn_one_tail_per_session() {
        let spawner = Arc::new(YieldingSpawner {
            calls: std::sync::atomic::AtomicUsize::new(0),
            ends: false,
        });
        let tracker = StatusTracker::new(EventBus::new(8, 8), spawner.clone());
        let names = vec!["abcd1234-den:vibe".to_string()];
        tokio::join!(
            tracker.update_table(names.clone()),
            tracker.update_table(names.clone())
        );
        assert_eq!(spawner.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_tails_connected_before_a_listing_were_counted_by_it() {
        let spawner = Arc::new(YieldingSpawner {
            calls: std::sync::atomic::AtomicUsize::new(0),
            ends: false,
        });
        let tracker = StatusTracker::new(EventBus::new(8, 8), spawner);
        let before = std::time::Instant::now();
        tracker
            .update_table(vec!["abcd1234-den:vibe".to_string()])
            .await;
        let after = std::time::Instant::now();
        assert!(!tracker.counted_in_listing("abcd1234-den:vibe", before));
        assert!(tracker.counted_in_listing("abcd1234-den:vibe", after));
        assert!(!tracker.counted_in_listing("abcd1234-den:other", after));
    }

    #[tokio::test]
    async fn instantly_ended_stream_leaves_no_stale_tail() {
        let spawner = Arc::new(YieldingSpawner {
            calls: std::sync::atomic::AtomicUsize::new(0),
            ends: true,
        });
        let tracker = StatusTracker::new(EventBus::new(8, 8), spawner);
        tracker
            .update_table(vec!["abcd1234-den:vibe".to_string()])
            .await;
        crate::testutil::eventually("ended tail is removed", || tracker.tail_count() == 0).await;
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
        tracker
            .update_table(vec!["abcd1234-den:vibe".to_string()])
            .await;
        crate::testutil::eventually("status arrives", || {
            tracker.get("abcd1234-den:vibe").is_some()
        })
        .await;
        tracker.update_table(vec![]).await;
        assert!(tracker.get("abcd1234-den:vibe").is_none());
        assert!(tracker.inner.tails.lock().unwrap().is_empty());
    }
}
