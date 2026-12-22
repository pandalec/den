use super::remote_driven::{ClientAttach, clean_client};

const ANCESTOR_DEPTH: usize = 4;
const OWNER_ANCESTOR_DEPTH: usize = 12;
pub(super) const DIRECT_HOST_ENV: &str = "DEN_REMOTE_HOST";
pub(super) const DIRECT_SESSION_ENV: &str = "DEN_REMOTE_SESSION";

pub(super) fn proc_start(pid: u32) -> Option<u64> {
    proc_start_in(std::path::Path::new("/proc"), pid)
}

fn proc_start_in(root: &std::path::Path, pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(root.join(pid.to_string()).join("stat")).ok()?;
    // The command name may hold spaces and parentheses: fields start after
    // the last ')'. Field 22 is the 20th after the state (field 3).
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

/// Whether `pid` is a `zmx attach` of `session` (pids are reused).
pub(super) fn is_zmx_attach(pid: u32, session: &str) -> bool {
    is_zmx_attach_in(std::path::Path::new("/proc"), pid, session)
}

fn is_zmx_attach_in(root: &std::path::Path, pid: u32, session: &str) -> bool {
    let Ok(raw) = std::fs::read(root.join(pid.to_string()).join("cmdline")) else {
        return false;
    };
    use std::os::unix::ffi::OsStrExt;
    let args: Vec<&[u8]> = raw.split(|b| *b == 0).collect();
    let zmx_at = args.iter().position(|a| {
        std::path::Path::new(std::ffi::OsStr::from_bytes(a))
            .file_name()
            .is_some_and(|n| n == "zmx")
    });
    match zmx_at {
        Some(i) => {
            args.get(i + 1).copied() == Some(b"attach".as_slice())
                && args.iter().skip(i + 2).any(|a| *a == session.as_bytes())
        }
        None => false,
    }
}

pub(super) fn wrapper_session<'a>(args: &[&'a [u8]], host: &str) -> Option<&'a str> {
    if !program_is(args, "den") {
        return None;
    }
    if args.len() < 4 {
        return None;
    }
    let tail = &args[args.len() - 4..args.len() - 1];
    if tail[0] == b"remote-attach" && tail[1] == host.as_bytes() {
        return std::str::from_utf8(tail[2]).ok();
    }
    if args.len() >= 5 {
        let tail = &args[args.len() - 5..args.len() - 1];
        if tail[0] == b"host" && tail[1] == b"attach" && tail[2] == host.as_bytes() {
            return std::str::from_utf8(tail[3]).ok();
        }
    }
    None
}

fn program_is(args: &[&[u8]], program: &str) -> bool {
    use std::os::unix::ffi::OsStrExt;
    args.first().is_some_and(|arg| {
        std::path::Path::new(std::ffi::OsStr::from_bytes(arg))
            .file_name()
            .is_some_and(|name| name == program)
    })
}

fn direct_wrapper_session(args: &[&[u8]], host: &str, environ: &[u8]) -> Option<String> {
    if !program_is(args, "ssh") || env_value(environ, DIRECT_HOST_ENV)?.as_str() != host {
        return None;
    }
    let separator = args.iter().position(|arg| *arg == b"--")?;
    if args.get(separator + 1).copied() != Some(host.as_bytes()) {
        return None;
    }
    let session = env_value(environ, DIRECT_SESSION_ENV)?;
    super::remote_driven::check_session_name(&session).ok()?;
    Some(session)
}

fn wrapper_process_session_in(root: &std::path::Path, pid: u32, host: &str) -> Option<String> {
    let dir = root.join(pid.to_string());
    let raw = std::fs::read(dir.join("cmdline")).ok()?;
    let args: Vec<&[u8]> = raw.split(|byte| *byte == 0).collect();
    if let Some(session) = wrapper_session(&args, host) {
        return Some(session.to_string());
    }
    let environ = std::fs::read(dir.join("environ")).ok()?;
    direct_wrapper_session(&args, host, &environ)
}

