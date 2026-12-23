use crate::codec::{
    CodecError, Frame, FrameType, MAX_ERROR_BYTES, read_frame, read_magic, write_frame, write_magic,
};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

const MAX_CONNECTIONS: usize = 64;
const RETIRED_CONNECTIONS: usize = 64;
const APP_QUEUE: usize = 256;
const UNIX_QUEUE: usize = 16;
const POLL: Duration = Duration::from_millis(25);

struct Connection {
    to_unix: SyncSender<Frame>,
    abort_stream: UnixStream,
    unix_closed: bool,
    app_closed: bool,
}

struct Connections {
    next_id: u32,
    active: HashMap<u32, Connection>,
    retired: VecDeque<u32>,
}

struct Shared {
    state: Mutex<Connections>,
    to_app: SyncSender<Frame>,
    stop: AtomicBool,
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    fn state(&self) -> io::Result<MutexGuard<'_, Connections>> {
        self.state
            .lock()
            .map_err(|_| io::Error::other("route bridge state lock is poisoned"))
    }

    fn try_send_app(&self, frame: Frame) -> Result<(), TrySendError<Frame>> {
        self.to_app.try_send(frame)
    }
}

struct SocketGuard {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl SocketGuard {
    fn bind(path: &Path) -> io::Result<(UnixListener, Self)> {
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "route bridge socket path must be absolute",
            ));
        }
        den_socket::prepare_socket_dir(path)?;
        match fs::symlink_metadata(path) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "route bridge socket path already exists",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let listener = UnixListener::bind(path)?;
        if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
            drop(listener);
            let _ = fs::remove_file(path);
            return Err(error);
        }
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.file_type().is_socket() || metadata.uid() != den_socket::current_uid()? {
            drop(listener);
            let _ = fs::remove_file(path);
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "route bridge socket has the wrong type or owner",
            ));
        }
        let guard = Self {
            path: path.to_path_buf(),
            device: metadata.dev(),
            inode: metadata.ino(),
        };
        Ok((listener, guard))
    }
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        remove_same_inode(&self.path, self.device, self.inode);
    }
}

fn remove_same_inode(path: &Path, device: u64, inode: u64) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    let Ok(uid) = den_socket::current_uid() else {
        return;
    };
    if metadata.file_type().is_socket()
        && metadata.uid() == uid
        && metadata.dev() == device
        && metadata.ino() == inode
    {
        let _ = fs::remove_file(path);
    }
}

pub fn run<R, W>(path: &Path, mut input: R, mut output: W) -> io::Result<()>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    let (listener, guard) = SocketGuard::bind(path)?;
    write_magic(&mut output).map_err(codec_io)?;
    read_magic(&mut input).map_err(codec_io)?;
    run_bound(listener, input, output)?;
    drop(guard);
    Ok(())
}

fn run_bound<R, W>(listener: UnixListener, input: R, output: W) -> io::Result<()>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    let (to_app, app_frames) = sync_channel(APP_QUEUE);
    let shared = Arc::new(Shared {
        state: Mutex::new(Connections {
            next_id: 1,
            active: HashMap::new(),
            retired: VecDeque::with_capacity(RETIRED_CONNECTIONS),
        }),
        to_app,
        stop: AtomicBool::new(false),
    });
    let (shutdown_tx, shutdown_rx) = sync_channel(3);

    spawn_critical("route-app-writer", {
        let shared = Arc::clone(&shared);
        let shutdown = shutdown_tx.clone();
        move || {
            let result = write_app_frames(shared, app_frames, output);
            send_shutdown(&shutdown, result);
        }
    })?;
    spawn_critical("route-app-reader", {
        let shared = Arc::clone(&shared);
        let shutdown = shutdown_tx.clone();
        move || {
            let result = read_app_frames(shared, input);
            send_shutdown(&shutdown, result);
        }
    })?;
    spawn_critical("route-unix-accept", {
        let shared = Arc::clone(&shared);
        let shutdown = shutdown_tx.clone();
        move || {
            let result = accept_connections(shared, listener);
            send_shutdown(&shutdown, result);
        }
    })?;
    drop(shutdown_tx);

    let result = shutdown_rx.recv().unwrap_or(Ok(()));
    shared.stop();
    match (result, abort_all(&shared)) {
        (Err(error), _) => Err(error),
        (Ok(()), Err(error)) => Err(error),
        (Ok(()), Ok(())) => Ok(()),
    }
}

