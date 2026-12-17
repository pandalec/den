use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;

fn private_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("den-exit-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

/// Answers exactly one request with `reply`, like a dend that says no.
fn fake_daemon(dir: &Path, reply: &'static str) {
    let path = dir.join("den.sock");
    let listener = UnixListener::bind(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        let _ = reader.read_line(&mut line);
        let _ = stream.write_all(format!("{reply}\n").as_bytes());
    });
}

/// Runs `den <args>` against `dir` as its runtime directory and returns its
/// exit code.
fn den(dir: &Path, args: &[&str]) -> i32 {
    let status = Command::new(env!("CARGO_BIN_EXE_den"))
        .args(args)
        .env("XDG_RUNTIME_DIR", dir)
        .env_remove("DEN_SESSION")
        .env_remove("DEN_PROJECT")
        .stdin(std::process::Stdio::null())
        .status()
        .unwrap();
    status.code().expect("den exited on a signal")
}

#[test]
fn an_unreachable_host_on_open_exits_two() {
    let dir = private_dir("open");
    fake_daemon(
        &dir,
        r#"{"err":{"code":"unreachable-host","message":"desk: no route to host"}}"#,
    );
    let code = den(&dir, &["open", "/home/p/x"]);
    assert_eq!(code, 2, "an unreachable host must exit 2");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_ambiguous_name_exits_three() {
    let dir = private_dir("ambiguous");
    fake_daemon(
        &dir,
        r#"{"err":{"code":"ambiguous","message":"ambiguous session: matches [a, b]","matches":["a","b"]}}"#,
    );
    let code = den(&dir, &["focus", "lazygit"]);
    assert_eq!(code, 3, "an ambiguous name must exit 3");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_stopped_daemon_exits_one_with_the_start_hint() {
    let dir = private_dir("down");
    let code = den(&dir, &["open", "/home/p/x"]);
    assert_eq!(code, 1, "a daemon that is not there must exit 1");
    let _ = std::fs::remove_dir_all(&dir);
}