pub(super) fn wrapper_process_session(pid: u32, host: &str) -> Option<String> {
    wrapper_process_session_in(std::path::Path::new("/proc"), pid, host)
}

pub(super) fn live_wrappers(host: &str) -> Vec<(String, u32, Option<String>)> {
    let mut wrappers = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return wrappers;
    };
    let screen_var = crate::terminal::current().screen_env_var();
    for entry in dir.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let args: Vec<&[u8]> = raw.split(|b| *b == 0).collect();
        let mut environ = None;
        let session = match wrapper_session(&args, host) {
            Some(session) => session.to_string(),
            None => {
                if !program_is(&args, "ssh") {
                    continue;
                }
                environ = std::fs::read(entry.path().join("environ")).ok();
                let Some(raw) = environ.as_deref() else {
                    continue;
                };
                let Some(session) = direct_wrapper_session(&args, host, raw) else {
                    continue;
                };
                session
            }
        };
        if environ.is_none() {
            environ = std::fs::read(entry.path().join("environ")).ok();
        }
        let screen = environ
            .as_deref()
            .and_then(|raw| env_value(raw, screen_var))
            .filter(|value| crate::terminal::is_screen_id(value));
        wrappers.push((session, pid, screen));
    }
    wrappers
}

pub(crate) fn env_value(raw: &[u8], key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    raw.split(|b| *b == 0)
        .filter_map(|entry| std::str::from_utf8(entry).ok())
        .find_map(|entry| entry.strip_prefix(prefix.as_str()).map(str::to_string))
}

pub(super) fn owner_class_for_screen(screen: &str) -> Option<String> {
    owner_class_for_screen_in(std::path::Path::new("/proc"), screen)
}

pub(super) fn owner_class_for_screen_in(root: &std::path::Path, screen: &str) -> Option<String> {
    let screen_var = crate::terminal::current().screen_env_var();
    let Ok(dir) = std::fs::read_dir(root) else {
        return None;
    };
    for entry in dir.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(environ) = std::fs::read(entry.path().join("environ")) else {
            continue;
        };
        if env_value(&environ, screen_var).as_deref() != Some(screen) {
            continue;
        }
        if let Some(class) = ghostty_owner_class_in(root, pid) {
            return Some(class);
        }
    }
    None
}

fn ghostty_owner_class_in(root: &std::path::Path, pid: u32) -> Option<String> {
    let mut current = Some(pid);
    for _ in 0..OWNER_ANCESTOR_DEPTH {
        let Some(pid) = current else {
            break;
        };
        if let Ok(raw) = std::fs::read(root.join(pid.to_string()).join("cmdline")) {
            let args: Vec<&[u8]> = raw.split(|b| *b == 0).collect();
            if program_is(&args, "ghostty") {
                let mut index = 0;
                while index < args.len() {
                    let Ok(text) = std::str::from_utf8(args[index]) else {
                        index += 1;
                        continue;
                    };
                    let class = if let Some(class) = text.strip_prefix("--class=") {
                        Some(class)
                    } else if text == "--class" {
                        index += 1;
                        args.get(index)
                            .and_then(|arg| std::str::from_utf8(arg).ok())
                    } else {
                        None
                    };
                    if let Some(class) = class
                        && !class.is_empty()
                        && class.bytes().all(|b| b.is_ascii_graphic())
                    {
                        return Some(class.to_string());
                    }
                    index += 1;
                }
            }
        }
        current = ppid_in(root, pid);
    }
    None
}

