use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWriteExt, ReadBuf};
use tokio::net::UnixStream;

use den_protocol::zmx::{HEADER_LEN, TAG_OUTPUT};
#[cfg(test)]
use den_protocol::zmx::{PROTOCOL_VERSION, TAG_TAIL};

const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    Output(Vec<u8>),
    Other,
}

/// A frame longer than MAX_FRAME_LEN means the stream is corrupt or not zmx:
/// no next header is findable, so decoding errors and the stream must close.
#[cfg(test)]
pub fn decode_frames(buf: &mut Vec<u8>) -> (Vec<Frame>, Option<io::Error>) {
    let mut out = Vec::new();
    let mut at = 0;
    while buf.len() - at >= HEADER_LEN {
        let mut header = [0u8; HEADER_LEN];
        header.copy_from_slice(&buf[at..at + HEADER_LEN]);
        let len = den_protocol::zmx::payload_len(&header);
        if len > MAX_FRAME_LEN {
            buf.clear();
            let error = io::Error::new(
                io::ErrorKind::InvalidData,
                format!("zmx frame of {len} bytes exceeds {MAX_FRAME_LEN}"),
            );
            return (out, Some(error));
        }
        let end = at + HEADER_LEN + len;
        if buf.len() < end {
            break;
        }
        out.push(if header[0] == TAG_OUTPUT {
            Frame::Output(buf[at + HEADER_LEN..end].to_vec())
        } else {
            Frame::Other
        });
        at = end;
    }
    buf.drain(..at);
    (out, None)
}

pub struct IpcTailStream {
    socket: UnixStream,
    buf: Vec<u8>,
    pending: VecDeque<(Vec<u8>, usize)>,
    closed: bool,
    error: Option<io::Error>,
}

impl IpcTailStream {
    fn new(socket: UnixStream) -> Self {
        Self {
            socket,
            buf: Vec::new(),
            pending: VecDeque::new(),
            closed: false,
            error: None,
        }
    }
}

impl IpcTailStream {
    fn decode_into(&mut self, out: &mut ReadBuf<'_>) -> Option<io::Error> {
        let mut at = 0;
        while self.buf.len() - at >= HEADER_LEN {
            let mut header = [0u8; HEADER_LEN];
            header.copy_from_slice(&self.buf[at..at + HEADER_LEN]);
            let len = den_protocol::zmx::payload_len(&header);
            if len > MAX_FRAME_LEN {
                self.buf.clear();
                return Some(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("zmx frame of {len} bytes exceeds {MAX_FRAME_LEN}"),
                ));
            }
            let end = at + HEADER_LEN + len;
            if self.buf.len() < end {
                break;
            }
            if header[0] == TAG_OUTPUT {
                let payload = &self.buf[at + HEADER_LEN..end];
                let n = payload.len().min(out.remaining());
                out.put_slice(&payload[..n]);
                if n < payload.len() {
                    let rest = payload[n..].to_vec();
                    self.pending.push_back((rest, 0));
                }
                if out.remaining() == 0 {
                    at = end;
                    break;
                }
            }
            at = end;
        }
        self.buf.drain(..at);
        None
    }
}

impl AsyncRead for IpcTailStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            let before = out.filled().len();
            while let Some((chunk, offset)) = self.pending.pop_front() {
                let available = &chunk[offset..];
                let n = available.len().min(out.remaining());
                out.put_slice(&available[..n]);
                if n < available.len() {
                    self.pending.push_front((chunk, offset + n));
                }
                if out.remaining() == 0 {
                    return Poll::Ready(Ok(()));
                }
            }
            if self.closed {
                if out.filled().len() > before {
                    return Poll::Ready(Ok(()));
                }
                return Poll::Ready(match self.error.take() {
                    Some(e) => Err(e),
                    None => Ok(()),
                });
            }
            let this = &mut *self;
            let old_len = this.buf.len();
            this.buf.resize(old_len + 32 * 1024, 0);
            let mut read_buf = ReadBuf::new(&mut this.buf[old_len..]);
            match Pin::new(&mut this.socket).poll_read(cx, &mut read_buf) {
                Poll::Ready(Ok(())) => {
                    let n = read_buf.filled().len();
                    this.buf.truncate(old_len + n);
                    if n == 0 {
                        this.closed = true;
                        continue;
                    }
                    let filled_before_decode = out.filled().len();
                    if let Some(error) = this.decode_into(out) {
                        this.error = Some(error);
                        this.closed = true;
                    }
                    if out.filled().len() > filled_before_decode
                        || this.closed
                        || out.remaining() == 0
                    {
                        return Poll::Ready(Ok(()));
                    }
                }
                Poll::Pending => {
                    this.buf.truncate(old_len);
                    if out.filled().len() > before {
                        return Poll::Ready(Ok(()));
                    }
                    return Poll::Pending;
                }
                other => {
                    this.buf.truncate(old_len);
                    return other;
                }
            }
        }
    }
}

