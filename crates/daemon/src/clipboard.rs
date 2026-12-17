//! The machine's clipboard, as far as den needs it: images, both ways.
//! ssh has no clipboard channel, so a tool that runs on a host cannot see the
//! image the user copied on the client. den bridges the two clipboards over
//! the tab's own connection instead: each side reads its own clipboard and
//! writes what the other sent. Only `image/*` types cross (text already
//! travels with the terminal's own selection), and only up to
//! [`MAX_IMAGE_BYTES`].

use async_trait::async_trait;
use std::time::Duration;
use tokio::io::AsyncBufReadExt;
use tokio::sync::mpsc;

/// `wl-copy` hands the selection over and returns; a hung one must not hold
/// the bridge.
const WRITE_WITHIN: Duration = Duration::from_secs(5);

/// Largest image den moves between two machines. Base64 makes the wire line
/// a third larger; a bigger clipboard entry is left where it is.
pub const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;

/// An image from a clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub mime: String,
    pub data: Vec<u8>,
}

impl Image {
    /// Whether this type is one den carries, and the data fits.
    pub fn is_bridgeable(mime: &str, data: &[u8]) -> bool {
        is_image_type(mime) && !data.is_empty() && data.len() <= MAX_IMAGE_BYTES
    }

    /// Identity of the content: the same image copied on both sides must not
    /// be sent back and forth forever.
    pub fn fingerprint(&self) -> [u8; 32] {
        use sha2::Digest;
        let mut hasher = sha2::Sha256::new();
        hasher.update(self.mime.as_bytes());
        hasher.update([0]);
        hasher.update(&self.data);
        hasher.finalize().into()
    }
}

/// `image/png`, `image/svg+xml`: a slash and a short token, nothing that
/// could be read as an option or a path.
pub fn is_image_type(mime: &str) -> bool {
    let Some((kind, rest)) = mime.split_once('/') else {
        return false;
    };
    kind == "image"
        && !rest.is_empty()
        && rest.len() <= 64
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
}

/// What den asks of a clipboard: a stream of images that appear on it, and a
/// way to put one there. Both are the user's own machine; neither crosses
/// the socket unmetered (see [`Image::is_bridgeable`]).
#[async_trait]
pub trait Clipboard: Send + Sync {
    /// One item per change of the clipboard, images only. `None` when this
    /// machine has no clipboard den can read (no Wayland session, or no
    /// wl-clipboard installed).
    async fn watch(&self) -> Option<mpsc::UnboundedReceiver<Image>>;

    async fn write(&self, image: &Image) -> Result<(), String>;
}

/// wl-clipboard, which is what a Wayland session offers: `wl-paste --watch`
/// emits the new content on a change, `wl-copy` puts one back.
#[derive(Default)]
pub struct WlClipboard;

#[async_trait]
impl Clipboard for WlClipboard {
    async fn watch(&self) -> Option<mpsc::UnboundedReceiver<Image>> {
        // A walk of `/proc` and a `kill` per leftover: not on the runtime.
        let _ = tokio::task::spawn_blocking(sweep_orphans).await;
        let mut child = tokio::process::Command::new("wl-paste")
            .args(watch_command())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let stdout = child.stdout.take()?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut lines = tokio::io::BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Some(image) = parse_watch_line(&line) else {
                    continue;
                };
                if tx.send(image).is_err() {
                    break;
                }
            }
            let _ = child.kill().await;
            tracing::debug!("clipboard watch ended");
        });
        Some(rx)
    }

    async fn write(&self, image: &Image) -> Result<(), String> {
        use tokio::io::AsyncWriteExt;
        let mut child = tokio::process::Command::new("wl-copy")
            .args(wl_copy_args(&image.mime))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("wl-copy: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(&image.data)
                .await
                .map_err(|e| format!("wl-copy: {e}"))?;
        }
        // wl-copy forks a process that serves the selection and may keep the
        // inherited stderr open: wait for the child itself, never for EOF.
        let status = match tokio::time::timeout(WRITE_WITHIN, child.wait()).await {
            Ok(Ok(status)) => status,
            Ok(Err(e)) => return Err(format!("wl-copy: {e}")),
            Err(_) => {
                let _ = child.kill().await;
                return Err("wl-copy did not return in time".to_string());
            }
        };
        if status.success() {
            return Ok(());
        }
        let mut detail = String::new();
        if let Some(mut stderr) = child.stderr.take() {
            let mut buf = String::new();
            let read = tokio::io::AsyncReadExt::read_to_string(&mut stderr, &mut buf);
            if tokio::time::timeout(WRITE_WITHIN, read).await.is_ok() {
                detail = buf;
            }
        }
        Err(format!("wl-copy failed ({status}): {}", detail.trim()))
    }
}

