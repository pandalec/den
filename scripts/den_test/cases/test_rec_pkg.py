from __future__ import annotations

import os
import sys
from pathlib import Path

from common import Proc, ROOT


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
    run.check("the remote workspace is drawn here", bool(project), project or "no workspace")
    if not project:
        return
    client = run.local.shell("hostname").out.strip()

    def member_rows() -> list[dict]:
        return [
            row
            for row in (run.host.den_json("list", "-j") or [])
            if row.get("name") == project or row.get("name", "").startswith(project + ":")
        ]

    def named_members() -> bool:
        rows = member_rows()
        return bool(rows) and all(row.get("viewed_from") == client for row in rows)

    named = run.host.wait(named_members, timeout=15)
    before = sorted(row.get("name", "") for row in member_rows())
    run.check(
        "every session of the workspace names this client on the host",
        bool(named) and bool(client),
        f"client={client!r} rows={member_rows()}",
    )
    run.check("dend restarted on the host", run.remote_restart())
    after_named = run.host.wait(named_members, timeout=25)
    after = sorted(row.get("name", "") for row in member_rows())
    run.check(
        "the same sessions keep the client identity after the host restart",
        bool(after_named) and after == before,
        f"{before} -> {after} rows={member_rows()}",
    )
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
                return row.get("screen_alive") is True
        return False

    run.check(
        "the SCREEN column is bound before the restart",
        bool(run.local.wait(lambda: bound(project), timeout=15)),
        project,
    )
    drawn_ids = {window["id"] for window in run.local.screens()} - start_ids
    run.check("the open drew a screen", bool(drawn_ids), f"{len(drawn_ids)} new screens")
    run.check("dend stopped and came back", run.dend_restart())
    run.check(
        "the SCREEN column is bound again within one poll plus margin",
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


def _package_identity(run, path: str) -> tuple[Proc, dict[str, str]]:
    proc = run.local.run(["pacman", "-Qip", path])
    fields = {}
    for line in proc.out.splitlines():
        key, separator, value = line.partition(":")
        if separator and key.strip() in ("Name", "Version"):
            fields[key.strip()] = value.strip()
    return proc, fields


def _installed_version(run, package: str) -> str:
    proc = run.local.run(["pacman", "-Q", package])
    if proc.code != 0:
        return ""
    fields = proc.out.strip().split()
    return fields[-1] if len(fields) == 2 else ""


def _daemon_status(run) -> dict:
    status = run.local.den_json("daemon", "status")
    return status if isinstance(status, dict) else {}


def _daemon_pids(run) -> list[int]:
    return sorted(
        int(line) for line in run.local.shell("pgrep -x dend").out.splitlines() if line.isdigit()
    )


def _record_transaction(run, name: str, proc: Proc) -> None:
    directory = run.cfg.out / "package-transactions"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / f"{name}.txt").write_text(
        f"exit={proc.code}\nargv={' '.join(proc.argv)}\n--- stdout ---\n{proc.out}\n"
        f"--- stderr ---\n{proc.err}\n"
    )


def _upgrade_package(run, path: str) -> Proc:
    argv = ["sudo", "-n", "pacman", "-U"]
    if run.local.run(["pacman", "-Q", "zmx"]).code != 0:
        version = run.local.run(["zmx", "version"])
        fields = version.out.split()
        if version.code == 0 and len(fields) >= 2:
            argv.extend(["--assume-installed", f"zmx={fields[1]}"])
    for file in ("/usr/bin/den", "/usr/bin/dend"):
        exists = run.local.run(["test", "-e", file])
        owned = run.local.run(["pacman", "-Qo", file])
        if exists.code == 0 and owned.code != 0:
            argv.extend(["--overwrite", file])
    argv.extend(["--noconfirm", path])
    return run.local.run(argv)


def _restore_package_candidate(run, package: str, path: str, version: str) -> None:
    installed = _installed_version(run, package)
    running = _daemon_status(run).get("version")
    if installed == version and running == version.rsplit("-", 1)[0]:
        return
    restored = _upgrade_package(run, path)
    _record_transaction(run, "candidate-restore", restored)
    print(f"PKG-02 candidate restore exit {restored.code}: {restored.first(3)}", file=sys.stderr)
    if running != version.rsplit("-", 1)[0]:
        run.dend_restart()