const SUBSCRIBE_WITHIN: std::time::Duration = std::time::Duration::from_secs(2);

/// Subscribes with a deadline: a zmx that accepts the connection and then says
/// nothing must not hold status updates for every other session.
pub async fn subscribe_tail(session: &str) -> Option<IpcTailStream> {
    let path = den_protocol::zmx::session_socket(session)?;
    let subscribe = async {
        let mut socket = UnixStream::connect(path).await.ok()?;
        socket
            .write_all(&den_protocol::zmx::header(den_protocol::zmx::TAG_TAIL))
            .await
            .ok()?;
        Some(IpcTailStream::new(socket))
    };
    match tokio::time::timeout(SUBSCRIBE_WITHIN, subscribe).await {
        Ok(stream) => stream,
        Err(_) => {
            tracing::debug!("no status tail for {session}: zmx did not answer");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    async fn read_all_timeout(mut stream: IpcTailStream, timeout: std::time::Duration) -> Vec<u8> {
        let mut raw = [0u8; 8192];
        let mut out = Vec::new();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match tokio::time::timeout_at(deadline, stream.read(&mut raw)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
                Ok(Ok(n)) => out.extend_from_slice(&raw[..n]),
            }
        }
        out
    }

    async fn read_all(mut stream: IpcTailStream) -> Vec<u8> {
        let mut raw = [0u8; 8192];
        let mut out = Vec::new();
        loop {
            match stream.read(&mut raw).await {
                Ok(0) | Err(_) => break,
                Ok(n) => out.extend_from_slice(&raw[..n]),
            }
        }
        out
    }

    fn fixture() -> Vec<u8> {
        let raw = std::fs::read("tests/fixtures/zmx-ipc-output.bin").unwrap();
        assert!(!raw.is_empty());
        raw
    }

    #[test]
    fn real_fixture_decodes_to_raw_output_payloads() {
        let mut buf = fixture();
        let (frames, error) = decode_frames(&mut buf);
        assert!(error.is_none());
        assert_eq!(frames.len(), 4);
        assert!(matches!(frames[0], Frame::Output(_)));
        let payloads: Vec<Vec<u8>> = frames
            .into_iter()
            .filter_map(|f| match f {
                Frame::Output(p) => Some(p),
                Frame::Other => None,
            })
            .collect();
        assert_eq!(payloads.len(), 4);
        assert_eq!(payloads[0], b"\x1b]7501;ipc-2\x07FRAME-2\r\n".to_vec());
        assert_eq!(payloads[3], b"\x1b]7501;ipc-5\x07FRAME-5\r\n".to_vec());
        assert!(buf.is_empty());
    }

    #[test]
    fn partial_frames_wait_for_more_bytes() {
        let full = fixture();
        let mut buf = full[..25].to_vec();
        assert!(
            decode_frames(&mut buf).0.is_empty(),
            "25 bytes is mid-frame"
        );
        buf.extend_from_slice(&full[25..]);
        assert_eq!(decode_frames(&mut buf).0.len(), 4);
    }

    fn frame(tag: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![tag, PROTOCOL_VERSION, 0, 0];
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn non_output_frames_are_skipped_not_fatal() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&frame(13, &[]));
        buf.extend_from_slice(&frame(TAG_OUTPUT, b"\x1b]7501;x\x07"));
        buf.extend_from_slice(&frame(TAG_TAIL, &[]));
        let (frames, error) = decode_frames(&mut buf);
        assert!(error.is_none());
        assert_eq!(
            frames,
            vec![
                Frame::Other,
                Frame::Output(b"\x1b]7501;x\x07".to_vec()),
                Frame::Other,
            ]
        );
        assert!(buf.is_empty());
    }

    #[test]
    fn oversized_frame_is_an_error_not_a_resync_on_garbage() {
        let mut buf = vec![TAG_OUTPUT, PROTOCOL_VERSION, 0, 0];
        buf.extend_from_slice(&u32::MAX.to_le_bytes());
        buf.extend_from_slice(&frame(TAG_OUTPUT, b"never decoded"));
        let mut stream = frame(TAG_OUTPUT, b"first");
        stream.extend_from_slice(&buf);
        let (frames, error) = decode_frames(&mut stream);
        assert_eq!(frames, vec![Frame::Output(b"first".to_vec())]);
        assert_eq!(error.unwrap().kind(), io::ErrorKind::InvalidData);
        assert!(stream.is_empty());
    }

    #[test]
    fn decode_frames_never_panics_on_arbitrary_input() {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        for seed in 0..10_000u64 {
            let mut hasher = DefaultHasher::new();
            seed.hash(&mut hasher);
            let mut state = hasher.finish();

            let len = (state % 256) as usize;
            let mut buf = Vec::with_capacity(len);
            for _ in 0..len {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                buf.push((state >> 33) as u8);
            }

            let original_len = buf.len();
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decode_frames(&mut buf)));
            assert!(result.is_ok(), "decode_frames panicked on seed {seed}");

            if let Ok((frames, error)) = result
                && error.is_none()
            {
                assert!(buf.len() <= original_len, "buffer grew");
                for f in &frames {
                    if let Frame::Output(payload) = f {
                        assert!(payload.len() <= MAX_FRAME_LEN, "payload exceeds max");
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn corrupt_stream_delivers_earlier_output_then_fails() {
        let dir = crate::testutil::unique_dir("zmx-corrupt");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = frame(TAG_OUTPUT, b"good");
            bytes.extend_from_slice(&[TAG_OUTPUT, PROTOCOL_VERSION, 0, 0]);
            bytes.extend_from_slice(&u32::MAX.to_le_bytes());
            stream.write_all(&bytes).await.unwrap();
            // Hold the connection: the error must not depend on EOF.
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        });
        let mut stream = IpcTailStream::new(UnixStream::connect(&path).await.unwrap());
        let mut out = Vec::new();
        let mut raw = [0u8; 64];
        let err = loop {
            match stream.read(&mut raw).await {
                Ok(0) => panic!("expected an error before EOF"),
                Ok(n) => out.extend_from_slice(&raw[..n]),
                Err(e) => break e,
            }
        };
        assert_eq!(out, b"good");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        server.abort();
    }

    #[tokio::test]
    async fn read_all_timeout_returns_partial_data_without_eof() {
        let dir = crate::testutil::unique_dir("zmx-ipc-noeof");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fake.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();

        let fixture = fixture();
        let server = tokio::spawn(async move {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut header = [0u8; 8];
            conn.read_exact(&mut header).await.unwrap();
            conn.write_all(&fixture).await.unwrap();
            let mut rest = Vec::new();
            let _ = conn.read_to_end(&mut rest).await;
        });

        let connected = tokio::net::UnixStream::connect(&path).await.unwrap();
        use tokio::io::AsyncWriteExt;
        let mut connected = connected;
        connected
            .write_all(&den_protocol::zmx::header(TAG_TAIL))
            .await
            .unwrap();
        let stream = IpcTailStream::new(connected);
        let raw = read_all_timeout(stream, std::time::Duration::from_millis(300)).await;
        let expected: Vec<u8> = [
            b"\x1b]7501;ipc-2\x07FRAME-2\r\n".as_ref(),
            b"\x1b]7501;ipc-3\x07FRAME-3\r\n".as_ref(),
            b"\x1b]7501;ipc-4\x07FRAME-4\r\n".as_ref(),
            b"\x1b]7501;ipc-5\x07FRAME-5\r\n".as_ref(),
        ]
        .concat();
        assert_eq!(raw, expected);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn stream_yields_only_output_payload_bytes_from_a_fake_socket() {
        let dir = crate::testutil::unique_dir("zmx-ipc");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fake.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();

        let fixture = fixture();
        let server = tokio::spawn(async move {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut header = [0u8; 8];
            conn.read_exact(&mut header).await.unwrap();
            assert_eq!(header, den_protocol::zmx::header(TAG_TAIL));
            conn.write_all(&fixture).await.unwrap();
            conn.shutdown().await.unwrap();
        });

        let connected = tokio::net::UnixStream::connect(&path).await.unwrap();
        use tokio::io::AsyncWriteExt;
        let mut connected = connected;
        connected
            .write_all(&den_protocol::zmx::header(TAG_TAIL))
            .await
            .unwrap();
        let stream = IpcTailStream::new(connected);
        let raw = read_all(stream).await;
        let expected: Vec<u8> = [
            b"\x1b]7501;ipc-2\x07FRAME-2\r\n".as_ref(),
            b"\x1b]7501;ipc-3\x07FRAME-3\r\n".as_ref(),
            b"\x1b]7501;ipc-4\x07FRAME-4\r\n".as_ref(),
            b"\x1b]7501;ipc-5\x07FRAME-5\r\n".as_ref(),
        ]
        .concat();
        assert_eq!(raw, expected);
        server.await.unwrap();
    }
}
