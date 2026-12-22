from __future__ import annotations

import json
import re

from common import force_copy_provisioning, known_hosts_fingerprint, session_name


def remote_home(run) -> str:
    return run.host.shell('printf %s "$HOME"').out.strip()


def shown_here(run, workspace: str) -> bool:
    return any(
        row.get("name") == workspace and row.get("window_alive") for row in run.local.den_list()
    )


def host_row(run, workspace: str) -> dict:
    for row in run.host.den_json("list", "-j") or []:
        if row.get("name") == workspace:
            return row
    return {}


def move_to_host(run, directory: str) -> None:
    run.host.shell(f"cd '{directory}' && den open . >/dev/null 2>&1 || true")


def test_rec_05_a_session_moves_between_the_screens(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    marker = f"move-{run.cfg.stamp}"
    directory = f"{remote_home(run)}/ws/{marker}"
    run.host.shell(
        f"mkdir -p '{directory}'; den kill --workspace --force '{directory}' >/dev/null 2>&1 || true",
        
    )
    project = run.open_remote_workspace(directory)
    run.check("the session opens here", bool(project) and run.wait_shown(project), project or "no name")
    if not project:
        return

    for round_no in (1, 2, 3):
        move_to_host(run, directory)
        on_host = run.host.wait(
            lambda: host_row(run, project).get("window_alive")
            and host_row(run, project).get("viewed_from") is None,
            timeout=12,
        )
        let_go = run.local.wait(lambda: not shown_here(run, project), timeout=10)
        run.check(
            f"round {round_no}: the other screen draws it and this one let go",
            bool(on_host and let_go),
            f"host={host_row(run, project)} here shown={shown_here(run, project)}",
        )
        again = run.open_remote_workspace(directory)
        back = run.local.wait(lambda: shown_here(run, project), timeout=10)
        here_name = run.local.shell("hostname").out.strip()
        host_let_go = run.host.wait(
            lambda: host_row(run, project).get("viewed_from") == here_name, timeout=12
        )
        run.check(
            f"round {round_no}: this screen draws it again and the other one hands it over",
            bool(again and back and host_let_go),
            f"host={host_row(run, project)} here shown={shown_here(run, project)} "
            f"(this screen is {here_name})",
        )
        run.check(
            f"round {round_no}: exactly one screen draws the session",
            shown_here(run, project) != bool(host_row(run, project).get("window_alive")),
            f"here={shown_here(run, project)} host={host_row(run, project).get('window_alive')}",
        )
    run.kill_workspace(project)
    run.host.shell(f"den kill --workspace --force '{project}' >/dev/null 2>&1 || true")
    run.close_screens()


def test_clp_04_the_clipboard_follows_the_session(run):
    if not run.cfg.remote or not run.local.has("wl-paste"):
        run.skip_mode("needs --remote USER@HOST and wl-clipboard")
        return
    with run.clipboard_opt_in():
        from cases.test_clp_edt import write_png

        marker = f"clipmove-{run.cfg.stamp}"
        directory = f"{remote_home(run)}/ws/{marker}"
        run.host.shell(
            f"mkdir -p '{directory}'; den kill --workspace --force '{directory}' >/dev/null 2>&1 || true",
        
        )
        project = run.open_remote_workspace(directory)
        run.check("the session opens here", bool(project) and run.wait_shown(project), project or "no name")
        if not project:
            return
        image = run.cfg.work("clipmove") / "pixel.png"
        write_png(image, b"den")

        def here_offers() -> str:
            return run.local.shell("wl-paste --list-types 2>/dev/null").out

        def host_offers() -> str:
            return run.host.shell("wl-paste --list-types 2>/dev/null").out

        for round_no in (1, 2):
            host_types = run.remote_clip_put(image)
            run.check(
                f"round {round_no}: the image is on the host's clipboard",
                "image/png" in host_types,
                host_types.strip() or "the host clipboard offers nothing",
            )
            arrived = False
            for attempt in range(3):
                if attempt:
                    run.remote_clip_put(image)
                arrived = bool(run.local.wait(lambda: "image/png" in here_offers(), timeout=10))
                if arrived:
                    break
            run.check(
                f"round {round_no}: an image copied on the host reaches this clipboard",
                arrived,
                f"this clipboard offers: {here_offers().strip() or 'nothing'}",
            )
            move_to_host(run, directory)
            handed_over = run.host.wait(
                lambda: host_row(run, project).get("viewed_from") is None, timeout=12
            )
            run.check(f"round {round_no}: the session moved to the host", bool(handed_over), str(host_row(run, project)))
            again = run.open_remote_workspace(directory)
            back = run.local.wait(lambda: shown_here(run, project), timeout=10)
            run.check(
                f"round {round_no}: the session comes back here",
                bool(again and back),
                f"host={host_row(run, project)} here shown={shown_here(run, project)}",
            )
        run.kill_workspace(project)
        run.host.shell(f"den kill --workspace --force '{project}' >/dev/null 2>&1 || true")
        run.close_screens()


def test_rec_07_a_third_machine_hosts_a_session_alongside_the_move(run):
    if not run.cfg.remote or not run.cfg.headless:
        run.skip_mode("needs --remote USER@HOST and --headless USER@HOST")
        return
    bare = run.cfg.headless_machine
    address = run.cfg.headless
    hostname = address.rsplit("@", 1)[-1]
    home = bare.shell('printf %s "$HOME"').out.strip()
    den = f"{home}/.local/bin/den"

    run.local.shell(f"ssh-keygen -R {hostname} >/dev/null 2>&1; rm -f ~/.ssh/known_hosts.old")
    run.local.shell(f"ssh -o StrictHostKeyChecking=accept-new {address} true")
    fingerprint = known_hosts_fingerprint(run.local, hostname)
    hosts = run.local.shell('cat "$HOME/.config/den/hosts.toml" 2>/dev/null').out
    active = bare.shell("systemctl --user is-active den.service 2>/dev/null || true").out.strip()
    if address not in hosts or active != "active":
        with force_copy_provisioning(run.local, bare):
            added = run.local.den("host", "add", address, "--fingerprint", fingerprint)
        run.check("the headless host was registered", added.code == 0, added.text)

    digits = re.sub(r"\D", "", run.cfg.stamp)
    headless_dir = f"{home}/ws/third-{digits}"
    created = bare.shell(
        f"mkdir -p '{headless_dir}' && {den} open '{headless_dir}' -- sh -c 'sleep 60'"
    )
    headless_session = next(
        (session_name(line) for line in created.text.splitlines() if session_name(line)),
        "",
    )
    run.check(
        "the headless host created its workspace",
        created.code == 0 and bool(headless_session),
        created.text[:300],
    )
    if not headless_session:
        return
    pid = run.spawn_detached(
        f"script -qec 'den host attach {address} {headless_session}' /dev/null"
    )

    def headless_attached() -> bool:
        listing = bare.shell(f"{den} list -j")
        try:
            rows = json.loads(listing.out)
        except json.JSONDecodeError:
            return False
        return isinstance(rows, list) and any(
            row.get("name") == headless_session and row.get("viewed_from") is not None
            for row in rows
        )

    attached = run.local.wait(headless_attached, timeout=15)
    run.check(
        "the headless session is attached from here",
        attached,
        run.detached_output()[:300],
    )

    def headless_listed() -> bool:
        return any(
            row.get("host") == address and row.get("name") == headless_session
            for row in run.local.den_list()
        )

    run.local.wait(headless_listed, timeout=15)
    row = next(
        (
            r
            for r in run.local.den_list()
            if r.get("host") == address and r.get("name") == headless_session
        ),
        {},
    )
    run.check(
        "the headless session is listed here as remote",
        bool(row) and "window_alive" not in row,
        str(row),
    )

    marker = f"three-{run.cfg.stamp}"
    directory = f"{remote_home(run)}/ws/{marker}"
    run.host.shell(
        f"mkdir -p '{directory}'; den kill --workspace --force '{directory}' >/dev/null 2>&1 || true",
    )
    project = run.open_remote_workspace(directory)
    run.check("the workspace opens here", bool(project) and run.wait_shown(project), project or "no name")
    if not project:
        run.stop_detached(pid)
        run.local.den("kill", "--force", f"{address}/{headless_session}")
        bare.shell(f"{den} kill --workspace --force {headless_session} >/dev/null 2>&1 || true")
        return

    still_there = any(
        r.get("host") == address and r.get("name") == headless_session
        for r in run.local.den_list()
    )
    run.check(
        "the headless session survives the local open",
        still_there,
        f"listing: {[(r.get('host'), r.get('name')) for r in run.local.den_list()]}",
    )

    move_to_host(run, directory)
    on_host = run.host.wait(
        lambda: host_row(run, project).get("window_alive")
        and host_row(run, project).get("viewed_from") is None,
        timeout=12,
    )
    run.check("the workspace moved to the other screen", bool(on_host), str(host_row(run, project)))

    still_there = any(
        r.get("host") == address and r.get("name") == headless_session
        for r in run.local.den_list()
    )
    run.check(
        "the headless session is unaffected by the move",
        still_there,
        f"listing: {[(r.get('host'), r.get('name')) for r in run.local.den_list()]}",
    )

    run.kill_workspace(project)
    run.host.shell(f"den kill --workspace --force '{project}' >/dev/null 2>&1 || true")
    run.stop_detached(pid)
    run.local.den("kill", "--force", f"{address}/{headless_session}")
    bare.shell(f"{den} kill --workspace --force {headless_session} >/dev/null 2>&1 || true")
    run.close_screens()
