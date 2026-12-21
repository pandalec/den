from __future__ import annotations

import json
import re
import time

from common import config_file


def remote_home(run) -> str:
    return run.host.shell('printf %s "$HOME"').out.strip()


def remote_dir(run, name: str) -> str:
    path = f"{remote_home(run)}/ws/{name}-{run.cfg.stamp}"
    run.host.shell(f"mkdir -p '{path}'")
    return path


def test_rmt_01_host_registration(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    import os

    me = os.environ.get("USER") or os.getlogin()
    hosts = run.host.shell('cat "$HOME/.config/den/hosts.toml" 2>/dev/null').out
    run.check(
        "the other PC has this host registered",
        f"{me}@" in hosts,
        hosts.strip() or "no hosts.toml",
    )
    run.check("the other PC reaches this host with den ping", run.host.den("ping").code == 0)


def test_rmt_02_ssh_sessions(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    import os
    import socket

    address = f"{os.environ.get('USER')}@{socket.gethostname()}"
    out = run.host.shell(f"den ssh {address} </dev/null 2>&1 || true")
    found = re.findall(r"ssh-[A-Za-z0-9._-]+", out.text)
    name = found[0] if found else ""
    run.check("den ssh named the session", bool(name), out.first())

    def rows() -> int:
        listing = run.host.den_json("list", "-j", "--kind", "ssh") or []
        return sum(1 for row in listing if row.get("name") == name)

    run.check("the session is listed once", bool(run.host.wait(lambda: rows() == 1, timeout=10)), f"{rows()} rows")
    run.host.shell(f"den ssh {address} </dev/null >/dev/null 2>&1 || true")
    time.sleep(3)
    ssh_rows = [
        row
        for row in (run.host.den_json("list", "-j", "--kind", "ssh") or [])
        if row.get("name") == name
    ]
    run.check(
        "a second den ssh reused the one session",
        len(ssh_rows) == 1,
        ", ".join(row.get("name", "") for row in ssh_rows) or "none",
    )
    for row in ssh_rows:
        run.host.shell(f"den kill --force '{row.get('name', '')}' >/dev/null 2>&1 || true")
    run.close_screens()


def test_rmt_03_attach_session(run):
    session = run.open_workspace(run.workspace_dir("a"))
    run.check("the workspace is open", bool(session) and run.wait_listed(session), session)
    if not session:
        return
    tool = f"{session}:shell"
    run.local.shell(f'script -qec "den attach-session {tool}" /dev/null </dev/null >/dev/null 2>&1 &')
    first = run.local.wait(
        lambda: any(row.get("name") == tool for row in run.local.zmx()), timeout=20
    )
    run.check("attach-session created one session", bool(first), tool)
    run.local.shell(f'script -qec "den attach-session {tool}" /dev/null </dev/null >/dev/null 2>&1 &')

    def two_clients() -> bool:
        for row in run.local.zmx():
            if row.get("name") == tool:
                try:
                    return int(row.get("clients", "0")) >= 2
                except ValueError:
                    return False
        return False

    run.check("the second attach reused the session", bool(run.local.wait(two_clients, timeout=10)))
    run.local.shell(f"zmx kill '{tool}' --force >/dev/null 2>&1 || true")
    run.kill_workspace(session)


def test_rmt_04_mount_path(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    home = remote_home(run)
    proc = run.local.den("mount", f"{run.cfg.remote}:{home}")
    path = proc.out.splitlines()
    run.check(
        f"den mount mounts {run.cfg.remote}:{home}",
        proc.code == 0 and bool(path),
        proc.first(),
    )
    target = path[-1].strip()
    run.check("den mount printed a directory", bool(target), target or "nothing")
    run.check("den mount is idempotent", run.local.den("mount", f"{run.cfg.remote}:{home}").out.splitlines()[-1].strip() == target)
    run.check("the printed path is a mount", run.local.run(["findmnt", "-no", "TARGET", target]).code == 0)


def test_rmt_05_open_modes(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    if not run.local.has("sshfs"):
        run.skip_mode("mount mode needs sshfs on this machine")
        return
    directory = remote_dir(run, "modes")
    marker = f"modes-{run.cfg.stamp}"
    mount = run.local.den("open", "--mode", "mount", f"{run.cfg.remote}:{directory}")
    mounted = run.local.wait(
        lambda: any(
            row.get("mode") == "mount" and row.get("name", "").endswith(marker)
            for row in run.local.den_list()
        ),
        timeout=10,
    )
    run.check("mount mode answers", mount.code == 0, mount.first())
    run.check("mount mode gives a local workspace over the mount", bool(mounted), marker)
    ssh = run.local.den("open", "--mode", "ssh", f"{run.cfg.remote}:{directory}")
    run.check("ssh mode answers", ssh.code == 0, ssh.first())
    run.check(
        "ssh mode gives rows owned by the host",
        bool(
            run.local.wait(
                lambda: any(
                    row.get("host") and row.get("name", "").endswith(marker)
                    for row in run.local.den_list()
                ),
                timeout=20,
            )
        ),
        marker,
    )
    reopened = run.local.den("open", "--reopen", "--mode", "ssh", f"{run.cfg.remote}:{directory}")
    run.local.wait(
        lambda: not any(
            row.get("mode")
            for row in run.local.den_list()
            if row.get("name", "").endswith(marker)
        ),
        timeout=15,
    )
    host_back = run.host.wait(
        lambda: any(
            row.get("name", "").endswith(marker) for row in run.host.den_list()
        ),
        timeout=15,
    )
    modes = {
        row.get("mode")
        for row in run.local.den_list()
        if row.get("name", "").endswith(marker) and row.get("mode")
    }
    run.check(
        "--reopen leaves one mode in effect",
        reopened.code == 0 and not modes and host_back,
        f"modes {modes}; host row back: {host_back}; reopen said: {reopened.text[:300]}",
    )
    for _ in range(3):
        run.kill_started()
        local_gone = run.local.wait(
            lambda: not any(
                row.get("name", "").endswith(marker) for row in run.local.den_list()
            ),
            timeout=10,
        )
        host_gone = run.host.wait(
            lambda: not any(
                row.get("name", "").endswith(marker) for row in run.host.den_list()
            ),
            timeout=10,
        )
        if local_gone and host_gone:
            break
    run.close_screens()


def test_rmt_06_reconnect_after_a_drop(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    session = run.open_remote_workspace(remote_dir(run, "reconnect"))
    run.check("a remote workspace is drawn here", bool(session), session or "no name")
    if not session:
        return
    wrappers = run.local.shell("pgrep -af 'host attach|attach-session'").out.strip()
    run.check("a remote tab wrapper is running here", bool(wrappers), "no wrapper process")
    run.local.run(["pkill", "-f", f"attach-session.*{session}"])
    time.sleep(2)
    host_alive = run.host.wait(
        lambda: any(
            row.get("name") == session for row in (run.host.den_json("list", "-j") or [])
        ),
        timeout=10,
    )
    run.check("the host session survives a dropped wrapper", bool(host_alive), "session gone from host")
    reopened = run.open_remote_workspace(remote_dir(run, "reconnect"))
    run.check("re-opening reconnects to the existing session", bool(reopened), "no session after reopen")
    run.kill_workspace(session)
    run.host.shell(f"den kill --workspace --force '{session}'")
    run.close_screens()


def test_rmt_09_ssh_picker(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    directory = remote_dir(run, "picker")
    run.host.shell(f"cd '{directory}' && den open .")
    pick = ""
    display = ""
    for _ in range(60):
        for row in run.local.den_list():
            if row.get("host") == run.cfg.remote and row.get("name", "").endswith(
                f"picker-{run.cfg.stamp}"
            ):
                pick = row["name"]
                display = row.get("display") or ""
                break
        if pick:
            break
        time.sleep(0.25)
    run.check(
        "this machine's listing offers the host workspace to the picker",
        bool(pick) and bool(display),
        f"{pick} {display}",
    )
    if not pick or not display:
        return
    here = run.local.shell("hostname").out.strip()
    pid = run.spawn_detached(
        f'FZF_DEFAULT_OPTS="--filter={display}" script -qec "den ssh {run.cfg.remote}" /dev/null'
    )
    named = run.host.wait(
        lambda: any(
            row.get("name") == pick and row.get("viewed_from") == here
            for row in (run.host.den_json("list", "-j") or [])
        ),
        timeout=25,
    )
    run.check(
        "the picker matched it and attached it through this terminal",
        bool(named),
        run.detached_output()[:160],
    )
    run.stop_detached(pid)
    run.kill_started()
    run.close_screens()


def test_rmt_10_no_route_on_the_host(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    directory = remote_dir(run, "noroute")
    project = run.open_remote_workspace(directory)
    run.check("the workspace is drawn here", bool(project), project or "no name")
    if not project:
        return
    time.sleep(5)
    before = run.host.screen_count()
    run.local.run(["pkill", "-f", f"attach-session.*{project}"])
    time.sleep(2)
    focused = run.host.shell(f"den focus '{project}' 2>&1")
    time.sleep(3)
    after = run.host.screen_count()
    run.check(
        "with the route gone the request drew nothing on the host",
        before == after,
        f"{before} -> {after}, exit {focused.code}: {focused.first()}",
    )
    run.expect_code("and it reports unreachable-host", 2, focused)
    run.kill_started()


def test_rmt_07_takeover_refusal(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    directory = remote_dir(run, "claim")
    run.host.shell(f"den kill --workspace --force '{directory}' >/dev/null 2>&1 || true")
    project = run.open_remote_workspace(directory, "--mode", "ssh")
    run.check("the host's workspace is drawn here", bool(project), project or "no name")
    if not project:
        return

    def host_names_screen() -> bool:
        rows = run.host.den_json("list", "-j") or []
        return any(
            row.get("name") == project and row.get("viewed_from") is not None for row in rows
        )

    run.check(
        "before the move the host names the screen that draws it",
        bool(run.host.wait(host_names_screen, timeout=10)),
        "no viewed_from row on the host",
    )
    run.host.shell(f"cd '{directory}' && den open . >/dev/null 2>&1 || true")

    def host_names_none() -> bool:
        rows = run.host.den_json("list", "-j") or []
        names = [row for row in rows if row.get("name") == project]
        return bool(names) and all(row.get("viewed_from") is None for row in names)

    run.check(
        "after the move one screen owns the workspace",
        bool(run.host.wait(host_names_none, timeout=10)),
        "the host still names a screen for it",
    )
    wrapped = run.local.shell(
        f'script -qec "den host attach {run.cfg.remote} {project}" /dev/null </dev/null 2>&1',
        
    )
    text = re.sub(r"\x1b\[[0-9;?]*[a-zA-Z]", "", wrapped.out.replace("\r", ""))
    run.check(
        "the tab of the screen that lost it ends with the hint",
        "was opened on" in text,
        next((line for line in text.splitlines() if line.strip()), "")[:120],
    )
    run.check("the wrapper does not exit 255", wrapped.code != 255, f"exit {wrapped.code}")
    run.host.shell(f"den kill --workspace --force '{project}' >/dev/null 2>&1 || true")
    run.local.den("kill", "--workspace", "--force", project)


def test_rmt_08_routed_open_and_tool(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    first = remote_dir(run, "routed")
    second = remote_dir(run, "routed2")
    project = run.open_remote_workspace(first, "--mode", "ssh", "--", "sh")
    run.check("a shell workspace is drawn here", bool(project), project or "no name")
    if not project:
        return
    time.sleep(6)
    here_before = run.local.screen_count()
    there_before = run.host.screen_count()
    tail = second.rsplit("/", 1)[-1]
    inner = f"{run.cfg.remote}/{project}"
    run.local.den("send", inner, f"den open ../{tail}\r")

    def routed_row() -> str:
        for row in run.local.den_list():
            if row.get("host") and row.get("name", "").endswith(tail):
                return row["name"]
        return ""

    routed = run.local.wait(routed_row, timeout=10)
    run.check(
        "an open from inside the remote session opened on this screen",
        bool(routed),
        routed or "the routed open drew nothing here",
    )
    here_after = run.local.screen_count()
    there_after = run.host.screen_count()
    if there_after != there_before:
        run.check(
            "the request drew nothing on the host",
            False,
            f"host windows {there_before} -> {there_after}",
        )
    else:
        run.check(
            "the screen appeared here and not on the host",
            here_after > here_before,
            f"here {here_before} -> {here_after}, host {there_before} -> {there_after}",
        )
    run.local.den("send", inner, f"den focus {routed}\r")
    landed = run.local.wait(lambda: tail in run.local.focused_title(), timeout=15)
    run.check(
        f"a focus from inside the session focused {routed} here",
        bool(landed),
        run.local.focused_title(),
    )
    run.local.den("send", inner, "den tab probe . -- sh\r")
    probe = f"{project}:probe"
    run.check(
        f"a tab asked for from inside the session opened here as {probe}",
        bool(run.wait_listed(probe, timeout=20)),
        "the routed tab did not open here",
    )
    for name in (project, routed or "none"):
        run.local.den("kill", "--workspace", "--force", name)
        run.host.shell(f"den kill --workspace --force '{name}' >/dev/null 2>&1 || true")


def test_rmt_12_bare_server_install(run):
    if not run.cfg.headless:
        run.skip_mode("needs --headless USER@HOST (a server without a compositor)")
        return
    bare = run.cfg.headless_machine
    address = run.cfg.headless
    hostname = address.rsplit("@", 1)[-1]
    run.local.shell(f"ssh-keygen -R {hostname} >/dev/null 2>&1; rm -f ~/.ssh/known_hosts.old")
    known = run.local.shell(f"ssh -o StrictHostKeyChecking=accept-new {address} true")
    run.check("this screen learned the server's host key", known.code == 0, known.text)
    home = bare.shell('printf %s "$HOME"').out.strip()
    run.check("the server answered and has a home", home.startswith("/"), home)

    den = f"{home}/.local/bin/den"
    dend = f"{home}/.local/bin/dend"
    zmx = f"{home}/.local/bin/zmx"
    unit = f"{home}/.config/systemd/user/den.service"

    def state() -> str:
        return bare.shell(
            f'for f in {den} {dend} {zmx} {unit}; do'
            ' if [ -e "$f" ]; then echo "there $f"; else echo "gone $f"; fi; done;'
            f' echo "terminfo $(ls {home}/.terminfo/*/* 2>/dev/null | wc -l)";'
            ' loginctl show-user "$USER" --property=Linger;'
            ' echo "unit $(systemctl --user is-active den.service 2>/dev/null || true)"'
        ).out

    def clean(text: str) -> bool:
        return (
            f"gone {den}" in text
            and f"gone {zmx}" in text
            and f"gone {unit}" in text
            and "terminfo 0" in text
            and "Linger=no" in text
        )

    def unit_state(text: str) -> str:
        for line in text.splitlines():
            if line.startswith("unit "):
                return line[len("unit "):].strip()
        return ""

    before = state()
    if not clean(before):
        run.local.den("host", "remove", address)
        bare.shell(
            f"rm -f {den} {dend} {zmx} {unit}; rm -rf {home}/.terminfo; loginctl disable-linger"
        )
        before = state()
        run.check("the server was cleared before the case", clean(before), before.replace("\n", " | "))
    run.check(
        "the server starts without den, without its unit and with linger off",
        f"gone {den}" in before and f"gone {unit}" in before and "Linger=no" in before,
        before.replace("\n", " | "),
    )

    scanned = run.local.shell(
        f"ssh-keyscan -t ed25519 {bare.hostname()} 2>/dev/null | ssh-keygen -lf - | awk '{{print $2}}'"
    ).out.strip()
    fingerprint = scanned.splitlines()[-1] if scanned else ""
    run.check("this screen scanned the server's host key", bool(fingerprint), scanned or "no key")

    added = run.local.den("host", "add", address, "--fingerprint", fingerprint)
    run.check(
        "den host add installed den there",
        added.code == 0 and "installed" in added.out,
        added.text,
    )

    after = state()
    run.check(
        "den and dend are on the server",
        f"there {den}" in after and f"there {dend}" in after,
        after.replace("\n", " | "),
    )
    run.check("zmx is on the server", f"there {zmx}" in after, after.replace("\n", " | "))
    run.check(
        "the terminfo entry is on the server",
        "terminfo 0" not in after,
        after.replace("\n", " | "),
    )
    run.check("the unit is on the server", f"there {unit}" in after, after.replace("\n", " | "))
    run.check("linger is on now", "Linger=yes" in after, after.replace("\n", " | "))
    run.check(
        "dend runs there without a compositor",
        unit_state(after) == "active",
        after.replace("\n", " | "),
    )
    version = bare.shell(f"{den} --version")
    run.check(
        "den runs on the server",
        version.code == 0 and "den " in version.out,
        version.text,
    )
    pong = bare.shell(f"{den} ping --json")
    try:
        ping = json.loads(pong.out)
    except json.JSONDecodeError:
        ping = None
    run.check(
        "the server's dend answers ping",
        isinstance(ping, dict) and "protocol_version" in ping,
        pong.text[:200],
    )
    caps = ping.get("capabilities") if isinstance(ping, dict) else None
    run.check(
        "the server says what it can do instead of being asked twice",
        isinstance(caps, int),
        pong.text[:200],
    )
    caps = caps if isinstance(caps, int) else 0
    run.check(
        "a server without a compositor does not claim to draw",
        not caps & 1,
        f"capabilities {caps}",
    )
    run.check(
        "the server has zmx and can run tabs",
        bool(caps & 2) and bool(caps & 4),
        f"capabilities {caps}",
    )
    run.check(
        "the server names its architecture and its protocol range",
        bool(ping.get("arch")) and ping.get("protocol_min") == 1,
        pong.text[:200],
    )

    removed = run.local.den("host", "remove", address)
    run.check(
        "den host remove took the install back",
        removed.code == 0 and f"host {address} unregistered" in removed.out,
        removed.text,
    )
    final = state()
    run.check(
        "the server has no den, no zmx, no unit and no linger again",
        f"gone {den}" in final
        and f"gone {dend}" in final
        and f"gone {zmx}" in final
        and f"gone {unit}" in final
        and "terminfo 0" in final
        and "Linger=no" in final,
        final.replace("\n", " | "),
    )
    run.check(
        "the server's dend stopped with its unit",
        unit_state(final) in {"inactive", "failed", "unknown"},
        final.replace("\n", " | "),
    )
    hosts = run.local.shell('cat "$HOME/.config/den/hosts.toml" 2>/dev/null').out
    run.check("the host is gone from hosts.toml", address not in hosts, hosts.strip() or "empty")


def test_rmt_13_registered_host_without_den_is_a_plain_shell(run):
    if not run.cfg.headless:
        run.skip_mode("needs --headless USER@HOST (a server without a compositor)")
        return
    bare = run.cfg.headless_machine
    address = run.cfg.headless
    hostname = address.rsplit("@", 1)[-1]
    home = bare.shell('printf %s "$HOME"').out.strip()
    den = f"{home}/.local/bin/den"
    run.local.shell(f"ssh-keygen -R {hostname} >/dev/null 2>&1; rm -f ~/.ssh/known_hosts.old")
    scanned = run.local.shell(
        f"ssh -o StrictHostKeyChecking=accept-new {address} true; "
        f"ssh-keyscan -t ed25519 {hostname} 2>/dev/null | ssh-keygen -lf - | awk '{{print $2}}'"
    ).out.strip()
    fingerprint = scanned.splitlines()[-1] if scanned else ""
    if "yes" not in bare.shell(f"test -x {den} && echo yes || echo no").out:
        added = run.local.den("host", "add", address, "--fingerprint", fingerprint)
        run.check("the host was registered and provisioned", added.code == 0, added.text)
    removed = bare.shell(f"rm -f {den} && test -x {den} || echo gone")
    run.check("the server no longer runs den", "gone" in removed.out, removed.text)
    ssh_name = f"ssh-{address.replace('@', '_')}"
    run.local.den("kill", "--force", ssh_name)
    windowed = run.local.den("ssh", address)
    run.check(
        "den ssh to a host without den answers instead of running den there",
        windowed.code == 0 and "env:" not in windowed.text,
        windowed.text[:300],
    )
    run.check(
        "the answer names the way back: den host add",
        "den host add" in windowed.text or "no den on" in windowed.text,
        windowed.text[:300],
    )
    run.local.den("kill", "--force", ssh_name)
    shell = run.local.den("ssh", address, "--plain")
    run.check(
        "den ssh --plain still gives a shell",
        shell.code == 0,
        shell.text[:200],
    )
    run.local.den("kill", "--force", ssh_name)
    run.close_screens()


def test_rmt_14_host_status_reports_drift_and_update_fixes_it(run):
    if not run.cfg.headless:
        run.skip_mode("needs --headless USER@HOST (a server without a compositor)")
        return
    bare = run.cfg.headless_machine
    address = run.cfg.headless
    hostname = address.rsplit("@", 1)[-1]
    home = bare.shell('printf %s "$HOME"').out.strip()
    den = f"{home}/.local/bin/den"
    run.local.shell(f"ssh-keygen -R {hostname} >/dev/null 2>&1; rm -f ~/.ssh/known_hosts.old")
    scanned = run.local.shell(
        f"ssh -o StrictHostKeyChecking=accept-new {address} true; "
        f"ssh-keyscan -t ed25519 {hostname} 2>/dev/null | ssh-keygen -lf - | awk '{{print $2}}'"
    ).out.strip()
    fingerprint = scanned.splitlines()[-1] if scanned else ""
    if "yes" not in bare.shell(f"test -x {den} && echo yes || echo no").out:
        added = run.local.den("host", "add", address, "--fingerprint", fingerprint)
        run.check("the host was registered and provisioned", added.code == 0, added.text)

    status = run.local.den("host", "status", address)
    run.check(
        "host status names every provisioned item",
        status.code in (0, 1)
        and all(
            word in status.out
            for word in ("den", "dend", "zmx", "unit", "linger", "arch")
        ),
        status.text[:400],
    )

    deleted = bare.shell(f"rm -f {den} && test -x {den} || echo gone")
    run.check("the server's den is gone by hand", "gone" in deleted.out, deleted.text)
    drift = run.local.den("host", "status", address)
    den_row = next(
        (line for line in drift.out.splitlines() if line.strip().startswith("den ")),
        "",
    )
    run.check(
        "host status shows the drift and fails",
        drift.code == 1 and "missing" in den_row and "host update" in den_row,
        drift.text[:400],
    )

    updated = run.local.den("host", "update", address, "--fingerprint", fingerprint)
    run.check("den host update re-applies the install", updated.code == 0, updated.text[:400])
    again = run.local.den("host", "status", address)
    run.check(
        "the second status has no drift on den and exits 0",
        again.code == 0
        and "missing" not in again.out
        and bare.shell(f"test -x {den} && echo yes || echo no").out.strip() == "yes",
        again.text[:400],
    )


LABEL_VALUE = re.compile(r"[A-Za-z0-9._-]+")


def label_violations(name: str, tokens: list[str]) -> list[str]:
    bad = []
    for token in tokens:
        if "=" not in token:
            bad.append(f"{name}: a label value carries a space: {token!r}")
            continue
        key, value = token.split("=", 1)
        if not LABEL_VALUE.fullmatch(value):
            bad.append(f"{name}: {key}={value!r}")
    return bad


def test_rmt_15_label_charset_hostility(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    before = {row.get("name") or "" for row in run.local.zmx()}
    directory = remote_dir(run, "charset")
    marker = f"charset-{run.cfg.stamp}"
    mount = run.local.den("open", "--mode", "mount", f"{run.cfg.remote}:{directory}")
    run.check("the @-host mount open answers", mount.code == 0, mount.first())
    workspace = ""

    def mounted_row() -> bool:
        nonlocal workspace
        for row in run.local.den_list():
            if row.get("name", "").endswith(marker):
                workspace = row["name"]
                return True
        return False

    run.check(
        "the mount workspace is listed",
        bool(run.local.wait(mounted_row, timeout=15)),
        marker,
    )
    root = run.workspace_dir("hostile")
    project = run.open_workspace(root)
    run.check(
        "the scratch workspace is open, listed and shown",
        bool(project) and run.wait_listed(project) and run.wait_shown(project),
        project,
    )
    run.wait_screen_id(project, timeout=30)
    if not project:
        return
    hostile = run.open_tab("my tool@x", root, "sh", "-c", "sleep 60")
    run.check(
        "a tab whose name carries a space and an @ still opens",
        bool(hostile) and run.wait_listed(hostile, timeout=15),
        hostile or "no name",
    )

    def created_listed() -> bool:
        names = {row.get("name") or "" for row in run.local.zmx()}
        return hostile in names and bool(names - before)

    run.check(
        "zmx lists the sessions this case created",
        bool(run.local.wait(created_listed, timeout=20)),
        f"{workspace} {hostile}",
    )
    names = sorted({row.get("name") or "" for row in run.local.zmx()} - before)
    run.check("there are created sessions to inspect", bool(names), ", ".join(names) or "none")
    worst = []
    for name in names:
        tokens = run.local.zmx_labels(name)
        run.check(f"{name} carries labels to inspect", bool(tokens), "zmx get answered nothing")
        worst.extend(label_violations(name, tokens))
    run.check(
        "every label value keeps the zmx charset",
        not worst,
        "; ".join(worst)[:300],
    )
    run.kill_started()
    run.close_screens()


def test_rmt_16_attach_finds_the_tools_outside_the_ssh_path(run):
    if not run.cfg.headless:
        run.skip_mode("needs --headless USER@HOST (a server without a compositor)")
        return
    bare = run.cfg.headless_machine
    address = run.cfg.headless
    hostname = address.rsplit("@", 1)[-1]
    home = bare.shell('printf %s "$HOME"').out.strip()
    den = f"{home}/.local/bin/den"
    zmx = f"{home}/.local/bin/zmx"
    run.local.shell(f"ssh-keygen -R {hostname} >/dev/null 2>&1; rm -f ~/.ssh/known_hosts.old")
    scanned = run.local.shell(
        f"ssh -o StrictHostKeyChecking=accept-new {address} true; "
        f"ssh-keyscan -t ed25519 {hostname} 2>/dev/null | ssh-keygen -lf - | awk '{{print $2}}'"
    ).out.strip()
    fingerprint = scanned.splitlines()[-1] if scanned else ""
    path = bare.shell('printf %s "$PATH"').out.strip()
    run.check(
        "the server's ssh PATH does not contain its ~/.local/bin",
        f"{home}/.local/bin" not in path.split(":"),
        path,
    )
    tools = bare.shell(f"test -x {den} && test -x {zmx} && echo yes || echo no").out.strip()
    active = bare.shell("systemctl --user is-active den.service 2>/dev/null || true").out.strip()
    hosts = run.local.shell('cat "$HOME/.config/den/hosts.toml" 2>/dev/null').out
    if tools != "yes" or active != "active" or address not in hosts:
        added = run.local.den("host", "add", address, "--fingerprint", fingerprint)
        run.check("the host was registered and provisioned", added.code == 0, added.text)
    digits = re.sub(r"\D", "", run.cfg.stamp)
    session = f"ssh-newproject-{digits}"
    pid = run.spawn_detached(f"script -qec 'den host attach {address} {session}' /dev/null")

    def finished() -> bool:
        out = run.detached_output()
        if "fzf not installed" in out or "could not attach" in out:
            return True
        return run.local.shell(f"kill -0 {pid} 2>/dev/null").code != 0

    run.local.wait(finished, timeout=30)
    run.stop_detached(pid)
    out = run.detached_output()
    run.check(
        "the session was created on the server",
        f'session "{session}" created' in out,
        out[:200],
    )
    run.check(
        "the attach did not fail to exec zmx on the server",
        "could not attach" not in out and "No such file or directory" not in out,
        out[:200],
    )
    run.check(
        "the landed session ran den all the way to the picker",
        "fzf not installed" in out,
        out[:300],
    )
    bare.shell(
        f"{den} kill --force {session} 2>/dev/null; "
        f"pkill -f 'zmx attac[h].*{session}' 2>/dev/null; "
        f"pkill -f 'den gat[e].*{session}' 2>/dev/null; true"
    )
    run.local.den("kill", "--force", session)
    run.close_screens()


def test_rmt_17_ssh_reuses_the_current_window(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    local_project = run.open_workspace(run.workspace_dir("reuse"))
    run.check(
        "the local workspace is open",
        bool(local_project) and run.wait_shown(local_project),
        local_project or "no name",
    )
    if not local_project:
        return
    surface = ""
    for _ in range(20):
        surface = run.local.shell(
            f"zmx print-env {local_project} GHOSTTY_SURFACE_ID 2>/dev/null"
        ).out.strip()
        if surface:
            break
        time.sleep(0.25)
    run.check("the window carries a surface id", bool(surface), surface or "none")
    if not surface:
        run.kill_workspace(local_project)
        return
    directory = remote_dir(run, "reuse")
    run.host.shell(f"cd '{directory}' && den open . >/dev/null 2>&1 || true")
    pick = ""
    display = ""
    for _ in range(60):
        for row in run.local.den_list():
            if row.get("host") == run.cfg.remote and row.get("name", "").endswith(
                f"reuse-{run.cfg.stamp}"
            ):
                pick = row["name"]
                display = row.get("display") or ""
                break
        if pick:
            break
        time.sleep(0.25)
    run.check(
        "this machine's listing offers the host workspace to the picker",
        bool(pick) and bool(display),
        f"{pick} {display}",
    )
    if not pick or not display:
        run.kill_workspace(local_project)
        return
    before = run.local.screen_count()
    pid = run.spawn_detached(
        f'GHOSTTY_SURFACE_ID={surface} FZF_DEFAULT_OPTS="--filter={display}" '
        f'script -qec "den ssh {run.cfg.remote}" /dev/null'
    )
    here = run.local.shell("hostname").out.strip()
    named = run.host.wait(
        lambda: any(
            row.get("name") == pick and row.get("viewed_from") == here
            for row in (run.host.den_json("list", "-j") or [])
        ),
        timeout=25,
    )
    rows = [
        (row.get("name"), row.get("viewed_from"), row.get("clients"))
        for row in (run.host.den_json("list", "-j") or [])
        if row.get("name") == pick
    ]
    run.check(
        "the picker attached the remote workspace through this terminal",
        bool(named),
        f"want viewed_from={here}, rows={rows}, out={run.detached_output()[:120]}",
    )
    after = run.local.screen_count()
    run.check(
        "den ssh spawned no new window",
        after == before,
        f"{before} -> {after}",
    )
    run.stop_detached(pid)
    run.local.den("kill", "--force", f"{run.cfg.remote}/{pick}")
    run.host.shell(f"den kill --workspace --force '{pick}' >/dev/null 2>&1 || true")
    run.kill_workspace(local_project)
    run.close_screens()


def fnv1a_32(text: str) -> int:
    value = 2166136261
    for byte in text.encode():
        value ^= byte
        value = (value * 16777619) & 0xFFFFFFFF
    return value


def local_port(name: str) -> int:
    return 20000 + (fnv1a_32(name) % 20000)


def test_rmt_18_port_forward(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    if not run.local.has("curl") or not run.host.has("python3"):
        run.skip_mode("needs curl here and python3 on the host")
        return
    host = run.cfg.remote.rsplit("@", 1)[-1]
    remote_port = 8471
    marker = f"portfwd-{run.cfg.stamp}"
    config_port = local_port("pg")
    oneoff_port = local_port(f"{host}:{remote_port}")
    directory = remote_dir(run, "portfwd")
    run.host.shell(f"printf %s '{marker}' > '{directory}/marker.txt'")
    run.host.shell(
        f"cd '{directory}'; setsid nohup python3 -m http.server {remote_port} "
        f"--bind 127.0.0.1 >/dev/null 2>&1 </dev/null & sleep 1"
    )
    session = ""

    def served(port: int) -> str:
        proc = run.local.shell(f"curl -s -m 2 http://127.0.0.1:{port}/marker.txt")
        return proc.out.strip() if proc.code == 0 else ""

    try:
        up = run.host.wait(
            lambda: run.host.shell(
                f"curl -s -m 2 http://127.0.0.1:{remote_port}/marker.txt"
            ).out.strip()
            == marker,
            timeout=15,
        )
        run.check("the service answers on the host", bool(up), f"port {remote_port}")
        with run.config_saved():
            path = config_file("den.toml")
            base = path.read_text() if path.exists() else ""
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(f'{base}\n[port.pg]\nhost = "{host}"\nremote = {remote_port}\n')
            reloaded = run.local.den("config", "reload")
            run.check(
                "the config with [port.pg] reloads", reloaded.code == 0, reloaded.first()
            )
            env_file = f"/tmp/portenv-{run.cfg.stamp}.txt"
            session = run.open_workspace(
                run.workspace_dir("portfwd"),
                "--",
                "sh",
                "-c",
                f"env | grep '^DEN_PORT_PG=' > {env_file}; exec sleep 300",
            )
            run.check(
                "the local workspace is open",
                bool(session) and run.wait_listed(session),
                session or "no name",
            )

            def port_env_value() -> str:
                proc = run.local.shell(f"cat {env_file} 2>/dev/null")
                line = proc.out.strip()
                return line.split("=", 1)[1] if "=" in line else ""

            want = f"127.0.0.1:{config_port}"
            seen = run.local.wait(lambda: port_env_value() == want, timeout=10)
            run.check(
                "the session carries DEN_PORT_PG",
                bool(seen),
                f"got {port_env_value()!r}, want {want}",
            )
            reached = run.local.wait(lambda: served(config_port) == marker, timeout=10)
            run.check(
                "the forward reaches the service on the host",
                bool(reached),
                f"127.0.0.1:{config_port} served {served(config_port)!r}",
            )
            oneoff = run.local.den("port", f"{host}:{remote_port}")
            run.check(
                "den port prints the deterministic endpoint",
                oneoff.code == 0 and oneoff.out.strip() == f"127.0.0.1:{oneoff_port}",
                f"got {oneoff.out.strip()!r}, want 127.0.0.1:{oneoff_port}; "
                f"{oneoff.first()}",
            )
            oneoff_up = run.local.wait(lambda: served(oneoff_port) == marker, timeout=10)
            run.check(
                "the one-off endpoint answers",
                bool(oneoff_up),
                f"127.0.0.1:{oneoff_port} served {served(oneoff_port)!r}",
            )
            run.kill_workspace(session)
            released = run.local.wait(lambda: served(config_port) != marker, timeout=15)
            run.check(
                "killing the session releases the forward",
                bool(released),
                f"127.0.0.1:{config_port} still serves {served(config_port)!r}",
            )
            session = ""
    finally:
        if session:
            run.kill_workspace(session)
        run.local.shell(f"rm -f /tmp/portenv-{run.cfg.stamp}.txt >/dev/null 2>&1 || true")
        run.local.shell(
            f"ssh -o BatchMode=yes "
            f"-o ControlPath=${{XDG_CACHE_HOME:-$HOME/.cache}}/den/cm-%C "
            f"-O cancel -L 127.0.0.1:{oneoff_port}:127.0.0.1:{remote_port} "
            f"{host} >/dev/null 2>&1 || true"
        )
        run.host.shell(f"pkill -f 'http[.]server {remote_port}' >/dev/null 2>&1 || true")
        run.close_screens()