def test_pkg_02_upgrade_keeps_sessions(run):
    if not run.cfg.restart:
        run.skip_mode("needs --restart")
        return
    if run.cfg.isolated or run.cfg.jobs != 1 or run.cfg.worker:
        run.skip_mode("needs the non-isolated guest package database")
        return
    if run.cfg.headless_local or not run.local.compositor():
        run.skip_mode("needs a niri-spawned /usr/bin/dend")
        return
    old_path = os.environ.get("DEN_TEST_OLD_PACKAGE", "")
    new_path = os.environ.get("DEN_TEST_NEW_PACKAGE", "")
    if not old_path or not new_path:
        run.skip(
            "real upgrade needs DEN_TEST_OLD_PACKAGE and DEN_TEST_NEW_PACKAGE",
            gap=True,
        )
        return
    old_probe, old = _package_identity(run, old_path)
    new_probe, new = _package_identity(run, new_path)
    run.check(
        "both staged packages are readable",
        old_probe.code == 0 and new_probe.code == 0,
        f"{old_probe.first()} | {new_probe.first()}",
    )
    package = new.get("Name", "")
    old_full = old.get("Version", "")
    new_full = new.get("Version", "")
    run.check(
        "both packages have the same name and distinct versions",
        bool(package)
        and old.get("Name") == package
        and bool(old_full)
        and bool(new_full)
        and old_full != new_full,
        f"{old} -> {new}",
    )
    cargo = ""
    for line in (ROOT / "Cargo.toml").read_text().splitlines():
        if line.startswith("version") and "=" in line:
            cargo = line.split("=", 1)[1].strip().strip('"')
            break
    run.check(
        "the new package contains the candidate version",
        new_full.rsplit("-", 1)[0] == cargo,
        f"{new_full} against {cargo}",
    )
    old_version = old_full.rsplit("-", 1)[0]
    new_version = new_full.rsplit("-", 1)[0]
    attempted = False
    project = ""
    try:
        attempted = True
        installed_old = _upgrade_package(run, old_path)
        _record_transaction(run, "previous-install", installed_old)
        run.check(
            "the previous package installs for upgrade arrangement",
            installed_old.code == 0,
            installed_old.first(3),
        )
        run.check("the previous daemon stops for arrangement", run.dend_stop())
        spawned = run.local.run(["niri", "msg", "action", "spawn", "--", "/usr/bin/dend"])
        run.check("niri spawns the previous daemon", spawned.code == 0, spawned.first())
        run.check(
            "the previous daemon answers before the upgrade",
            bool(
                run.local.wait(
                    lambda: _daemon_status(run).get("version") == old_version,
                    timeout=15,
                )
            ),
            str(_daemon_status(run)),
        )
        before_pids = _daemon_pids(run)
        run.check("exactly one previous daemon runs", len(before_pids) == 1, str(before_pids))
        project = run.open_workspace(run.workspace_dir("a"))
        run.check("the previous workspace is open", bool(project) and run.wait_listed(project), project)
        if not project:
            return
        tab = run.open_tab("shell", run.workspace_dir("a"))
        run.check("the previous tab is open", bool(tab) and run.wait_listed(tab), tab)
        before = sorted(run.session_names(project))
        run.check(
            "the previous package has a workspace and tab",
            len(before) >= 2,
            " ".join(before),
        )
        upgraded = _upgrade_package(run, new_path)
        _record_transaction(run, "candidate-upgrade", upgraded)
        run.check("pacman upgrades to the candidate", upgraded.code == 0, upgraded.first(4))
        run.check(
            "the package hook restarts the spawned daemon",
            "restarting dend" in upgraded.text and "(spawned)" in upgraded.text,
            upgraded.first(4),
        )
        run.check(
            "the candidate daemon answers without a manual restart",
            bool(
                run.local.wait(
                    lambda: _daemon_status(run).get("version") == new_version,
                    timeout=20,
                )
            ),
            str(_daemon_status(run)),
        )
        run.check(
            "pacman records the candidate version",
            _installed_version(run, package) == new_full,
            _installed_version(run, package),
        )
        run.check(
            "the installed CLI is the candidate",
            run.local.den("--version").out.strip() == f"den {new_version}",
            run.local.den("--version").first(),
        )
        status = _daemon_status(run)
        uptime = status.get("uptime_secs")
        run.check(
            "the candidate daemon is new",
            status.get("version") == new_version
            and isinstance(uptime, int)
            and uptime < 60,
            str(status),
        )
        after_pids = _daemon_pids(run)
        run.check(
            "the package hook replaced the daemon process",
            len(after_pids) == 1 and after_pids != before_pids,
            f"{before_pids} -> {after_pids}",
        )
        if len(after_pids) == 1:
            exe = run.local.run(["readlink", f"/proc/{after_pids[0]}/exe"]).out.strip()
            run.check("the new process executes /usr/bin/dend", exe == "/usr/bin/dend", exe)
        run.check(
            "the workspace and tab survive the package upgrade",
            bool(
                run.local.wait(
                    lambda: sorted(run.session_names(project)) == before,
                    timeout=15,
                )
            ),
            f"{before} -> {sorted(run.session_names(project))}",
        )
        run.kill_workspace(project)
    finally:
        if attempted:
            _restore_package_candidate(run, package, new_path, new_full)


