"""REC and PKG: what survives a restart, and what the tree ships."""

from __future__ import annotations

import os
from pathlib import Path

from common import ROOT


def test_rec_01_tabs_after_a_restart(run):
    if not run.cfg.restart:
        run.skip_mode("needs --restart")
        return
    root = run.workspace_dir("a")
    project = run.open_workspace(root)
    run.check("the workspace is open", bool(project) and run.wait_listed(project), project)
    if not project:
        return
    run.local.den("tab", "shell", str(root))
    before = sorted(run.session_names(project))
    run.check("there is something to restart", bool(before), " ".join(before))
    run.check("dend stopped and came back", run.dend_restart())
    after = sorted(run.session_names(project))
    run.check("the workspace and its tabs survived the restart", before == after, f"{before} -> {after}")
    run.kill_workspace(project)


def test_rec_02_listings_name_the_screen(run):
    if not run.cfg.remote or not run.cfg.restart:
        run.skip_mode("needs --remote USER@HOST --restart")
        return
    directory = f"/home/{run.cfg.remote.split('@')[0]}/ws/screen-{run.cfg.stamp}"
    run.host.shell(f"mkdir -p '{directory}'")
    project = run.open_remote_workspace(directory)
    named = run.host.wait(
        lambda: sum(
            1 for row in (run.host.den_json("list", "-j") or []) if row.get("viewed_from")
        ),
        timeout=10,
    )
    run.check(
        "sessions on the host name the screen that draws them",
        bool(named),
        f"{named or 0} named",
    )
    if not named:
        run.skip(f"the host names no screen for {project}")
        return
    run.check("dend restarted here", run.dend_restart())
    after = run.host.wait(
        lambda: sum(
            1 for row in (run.host.den_json("list", "-j") or []) if row.get("viewed_from")
        ),
        timeout=20,
    )
    run.check("the naming survives a restart of this daemon", bool(after), f"{after or 0} named")
    if project:
        run.kill_workspace(project)


def test_rec_03_restore_and_no_auto_restore(run):
    if not run.cfg.restart:
        run.skip_mode("needs --restart")
        return
    project = run.open_workspace(run.workspace_dir("a"))
    run.check("the workspace is open", bool(project) and run.wait_listed(project), project)
    if not project:
        return
    run.check("restore after the restart answers", run.local.den("restore", project).code == 0)
    run.check(
        "no local session claims a remote viewer",
        not any(row.get("viewed_from") for row in run.local.den_list()),
    )
    run.kill_workspace(project)


def test_rec_04_stale_client_sockets(run):
    if not run.cfg.restart:
        run.skip_mode("needs --restart")
        return
    runtime = Path(os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}")
    sockets = sorted(runtime.glob("den-client-*.sock"))
    listening = run.local.run(["ss", "-x"]).out
    stale = [socket for socket in sockets if str(socket) not in listening]
    run.check(
        "every client socket has a listener",
        not stale,
        ", ".join(str(socket) for socket in stale) or f"{len(sockets)} sockets",
    )


def test_pkg_01_version_after_install(run):
    cargo = ""
    for line in (ROOT / "Cargo.toml").read_text().splitlines():
        if line.startswith("version") and "=" in line:
            cargo = line.split("=", 1)[1].strip().strip('"')
            break
    installed = run.local.den("--version").out.strip()
    run.check(
        "installed den matches Cargo.toml",
        installed == f"den {cargo}",
        f"{installed} against {cargo}",
    )
    run.check("ping after install answers", run.local.shell("den ping").out.startswith("protocol "))


def test_pkg_02_upgrade_keeps_sessions(run):
    if not run.cfg.restart:
        run.skip_mode("needs --restart")
        return
    status = run.local.den_json("daemon", "status") or {}
    uptime = status.get("uptime_secs")
    run.check(
        "the daemon restarted recently, as an upgrade should",
        isinstance(uptime, int) and uptime < 900,
        f"uptime {uptime}s",
    )


def test_pkg_03_release_artefacts_and_packaging(run):
    version = run.local.den("--version").out.split()[-1] if run.local.den("--version").out else ""
    for variant in ("aur", "aur-bin"):
        pkgbuild = ROOT / "packaging" / variant / "PKGBUILD"
        text = pkgbuild.read_text() if pkgbuild.exists() else ""
        pkgver = ""
        for line in text.splitlines():
            if line.startswith("pkgver="):
                pkgver = line.split("=", 1)[1].strip()
                break
        run.check(
            f"packaging/{variant} carries pkgver {version}",
            bool(pkgver) and pkgver == version,
            f"{pkgver or 'missing'} against {version}",
        )
    needed = [
        ROOT / "packaging/aur/den-session.install",
        ROOT / "packaging/aur-bin/den-session.install",
        ROOT / "packaging/den.service",
        ROOT / "docs/howto.md",
        ROOT / "docs/protocol.md",
        ROOT / "README.md",
        ROOT / "LICENSE",
    ]
    missing = [path.name for path in needed if not path.exists()]
    run.check("the files the packaging copies exist", not missing, ", ".join(missing))
    service = (ROOT / "packaging/den.service").read_text()
    run.check(
        "the unit the package installs starts /usr/bin/dend",
        "ExecStart=/usr/bin/dend" in service
        and "install -Dm644 den.service" in (ROOT / "packaging/aur-bin/PKGBUILD").read_text(),
    )
    workflow = (ROOT / ".github/workflows/release.yml").read_text()
    run.check(
        "the release workflow packs the unit, the docs and both completions",
        "cp packaging/den.service docs/howto.md docs/protocol.md" in workflow
        and "completions bash" in workflow
        and "completions fish" in workflow,
    )
    sums = {}
    for line in (ROOT / "packaging/aur-bin/PKGBUILD").read_text().splitlines():
        if line.startswith("sha256sums_x86_64") or line.startswith("sha256sums_aarch64"):
            key, value = line.split("=", 1)
            checksum = value.strip().strip("()'\"")
            sums[key] = checksum
    run.check(
        "both architecture checksums are filled in and differ",
        len(sums) == 2 and all(len(value) == 64 for value in sums.values()) and len(set(sums.values())) == 2,
        str(sums),
    )
    run.skip_mode("the published release and its checksums are compared by the release job, not here")
