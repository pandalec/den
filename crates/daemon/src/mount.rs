//! Mounts of remote directories through sshfs: one per host, under the
//! runtime directory, alive exactly as long as something works there.

use den_protocol::config::MountRoot;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long `den path` keeps a mount alive without a session (refreshed by
/// every call), so `cd $(den path host:~/x)` has a usable directory.
pub const LEASE: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    pub mountpoint: PathBuf,
    /// `host:path` as sshfs records it.
    pub source: String,
}

pub fn mount_root() -> PathBuf {
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
        return runtime.join("den").join("mnt");
    }
    crate::ssh::ssh_cache_dir().join("mnt")
}

pub fn slug(host: &str) -> String {
    host.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(48)
        .collect()
}

/// Where `host`'s mirror of `root` lives. One mount per host: `home` mounts
/// the host user's home, `fs` the whole host, and the remote path is appended
/// below it, so `..` climbs to the mounted root instead of into a dead end.
pub fn mountpoint(host: &str, root: MountRoot) -> PathBuf {
    mount_root().join(format!("{}-{}", slug(host), root.as_str()))
}

/// The remote directory a mount of `root` must have as its source.
pub fn source_path(root: MountRoot, home: Option<&str>) -> Option<String> {
    match root {
        MountRoot::Home => home.map(str::to_string),
        MountRoot::Fs => Some("/".to_string()),
    }
}

/// Where a remote directory appears below the mountpoint.
pub fn local_path(
    point: &Path,
    root: MountRoot,
    resolved: &str,
    home: Option<&str>,
) -> Option<PathBuf> {
    let rest = match root {
        MountRoot::Home => {
            let home = home?;
            if resolved == home {
                ""
            } else {
                resolved.strip_prefix(home)?.trim_start_matches('/')
            }
        }
        MountRoot::Fs => resolved.trim_start_matches('/'),
    };
    Some(if rest.is_empty() {
        point.to_path_buf()
    } else {
        point.join(rest)
    })
}

pub fn sshfs_argv(host: &str, point: &Path, source: &str) -> Vec<String> {
    let mut argv = vec!["sshfs".to_string()];
    for (key, value) in [
        ("reconnect", None),
        ("ServerAliveInterval", Some("5")),
        ("ServerAliveCountMax", Some("3")),
        ("cache", Some("yes")),
        ("dir_cache", Some("yes")),
        ("auto_cache", None),
        ("kernel_cache", None),
        ("compression", Some("no")),
        ("idmap", Some("user")),
        ("noatime", None),
    ] {
        argv.push("-o".to_string());
        argv.push(match value {
            Some(value) => format!("{key}={value}"),
            None => key.to_string(),
        });
    }
    // The mount gets its own multiplexed connection: sharing den's command
    // channel would let one dead master take both down.
    argv.push("-o".to_string());
    argv.push(format!(
        "ssh_command=ssh -o BatchMode=yes -o ConnectTimeout=5 \
         -o ServerAliveInterval=5 -o ServerAliveCountMax=3 \
         -o ControlMaster=auto -o ControlPath={}/mount-%C -o ControlPersist=600 \
         -o RemoteCommand=none",
        crate::ssh::ssh_cache_dir().display()
    ));
    argv.push("-o".to_string());
    argv.push(format!("fsname={source}"));
    argv.push("--".to_string());
    argv.push(format!("{host}:{source}"));
    argv.push(point.display().to_string());
    argv
}

/// Every sshfs mount of this process' mount namespace.
pub fn mounts() -> Vec<MountEntry> {
    let Ok(text) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return Vec::new();
    };
    parse_mountinfo(&text)
}

pub fn parse_mountinfo(text: &str) -> Vec<MountEntry> {
    let mut out = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let Some(separator) = fields.iter().position(|f| *f == "-") else {
            continue;
        };
        if fields.get(separator + 1) != Some(&"fuse.sshfs") {
            continue;
        }
        let (Some(mountpoint), Some(source)) = (fields.get(4), fields.get(separator + 2)) else {
            continue;
        };
        out.push(MountEntry {
            mountpoint: PathBuf::from(unescape(mountpoint)),
            source: (*source).to_string(),
        });
    }
    out
}

