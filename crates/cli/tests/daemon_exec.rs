use std::path::PathBuf;
use std::process::Command;

#[test]
fn den_daemon_execs_dend_from_path() {
    let dir = std::env::temp_dir().join(format!("den-exec-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let marker = dir.join("execed");
    let _ = std::fs::remove_file(&marker);

    let fake_dend = dir.join("dend");
    std::fs::write(
        &fake_dend,
        format!("#!/bin/sh\ntouch {}\n", marker.display()),
    )
    .unwrap();
    make_executable(&fake_dend);

    let path = std::env::var("PATH").unwrap_or_default();
    let status = Command::new(env!("CARGO_BIN_EXE_den"))
        .arg("daemon")
        .env("PATH", format!("{}:{path}", dir.display()))
        .status()
        .unwrap();
    assert!(status.success());
    assert!(
        marker.exists(),
        "den daemon must exec dend (marker file was not created)"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
fn make_executable(path: &PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}