pub(super) fn live_viewers_in(root: &std::path::Path) -> Vec<(String, ClientAttach)> {
    let mut viewers = Vec::new();
    let Ok(dir) = std::fs::read_dir(root) else {
        return viewers;
    };
    for entry in dir.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(environ) = std::fs::read(entry.path().join("environ")) else {
            continue;
        };
        let Some(session) = env_value(&environ, "DEN_SESSION") else {
            continue;
        };
        let Some(route) = route_of(root, pid) else {
            continue;
        };
        if !is_zmx_attach_in(root, pid, &session) {
            continue;
        }
        viewers.push((
            session,
            ClientAttach {
                route,
                client: clean_client(env_value(&environ, "DEN_CLIENT")),
                pid: Some(pid),
                since: std::time::Instant::now(),
                start: proc_start_in(root, pid),
            },
        ));
    }
    viewers
}

fn route_of(root: &std::path::Path, pid: u32) -> Option<String> {
    let mut current = Some(pid);
    for _ in 0..ANCESTOR_DEPTH {
        let pid = current?;
        let dir = root.join(pid.to_string());
        if let Ok(environ) = std::fs::read(dir.join("environ"))
            && let Some(route) = env_value(&environ, "DEN_ROUTE")
        {
            return Some(route);
        }
        if let Ok(raw) = std::fs::read(dir.join("cmdline"))
            && let Some(route) = route_in_args(&raw)
        {
            return Some(route);
        }
        current = ppid_in(root, pid);
    }
    None
}

fn route_in_args(raw: &[u8]) -> Option<String> {
    raw.split(|b| *b == 0).find_map(|arg| {
        let text = std::str::from_utf8(arg).ok()?;
        text.split_whitespace().find_map(|word| {
            word.strip_prefix("DEN_ROUTE=")
                .filter(|route| !route.is_empty())
                .map(str::to_string)
        })
    })
}