fn abort_all(shared: &Shared) -> io::Result<()> {
    let streams = {
        let mut state = shared.state()?;
        let ids: Vec<u32> = state.active.keys().copied().collect();
        ids.into_iter()
            .filter_map(|id| retire_locked(&mut state, id))
            .map(|connection| connection.abort_stream)
            .collect::<Vec<_>>()
    };
    for stream in streams {
        let _ = stream.shutdown(Shutdown::Both);
    }
    Ok(())
}

fn spawn_critical(
    name: &str,
    task: impl FnOnce() + Send + 'static,
) -> io::Result<thread::JoinHandle<()>> {
    thread::Builder::new().name(name.to_string()).spawn(task)
}

fn send_shutdown(sender: &SyncSender<io::Result<()>>, result: io::Result<()>) {
    let _ = sender.try_send(result);
}

fn transport_gone(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::NotConnected
    )
}

fn write_app_frames<W: Write>(
    shared: Arc<Shared>,
    frames: Receiver<Frame>,
    mut output: W,
) -> io::Result<()> {
    while !shared.stopped() {
        match frames.recv_timeout(POLL) {
            Ok(frame) => match write_frame(&mut output, &frame) {
                Ok(()) => {}
                Err(CodecError::Io(error)) if transport_gone(&error) => return Ok(()),
                Err(error) => return Err(codec_io(error)),
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
    Ok(())
}

fn read_app_frames<R: Read>(shared: Arc<Shared>, mut input: R) -> io::Result<()> {
    loop {
        if shared.stopped() {
            return Ok(());
        }
        match read_frame(&mut input) {
            Ok(frame) => handle_app_frame(&shared, frame)?,
            Err(CodecError::Eof) => return Ok(()),
            Err(CodecError::Io(error)) if transport_gone(&error) => return Ok(()),
            Err(error) => return Err(codec_io(error)),
        }
    }
}

fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    rustix::net::sockopt::socket_peercred(stream)
        .map(|credentials| credentials.uid.as_raw())
        .map_err(|error| io::Error::from_raw_os_error(error.raw_os_error()))
}

fn accept_connections(shared: Arc<Shared>, listener: UnixListener) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let uid = den_socket::current_uid()?;
    while !shared.stopped() {
        match listener.accept() {
            Ok((stream, _)) => {
                if !matches!(peer_uid(&stream), Ok(peer) if peer == uid) {
                    continue;
                }
                spawn_connection(&shared, stream)?;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(POLL);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn spawn_connection(shared: &Arc<Shared>, stream: UnixStream) -> io::Result<()> {
    let writer_stream = stream.try_clone()?;
    let abort_stream = stream.try_clone()?;
    let (to_unix, unix_frames) = sync_channel(UNIX_QUEUE);
    let Some(id) = register_connection(shared, to_unix, abort_stream)? else {
        return Ok(());
    };
    spawn_critical(&format!("route-unix-writer-{id}"), {
        let shared = Arc::clone(shared);
        move || {
            let result = write_unix_connection(Arc::clone(&shared), id, writer_stream, unix_frames);
            if let Err(error) = result {
                let _ = abort_connection(&shared, id, &error.to_string());
            }
        }
    })?;
    spawn_critical(&format!("route-unix-reader-{id}"), {
        let shared = Arc::clone(shared);
        move || {
            let result = read_unix_connection(Arc::clone(&shared), id, stream);
            if let Err(error) = result {
                let _ = abort_connection(&shared, id, &error.to_string());
            }
        }
    })?;
    Ok(())
}

fn register_connection(
    shared: &Arc<Shared>,
    to_unix: SyncSender<Frame>,
    abort_stream: UnixStream,
) -> io::Result<Option<u32>> {
    let id = {
        let mut state = shared.state()?;
        if shared.stopped() {
            return Ok(None);
        }
        if state.active.len() >= MAX_CONNECTIONS {
            return Ok(None);
        }
        let id = state.next_id;
        if id == 0 || id == u32::MAX {
            return Err(io::Error::other(
                "route bridge connection IDs are exhausted",
            ));
        }
        state.next_id += 1;
        state.active.insert(
            id,
            Connection {
                to_unix,
                abort_stream,
                unix_closed: false,
                app_closed: false,
            },
        );
        id
    };
    match shared.try_send_app(Frame::open(id).map_err(codec_io)?) {
        Ok(()) => Ok(Some(id)),
        Err(TrySendError::Full(_)) => {
            abort_connection(shared, id, "app writer backpressure")?;
            Ok(None)
        }
        Err(TrySendError::Disconnected(_)) => {
            abort_connection(shared, id, "app writer disconnected")?;
            Ok(None)
        }
    }
}

fn read_unix_connection(shared: Arc<Shared>, id: u32, mut stream: UnixStream) -> io::Result<()> {
    let mut buffer = [0_u8; 16 * 1024];
    while !shared.stopped() {
        match stream.read(&mut buffer) {
            Ok(0) => {
                handle_host_frame(&shared, Frame::close(id).map_err(codec_io)?)?;
                return Ok(());
            }
            Ok(count) => {
                let frame = Frame::data(id, &buffer[..count]).map_err(codec_io)?;
                handle_host_frame(&shared, frame)?;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                handle_host_frame(&shared, error_frame(id, &error.to_string()))?;
                return Ok(());
            }
        }
    }
    Ok(())
}

fn write_unix_connection(
    shared: Arc<Shared>,
    id: u32,
    mut stream: UnixStream,
    frames: Receiver<Frame>,
) -> io::Result<()> {
    while !shared.stopped() {
        match frames.recv_timeout(POLL) {
            Ok(frame) => match frame.kind {
                FrameType::Data => {
                    if let Err(error) = stream.write_all(&frame.payload) {
                        handle_host_frame(&shared, error_frame(id, &error.to_string()))?;
                        return Ok(());
                    }
                }
                FrameType::Close => {
                    if let Err(error) = stream.shutdown(Shutdown::Write) {
                        handle_host_frame(&shared, error_frame(id, &error.to_string()))?;
                    }
                    return Ok(());
                }
                FrameType::Error => {
                    let _ = stream.shutdown(Shutdown::Both);
                    return Ok(());
                }
                FrameType::Open => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("unexpected OPEN from app for connection {id}"),
                    ));
                }
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                let _ = stream.shutdown(Shutdown::Both);
                return Ok(());
            }
        }
    }
    Ok(())
}

fn handle_app_frame(shared: &Arc<Shared>, frame: Frame) -> io::Result<()> {
    let id = frame.connection_id;
    if frame.kind == FrameType::Open {
        return abort_connection(shared, id, "app sent OPEN to the host helper");
    }
    let (to_unix, retire) = {
        let mut state = shared.state()?;
        let Some(connection) = state.active.get_mut(&id) else {
            let retired = is_retired(&state, id);
            drop(state);
            return if retired {
                Ok(())
            } else {
                abort_connection(shared, id, "frame for unknown connection")
            };
        };
        if connection.app_closed {
            if frame.kind == FrameType::Close {
                return Ok(());
            }
            drop(state);
            return abort_connection(shared, id, "app sent DATA after CLOSE");
        }
        let to_unix = connection.to_unix.clone();
        match frame.kind {
            FrameType::Close => connection.app_closed = true,
            FrameType::Error => {
                connection.app_closed = true;
                connection.unix_closed = true;
            }
            _ => {}
        }
        let retire = connection.app_closed && connection.unix_closed;
        (to_unix, retire)
    };
    match to_unix.try_send(frame) {
        Ok(()) => {
            if retire {
                retire_if_both_closed(shared, id)?;
            }
            Ok(())
        }
        Err(TrySendError::Full(_)) => abort_connection(shared, id, "UNIX writer backpressure"),
        Err(TrySendError::Disconnected(_)) => {
            abort_connection(shared, id, "UNIX writer disconnected")
        }
    }
}

fn handle_host_frame(shared: &Arc<Shared>, frame: Frame) -> io::Result<()> {
    let id = frame.connection_id;
    if frame.kind == FrameType::Open {
        return abort_connection(shared, id, "UNIX reader produced OPEN");
    }
    let retire = {
        let mut state = shared.state()?;
        let Some(connection) = state.active.get_mut(&id) else {
            let retired = is_retired(&state, id);
            drop(state);
            return if retired {
                Ok(())
            } else {
                abort_connection(shared, id, "frame for unknown connection")
            };
        };
        if connection.unix_closed {
            if frame.kind == FrameType::Close {
                return Ok(());
            }
            drop(state);
            return abort_connection(shared, id, "UNIX reader sent DATA after CLOSE");
        }
        match frame.kind {
            FrameType::Close => connection.unix_closed = true,
            FrameType::Error => {
                connection.unix_closed = true;
                connection.app_closed = true;
            }
            _ => {}
        }
        connection.app_closed && connection.unix_closed
    };
    match shared.try_send_app(frame) {
        Ok(()) => {
            if retire {
                retire_if_both_closed(shared, id)?;
            }
            Ok(())
        }
        Err(TrySendError::Full(_)) => abort_connection(shared, id, "app writer backpressure"),
        Err(TrySendError::Disconnected(_)) => {
            abort_connection(shared, id, "app writer disconnected")
        }
    }
}

fn retire_if_both_closed(shared: &Arc<Shared>, id: u32) -> io::Result<()> {
    let mut state = shared.state()?;
    let retire = state
        .active
        .get(&id)
        .is_some_and(|connection| connection.app_closed && connection.unix_closed);
    if retire {
        let _ = retire_locked(&mut state, id);
    }
    Ok(())
}

fn abort_connection(shared: &Arc<Shared>, id: u32, message: &str) -> io::Result<()> {
    let abort_stream = {
        let mut state = shared.state()?;
        retire_locked(&mut state, id).map(|connection| connection.abort_stream)
    };
    if let Some(stream) = abort_stream {
        let _ = stream.shutdown(Shutdown::Both);
    }
    eprintln!("den: route bridge: connection {id}: {message}");
    let _ = shared.try_send_app(error_frame(id, message));
    Ok(())
}

fn retire_locked(state: &mut Connections, id: u32) -> Option<Connection> {
    let connection = state.active.remove(&id)?;
    if state.retired.len() == RETIRED_CONNECTIONS {
        state.retired.pop_front();
    }
    state.retired.push_back(id);
    Some(connection)
}

fn is_retired(state: &Connections, id: u32) -> bool {
    state.retired.contains(&id)
}

fn error_frame(id: u32, message: &str) -> Frame {
    let mut owned = message.to_string();
    if owned.is_empty() {
        owned.push_str("route bridge error");
    }
    while owned.len() > MAX_ERROR_BYTES {
        owned.pop();
    }
    Frame::error(id, owned).unwrap_or_else(|_| Frame {
        kind: FrameType::Error,
        connection_id: id,
        payload: b"route bridge error".to_vec(),
    })
}

fn codec_io(error: CodecError) -> io::Error {
    match error {
        CodecError::Eof => io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "route bridge stream closed unexpectedly",
        ),
        CodecError::Io(error) => error,
        CodecError::Invalid(message) => io::Error::new(io::ErrorKind::InvalidData, message),
        CodecError::Utf8(error) => io::Error::new(io::ErrorKind::InvalidData, error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::MAX_DATA_BYTES;

    fn temp_dir(tag: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("den-route-bridge-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[test]
    fn stopped_helper_refuses_new_connections() {
        let (to_app, _app_frames) = sync_channel(APP_QUEUE);
        let shared = Arc::new(Shared {
            state: Mutex::new(Connections {
                next_id: 1,
                active: HashMap::new(),
                retired: VecDeque::new(),
            }),
            to_app,
            stop: AtomicBool::new(false),
        });
        shared.stop();
        let (stream, _peer) = UnixStream::pair().unwrap();
        let (to_unix, _unix_frames) = sync_channel(UNIX_QUEUE);
        assert!(
            register_connection(&shared, to_unix, stream)
                .unwrap()
                .is_none()
        );
        assert!(shared.state().unwrap().active.is_empty());
    }

    #[test]
    fn disconnected_app_refuses_and_retires_new_connections() {
        let (to_app, app_frames) = sync_channel(APP_QUEUE);
        let shared = Arc::new(Shared {
            state: Mutex::new(Connections {
                next_id: 1,
                active: HashMap::new(),
                retired: VecDeque::new(),
            }),
            to_app,
            stop: AtomicBool::new(false),
        });
        drop(app_frames);
        let (stream, _peer) = UnixStream::pair().unwrap();
        let (to_unix, _unix_frames) = sync_channel(UNIX_QUEUE);
        assert!(
            register_connection(&shared, to_unix, stream)
                .unwrap()
                .is_none()
        );
        let state = shared.state().unwrap();
        assert!(state.active.is_empty());
        assert!(is_retired(&state, 1));
    }

    #[test]
    fn rejects_relative_and_preexisting_paths() {
        let relative = Path::new("relative-route.sock");
        let error = run(relative, std::io::empty(), std::io::sink()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);

        let dir = temp_dir("preexisting");
        let path = dir.join("route.sock");
        fs::write(&path, b"keep").unwrap();
        let error = run(&path, std::io::empty(), std::io::sink()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AddrInUse);
        assert_eq!(fs::read(&path).unwrap(), b"keep");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_a_shared_parent() {
        let dir = temp_dir("shared");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
        let path = dir.join("route.sock");
        let error = run(&path, std::io::empty(), std::io::sink()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(!path.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_wrong_magic_and_removes_its_socket() {
        let dir = temp_dir("magic");
        let path = dir.join("route.sock");
        let (helper, mut app) = UnixStream::pair().unwrap();
        let writer = helper.try_clone().unwrap();
        let task = {
            let path = path.clone();
            thread::spawn(move || run(&path, helper, writer))
        };
        let mut magic = [0_u8; 8];
        app.read_exact(&mut magic).unwrap();
        assert_eq!(&magic, b"DENRTE01");
        app.write_all(b"NOTROUTE").unwrap();
        drop(app);
        assert!(task.join().unwrap().is_err());
        assert!(!path.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn proxies_fragmented_request_and_reply_with_half_close() {
        let dir = temp_dir("fragmented");
        let path = dir.join("route.sock");
        let (helper, mut app) = UnixStream::pair().unwrap();
        let writer = helper.try_clone().unwrap();
        let task = {
            let path = path.clone();
            thread::spawn(move || run(&path, helper, writer))
        };
        read_magic(&mut app).unwrap();
        write_magic(&mut app).unwrap();
        let mut client = UnixStream::connect(&path).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);

        let opened = read_frame(&mut app).unwrap();
        assert_eq!(opened.kind, FrameType::Open);
        let id = opened.connection_id;
        for chunk in [
            b"{\"op\":\"cl".as_slice(),
            b"ose\",\"workspace\":\"w\"}",
            b"\n",
        ] {
            client.write_all(chunk).unwrap();
        }
        let mut request = Vec::new();
        while !request.ends_with(b"\n") {
            let frame = read_frame(&mut app).unwrap();
            assert_eq!(frame.kind, FrameType::Data);
            assert_eq!(frame.connection_id, id);
            request.extend_from_slice(&frame.payload);
        }
        assert_eq!(request, b"{\"op\":\"close\",\"workspace\":\"w\"}\n");

        let reply = b"{\"ok\":{\"detached\":true}}\n";
        write_frame(&mut app, &Frame::data(id, &reply[..7]).unwrap()).unwrap();
        write_frame(&mut app, &Frame::data(id, &reply[7..]).unwrap()).unwrap();
        write_frame(&mut app, &Frame::close(id).unwrap()).unwrap();
        let mut received = Vec::new();
        client.read_to_end(&mut received).unwrap();
        assert_eq!(received, reply);

        drop(client);
        let closed = read_frame(&mut app).unwrap();
        assert_eq!(closed.kind, FrameType::Close);
        assert_eq!(closed.connection_id, id);
        drop(app);
        task.join().unwrap().unwrap();
        assert!(!path.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn large_reply_data_stays_ordered_before_close() {
        let dir = temp_dir("large-reply");
        let path = dir.join("route.sock");
        let (helper, mut app) = UnixStream::pair().unwrap();
        let writer = helper.try_clone().unwrap();
        let task = {
            let path = path.clone();
            thread::spawn(move || run(&path, helper, writer))
        };
        read_magic(&mut app).unwrap();
        write_magic(&mut app).unwrap();
        let mut client = UnixStream::connect(&path).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let opened = read_frame(&mut app).unwrap();
        let id = opened.connection_id;
        let reply: Vec<u8> = (0..12 * MAX_DATA_BYTES)
            .map(|index| (index % 251) as u8)
            .collect();
        for chunk in reply.chunks(MAX_DATA_BYTES) {
            write_frame(&mut app, &Frame::data(id, chunk).unwrap()).unwrap();
        }
        write_frame(&mut app, &Frame::close(id).unwrap()).unwrap();
        let mut received = Vec::new();
        client.read_to_end(&mut received).unwrap();
        assert_eq!(received.len(), reply.len());
        assert!(received == reply);
        drop(client);
        let closed = read_frame(&mut app).unwrap();
        assert_eq!(closed.kind, FrameType::Close);
        assert_eq!(closed.connection_id, id);
        drop(app);
        task.join().unwrap().unwrap();
        assert!(!path.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn proxies_simultaneous_connections_without_mixing_replies() {
        let dir = temp_dir("simultaneous");
        let path = dir.join("route.sock");
        let (helper, mut app) = UnixStream::pair().unwrap();
        let writer = helper.try_clone().unwrap();
        let task = {
            let path = path.clone();
            thread::spawn(move || run(&path, helper, writer))
        };
        read_magic(&mut app).unwrap();
        write_magic(&mut app).unwrap();
        let mut first = UnixStream::connect(&path).unwrap();
        let mut second = UnixStream::connect(&path).unwrap();
        let first_open = read_frame(&mut app).unwrap();
        let second_open = read_frame(&mut app).unwrap();
        assert_eq!(first_open.kind, FrameType::Open);
        assert_eq!(second_open.kind, FrameType::Open);
        assert_ne!(first_open.connection_id, second_open.connection_id);

        first.write_all(b"fir").unwrap();
        second.write_all(b"sec").unwrap();
        first.write_all(b"st\n").unwrap();
        second.write_all(b"ond\n").unwrap();
        let mut requests: HashMap<u32, Vec<u8>> = HashMap::new();
        while requests.len() < 2 || requests.values().any(|payload| !payload.ends_with(b"\n")) {
            let frame = read_frame(&mut app).unwrap();
            assert_eq!(frame.kind, FrameType::Data);
            requests
                .entry(frame.connection_id)
                .or_default()
                .extend_from_slice(&frame.payload);
        }
        let first_id = requests
            .iter()
            .find_map(|(id, payload)| (payload.as_slice() == b"first\n").then_some(*id))
            .unwrap();
        let second_id = requests
            .iter()
            .find_map(|(id, payload)| (payload.as_slice() == b"second\n").then_some(*id))
            .unwrap();

        for (id, reply) in [
            (second_id, b"reply-second\n".as_slice()),
            (first_id, b"reply-first\n".as_slice()),
        ] {
            write_frame(&mut app, &Frame::data(id, reply).unwrap()).unwrap();
            write_frame(&mut app, &Frame::close(id).unwrap()).unwrap();
        }
        let mut first_reply = Vec::new();
        let mut second_reply = Vec::new();
        first.read_to_end(&mut first_reply).unwrap();
        second.read_to_end(&mut second_reply).unwrap();
        assert_eq!(first_reply, b"reply-first\n");
        assert_eq!(second_reply, b"reply-second\n");

        drop(first);
        drop(second);
        let mut closed = Vec::new();
        for _ in 0..2 {
            let frame = read_frame(&mut app).unwrap();
            assert_eq!(frame.kind, FrameType::Close);
            closed.push(frame.connection_id);
        }
        closed.sort_unstable();
        let mut expected = vec![first_id, second_id];
        expected.sort_unstable();
        assert_eq!(closed, expected);
        drop(app);
        task.join().unwrap().unwrap();
        assert!(!path.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn overflow_aborts_only_that_connection_and_ignores_late_frames() {
        let dir = temp_dir("overflow");
        let path = dir.join("route.sock");
        let (helper, mut app) = UnixStream::pair().unwrap();
        app.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        app.set_write_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let writer = helper.try_clone().unwrap();
        let task = {
            let path = path.clone();
            thread::spawn(move || run(&path, helper, writer))
        };
        read_magic(&mut app).unwrap();
        write_magic(&mut app).unwrap();
        let mut slow = UnixStream::connect(&path).unwrap();
        slow.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let slow_open = read_frame(&mut app).unwrap();
        let slow_id = slow_open.connection_id;
        let mut other = UnixStream::connect(&path).unwrap();
        other
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let other_open = read_frame(&mut app).unwrap();
        let other_id = other_open.connection_id;

        let payload = vec![b'x'; MAX_DATA_BYTES];
        let frame_count = 128;
        for _ in 0..frame_count {
            write_frame(&mut app, &Frame::data(slow_id, &payload).unwrap()).unwrap();
        }
        let mut slow_received = Vec::new();
        slow.read_to_end(&mut slow_received).unwrap();
        assert!(slow_received.len() < frame_count * MAX_DATA_BYTES);
        let error = read_frame(&mut app).unwrap();
        assert_eq!(error.kind, FrameType::Error);
        assert_eq!(error.connection_id, slow_id);

        other.write_all(b"other\n").unwrap();
        let request = read_frame(&mut app).unwrap();
        assert_eq!(request.kind, FrameType::Data);
        assert_eq!(request.connection_id, other_id);
        assert_eq!(request.payload, b"other\n");
        write_frame(
            &mut app,
            &Frame::data(other_id, b"reply-other\n".as_slice()).unwrap(),
        )
        .unwrap();
        write_frame(&mut app, &Frame::close(other_id).unwrap()).unwrap();
        let mut other_reply = Vec::new();
        other.read_to_end(&mut other_reply).unwrap();
        assert_eq!(other_reply, b"reply-other\n");

        drop(slow);
        drop(other);
        let closed = read_frame(&mut app).unwrap();
        assert_eq!(closed.kind, FrameType::Close);
        assert_eq!(closed.connection_id, other_id);
        drop(app);
        task.join().unwrap().unwrap();
        assert!(!path.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn abrupt_transport_loss_is_orderly() {
        for iteration in 0..25 {
            let dir = temp_dir(&format!("abrupt-{iteration}"));
            let path = dir.join("route.sock");
            let (helper, mut app) = UnixStream::pair().unwrap();
            app.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let writer = helper.try_clone().unwrap();
            let (result_tx, result_rx) = sync_channel(1);
            let task = {
                let path = path.clone();
                thread::spawn(move || {
                    let _ = result_tx.send(run(&path, helper, writer));
                })
            };
            read_magic(&mut app).unwrap();
            write_magic(&mut app).unwrap();
            let mut client = UnixStream::connect(&path).unwrap();
            let opened = read_frame(&mut app).unwrap();
            let id = opened.connection_id;
            client.write_all(b"request").unwrap();
            let request = read_frame(&mut app).unwrap();
            assert_eq!(request.kind, FrameType::Data);
            assert_eq!(request.connection_id, id);
            write_frame(&mut app, &Frame::data(id, b"reply".as_slice()).unwrap()).unwrap();
            write_frame(&mut app, &Frame::close(id).unwrap()).unwrap();
            drop(client);
            drop(app);
            let result = result_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            task.join().unwrap();
            result.unwrap();
            assert!(!path.exists());
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn invalid_frame_is_stream_fatal_and_removes_the_socket() {
        let dir = temp_dir("invalid-frame");
        let path = dir.join("route.sock");
        let (helper, mut app) = UnixStream::pair().unwrap();
        let writer = helper.try_clone().unwrap();
        let task = {
            let path = path.clone();
            thread::spawn(move || run(&path, helper, writer))
        };
        read_magic(&mut app).unwrap();
        write_magic(&mut app).unwrap();
        app.write_all(&[99, 0, 0, 0, 1, 0, 0, 0, 0]).unwrap();
        let error = task.join().unwrap().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!path.exists());
        drop(app);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cleanup_preserves_a_replacement_socket() {
        let dir = temp_dir("replacement");
        let path = dir.join("route.sock");
        let (helper, mut app) = UnixStream::pair().unwrap();
        let writer = helper.try_clone().unwrap();
        let task = {
            let path = path.clone();
            thread::spawn(move || run(&path, helper, writer))
        };
        read_magic(&mut app).unwrap();
        write_magic(&mut app).unwrap();
        let replacement_path = dir.join("replacement.sock");
        let replacement = UnixListener::bind(&replacement_path).unwrap();
        let replacement_metadata = fs::symlink_metadata(&replacement_path).unwrap();
        fs::rename(&replacement_path, &path).unwrap();
        drop(app);
        task.join().unwrap().unwrap();
        let current = fs::symlink_metadata(&path).unwrap();
        assert_eq!(current.dev(), replacement_metadata.dev());
        assert_eq!(current.ino(), replacement_metadata.ino());
        let client = UnixStream::connect(&path).unwrap();
        let (_server, _) = replacement.accept().unwrap();
        drop(client);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn clean_input_eof_after_handshake_is_orderly() {
        let dir = temp_dir("eof");
        let path = dir.join("route.sock");
        let (helper, mut app) = UnixStream::pair().unwrap();
        let writer = helper.try_clone().unwrap();
        let task = {
            let path = path.clone();
            thread::spawn(move || run(&path, helper, writer))
        };
        read_magic(&mut app).unwrap();
        write_magic(&mut app).unwrap();
        drop(app);
        task.join().unwrap().unwrap();
        assert!(!path.exists());
        let _ = fs::remove_dir_all(dir);
    }
}