/// The image on the clipboard, as one line `<mime> <base64>`: nothing at all
/// when what was copied is not an image, so a text copy costs nothing.
const WATCH_MARKER: &str = "den-clip-watch";

const WATCH_SCRIPT: &str = "t=$(wl-paste --list-types 2>/dev/null | grep -m1 '^image/') || exit 0; \
     [ -n \"$t\" ] || exit 0; printf '%s ' \"$t\"; \
     wl-paste --type \"$t\" | head -c {} | base64 -w0; echo";

/// `wl-copy` for one type: the type is checked by [`is_image_type`] before it
/// ever reaches an argument list.
pub fn wl_copy_args(mime: &str) -> Vec<String> {
    vec!["--type".to_string(), mime.to_string()]
}

/// The watch script, cutting the content one byte above the size den
/// accepts: a larger image arrives truncated and [`Image::is_bridgeable`]
/// drops it, instead of den carrying half a picture.
pub fn watch_command() -> Vec<String> {
    let script = WATCH_SCRIPT.replace("{}", &(MAX_IMAGE_BYTES + 1).to_string());
    vec![
        "--watch".to_string(),
        "sh".to_string(),
        "-c".to_string(),
        format!("{script} # {WATCH_MARKER}"),
    ]
}

/// A watcher whose daemon is gone keeps reading this machine's clipboard for
/// good, and a daemon killed with SIGKILL runs no destructor to stop it: one
/// per upgrade accumulated on a test machine. Only a watcher no live dend is
/// the parent of is a leftover.
fn sweep_orphans() {
    let proc = std::path::Path::new("/proc");
    let dends = dend_pids_in(proc);
    for pid in leftover_watchers_in(proc, &dends) {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status();
        tracing::info!("killed clipboard watcher {pid} left behind by an earlier daemon");
    }
}

/// The watchers of `root` that no live dend is the parent of. Under systemd
/// such a watcher is re-parented to the user manager, not to pid 1, so only a
/// look at the parents tells a leftover from a live one.
fn leftover_watchers_in(
    root: &std::path::Path,
    dends: &std::collections::HashSet<u32>,
) -> Vec<u32> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut leftover = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(cmdline) = std::fs::read(root.join(pid.to_string()).join("cmdline")) else {
            continue;
        };
        if !String::from_utf8_lossy(&cmdline).contains(WATCH_MARKER) {
            continue;
        }
        if parent_in(root, pid).is_some_and(|parent| dends.contains(&parent)) {
            continue;
        }
        leftover.push(pid);
    }
    leftover
}

fn parent_in(root: &std::path::Path, pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(root.join(pid.to_string()).join("stat")).ok()?;
    let rest = stat.rsplit_once(')')?.1;
    rest.split_whitespace().nth(1)?.parse().ok()
}

fn dend_pids_in(root: &std::path::Path) -> std::collections::HashSet<u32> {
    let mut found = std::collections::HashSet::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return found;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let comm =
            std::fs::read_to_string(root.join(pid.to_string()).join("comm")).unwrap_or_default();
        if comm.trim() == "dend" {
            found.insert(pid);
        }
    }
    found
}

/// One line of `wl-paste --watch` output (`<mime> <base64>`) as an image.
pub fn parse_watch_line(line: &str) -> Option<Image> {
    let (mime, encoded) = line.split_once(' ')?;
    if !is_image_type(mime) {
        return None;
    }
    let data = decode_base64(encoded)?;
    Image::is_bridgeable(mime, &data).then(|| Image {
        mime: mime.to_string(),
        data,
    })
}