pub(crate) fn ppid_in(root: &std::path::Path, pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(root.join(pid.to_string()).join("stat")).ok()?;
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

pub(super) fn terminal_shell_of(pid: u32) -> Option<u32> {
    let (_, ppid, _) = proc_stat(pid)?;
    let (comm, _, session) = proc_stat(ppid)?;
    (session == ppid && matches!(comm.as_str(), "fish" | "bash" | "zsh" | "sh" | "nu"))
        .then_some(ppid)
}

fn proc_stat(pid: u32) -> Option<(String, u32, u32)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (head, tail) = stat.rsplit_once(')')?;
    let comm = head.split_once('(')?.1.to_string();
    let mut fields = tail.split_whitespace();
    let ppid = fields.nth(1)?.parse().ok()?;
    let session = fields.nth(1)?.parse().ok()?;
    Some((comm, ppid, session))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_screen_is_found_from_the_shell_that_started_its_attach() {
        let root = crate::testutil::unique_dir("fake-proc");
        crate::testutil::proc_tree_entry(
            &root,
            4242,
            4241,
            &["zmx", "attach", "abcd1234-den:neovim"],
            &[
                "DEN_SESSION=abcd1234-den:neovim",
                "DEN_CLIENT=pndwrk",
                "PATH=/usr/bin",
            ],
        );
        crate::testutil::proc_tree_entry(
            &root,
            4241,
            4200,
            &[
                "fish",
                "-c",
                "DEN_ROUTE=/run/user/1000/den/client-ab12.sock                  DEN_CLIENT=pndwrk den attach-session abcd1234-den:neovim",
            ],
            &["SHELL=/usr/bin/fish"],
        );
        crate::testutil::proc_tree_entry(
            &root,
            4343,
            4200,
            &["zmx", "attach", "abcd1234-den:shell"],
            &["DEN_SESSION=abcd1234-den:shell", "PATH=/usr/bin"],
        );
        let found = live_viewers_in(&root);
        assert_eq!(found.len(), 1, "{found:?}");
        let (session, viewer) = &found[0];
        assert_eq!(session, "abcd1234-den:neovim");
        assert_eq!(viewer.route, "/run/user/1000/den/client-ab12.sock");
        assert_eq!(viewer.client.as_deref(), Some("pndwrk"));
        assert_eq!(viewer.pid, Some(4242));
        assert_eq!(viewer.start, Some(987654));
    }

    #[test]
    fn a_route_in_a_command_line_is_read_out_of_its_word() {
        let raw = b"fish\0-c\0DEN_ROUTE=/run/x.sock DEN_CLIENT=box den attach-session s\0";
        assert_eq!(route_in_args(raw).as_deref(), Some("/run/x.sock"));
        assert_eq!(route_in_args(b"zmx\0attach\0s\0"), None);
        assert_eq!(route_in_args(b"sh\0-c\0DEN_ROUTE= env\0"), None);
    }

    #[test]
    fn a_wrapper_is_recognised_by_the_tail_of_its_argv() {
        let argv: [&[u8]; 5] = [
            b"den",
            b"remote-attach",
            b"panda@box",
            b"abcd1234-den:neovim",
            b"",
        ];
        assert_eq!(
            wrapper_session(&argv, "panda@box"),
            Some("abcd1234-den:neovim")
        );
        assert_eq!(wrapper_session(&argv, "other"), None);
        assert_eq!(wrapper_session(&argv[..2], "panda@box"), None);
        let shell: [&[u8]; 5] = [b"den", b"ssh", b"panda@box", b"x", b""];
        assert_eq!(wrapper_session(&shell, "panda@box"), None);
    }

    #[test]
    fn a_wrapper_is_recognised_by_the_new_spelling_too() {
        let argv: [&[u8]; 6] = [
            b"den",
            b"host",
            b"attach",
            b"panda@box",
            b"abcd1234-den:neovim",
            b"",
        ];
        assert_eq!(
            wrapper_session(&argv, "panda@box"),
            Some("abcd1234-den:neovim")
        );
        assert_eq!(wrapper_session(&argv, "other"), None);
        let wrong: [&[u8]; 6] = [b"den", b"host", b"status", b"panda@box", b"x", b""];
        assert_eq!(wrapper_session(&wrong, "panda@box"), None);
        let pathed: [&[u8]; 6] = [
            b"/usr/bin/den",
            b"host",
            b"attach",
            b"panda@box",
            b"abcd1234-den:neovim",
            b"",
        ];
        assert_eq!(
            wrapper_session(&pathed, "panda@box"),
            Some("abcd1234-den:neovim")
        );
    }

    #[test]
    fn a_command_parent_is_not_a_wrapper() {
        let new: [&[u8]; 8] = [
            b"timeout",
            b"4",
            b"den",
            b"host",
            b"attach",
            b"panda@box",
            b"abcd1234-den:neovim",
            b"",
        ];
        assert_eq!(wrapper_session(&new, "panda@box"), None);
        let old: [&[u8]; 7] = [
            b"timeout",
            b"4",
            b"den",
            b"remote-attach",
            b"panda@box",
            b"abcd1234-den:neovim",
            b"",
        ];
        assert_eq!(wrapper_session(&old, "panda@box"), None);
    }

    #[test]
    fn a_direct_ssh_wrapper_is_recognized_by_its_marked_environment() {
        let root = crate::testutil::unique_dir("fake-direct-proc");
        crate::testutil::proc_tree_entry(
            &root,
            4242,
            4241,
            &["ssh", "-t", "--", "panda@box", "sh -c attach-session"],
            &[
                "DEN_REMOTE_HOST=panda@box",
                "DEN_REMOTE_SESSION=abcd1234-den:neovim",
                "GHOSTTY_SURFACE_ID=0x5581a3f0",
            ],
        );
        assert_eq!(
            wrapper_process_session_in(&root, 4242, "panda@box").as_deref(),
            Some("abcd1234-den:neovim")
        );
        assert_eq!(wrapper_process_session_in(&root, 4242, "other"), None);
        crate::testutil::proc_tree_entry(
            &root,
            4243,
            4241,
            &["den", "host", "status", "panda@box", "abcd1234-den:neovim"],
            &[
                "DEN_REMOTE_HOST=panda@box",
                "DEN_REMOTE_SESSION=abcd1234-den:neovim",
            ],
        );
        assert_eq!(wrapper_process_session_in(&root, 4243, "panda@box"), None);
        crate::testutil::proc_tree_entry(
            &root,
            4244,
            4241,
            &["ssh", "-t", "--", "other@box", "sh -c attach-session"],
            &[
                "DEN_REMOTE_HOST=panda@box",
                "DEN_REMOTE_SESSION=abcd1234-den:neovim",
                "GHOSTTY_SURFACE_ID=0x5581a3f0",
            ],
        );
        assert_eq!(wrapper_process_session_in(&root, 4244, "panda@box"), None);
    }

    #[test]
    fn the_screen_comes_out_of_the_wrapper_environment() {
        let environ = b"PATH=/usr/bin\0GHOSTTY_SURFACE_ID=0x5581a3f0\0SHELL=/bin/fish\0";
        assert_eq!(
            env_value(environ, "GHOSTTY_SURFACE_ID").as_deref(),
            Some("0x5581a3f0")
        );
        assert_eq!(env_value(environ, "GHOSTTY_SURFACE"), None);
    }

    #[test]
    fn a_surface_class_comes_from_its_own_process_tree() {
        let root = crate::testutil::unique_dir("fake-owner-class");
        crate::testutil::proc_tree_entry(
            &root,
            4242,
            4241,
            &["sh", "-c", "sleep 30"],
            &["GHOSTTY_SURFACE_ID=0x5581a3f0"],
        );
        crate::testutil::proc_tree_entry(
            &root,
            4241,
            4240,
            &["zmx", "attach", "abcd1234-den"],
            &[],
        );
        crate::testutil::proc_tree_entry(
            &root,
            4240,
            1,
            &[
                "ghostty",
                "--gtk-single-instance=true",
                "--class=den.s0123456789ab",
                "--initial-window=false",
            ],
            &[],
        );
        crate::testutil::proc_tree_entry(
            &root,
            4243,
            4244,
            &["sh", "-c", "den ssh panda@box"],
            &["GHOSTTY_SURFACE_ID=0x5581a3f0"],
        );
        crate::testutil::proc_tree_entry(&root, 4244, 1, &["bash"], &[]);
        assert_eq!(
            owner_class_for_screen_in(&root, "0x5581a3f0").as_deref(),
            Some("den.s0123456789ab")
        );
        assert_eq!(owner_class_for_screen_in(&root, "0xffff"), None);
    }

    #[test]
    fn owner_class_accepts_a_separate_value_and_rejects_a_missing_class() {
        let root = crate::testutil::unique_dir("fake-owner-class-args");
        crate::testutil::proc_tree_entry(
            &root,
            4250,
            4251,
            &["sh", "-c", "sleep 30"],
            &["GHOSTTY_SURFACE_ID=0xspace"],
        );
        crate::testutil::proc_tree_entry(
            &root,
            4251,
            1,
            &["ghostty", "--class", "den.sspace"],
            &[],
        );
        crate::testutil::proc_tree_entry(
            &root,
            4252,
            4253,
            &["sh", "-c", "sleep 30"],
            &["GHOSTTY_SURFACE_ID=0xplain"],
        );
        crate::testutil::proc_tree_entry(&root, 4253, 1, &["ghostty"], &[]);
        assert_eq!(
            owner_class_for_screen_in(&root, "0xspace").as_deref(),
            Some("den.sspace")
        );
        assert_eq!(owner_class_for_screen_in(&root, "0xplain"), None);
    }

    #[test]
    fn proc_stat_reads_parent_and_session() {
        let (comm, ppid, session) = proc_stat(std::process::id()).expect("own stat");
        assert!(!comm.is_empty());
        assert_eq!(ppid, std::os::unix::process::parent_id());
        assert!(session > 0);
    }
}
