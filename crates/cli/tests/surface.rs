use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn private_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("den-surface-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

fn answering(dir: &Path, reply: &'static str) -> std::thread::JoinHandle<String> {
    let path = dir.join("den.sock");
    let listener = UnixListener::bind(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        let _ = std::io::BufRead::read_line(&mut reader, &mut line);
        let _ = stream.write_all(format!("{reply}\n").as_bytes());
        line
    })
}

fn run(dir: &Path, args: &[&str]) -> (String, String, i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_den"))
        .args(args)
        .env("XDG_RUNTIME_DIR", dir)
        .env_remove("DEN_SESSION")
        .env_remove("DEN_WORKSPACE")
        .env_remove("DEN_ROUTE")
        .env_remove("DEN_CLIENT")
        .env_remove("DEN_ATTACH_READY")
        .env_remove("ZMX_SESSION")
        .env_remove("GHOSTTY_SURFACE_ID")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code().expect("den exited on a signal"),
    )
}

#[test]
fn the_command_surface_and_its_text_output_are_pinned() {
    let cases: &[(&str, &[&str], &str)] = &[
        (
            "list",
            &["list"],
            r#"[{"attached":true,"created":1700000000,"display":"den","kind":"workspace","name":"abcd1234-den"}]"#,
        ),
        (
            "list-tab",
            &["list"],
            r#"[{"attached":true,"created":1700000000,"display":"nvim","kind":"tab","name":"abcd1234-den:nvim"}]"#,
        ),
        (
            "list-sort",
            &["list"],
            concat!(
                r#"[{"attached":true,"created":1,"display":"zeta","kind":"workspace","name":"bbbb-zeta"},"#,
                r#"{"attached":true,"created":2,"display":"nvim","kind":"tab","name":"bbbb-zeta:nvim","screen_alive":true},"#,
                r#"{"attached":false,"created":3,"display":"alpha","kind":"workspace","name":"aaaa-alpha"},"#,
                r#"{"attached":true,"created":4,"display":"remote-ws","host":"panda@box","kind":"workspace","name":"cccc-remote","remote":true,"screen_alive":true}]"#
            ),
        ),
        (
            "list-viewed",
            &["list"],
            concat!(
                r#"[{"attached":true,"created":1,"display":"nvim","kind":"tab","name":"abcd1234-den:nvim","screen_alive":true},"#,
                r#"{"attached":true,"created":2,"display":"neovim","kind":"tab","name":"54ad306d-.dotfiles:neovim","screen_alive":false,"viewed_from":"den-android"}]"#
            ),
        ),
        (
            "list-local-host-identity",
            &["list"],
            concat!(
                r#"[{"attached":false,"created":1,"display":"box","host":"box","kind":"ssh","name":"ssh-box","remote":false},"#,
                r#"{"attached":true,"created":2,"display":"remote-ws","host":"panda@box","kind":"workspace","name":"cccc-remote","remote":true,"screen_alive":true}]"#
            ),
        ),
        (
            "list-json",
            &["list", "--json"],
            r#"[{"attached":true,"created":1700000000,"display":"den","kind":"workspace","name":"abcd1234-den"}]"#,
        ),
        ("dirs", &["dirs"], r#"{"dirs":["/home/p/a","/home/p/b"]}"#),
        ("tools", &["tools"], r#"["alpha","zeta"]"#),
        ("tools-json", &["tools", "--json"], r#"["alpha","zeta"]"#),
        (
            "capture",
            &["capture", "abcd1234-den"],
            r#"{"capture":"one\ntwo\n"}"#,
        ),
        (
            "capture-visible",
            &["capture", "abcd1234-den", "--visible"],
            r#"{"capture":"one\ntwo\n"}"#,
        ),
        (
            "open",
            &["open", "/p"],
            r#"{"existing":false,"session":"e44b16a9-proj"}"#,
        ),
        (
            "open-existing",
            &["open", "/p"],
            r#"{"existing":true,"session":"e44b16a9-proj"}"#,
        ),
        (
            "ping",
            &["ping"],
            concat!(
                r#"{"arch":"x86_64","backend":"niri","capabilities":15,"compositor":true,"protocol_min":2,"protocol_version":2,"runtime_dir":null,"version":""#,
                env!("CARGO_PKG_VERSION"),
                r#""}"#
            ),
        ),
        (
            "focus",
            &["focus", "abcd1234-den"],
            r#"{"host":null,"session":"abcd1234-den"}"#,
        ),
        (
            "host-status",
            &["host", "status", "testhost"],
            concat!(
                r#"{"arch":"x86_64","drift":1,"host":"testhost","items":[{"drift":"`den host update testhost` puts it back","item":"den","present":"missing","wanted":""#,
                env!("CARGO_PKG_VERSION"),
                r#""},{"item":"dend","present":"installed","version":"dend "#,
                env!("CARGO_PKG_VERSION"),
                r#"","wanted":""#,
                env!("CARGO_PKG_VERSION"),
                r#""},{"item":"unit","present":"active","wanted":"den.service"},{"item":"linger","present":"on","wanted":"on"},{"item":"arch","present":"x86_64","wanted":"x86_64"}],"registered":true}"#
            ),
        ),
        (
            "attach",
            &["attach", "abcd1234-den"],
            r#"{"host":null,"session":"abcd1234-den"}"#,
        ),
        (
            "restore",
            &["restore", "abcd1234-den"],
            r#"{"errors":["abcd1234-den:yazi: gone"],"restored":["abcd1234-den"]}"#,
        ),
        (
            "tab",
            &["tab", "nvim", "/p"],
            r#"{"existing":true,"session":"e44b16a9-proj:nvim"}"#,
        ),
        (
            "status",
            &["status"],
            r#"{"abcd1234-den:nvim":"working","abcd1234-den:yazi":"blocked"}"#,
        ),
        (
            "status-one",
            &["status", "abcd1234-den:nvim"],
            r#"{"session":"abcd1234-den:nvim","status":"working"}"#,
        ),
        (
            "mount",
            &["mount", "desk:/home/p/x"],
            r#"{"host":"desk","mode":"mount","path":"/home/p/.den/mnt/x"}"#,
        ),
        (
            "host-attach",
            &["host", "attach", "testhost", "abcd1234-den"],
            r#"{"argv":["true"]}"#,
        ),
        (
            "config-reload",
            &["config", "reload"],
            r#"{"notes":["den.toml: unknown key `foo`"],"path":"/home/p/.config/den/den.toml"}"#,
        ),
        (
            "ssh",
            &["ssh", "desk"],
            r#"{"existing":false,"session":"ssh-desk"}"#,
        ),
        (
            "ssh-hint",
            &["ssh", "desk"],
            r#"{"existing":false,"hint":"desk is not registered","session":"ssh-desk"}"#,
        ),
        (
            "kill",
            &["kill", "abcd1234-den", "--force"],
            r#"{"killed":["abcd1234-den","abcd1234-den:yazi"]}"#,
        ),
        (
            "claim",
            &["claim", "abcd1234-den"],
            r#"{"claimed":"abcd1234-den"}"#,
        ),
        ("send", &["send", "abcd1234-den", "hi"], r#"{"sent":true}"#),
        ("env", &["env", "abcd1234-den", "FOO"], r#"{"value":"bar"}"#),
    ];
    let mut out = String::new();
    for (name, args, reply) in cases {
        let dir = private_dir(name);
        let reply: &'static str = Box::leak(format!("{{\"ok\":{reply}}}").into_boxed_str());
        let handle = answering(&dir, reply);
        let (stdout, stderr, code) = run(&dir, args);
        let stdout = stdout.replace(env!("CARGO_PKG_VERSION"), "VERSION");
        handle.join().unwrap();
        out.push_str(&format!(
            "### {name}\ncode {code}\n--stdout--\n{stdout}--stderr--\n{stderr}"
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
    let help = Command::new(env!("CARGO_BIN_EXE_den"))
        .arg("--help")
        .output()
        .unwrap();
    out.push_str(&format!(
        "### help\ncode {}\n--stdout--\n{}--stderr--\n{}",
        help.status.code().unwrap(),
        String::from_utf8_lossy(&help.stdout),
        String::from_utf8_lossy(&help.stderr)
    ));
    assert_eq!(out, GOLDEN_SURFACE);
}

#[test]
fn detach_viewer_sends_the_exact_session_and_route() {
    let dir = private_dir("detach-viewer");
    let handle = answering(&dir, "{\"ok\":{\"detached\":true}}");
    let (stdout, stderr, code) = run(
        &dir,
        &[
            "detach-viewer",
            "workspace-one:editor",
            "/tmp/route one.sock",
        ],
    );
    let request = handle.join().unwrap();

    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "{\"detached\":true}\n");
    assert_eq!(
        serde_json::from_str::<den_protocol::Request>(&request).unwrap(),
        den_protocol::Request::DetachViewer {
            session: "workspace-one:editor".to_string(),
            route: "/tmp/route one.sock".to_string(),
        }
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn clipboard_reads_stdin_and_has_no_success_output() {
    let dir = private_dir("clipboard");
    let handle = answering(&dir, "{\"ok\":{\"bytes\":8}}");
    let mut child = Command::new(env!("CARGO_BIN_EXE_den"))
        .args(["clipboard", "image/png"])
        .env("XDG_RUNTIME_DIR", &dir)
        .env_remove("DEN_SESSION")
        .env_remove("DEN_WORKSPACE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"iVBORw0KGgo=\n").unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    let request = handle.join().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(
        output.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(
        serde_json::from_str::<den_protocol::Request>(&request).unwrap(),
        den_protocol::Request::Clipboard {
            mime: "image/png".to_string(),
            data: "iVBORw0KGgo=".to_string(),
        }
    );
    let _ = std::fs::remove_dir_all(dir);
}

fn stub_xdg_open(dir: &Path) -> PathBuf {
    let bin = dir.join("bin");
    let capture = dir.join("capture");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&capture).unwrap();
    let xdg_open = bin.join("xdg-open");
    std::fs::write(
        &xdg_open,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$CAPTURE_DIR/opened\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&xdg_open, std::fs::Permissions::from_mode(0o755)).unwrap();
    capture
}

fn run_open_url(dir: &Path, url: &str, path_dir: Option<&Path>) -> (String, String, i32) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_den"));
    command
        .args(["open-url", url])
        .env("XDG_RUNTIME_DIR", dir)
        .env("CAPTURE_DIR", dir.join("capture"))
        .env_remove("DEN_SESSION")
        .env_remove("DEN_WORKSPACE")
        .env_remove("DEN_ROUTE")
        .env_remove("DEN_CLIENT")
        .env_remove("DEN_ATTACH_READY")
        .env_remove("ZMX_SESSION")
        .env_remove("GHOSTTY_SURFACE_ID")
        .stdin(Stdio::null());
    match path_dir {
        Some(dir) => {
            command.env("PATH", std::env::join_paths([dir]).unwrap());
        }
        None => {
            command.env_remove("PATH");
        }
    }
    let out = command.output().unwrap();
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code().expect("den exited on a signal"),
    )
}

fn wait_for_content(path: &Path) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(content) = std::fs::read_to_string(path)
            && !content.is_empty()
        {
            return content;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no output at {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn assert_never_created_within(path: &Path, within: Duration) {
    let deadline = std::time::Instant::now() + within;
    while std::time::Instant::now() < deadline {
        assert!(!path.exists(), "xdg-open ran at {}", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn open_url_delivered_to_a_viewer_exits_zero_without_opening_here() {
    let dir = private_dir("open-url-delivered");
    let capture = stub_xdg_open(&dir);
    let handle = answering(&dir, "{\"ok\":{\"opened\":2}}");
    let (stdout, stderr, code) =
        run_open_url(&dir, "https://example.com/a?b=c", Some(&dir.join("bin")));
    let request = handle.join().unwrap();

    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(
        serde_json::from_str::<den_protocol::Request>(&request).unwrap(),
        den_protocol::Request::OpenUrl {
            url: "https://example.com/a?b=c".to_string(),
        }
    );
    assert_never_created_within(&capture.join("opened"), Duration::from_secs(2));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn open_url_accepts_web_and_mail_schemes_in_any_case() {
    for (tag, url) in [
        ("open-url-http", "http://example.com"),
        ("open-url-https", "https://example.com/a?b=c"),
        ("open-url-upper", "HTTP://EXAMPLE.COM"),
        ("open-url-mixed", "Http://example.com"),
        ("open-url-mailto", "mailto:panda@example.com"),
        ("open-url-mailto-upper", "MAILTO:panda@example.com"),
    ] {
        let dir = private_dir(tag);
        let handle = answering(&dir, "{\"ok\":{\"opened\":1}}");
        let (_, stderr, code) = run_open_url(&dir, url, None);
        handle.join().unwrap();
        assert_eq!(code, 0, "{url}: {stderr}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn open_url_falls_back_to_xdg_open_when_nobody_views() {
    let dir = private_dir("open-url-nobody-viewing");
    let capture = stub_xdg_open(&dir);
    let handle = answering(&dir, "{\"ok\":{\"opened\":0}}");
    let (_, stderr, code) = run_open_url(&dir, "https://example.com/x", Some(&dir.join("bin")));
    handle.join().unwrap();

    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        wait_for_content(&capture.join("opened")),
        "https://example.com/x\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn open_url_falls_back_to_xdg_open_when_the_daemon_is_down() {
    let dir = private_dir("open-url-daemon-down");
    let capture = stub_xdg_open(&dir);
    let (_, stderr, code) = run_open_url(&dir, "https://example.com/x", Some(&dir.join("bin")));

    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        wait_for_content(&capture.join("opened")),
        "https://example.com/x\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn open_url_rejects_a_bad_url_without_opening_anything() {
    let bad_urls = [
        "javascript:alert(1)".to_string(),
        "file:///etc/passwd".to_string(),
        "ftp://example.com/x".to_string(),
        "example.com/no-scheme".to_string(),
        "https://example.com/\u{7}".to_string(),
        format!("https://example.com/{}", "a".repeat(3000)),
    ];
    for (n, url) in bad_urls.iter().enumerate() {
        let dir = private_dir(&format!("open-url-bad-{n}"));
        let capture = stub_xdg_open(&dir);
        let (stdout, stderr, code) = run_open_url(&dir, url, Some(&dir.join("bin")));

        assert_ne!(code, 0, "{url:?} was accepted");
        assert!(stdout.is_empty(), "{url:?}: {stdout}");
        assert!(stderr.contains("den: "), "{url:?}: {stderr}");
        assert_never_created_within(&capture.join("opened"), Duration::from_millis(500));
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn open_url_fails_when_no_viewer_and_no_xdg_open_exist() {
    let dir = private_dir("open-url-no-opener");
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let (_, stderr, code) = run_open_url(&dir, "https://example.com/x", Some(&bin));

    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("xdg-open"), "{stderr}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn route_bridge_rejects_a_relative_path_before_daemon_access() {
    let dir = private_dir("route-bridge-relative");
    let (stdout, stderr, code) = run(&dir, &["route-bridge", "relative-route.sock"]);

    assert_eq!(code, 1, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("must be absolute"), "{stderr}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn route_bridge_flushes_frames_through_piped_stdio() {
    let dir = private_dir("route-bridge-piped");
    let route = dir.join("route.sock");
    let mut child = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_den"))
            .arg("route-bridge")
            .arg(&route)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stdin = child.0.stdin.take().unwrap();
    let mut stdout = child.0.stdout.take().unwrap();
    let (frame_tx, frame_rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut magic = [0_u8; 8];
        stdout.read_exact(&mut magic).unwrap();
        frame_tx.send(magic.to_vec()).unwrap();
        for _ in 0..2 {
            let mut header = [0_u8; 9];
            stdout.read_exact(&mut header).unwrap();
            frame_tx.send(header.to_vec()).unwrap();
        }
    });
    stdin.write_all(b"DENRTE01").unwrap();
    stdin.flush().unwrap();
    let magic = frame_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(magic.as_slice(), b"DENRTE01");

    let client = UnixStream::connect(&route).unwrap();
    let open = frame_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(open, vec![1, 0, 0, 0, 1, 0, 0, 0, 0]);
    drop(client);
    let close = frame_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(close[0], 3);
    assert_eq!(&close[1..5], &open[1..5]);
    assert_eq!(&close[5..], &[0, 0, 0, 0]);
    reader.join().unwrap();

    drop(stdin);
    let status = child.0.wait().unwrap();
    assert!(status.success());
    let mut stderr = String::new();
    child
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(stderr.is_empty(), "{stderr}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn attach_existing_sends_identity_and_execs_plain_zmx() {
    use std::os::unix::fs::PermissionsExt;

    let dir = private_dir("attach-existing");
    let handle = answering(
        &dir,
        "{\"ok\":{\"session\":\"workspace-one:editor\",\"existing\":true,\"attach\":{\"session\":\"workspace-one:editor\",\"labels\":[],\"argv\":[]}}}",
    );
    let bin = dir.join("bin");
    let capture = dir.join("capture");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&capture).unwrap();
    let zmx = bin.join("zmx");
    std::fs::write(
        &zmx,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$CAPTURE_DIR/argv\"\nprintf '%s' \"${DEN_ROUTE-unset}\" > \"$CAPTURE_DIR/route\"\nprintf '%s' \"${DEN_CLIENT-unset}\" > \"$CAPTURE_DIR/client\"\nprintf '%s' \"${DEN_ATTACH_READY-unset}\" > \"$CAPTURE_DIR/ready\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&zmx, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths([&bin]).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_den"))
        .args(["attach-existing", "workspace-one:editor", "42", "1234"])
        .env("XDG_RUNTIME_DIR", &dir)
        .env("PATH", &path)
        .env("CAPTURE_DIR", &capture)
        .env("DEN_ROUTE", "/tmp/route.sock")
        .env("DEN_CLIENT", "android")
        .env_remove("DEN_ATTACH_READY")
        .env_remove("DEN_SESSION")
        .env_remove("DEN_WORKSPACE")
        .env_remove("ZMX_SESSION")
        .env_remove("GHOSTTY_SURFACE_ID")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let request = handle.join().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(output.stdout.is_empty(), "handshake was not opt-in");
    assert_eq!(
        serde_json::from_str::<den_protocol::Request>(&request).unwrap(),
        den_protocol::Request::AttachExisting {
            session: "workspace-one:editor".to_string(),
            created: 42,
            pid: 1234,
            route: Some("/tmp/route.sock".to_string()),
            client: Some("android".to_string()),
        }
    );
    assert_eq!(
        std::fs::read_to_string(capture.join("argv")).unwrap(),
        "attach\nworkspace-one:editor\n"
    );
    assert_eq!(
        std::fs::read_to_string(capture.join("route")).unwrap(),
        "unset"
    );
    assert_eq!(
        std::fs::read_to_string(capture.join("client")).unwrap(),
        "android"
    );
    assert_eq!(
        std::fs::read_to_string(capture.join("ready")).unwrap(),
        "unset"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn attach_existing_ready_marker_is_flushed_before_zmx() {
    let dir = private_dir("attach-existing-ready");
    let handle = answering(
        &dir,
        "{\"ok\":{\"session\":\"workspace-one:editor\",\"existing\":true,\"attach\":{\"session\":\"workspace-one:editor\",\"labels\":[],\"argv\":[],\"env\":[\"DEN_ROUTE=/daemon-route\",\"DEN_ATTACH_READY=1\"]}}}",
    );
    let bin = dir.join("bin");
    let capture = dir.join("capture");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&capture).unwrap();
    let zmx = bin.join("zmx");
    std::fs::write(
        &zmx,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$CAPTURE_DIR/argv\"\nprintf '%s' \"${DEN_ATTACH_READY-unset}\" > \"$CAPTURE_DIR/ready\"\nprintf '%s' \"${DEN_ROUTE-unset}\" > \"$CAPTURE_DIR/route\"\nprintf 'zmx-output'",
    )
    .unwrap();
    std::fs::set_permissions(&zmx, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths([&bin]).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_den"))
        .args(["attach-existing", "workspace-one:editor", "42", "1234"])
        .env("XDG_RUNTIME_DIR", &dir)
        .env("PATH", &path)
        .env("CAPTURE_DIR", &capture)
        .env("DEN_ROUTE", "/tmp/route.sock")
        .env("DEN_CLIENT", "android")
        .env("DEN_ATTACH_READY", "1")
        .env_remove("DEN_SESSION")
        .env_remove("DEN_WORKSPACE")
        .env_remove("ZMX_SESSION")
        .env_remove("GHOSTTY_SURFACE_ID")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let request = handle.join().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "DEN_ATTACH_READY_V1:zmx-output"
    );
    assert_eq!(
        std::fs::read_to_string(capture.join("argv")).unwrap(),
        "attach\nworkspace-one:editor\n"
    );
    assert_eq!(
        std::fs::read_to_string(capture.join("ready")).unwrap(),
        "unset"
    );
    assert_eq!(
        std::fs::read_to_string(capture.join("route")).unwrap(),
        "unset"
    );
    assert_eq!(
        serde_json::from_str::<den_protocol::Request>(&request).unwrap(),
        den_protocol::Request::AttachExisting {
            session: "workspace-one:editor".to_string(),
            created: 42,
            pid: 1234,
            route: Some("/tmp/route.sock".to_string()),
            client: Some("android".to_string()),
        }
    );
    let _ = std::fs::remove_dir_all(dir);
}

fn assert_attach_ready_error(tag: &str, reply: Option<&'static str>, code: &str) {
    let dir = private_dir(tag);
    let handle = reply.map(|reply| answering(&dir, reply));
    let output = Command::new(env!("CARGO_BIN_EXE_den"))
        .args(["attach-existing", "workspace-one:editor", "42", "1234"])
        .env("XDG_RUNTIME_DIR", &dir)
        .env("DEN_ATTACH_READY", "1")
        .env_remove("DEN_SESSION")
        .env_remove("DEN_WORKSPACE")
        .env_remove("DEN_ROUTE")
        .env_remove("DEN_CLIENT")
        .env_remove("ZMX_SESSION")
        .env_remove("GHOSTTY_SURFACE_ID")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    if let Some(handle) = handle {
        handle.join().unwrap();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(1), "{stderr}");
    let marker = stdout.lines().next().expect("missing error marker");
    let payload = marker
        .strip_prefix("DEN_ATTACH_ERROR_V1 ")
        .expect("wrong error marker");
    let error: serde_json::Value = serde_json::from_str(payload).unwrap();
    assert_eq!(error["code"], code);
    assert!(stderr.contains("den: "), "{stderr}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn attach_existing_ready_errors_carry_wire_codes() {
    assert_attach_ready_error(
        "attach-existing-claimed",
        Some("{\"err\":{\"code\":\"claimed-by-other\",\"message\":\"claimed by another screen\"}}"),
        "claimed-by-other",
    );
    assert_attach_ready_error(
        "attach-existing-missing",
        Some("{\"err\":{\"code\":\"no-session\",\"message\":\"no existing session\"}}"),
        "no-session",
    );
    assert_attach_ready_error(
        "attach-existing-malformed",
        Some("{\"ok\":{\"session\":42}}"),
        "unsupported",
    );
    assert_attach_ready_error(
        "attach-existing-empty-session",
        Some(
            "{\"ok\":{\"session\":\"workspace-one:editor\",\"existing\":true,\"attach\":{\"session\":\"\",\"labels\":[],\"argv\":[]}}}",
        ),
        "invalid-argument",
    );
    assert_attach_ready_error("attach-existing-daemon-down", None, "io");
}

#[test]
fn legacy_cli_spellings_are_rejected() {
    let dir = private_dir("legacy");
    let cases: &[(&[&str], &str)] = &[
        (&["open", "--window", "/p"], "unexpected argument"),
        (&["tool", "nvim", "/p"], "unrecognized subcommand"),
        (
            &["kill", "--project", "abcd1234-den", "--force"],
            "unexpected argument",
        ),
        (
            &["capture", "abcd1234-den", "--screen"],
            "unexpected argument",
        ),
        (&["path", "desk:/home/p/x"], "unrecognized subcommand"),
        (&["pick-dir"], "unrecognized subcommand"),
        (&["list", "--kind", "project"], "unknown kind"),
        (&["list", "--kind", "tool"], "unknown kind"),
    ];
    for (args, message) in cases {
        let (stdout, stderr, code) = run(&dir, args);
        assert_ne!(code, 0, "{args:?}");
        assert!(stdout.is_empty(), "{args:?}: {stdout}");
        assert!(stderr.contains(message), "{args:?}: {stderr}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

const GOLDEN_SURFACE: &str = r#"### list
code 0
--stdout--
KIND      STATE     SCREEN TITLE                    NAME
workspace attached  no     den                      abcd1234-den
--stderr--
### list-tab
code 0
--stdout--
KIND      STATE     SCREEN TITLE                    NAME
tab       attached  no     nvim                     abcd1234-den:nvim
--stderr--
### list-sort
code 0
--stdout--
KIND      STATE     SCREEN TITLE                    NAME
tab       attached  yes    nvim                     bbbb-zeta:nvim
workspace detached  no     alpha                    aaaa-alpha
workspace attached  no     zeta                     bbbb-zeta
workspace attached  remote remote-ws                panda@box/cccc-remote
--stderr--
### list-viewed
code 0
--stdout--
KIND      STATE          SCREEN TITLE                    NAME
tab       on den-android no     neovim                   54ad306d-.dotfiles:neovim
tab       attached       yes    nvim                     abcd1234-den:nvim
--stderr--
### list-local-host-identity
code 0
--stdout--
KIND      STATE     SCREEN TITLE                    NAME
workspace attached  remote remote-ws                panda@box/cccc-remote
ssh       detached  no     box                      ssh-box
--stderr--
### list-json
code 0
--stdout--
[
  {
    "attached": true,
    "created": 1700000000,
    "display": "den",
    "kind": "workspace",
    "name": "abcd1234-den"
  }
]
--stderr--
### dirs
code 0
--stdout--
/home/p/a
/home/p/b
--stderr--
### tools
code 0
--stdout--
alpha
zeta
--stderr--
### tools-json
code 0
--stdout--
[
  "alpha",
  "zeta"
]
--stderr--
### capture
code 0
--stdout--
one
two
--stderr--
### capture-visible
code 0
--stdout--
one
two
--stderr--
### open
code 0
--stdout--
opened e44b16a9-proj
--stderr--
### open-existing
code 0
--stdout--
e44b16a9-proj already open
--stderr--
### ping
code 0
--stdout--
protocol 2 - den VERSION - compositor yes - caps draw, zmx, tabs, user-session - x86_64
--stderr--
### focus
code 0
--stdout--
focused abcd1234-den
--stderr--
### host-status
code 1
--stdout--
testhost [x86_64]
  den     want VERSION  have missing: `den host update testhost` puts it back
  dend    want VERSION  have installed (dend VERSION)
  unit    want den.service  have active
  linger  want on  have on
  arch    want x86_64  have x86_64
--stderr--
### attach
code 0
--stdout--
focused abcd1234-den
--stderr--
### restore
code 0
--stdout--
restored abcd1234-den
--stderr--
den: abcd1234-den:yazi: gone
### tab
code 0
--stdout--
e44b16a9-proj:nvim already open
--stderr--
### status
code 0
--stdout--
abcd1234-den:nvim                working
abcd1234-den:yazi                blocked
--stderr--
### status-one
code 0
--stdout--
working
--stderr--
### mount
code 0
--stdout--
/home/p/.den/mnt/x
--stderr--
### host-attach
code 0
--stdout--
--stderr--
### config-reload
code 0
--stdout--
reloaded /home/p/.config/den/den.toml
--stderr--
  note: den.toml: unknown key `foo`
### ssh
code 0
--stdout--
opened ssh-desk
--stderr--
### ssh-hint
code 0
--stdout--
opened ssh-desk
--stderr--
den: desk is not registered
### kill
code 0
--stdout--
{"killed":["abcd1234-den","abcd1234-den:yazi"]}
--stderr--
### claim
code 0
--stdout--
{"claimed":"abcd1234-den"}
--stderr--
### send
code 0
--stdout--
{"sent":true}
--stderr--
### env
code 0
--stdout--
{"value":"bar"}
--stderr--
### help
code 0
--stdout--
niri-native session manager client

Usage: den <COMMAND>

Commands:
  open            Open a workspace session (focus or create) in a directory
  env             Print a tracked session environment variable
  tab             Open a session as a tab on the workspace screen. With no `-- argv` the tab name is the command (a program on PATH, or `shell` for $SHELL); with `-- argv` the name is only the tab's label
  restore         Reattach a workspace's screen and all its tabs
  ssh             ssh inside a zmx session that survives screen close
  focus           Focus a session's screen, or reopen it on a new screen
  attach          Reattach a session on a new screen
  list            List sessions
  kill            Kill sessions
  send            Send text to a session (argv or stdin)
  capture         Dump a session's visible output or scrollback
  dirs            List workspace directories for pickers
  tools           List the configured tool names of den.toml
  host            Manage remote hosts
  status          Show tab session status (OSC 7501, OSC 9;4 progress, notifications)
  events          Stream daemon events (NDJSON) until Ctrl-C
  mount           Mount a remote directory here and print where it is
  port            Forward a host port to 127.0.0.1 and print the local endpoint
  pick            Pick a session with fzf and focus it
  ping            Report protocol version and capabilities (`den ssh` asks this of a host)
  attach-session  Create or attach a session by name (what remote tabs run on the host)
  claim           Close this machine's own screen of a workspace (another screen claimed it)
  gate            Hold until this zmx session has a client, then exec the command
  config          Work with den.toml
  completions     Print a shell completion script (bash or fish) to stdout
  daemon          Start dend (for niri spawn-at-startup) or query its status
  doctor          Check the local journal (read-only, works with the daemon down)
  help            Print this message or the help of the given subcommand(s)

Options:
  -h, --help     Print help
  -V, --version  Print version
--stderr--
"#;
