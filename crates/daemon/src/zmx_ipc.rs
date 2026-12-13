use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt, ReadBuf};
use tokio::net::UnixStream;

pub const PROTOCOL_VERSION: u8 = 1;
pub const TAG_OUTPUT: u8 = 1;
pub const TAG_TAIL: u8 = 23;
const HEADER_LEN: usize = 8;
const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

pub fn tail_subscribe_header() -> [u8; HEADER_LEN] {
    let mut out = [0u8; HEADER_LEN];
    out[0] = TAG_TAIL;
    out[1] = PROTOCOL_VERSION;
    out
}

pub fn socket_dir() -> PathBuf {
    std::env::var_os("ZMX_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("zmx")))
        .unwrap_or_default()
}

pub fn session_socket_path(session: &str) -> PathBuf {
    socket_dir().join(session)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    Output(Vec<u8>),
    Other,
}

pub fn decode_frames(buf: &mut Vec<u8>) -> Vec<Frame> {
    let mut out = Vec::new();
    loop {
        if buf.len() < HEADER_LEN {
            break;
        }
        let len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
        if len > MAX_FRAME_LEN {
            buf.clear();
            break;
        }
        if buf.len() < HEADER_LEN + len {
            break;
        }
        let tag = buf[0];
        let payload = buf[HEADER_LEN..HEADER_LEN + len].to_vec();
        buf.drain(..HEADER_LEN + len);
        out.push(if tag == TAG_OUTPUT {
            Frame::Output(payload)
        } else {
            Frame::Other
        });
    }
    out
}

pub struct IpcTailStream {
    pub socket: UnixStream,
    pub buf: Vec<u8>,
    pub pending: VecDeque<Vec<u8>>,
    pub closed: bool,
}

impl AsyncRead for IpcTailStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            let before = out.filled().len();
            while let Some(chunk) = self.pending.pop_front() {
                let n = chunk.len().min(out.remaining());
                out.put_slice(&chunk[..n]);
                if n < chunk.len() {
                    self.pending.push_front(chunk[n..].to_vec());
                }
                if out.remaining() == 0 {
                    return Poll::Ready(Ok(()));
                }
            }
            if self.closed {
                return Poll::Ready(Ok(()));
            }
            let mut scratch = [0u8; 4096];
            let mut read_buf = ReadBuf::new(&mut scratch);
            match Pin::new(&mut self.socket).poll_read(cx, &mut read_buf) {
                Poll::Ready(Ok(())) => {
                    let n = read_buf.filled().len();
                    if n == 0 {
                        self.closed = true;
                        continue;
                    }
                    self.buf.extend_from_slice(&scratch[..n]);
                    for frame in decode_frames(&mut self.buf) {
                        if let Frame::Output(payload) = frame {
                            self.pending.push_back(payload);
                        }
                    }
                }
                Poll::Pending => {
                    if out.filled().len() > before {
                        return Poll::Ready(Ok(()));
                    }
                    return Poll::Pending;
                }
                other => return other,
            }
        }
    }
}

pub async fn subscribe_tail(session: &str) -> Option<IpcTailStream> {
    let mut socket = UnixStream::connect(session_socket_path(session))
        .await
        .ok()?;
    socket.write_all(&tail_subscribe_header()).await.ok()?;
    Some(IpcTailStream {
        socket,
        buf: Vec::new(),
        pending: VecDeque::new(),
        closed: false,
    })
}

pub async fn read_all_timeout(mut stream: IpcTailStream, timeout: std::time::Duration) -> Vec<u8> {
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

pub async fn read_all(mut stream: IpcTailStream) -> Vec<u8> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<u8> {
        let raw = std::fs::read("tests/fixtures/zmx-ipc-output.bin").unwrap();
        assert!(!raw.is_empty());
        raw
    }

    #[test]
    fn subscribe_header_is_the_documented_wire_shape() {
        assert_eq!(tail_subscribe_header(), [23, 1, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn real_fixture_decodes_to_raw_output_payloads() {
        let mut buf = fixture();
        let frames = decode_frames(&mut buf);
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
        assert!(decode_frames(&mut buf).is_empty(), "25 bytes is mid-frame");
        buf.extend_from_slice(&full[25..]);
        assert_eq!(decode_frames(&mut buf).len(), 4);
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
        let frames = decode_frames(&mut buf);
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

    #[tokio::test]
    async fn read_all_timeout_returns_partial_data_without_eof() {
        let dir = std::env::temp_dir().join(format!("den-zmx-ipc-noeof-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fake.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();

        let fixture = fixture();
        let server = tokio::spawn(async move {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut header = [0u8; 8];
            conn.read_exact(&mut header).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            conn.write_all(&fixture).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        });

        let connected = tokio::net::UnixStream::connect(&path).await.unwrap();
        use tokio::io::AsyncWriteExt;
        let mut connected = connected;
        connected.write_all(&tail_subscribe_header()).await.unwrap();
        let stream = IpcTailStream {
            socket: connected,
            buf: Vec::new(),
            pending: VecDeque::new(),
            closed: false,
        };
        let raw = read_all_timeout(stream, std::time::Duration::from_millis(400)).await;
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
        let dir = std::env::temp_dir().join(format!("den-zmx-ipc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fake.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();

        let fixture = fixture();
        let server = tokio::spawn(async move {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut header = [0u8; 8];
            conn.read_exact(&mut header).await.unwrap();
            assert_eq!(header, tail_subscribe_header());
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            conn.write_all(&fixture).await.unwrap();
            conn.shutdown().await.unwrap();
        });

        let connected = tokio::net::UnixStream::connect(&path).await.unwrap();
        use tokio::io::AsyncWriteExt;
        let mut connected = connected;
        connected.write_all(&tail_subscribe_header()).await.unwrap();
        let stream = IpcTailStream {
            socket: connected,
            buf: Vec::new(),
            pending: VecDeque::new(),
            closed: false,
        };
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