/// Standard base64 with padding, the form `base64 -w0` and [`encode_base64`]
/// produce.
pub fn encode_base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let mut b = [0u8; 3];
        b[..chunk.len()].copy_from_slice(chunk);
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        let chars = chunk.len() + 1;
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if i < chars {
                out.push(ALPHABET[(n >> shift & 0x3f) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Decodes [`encode_base64`]'s output. `None` for anything else, including a
/// payload that would exceed [`MAX_IMAGE_BYTES`] (checked before allocating).
pub fn decode_base64(encoded: &str) -> Option<Vec<u8>> {
    let encoded = encoded.trim_end_matches('=');
    let padding = encoded.len() % 4;
    if padding == 1 {
        return None;
    }
    let len = encoded.len() / 4 * 3 + padding.saturating_sub(1);
    if len > MAX_IMAGE_BYTES {
        return None;
    }
    let mut out = Vec::with_capacity(len);
    let mut acc: u32 = 0;
    let mut bits = 0;
    for byte in encoded.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_watcher_is_marked_so_an_orphan_can_be_found() {
        let cmd = watch_command();
        let script = cmd.last().unwrap();
        assert!(script.contains(WATCH_MARKER), "{script}");
        assert!(
            script.contains(&(MAX_IMAGE_BYTES + 1).to_string()),
            "{script}"
        );
    }

    fn proc_entry(root: &std::path::Path, pid: u32, comm: &str, ppid: u32, cmdline: &str) {
        let dir = root.join(pid.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
        std::fs::write(dir.join("stat"), format!("{pid} ({comm}) S {ppid} 1 1 0")).unwrap();
        std::fs::write(dir.join("cmdline"), cmdline).unwrap();
    }

    fn fake_proc(name: &str) -> std::path::PathBuf {
        let root = crate::testutil::unique_dir(name);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn a_watcher_of_a_running_daemon_is_kept() {
        let root = fake_proc("clip-watch-live");
        proc_entry(
            &root,
            42,
            "sh",
            1000,
            "sh\0-c\0wl-paste --watch # den-clip-watch",
        );
        proc_entry(&root, 1000, "dend", 1, "/usr/bin/dend");
        let dends = dend_pids_in(&root);
        assert_eq!(dends, [1000].into_iter().collect());
        assert!(leftover_watchers_in(&root, &dends).is_empty());
    }

    #[test]
    fn a_watcher_orphaned_to_the_user_manager_is_a_leftover() {
        // The case the parent check has to catch: systemd re-parents the
        // watcher of a dead dend to itself, never to pid 1.
        let root = fake_proc("clip-watch-systemd");
        proc_entry(
            &root,
            42,
            "sh",
            448,
            "sh\0-c\0wl-paste --watch # den-clip-watch",
        );
        proc_entry(&root, 448, "systemd", 1, "/usr/lib/systemd/systemd --user");
        let dends = dend_pids_in(&root);
        assert!(dends.is_empty(), "systemd is not a dend");
        assert_eq!(leftover_watchers_in(&root, &dends), [42]);
    }

    #[test]
    fn a_watcher_orphaned_to_init_is_a_leftover() {
        let root = fake_proc("clip-watch-init");
        proc_entry(
            &root,
            42,
            "sh",
            1,
            "sh\0-c\0wl-paste --watch # den-clip-watch",
        );
        assert_eq!(leftover_watchers_in(&root, &dend_pids_in(&root)), [42]);
    }

    #[test]
    fn a_process_without_the_watch_marker_is_left_alone() {
        let root = fake_proc("clip-watch-other");
        proc_entry(&root, 42, "wl-paste", 1, "wl-paste\0--watch\0cat");
        proc_entry(&root, 43, "sh", 1, "sh\0non-socket");
        assert!(leftover_watchers_in(&root, &dend_pids_in(&root)).is_empty());
    }

    #[test]
    fn a_watcher_whose_parent_is_unreadable_counts_as_a_leftover() {
        // A process that exited between readdir and the stat read: the kill
        // fails, which is fine; it must not be kept as a live watcher.
        let root = fake_proc("clip-watch-gone");
        proc_entry(
            &root,
            42,
            "sh",
            1,
            "sh\0-c\0wl-paste --watch # den-clip-watch",
        );
        std::fs::remove_file(root.join("42").join("stat")).unwrap();
        assert_eq!(leftover_watchers_in(&root, &dend_pids_in(&root)), [42]);
    }

    #[test]
    fn base64_round_trips_every_tail_length() {
        for data in [
            b"".to_vec(),
            b"a".to_vec(),
            b"ab".to_vec(),
            b"abc".to_vec(),
            b"abcd".to_vec(),
            vec![0u8; 1000],
            (0..=255u8).collect::<Vec<u8>>(),
        ] {
            let encoded = encode_base64(&data);
            assert_eq!(decode_base64(&encoded), Some(data.clone()), "{encoded}");
        }
    }

    #[test]
    fn base64_matches_the_reference_encoder() {
        // What `base64 -w0` prints for "den" and "panda".
        assert_eq!(encode_base64(b"den"), "ZGVu");
        assert_eq!(encode_base64(b"panda"), "cGFuZGE=");
        assert_eq!(decode_base64("ZGVu"), Some(b"den".to_vec()));
        assert_eq!(decode_base64("cGFuZGE="), Some(b"panda".to_vec()));
    }

    #[test]
    fn base64_that_is_not_base64_is_rejected() {
        for bad in ["ZGVu!", "ZGVuZ", "Z=Vu", "ZGVu ZGVu", "\u{0}"] {
            assert_eq!(decode_base64(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_image_types_are_carried() {
        for good in ["image/png", "image/jpeg", "image/svg+xml", "image/x-icon"] {
            assert!(is_image_type(good), "{good}");
        }
        for bad in [
            "",
            "text/plain",
            "image/",
            "image/png ",
            "image/png;charset=x",
            "../image/png",
            "image/../etc",
            "-image/png",
            &format!("image/{}", "x".repeat(65)),
        ] {
            assert!(!is_image_type(bad), "{bad:?}");
        }
    }

    #[test]
    fn an_image_larger_than_den_carries_is_dropped() {
        let big = vec![b'x'; MAX_IMAGE_BYTES + 1];
        assert!(!Image::is_bridgeable("image/png", &big));
        assert!(!Image::is_bridgeable("image/png", b""));
        assert!(Image::is_bridgeable("image/png", b"x"));
        // The watch script cuts one byte above the limit, so a cut image
        // never looks like a whole one.
        let command = watch_command().join(" ");
        assert!(
            command.contains(&format!("head -c {}", MAX_IMAGE_BYTES + 1)),
            "{command}"
        );
    }

    #[test]
    fn a_watch_line_carries_type_and_content() {
        let line = format!("image/png {}", encode_base64(b"\x89PNG"));
        let image = parse_watch_line(&line).unwrap();
        assert_eq!(image.mime, "image/png");
        assert_eq!(image.data, b"\x89PNG");
        // A text copy emits nothing; a broken line is skipped, not fatal.
        for bad in [
            "",
            " ",
            "image/png",
            "image/png ",
            "text/plain aGk=",
            "image/png aGk!",
        ] {
            assert!(parse_watch_line(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn the_fingerprint_covers_type_and_content() {
        let one = Image {
            mime: "image/png".to_string(),
            data: b"same bytes".to_vec(),
        };
        let same = one.clone();
        let other_type = Image {
            mime: "image/jpeg".to_string(),
            data: b"same bytes".to_vec(),
        };
        let other_data = Image {
            mime: "image/png".to_string(),
            data: b"other bytes".to_vec(),
        };
        assert_eq!(one.fingerprint(), same.fingerprint());
        assert_ne!(one.fingerprint(), other_type.fingerprint());
        assert_ne!(one.fingerprint(), other_data.fingerprint());
    }

    /// A 2x2 PNG: the smallest thing wl-clipboard is happy to carry.
    const PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, 0xfd,
        0xd4, 0x9a, 0x73, 0x00, 0x00, 0x00, 0x13, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0xf0, 0x9f, 0x81, 0x01, 0x0c, 0xfe, 0x33, 0x30, 0x00, 0x0b, 0x7d, 0x02, 0xfe,
        0x39, 0x1d, 0x21, 0x6e, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60,
        0x82,
    ];

    /// The real thing, both directions of this file: what `wl-copy` gets is
    /// what the running `wl-paste --watch` reports. It needs a clipboard to
    /// try this on, so it is not part of a normal run.
    #[tokio::test]
    #[ignore = "needs a Wayland session with wl-clipboard"]
    async fn an_image_written_here_comes_back_through_the_watch() {
        let clipboard = WlClipboard;
        let mut changes = clipboard.watch().await.expect("a clipboard to watch");
        // wl-paste needs a moment before it notices changes.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let image = Image {
            mime: "image/png".to_string(),
            data: PNG.to_vec(),
        };
        clipboard.write(&image).await.expect("wl-copy");
        let seen = tokio::time::timeout(Duration::from_secs(10), changes.recv())
            .await
            .expect("a clipboard change within 10s")
            .expect("an image");
        assert_eq!(seen, image);
    }

    #[test]
    fn wl_copy_takes_the_type_as_an_argument() {
        assert_eq!(wl_copy_args("image/png"), vec!["--type", "image/png"]);
    }
}