def test_pkg_03_release_artefacts_and_packaging(run):
    version = run.local.den("--version").out.split()[-1] if run.local.den("--version").out else ""
    needed = [
        ROOT / "packaging/den.service",
        ROOT / "packaging/den-session.install",
        ROOT / "docs/howto.md",
        ROOT / "docs/protocol.md",
        ROOT / "README.md",
        ROOT / "LICENSE",
        ROOT / "scripts/make-arch-repo.sh",
    ]
    missing = [str(path.relative_to(ROOT)) for path in needed if not path.exists()]
    run.check("the files the packaging copies exist", not missing, ", ".join(missing))
    service = (ROOT / "packaging/den.service").read_text()
    run.check(
        "the unit the package installs starts /usr/bin/dend",
        "ExecStart=/usr/bin/dend" in service,
    )
    install_hook = (ROOT / "packaging/den-session.install").read_text()
    run.check(
        "the install hook restarts dend on upgrade",
        "post_upgrade" in install_hook and "_den_restart_all" in install_hook,
    )
    workflow = (ROOT / ".github/workflows/release.yml").read_text()
    run.check(
        "the release workflow packs the unit, the docs and both completions",
        "cp packaging/den.service docs/howto.md docs/protocol.md" in workflow
        and "completions bash" in workflow
        and "completions fish" in workflow,
    )
    run.check(
        "the release workflow builds and publishes the arch repo",
        "make-arch-repo.sh" in workflow and "arch-repo" in workflow,
    )
    maker = (ROOT / "scripts/make-arch-repo.sh").read_text()
    run.check(
        "make-arch-repo generates a PKGBUILD per architecture",
        "build_arch x86_64 amd64" in maker
        and "build_arch aarch64 arm64" in maker
        and "PKGBUILD" in maker
        and "sha256sums" in maker
        and "den-session.install" in maker,
    )
    run.check(
        "make-arch-repo signs packages when a key is provided",
        "detach-sign" in maker and "repo-add" in maker,
    )
    sums = {}
    sums_file = ROOT / "dist" / "checksums.txt"
    if sums_file.exists():
        for line in sums_file.read_text().splitlines():
            parts = line.split()
            if len(parts) == 2:
                sums[parts[1]] = parts[0]
        run.check(
            "release checksums cover both architecture tarballs",
            len(sums) >= 2
            and any("amd64" in name for name in sums)
            and any("arm64" in name for name in sums)
            and all(len(value) == 64 for value in sums.values()),
            str(sums),
        )
    else:
        run.skip_mode(
            "dist/checksums.txt is a release artifact, not present in a local build"
        )
    compared = 0
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN") or ""
    auth = f"-H 'Authorization: Bearer {token}'" if token else ""
    for suffix in ("amd64", "arm64"):
        name = f"den-v{version}-linux-{suffix}.tar.gz"
        if name not in sums:
            continue
        url = (
            f"https://github.com/pandalec/den/releases/download/v{version}/"
            f"{name}"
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
            f"checksums.txt matches the published v{version} {suffix} asset",
            digest == sums[name],
            f"{digest} against {sums[name]}",
        )
    if compared == 0:
        run.skip_mode(
            "release assets are not reachable from here (private repo without GH_TOKEN, "
            "or pre-release); the sums stay structural only"
        )
