//! Crash-safe file persistence.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Replaces `path` with `contents` atomically: the data is written and
/// synced to a temp file in the same directory, then renamed over the
/// target, and the directory itself is synced. A crash leaves either the old
/// or the new file, never a truncated one, and the rename survives a power
/// loss. Missing parent directories are created.
pub fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other(format!("not a file path: {}", path.display())))?;
    let tmp = parent.join(format!(
        ".{}.tmp-{}",
        name.to_string_lossy(),
        std::process::id()
    ));
    let result = (|| {
        let mut file = create_private_temp(&tmp)?;
        file.write_all(contents)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        std::fs::File::open(parent)?.sync_all()
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Creates the temp file, failing on anything already at that path: a
/// leftover from a crashed write, but also a symlink someone planted there,
/// which must be unlinked rather than written through.
fn create_private_temp(tmp: &Path) -> std::io::Result<std::fs::File> {
    let open = || {
        // Private from the first byte: state may name sessions and tokens.
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(tmp)
    };
    match open() {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::remove_file(tmp)?;
            open()
        }
        other => other,
    }
}

/// Creates `dir` (and parents) when missing and makes `dir` itself owner-only.
pub fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Moves an unreadable state file aside (to `<name>.corrupt-<unix secs>`)
/// so a fresh start never overwrites what the user may want to recover.
/// Returns where it went.
pub fn quarantine(path: &Path) -> std::io::Result<std::path::PathBuf> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut target = path.as_os_str().to_owned();
    target.push(format!(".corrupt-{secs}"));
    let target = std::path::PathBuf::from(target);
    std::fs::rename(path, &target)?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn write_atomic_replaces_and_leaves_no_temp_files() {
        let dir = crate::testutil::unique_dir("fsutil");
        let path = dir.join("nested").join("state.json");
        write_atomic(&path, b"one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("state.json")]);
    }

    #[test]
    fn a_leftover_temp_file_does_not_block_the_next_write() {
        let dir = crate::testutil::unique_dir("fsutil-tmp");
        let path = dir.join("state.json");
        let temp = dir.join(format!(".state.json.tmp-{}", std::process::id()));
        std::fs::write(&temp, "half a snapshot").unwrap();
        write_atomic(&path, b"whole").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"whole");
        assert!(!temp.exists(), "the temp file is left behind");
    }

    #[test]
    fn a_symlink_at_the_temp_name_is_unlinked_not_written_through() {
        use std::os::unix::fs::symlink;
        let dir = crate::testutil::unique_dir("fsutil-symlink");
        let path = dir.join("state.json");
        let outside = dir.join("target");
        std::fs::write(&outside, "untouched").unwrap();
        let temp = dir.join(format!(".state.json.tmp-{}", std::process::id()));
        symlink(&outside, &temp).unwrap();

        write_atomic(&path, b"whole").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"whole");
        assert_eq!(
            std::fs::read_to_string(&outside).unwrap(),
            "untouched",
            "the write followed the symlink"
        );
    }

    #[test]
    fn quarantine_moves_the_file_aside() {
        let dir = crate::testutil::unique_dir("quarantine");
        let path = dir.join("hosts.toml");
        std::fs::write(&path, "garbage").unwrap();
        let moved = quarantine(&path).unwrap();
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(moved).unwrap(), "garbage");
    }

    #[test]
    fn written_files_and_private_dirs_are_owner_only() {
        let dir = crate::testutil::unique_dir("fsutil");
        let _ = std::fs::remove_dir_all(&dir);
        let cache = dir.join("cache").join("den");
        ensure_private_dir(&cache).unwrap();
        assert_eq!(std::fs::metadata(&cache).unwrap().mode() & 0o777, 0o700);
        // An existing, looser directory is tightened.
        std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o755)).unwrap();
        ensure_private_dir(&cache).unwrap();
        assert_eq!(std::fs::metadata(&cache).unwrap().mode() & 0o777, 0o700);

        let file = cache.join("state.json");
        write_atomic(&file, b"{}").unwrap();
        assert_eq!(std::fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
    }
}
