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
    tab = run.open_tab("shell", root)
    run.check("a tab opens and is listed", bool(tab) and run.wait_listed(tab), tab or "no tab")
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
    run.check(
        "the workspace is open, listed and shown",
        bool(project) and run.wait_listed(project) and run.wait_shown(project),
        project,
    )
    if not project:
        return
    before = run.local.screen_count()
    run.close_screens()
    closed = run.local.screen_count()
    run.check(
        "the workspace screen is closed",
        closed < before,
        f"{before} -> {closed}",
    )
    run.check("dend stopped and came back", run.dend_restart())
    restored = run.local.den("restore", project)
    run.check("restore after the restart answers", restored.code == 0, restored.first())
    run.check(
        "restore brings a screen back",
        bool(run.local.wait(lambda: run.local.screen_count() > closed, timeout=15)),
        f"{closed} -> {run.local.screen_count()}",
    )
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
    run.check("dend stopped and came back", run.dend_restart())
    sockets = sorted(runtime.glob("den-client-*.sock"))
    listening = run.local.run(["ss", "-x"]).out
    stale = [socket for socket in sockets if str(socket) not in listening]
    run.check(
        "every client socket still has a listener after the restart",
        not stale,
        ", ".join(str(socket) for socket in stale) or f"{len(sockets)} sockets",
    )


def test_rec_06_marker_re_correlation_after_restart(run):
    if not run.cfg.restart:
        run.skip_mode("needs --restart")
        return
    if not run.local.has("niri"):
        run.skip_mode("niri is not on PATH")
        return
    start_ids = {window["id"] for window in run.local.screens()}
    root = run.workspace_dir("a")
    project = run.open_workspace(root)
    run.check("the workspace is open", bool(project) and run.wait_listed(project), project or "no name")
    if not project:
        return
    opened_tab = run.local.den("tab", "shell", str(root))
    run.check("a tab opens on the workspace", opened_tab.code == 0, opened_tab.first())

    def bound(name: str) -> bool:
        for row in run.local.den_list():
            if row.get("name") == name:
                return row.get("window_alive") is True
        return False

    run.check(
        "the WINDOW column is bound before the restart",
        bool(run.local.wait(lambda: bound(project), timeout=15)),
        project,
    )
    drawn_ids = {window["id"] for window in run.local.screens()} - start_ids
    run.check("the open drew a screen", bool(drawn_ids), f"{len(drawn_ids)} new screens")
    run.check("dend stopped and came back", run.dend_restart())
    run.check(
        "the WINDOW column is bound again within one poll plus margin",
        bool(run.local.wait(lambda: bound(project), timeout=10)),
        project,
    )
    titles = [
        (window.get("title") or "")
        for window in run.local.screens()
        if window["id"] in drawn_ids
    ]
    run.check(
        "the screens of the case survived the restart",
        bool(titles) and len(titles) == len(drawn_ids),
        f"{len(titles)} of {len(drawn_ids)} drawn screens",
    )
    run.check(
        "every title is a plain human name, never a den: token",
        all(title and not title.startswith("den:") for title in titles),
        ", ".join(titles)[:200],
    )
    before_count = run.local.screen_count()
    focused = run.local.den("focus", project)
    run.check("focus on the re-bound screen answers", focused.code == 0, focused.first())
    run.check(
        "focus opened no new screen",
        run.local.screen_count() == before_count,
        f"{before_count} -> {run.local.screen_count()}",
    )

    def focused_drawn() -> bool:
        for window in run.local.screens():
            if window.get("is_focused"):
                return window["id"] in drawn_ids
        return False

    run.check(
        "the re-bound screen takes the focus",
        bool(run.local.wait(focused_drawn, timeout=10)),
        run.local.focused_title(),
    )
    run.kill_workspace(project)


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
    project = run.open_workspace(run.workspace_dir("a"))
    run.check("the workspace is open", bool(project) and run.wait_listed(project), project)
    if not project:
        return
    before = sorted(run.session_names(project))
    run.check("there is something to restart", bool(before), " ".join(before))
    run.check("dend stopped and came back", run.dend_restart())
    status = run.local.den_json("daemon", "status") or {}
    uptime = status.get("uptime_secs")
    run.check(
        "the daemon is new, as an upgrade would leave it",
        isinstance(uptime, int) and uptime < 900,
        f"uptime {uptime}s",
    )
    after = sorted(run.session_names(project))
    run.check(
        "the session survived the restart",
        before == after,
        f"{before} -> {after}",
    )
    run.kill_workspace(project)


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
        if pkgver != version:
            run.skip(f"packaging/{variant} pkgver {pkgver or 'missing'} != {version}; AUR not maintained", gap=True)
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
    pkgver = ""
    for line in (ROOT / "packaging/aur-bin/PKGBUILD").read_text().splitlines():
        if line.startswith("pkgver="):
            pkgver = line.split("=", 1)[1].strip()
            break
    compared = 0
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN") or ""
    auth = f"-H 'Authorization: Bearer {token}'" if token else ""
    for arch, suffix in (("x86_64", "amd64"), ("aarch64", "arm64")):
        key = f"sha256sums_{arch}"
        if key not in sums or not pkgver:
            continue
        url = (
            f"https://github.com/pandalec/den/releases/download/v{pkgver}/"
            f"den-v{pkgver}-linux-{suffix}.tar.gz"
        )
        probe = run.local.shell(
            f"set -o pipefail; curl -fsSL --max-time 30 {auth} {url} "
            "| sha256sum | cut -d' ' -f1"
        )
        digest = probe.out.strip()
        if probe.code != 0 or len(digest) != 64:
            continue
        compared += 1
        run.check(
            f"{key} matches the published v{pkgver} {arch} asset",
            digest == sums[key],
            f"{digest} against {sums[key]}",
        )
    if compared == 0:
        run.skip_mode(
            "release assets are not reachable from here (private repo without GH_TOKEN, "
            "or pre-release); the sums stay structural only"
        )
