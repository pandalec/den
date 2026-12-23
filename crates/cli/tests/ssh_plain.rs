use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;

fn private_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("den-plain-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

fn answering(dir: &Path) -> std::sync::mpsc::Receiver<String> {
    let path = dir.join("den.sock");
    let listener = UnixListener::bind(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let _ = tx.send(line);
            let _ = stream.write_all(b"{\"ok\":{\"existing\":false,\"session\":\"ssh-desk\"}}\n");
        }
    });
    rx
}

fn run(dir: &Path, args: &[&str]) -> (String, String, i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_den"))
        .args(args)
        .env("XDG_RUNTIME_DIR", dir)
        .env_remove("DEN_SESSION")
        .env_remove("DEN_WORKSPACE")
        .env_remove("DEN_ROUTE")
        .env_remove("DEN_CLIENT")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .unwrap();
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code().expect("den exited on a signal"),
    )
}

fn request_of(dir: &Path, args: &[&str]) -> (serde_json::Value, String) {
    let requests = answering(dir);
    let (stdout, stderr, code) = run(dir, args);
    let line = requests
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap();
    assert_eq!(code, 0, "{stdout}{stderr}");
    let value: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
    (value, stdout)
}

#[test]
fn plain_ssh_sends_the_request_the_flag_asks_for() {
    let dir = private_dir("flag");
    let (request, stdout) = request_of(&dir, &["ssh", "--plain", "desk", "--", "ls", "-l"]);
    assert_eq!(request["host"], "desk");
    assert_eq!(request["plain"], true);
    assert_eq!(request["attach"], false);
    assert_eq!(request["args"], serde_json::json!(["ls", "-l"]));
    assert_eq!(stdout, "opened ssh-desk\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_a_terminal_the_session_is_plain_anyway() {
    let dir = private_dir("noterm");
    let (request, stdout) = request_of(&dir, &["ssh", "desk"]);
    assert_eq!(request["plain"], true);
    assert_eq!(request["attach"], false);
    assert!(request.get("args").is_none(), "{request}");
    assert_eq!(stdout, "opened ssh-desk\n");
    let _ = std::fs::remove_dir_all(&dir);
}