/// mountinfo escapes space, tab, newline and backslash as `\040` and friends.
fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = String::with_capacity(field.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4].iter().all(u8::is_ascii_digit)
        {
            let code = &field[i + 1..i + 4];
            if let Ok(value) = u8::from_str_radix(code, 8) {
                out.push(value as char);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

pub fn is_mounted(point: &Path) -> bool {
    mounts().iter().any(|entry| entry.mountpoint == point)
}

/// The mirror a remote path would appear in, for each way a host's home or
/// whole filesystem can be mounted. One mode should leave one workspace, so a
/// switch has to know the path the other mode used.
pub fn mirrors_of(host: &str, remote_path: &str, home: Option<&str>) -> Vec<PathBuf> {
    let mut points = Vec::new();
    for root in [MountRoot::Home, MountRoot::Fs] {
        let point = mountpoint(host, root);
        if let Some(local) = local_path(&point, root, remote_path, home)
            && !points.contains(&local)
        {
            points.push(local);
        }
    }
    points
}

pub fn host_of(entry: &MountEntry) -> Option<String> {
    entry
        .source
        .rsplit_once(':')
        .map(|(host, _)| host.to_string())
        .filter(|host| !host.is_empty())
}

fn fusermount(point: &Path, lazy: bool) -> Result<(), String> {
    let mut last = String::new();
    for program in ["fusermount3", "fusermount"] {
        let mut command = std::process::Command::new(program);
        command.arg(if lazy { "-uz" } else { "-u" }).arg(point);
        match command.output() {
            Ok(output) if output.status.success() => return Ok(()),
            Ok(output) => {
                last = String::from_utf8_lossy(&output.stderr).trim().to_string();
            }
            Err(e) => last = format!("{program}: {e}"),
        }
    }
    Err(if last.is_empty() {
        format!("could not unmount {}", point.display())
    } else {
        last
    })
}

/// Unmounts `point` and removes the mountpoint if it is empty. A busy mount
/// is retried lazily once: a process that still holds a file there must not
/// keep the mirror alive forever.
pub fn unmount(point: &Path) -> Result<(), String> {
    if !is_mounted(point) {
        let _ = std::fs::remove_dir(point);
        return Ok(());
    }
    fusermount(point, false)
        .or_else(|busy| fusermount(point, true).map_err(|lazy| format!("{busy}; {lazy}")))?;
    let _ = std::fs::remove_dir(point);
    Ok(())
}

/// Whether the mount answers: a stat of its root is enough, sshfs fails it
/// once the connection is gone.
pub fn is_responsive(point: &Path) -> bool {
    std::fs::read_dir(point).is_ok()
}

pub async fn ensure(
    runner: &crate::ssh::SshTransport,
    host: &str,
    resolved: &str,
    root: MountRoot,
) -> Result<PathBuf, String> {
    let home = runner.remote_home(host).await.map_err(|e| {
        format!(
            "cannot read the home directory of {host}: {} - connect once with `ssh {host}` \
             so its host key is known (den does not add host keys), or `den host add {host}` \
             if that machine is yours",
            e.message()
        )
    })?;
    let Some(source) = source_path(root, Some(&home)) else {
        return Err(format!("{host} has no home directory to mount"));
    };
    let point = mountpoint(host, root);
    let path = local_path(&point, root, resolved, Some(&home))
        .ok_or_else(|| format!("{resolved} is not below the mounted {source} of {host}"))?;
    if is_mounted(&point) {
        return Ok(path);
    }
    std::fs::create_dir_all(&point).map_err(|e| format!("{}: {e}", point.display()))?;
    let argv = sshfs_argv(host, &point, &source);
    let mut command = std::process::Command::new(&argv[0]);
    command.args(&argv[1..]);
    match command.output() {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            let _ = std::fs::remove_dir(&point);
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let hint = if stderr.contains("Host key verification failed")
                || stderr.contains("Permission denied")
            {
                format!(
                    " - connect once with `ssh {host}` so its host key is known \
                     (den does not add host keys)"
                )
            } else {
                String::new()
            };
            return Err(format!(
                "sshfs could not mount {host}:{source}: {stderr}{hint}"
            ));
        }
        Err(e) => {
            let _ = std::fs::remove_dir(&point);
            return Err(format!("sshfs is not installed here: {e}"));
        }
    }
    // sshfs daemonises; wait for the kernel to show the mount. Each look
    // reads all of /proc/self/mountinfo, so the interval grows.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut wait = Duration::from_millis(50);
    while std::time::Instant::now() < deadline {
        if is_mounted(&point) {
            return Ok(path);
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(Duration::from_millis(400));
    }
    let _ = std::fs::remove_dir(&point);
    Err(format!(
        "{host} did not answer: {} did not appear",
        point.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
36 25 0:32 / /run/user/1000/den/mnt/server-home rw,nosuid,nodev - fuse.sshfs panda@server:/home/panda rw
40 25 0:40 / /tmp/plain rw - tmpfs tmpfs rw
41 25 0:41 / /run/user/1000/den/mnt/with\\040space rw - fuse.sshfs panda@h:/srv/x rw
";

    #[test]
    fn only_sshfs_mounts_are_listed() {
        let entries = parse_mountinfo(SAMPLE);
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries[0].mountpoint,
            PathBuf::from("/run/user/1000/den/mnt/server-home")
        );
        assert_eq!(entries[0].source, "panda@server:/home/panda");
        assert_eq!(host_of(&entries[0]).as_deref(), Some("panda@server"));
        assert_eq!(
            entries[1].mountpoint,
            PathBuf::from("/run/user/1000/den/mnt/with space")
        );
    }

    #[test]
    fn a_path_under_home_has_a_mirror_under_each_root() {
        let points = mirrors_of("panda@server", "/home/panda/Git/x", Some("/home/panda"));
        assert_eq!(
            points,
            vec![
                mountpoint("panda@server", MountRoot::Home).join("Git/x"),
                mountpoint("panda@server", MountRoot::Fs).join("home/panda/Git/x"),
            ]
        );
    }

    #[test]
    fn a_path_outside_home_has_only_the_fs_mirror() {
        let points = mirrors_of("panda@server", "/srv/data", Some("/home/panda"));
        assert_eq!(
            points,
            vec![mountpoint("panda@server", MountRoot::Fs).join("srv/data")]
        );
        assert!(mirrors_of("panda@server", "/srv/data", None).len() == 1);
    }

    #[test]
    fn a_home_mount_puts_paths_below_the_mountpoint() {
        let point = Path::new("/run/user/1000/den/mnt/server-home");
        assert_eq!(
            local_path(
                point,
                MountRoot::Home,
                "/home/panda/Git/x",
                Some("/home/panda")
            ),
            Some(PathBuf::from("/run/user/1000/den/mnt/server-home/Git/x"))
        );
        assert_eq!(
            local_path(point, MountRoot::Home, "/home/panda", Some("/home/panda")),
            Some(point.to_path_buf())
        );
        assert_eq!(
            local_path(point, MountRoot::Home, "/etc", Some("/home/panda")),
            None
        );
        let whole = Path::new("/run/user/1000/den/mnt/server-fs");
        assert_eq!(
            local_path(whole, MountRoot::Fs, "/etc/hostname", None),
            Some(PathBuf::from(
                "/run/user/1000/den/mnt/server-fs/etc/hostname"
            ))
        );
    }

    #[test]
    fn the_sshfs_command_asks_for_a_reconnect_and_its_own_master() {
        let argv = sshfs_argv("panda@server", Path::new("/mnt/x"), "/home/panda");
        let line = argv.join(" ");
        assert_eq!(argv[0], "sshfs");
        assert!(line.contains("-o reconnect"));
        assert!(line.contains("-o idmap=user"));
        assert!(
            !line.contains("follow_symlinks"),
            "this sshfs rejects that option"
        );
        assert!(line.contains("mount-%C"), "own control master: {line}");
        assert!(line.contains("RemoteCommand=none"), "{line}");
        assert!(
            line.ends_with("-- panda@server:/home/panda /mnt/x"),
            "{line}"
        );
    }

    /// Mounts a real host once: `DEN_MOUNT_TEST_HOST=user@host cargo test
    /// -- --ignored mount_of_a_real_host`. Needs an ssh account there and
    /// sshfs here; leaves nothing behind.
    #[tokio::test]
    #[ignore]
    async fn mount_of_a_real_host_appears_and_goes_away() {
        let Some(host) = std::env::var("DEN_MOUNT_TEST_HOST").ok() else {
            return;
        };
        let remotes = crate::ssh::SshTransport::new();
        let home = remotes.remote_home(&host).await.expect("home of the host");
        let point = mountpoint(&host, MountRoot::Home);
        let path = ensure(&remotes, &host, &home, MountRoot::Home)
            .await
            .expect("mount");
        assert_eq!(path, point);
        assert!(is_mounted(&point), "{} is not mounted", point.display());
        assert!(is_responsive(&point), "the mount does not answer");
        assert!(
            std::fs::read_dir(&point).is_ok_and(|mut d| d.next().is_some()),
            "the mounted home is empty"
        );
        unmount(&point).expect("unmount");
        assert!(!is_mounted(&point));
        assert!(!point.exists(), "the mountpoint stayed behind");
    }

    #[test]
    fn two_hosts_never_share_a_mountpoint() {
        assert_ne!(
            mountpoint("panda@server", MountRoot::Home),
            mountpoint("panda@server", MountRoot::Fs)
        );
        assert_ne!(
            mountpoint("panda@server", MountRoot::Home),
            mountpoint("panda@other", MountRoot::Home)
        );
        assert_eq!(slug("panda@server"), "panda_server");
    }
}
