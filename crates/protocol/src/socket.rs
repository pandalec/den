//! Where the daemon listens, and what makes that place trustworthy.
//!
//! The CLI executes commands the daemon sends back (`attach` argv), so a
//! socket another user could plant or replace is code execution as the
//! user. The socket therefore lives in a directory only its owner can
//! write, and both sides check that before use.

use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

const SOCKET_NAME: &str = "den.sock";

/// `$XDG_RUNTIME_DIR/den.sock`, or, without a runtime dir,
/// `<tmp>/den-<uid>/den.sock`: never a fixed, shared name in /tmp.
pub fn socket_path() -> io::Result<PathBuf> {
    match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
        Some(dir) if dir.is_absolute() => Ok(dir.join(SOCKET_NAME)),
        _ => Ok(std::env::temp_dir()
            .join(format!("den-{}", current_uid()?))
            .join(SOCKET_NAME)),
    }
}

/// The socket one host's reverse route ends at, next to `den.sock`. `key`
/// is one plain token per host (a hash): the host is never part of a path.
pub fn client_socket_path(key: &str) -> io::Result<PathBuf> {
    let socket = socket_path()?;
    Ok(parent(&socket)?.join(format!("client-{key}.sock")))
}

/// The real user id of this process (Linux: the owner of /proc/self).
pub fn current_uid() -> io::Result<u32> {
    Ok(std::fs::metadata("/proc/self")?.uid())
}

/// Daemon side: creates the socket's directory (0700) when missing and
/// verifies it is private.
pub fn prepare_socket_dir(socket: &Path) -> io::Result<()> {
    let dir = parent(socket)?;
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    check_private_dir(dir, current_uid()?)
}

/// Client side: the socket's directory is private and the socket belongs
/// to this user.
pub fn check_socket(socket: &Path) -> io::Result<()> {
    let uid = current_uid()?;
    check_private_dir(parent(socket)?, uid)?;
    let meta = std::fs::symlink_metadata(socket)?;
    if !meta.file_type().is_socket() {
        return Err(untrusted(socket, "is not a socket"));
    }
    if meta.uid() != uid {
        return Err(untrusted(
            socket,
            &format!("is owned by uid {}", meta.uid()),
        ));
    }
    Ok(())
}

/// A directory (not a symlink) owned by `uid` that nobody else can write.
pub fn check_private_dir(dir: &Path, uid: u32) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.file_type().is_dir() {
        return Err(untrusted(dir, "is not a directory"));
    }
    if meta.uid() != uid {
        return Err(untrusted(dir, &format!("is owned by uid {}", meta.uid())));
    }
    if meta.mode() & 0o022 != 0 {
        return Err(untrusted(
            dir,
            &format!("is writable by others (mode {:o})", meta.mode() & 0o777),
        ));
    }
    Ok(())
}

fn parent(socket: &Path) -> io::Result<&Path> {
    socket
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| untrusted(socket, "has no directory"))
}

fn untrusted(path: &Path, why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("refusing {}: it {why}", path.display()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("den-proto-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn prepare_creates_a_private_dir() {
        let root = scratch("prepare");
        std::fs::create_dir_all(&root).unwrap();
        let socket = root.join("sub").join("den.sock");
        prepare_socket_dir(&socket).unwrap();
        let mode = std::fs::metadata(root.join("sub")).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shared_or_symlinked_dirs_are_refused() {
        let root = scratch("shared");
        let open = root.join("open");
        std::fs::create_dir_all(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        let err = prepare_socket_dir(&open.join("den.sock")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("writable by others"), "{err}");

        let private = root.join("private");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&private)
            .unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&private, &link).unwrap();
        assert!(check_private_dir(&link, current_uid().unwrap()).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_plain_file_is_not_a_socket() {
        let root = scratch("plain");
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)
            .unwrap();
        let fake = root.join("den.sock");
        std::fs::write(&fake, b"").unwrap();
        let err = check_socket(&fake).unwrap_err();
        assert!(err.to_string().contains("not a socket"), "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn foreign_owner_is_refused() {
        // /proc is owned by root on every Linux system.
        if current_uid().unwrap() == 0 {
            return;
        }
        let err = check_private_dir(Path::new("/proc"), current_uid().unwrap()).unwrap_err();
        assert!(err.to_string().contains("owned by uid 0"), "{err}");
    }
}
