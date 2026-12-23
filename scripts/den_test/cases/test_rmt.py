from __future__ import annotations

import hashlib
import json
import re
import shlex
import time
import tomllib

from common import (
    config_file,
    force_copy_provisioning,
    known_hosts_fingerprint,
    session_name,
)


def remote_home(run) -> str:
    return run.host.shell('printf %s "$HOME"').out.strip()


def remote_dir(run, name: str) -> str:
    path = f"{remote_home(run)}/ws/{name}-{run.cfg.stamp}"
    run.host.shell(f"mkdir -p '{path}'")
    return path


def attach_wrapper_pattern(session: str) -> str:
    return f"[a]ttach-session.* {re.escape(session)}( |$)"


def attach_parent_pids(run, session: str) -> list[int]:
    proc = run.local.shell("ps -C den -o pid=,args= || true")
    parents = []
    for line in proc.out.splitlines():
        fields = line.split()
        if len(fields) != 6 or not fields[0].isdigit():
            continue
        pid, executable, host, attach, remote, candidate = fields
        if (
            executable.rsplit("/", 1)[-1] == "den"
            and host == "host"
            and attach == "attach"
            and remote == run.cfg.remote
            and candidate == session
        ):
            parents.append(int(pid))
    return parents


def registered_hosts(text: str) -> list[str]:
    hosts = tomllib.loads(text).get("hosts", [])
    if not isinstance(hosts, list) or not all(isinstance(host, str) for host in hosts):
        raise ValueError("hosts must be an array of strings")
    return hosts


def attach_wrapper_pids(run, session: str) -> list[int]:
    pattern = attach_wrapper_pattern(session)
    proc = run.local.shell(f"pgrep -f '{pattern}' || true")
    return [int(line) for line in proc.out.splitlines() if line.isdigit()]


def logical_attach_pids(run, session: str) -> list[int]:
    return attach_parent_pids(run, session) or attach_wrapper_pids(run, session)


def routed_session(run, project: str) -> str:
    ready = run.local.wait(lambda: attach_wrapper_pids(run, project), timeout=30)
    return f"{run.cfg.remote}/{project}" if ready else ""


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
    run.host.shell(f"den kill --force '{name}' >/dev/null 2>&1 || true")
    run.host.wait(lambda: not any(
        row.get("name") == name for row in (run.host.den_json("list", "-j", "--kind", "ssh") or [])
    ), timeout=10)
    marker = f"/tmp/den-ssh-args-{run.cfg.stamp}"
    run.local.shell(f"rm -f '{marker}'")
    remote_command = f"printf ssh-args-ok > {marker}"
    command = run.host.shell(
        f"den ssh {address} -- {shlex.quote(remote_command)} </dev/null 2>&1"
    )
    written = run.local.wait(
        lambda: run.local.shell(f"test -f '{marker}'").code == 0,
        timeout=15,
    )
    content = run.local.shell(f"cat '{marker}' 2>/dev/null").out.strip()
    run.check(
        "den ssh passes argv when it creates a new durable session",
        command.code == 0 and bool(written) and content == "ssh-args-ok",
        f"exit {command.code}: {command.first()} marker={content!r}",
    )
    run.local.shell(f"rm -f '{marker}'")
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
    target_arg = f"{run.cfg.remote}:{home}"
    proc = run.local.den("mount", target_arg)
    path = proc.out.splitlines()
    run.check(
        f"den mount mounts {target_arg}",
        proc.code == 0 and bool(path),
        proc.first(),
    )
    target = path[-1].strip() if path else ""
    run.check("den mount printed a directory", bool(target), target or "nothing")
    second = run.local.den("mount", target_arg)
    run.check(
        "den mount is idempotent",
        second.code == 0 and second.out.splitlines()[-1].strip() == target,
        second.first(),
    )
    if run.local.has("socat"):
        runtime = run.local.prep()["XDG_RUNTIME_DIR"]
        raw = run.local.run(
            ["socat", "-t", "20", "-", f"UNIX-CONNECT:{runtime}/den.sock"],
            input=json.dumps({"op": "mount", "target": target_arg}) + "\n",
        )
        try:
            envelope = json.loads(raw.out.strip().splitlines()[-1])
            reply = envelope.get("ok", {})
        except (ValueError, IndexError, AttributeError):
            reply = {}
        run.check(
            "the raw mount reply keeps literal path, host and mode keys",
            reply.get("path") == target
            and bool(reply.get("host"))
            and bool(reply.get("mode"))
            and "mount_path" not in reply,
            raw.first(),
        )
    else:
        run.skip("raw mount reply needs socat", gap=True)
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
    wrappers = run.local.wait(lambda: attach_wrapper_pids(run, session), timeout=10)
    run.check("a remote tab wrapper is running here", bool(wrappers), "no wrapper process")
    for pid in wrappers:
        run.local.run(["kill", str(pid)])
    gone = run.local.wait(lambda: not attach_wrapper_pids(run, session), timeout=10)
    run.check("the session's wrapper is gone", gone, "the attach wrapper is still running")
    time.sleep(2)
    host_alive = run.host.wait(
        lambda: any(
            row.get("name") == session for row in (run.host.den_json("list", "-j") or [])
        ),
        timeout=10,
    )
    run.check("the host session survives a dropped wrapper", bool(host_alive), "session gone from host")
    reopened = run.open_remote_workspace(remote_dir(run, "reconnect"))

    def one_host_row() -> bool:
        rows = run.host.den_json("list", "-j") or []
        return sum(1 for row in rows if row.get("name") == session) == 1

    one_wrapper = run.local.wait(
        lambda: len(logical_attach_pids(run, session)) == 1,
        timeout=15,
    )
    one_row = run.host.wait(one_host_row, timeout=10)
    run.check(
        "re-opening reuses the same session with one host row and one logical wrapper",
        reopened == session and bool(one_wrapper) and bool(one_row),
        f"reopened={reopened} wrapper={one_wrapper} host_row={one_row}",
    )
    run.kill_workspace(session)
    run.host.shell(f"den kill --workspace --force '{session}'")
    run.close_screens()


def test_rmt_09_ssh_picker(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    if not run.local.has("fzf"):
        run.skip("the ssh picker needs fzf", gap=True)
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
    wrappers = run.local.wait(lambda: attach_wrapper_pids(run, project), timeout=10)
    run.check("a remote tab wrapper is running here", bool(wrappers), "no wrapper process")

    def route_present() -> bool:
        rows = run.host.den_json("list", "-j") or []
        return any(
            row.get("name") == project and row.get("viewed_from") is not None for row in rows
        )

    established = run.host.wait(route_present, timeout=15)
    run.check("the host names the remote viewer", established, "no viewed_from row on the host")
    before = len(run.host.screens_strict())
    for pid in wrappers:
        run.local.run(["kill", str(pid)])
    gone = run.local.wait(lambda: not attach_wrapper_pids(run, project), timeout=2)
    focused = run.host.shell(f"den focus '{project}' 2>&1")
    time.sleep(3)
    after = len(run.host.screens_strict())
    run.check("the session's wrapper is gone", gone, "the attach wrapper is still running")

    def route_gone() -> bool:
        rows = run.host.den_json("list", "-j") or []
        return any(
            row.get("name") == project and row.get("viewed_from") is None for row in rows
        )

    dropped = run.host.wait(route_gone, timeout=15)
    run.check("the host drops the dead route", dropped, "the host still names a viewer")
    run.check(
        "with the route gone the request drew nothing on the host",
        before == after,
        f"{before} -> {after}, exit {focused.code}: {focused.first()}",
    )
    run.expect_code("and it reports unreachable-host", 2, focused)
    client = run.local.shell("hostname").out.strip()
    run.check(
        "the unreachable-host refusal names the client",
        bool(client) and client in focused.text,
        f"client={client!r} output={focused.first()}",
    )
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
        f'timeout 20 script -qec "den host attach {run.cfg.remote} {project}" /dev/null </dev/null 2>&1',
        
    )
    text = re.sub(r"\x1b\[[0-9;?]*[a-zA-Z]", "", wrapped.out.replace("\r", ""))
    run.check(
        "the tab of the screen that lost it ends with the den ssh hint",
        "was opened on" in text and "den ssh" in text,
        next((line for line in text.splitlines() if line.strip()), "")[:120],
    )
    run.check(
        "the refused attach ends instead of hanging or retrying",
        wrapped.code != 124,
        f"exit {wrapped.code}: {wrapped.first()}",
    )
    run.host.shell(f"den kill --workspace --force '{project}' >/dev/null 2>&1 || true")
    run.local.den("kill", "--workspace", "--force", project)


def test_rmt_08_routed_open_and_tool(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    first = remote_dir(run, "routed")
    second = remote_dir(run, "routed2")
    third_dir = remote_dir(run, "routed3")
    project = run.open_remote_workspace(first, "--mode", "ssh", "--", "sh")
    run.check("a shell workspace is drawn here", bool(project), project or "no name")
    if not project:
        return
    time.sleep(6)

    def window_ids(machine) -> list[int]:
        return sorted(window["id"] for window in machine.screens_strict())

    here_before = window_ids(run.local)
    there_before = len(window_ids(run.host))
    tail = second.rsplit("/", 1)[-1]
    inner = f"{run.cfg.remote}/{project}"
    run.local.den("send", inner, f"den open ../{tail}\r")

    def routed_row(wanted: str) -> str:
        for row in run.local.den_list():
            if row.get("host") and row.get("name", "").endswith(wanted):
                return row["name"]
        return ""

    routed = run.local.wait(lambda: routed_row(tail), timeout=10)
    run.check(
        "an open from inside the remote session opened on this screen",
        bool(routed),
        routed or "the routed open drew nothing here",
    )
    here_after = window_ids(run.local)
    there_after = len(window_ids(run.host))
    run.check(
        "the request drew nothing on the host",
        there_after == there_before,
        f"host windows {there_before} -> {there_after}",
    )
    run.check(
        "the terminal open reused the exact window",
        here_after == here_before,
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

    third_tail = third_dir.rsplit("/", 1)[-1]
    third_before = window_ids(run.local)
    third_host_before = len(window_ids(run.host))
    run.local.den("send", inner, f"den open --screen ../{third_tail}\r")
    third = run.local.wait(lambda: routed_row(third_tail), timeout=10)
    run.check(
        "an explicit --screen open drew a workspace here",
        bool(third),
        third or "the explicit routed open drew nothing here",
    )
    third_after = window_ids(run.local)
    third_host_after = len(window_ids(run.host))
    run.check(
        "the explicit screen added exactly one window here and none on the host",
        len(third_after) == len(third_before) + 1
        and third_host_after == third_host_before,
        f"here {third_before} -> {third_after}, "
        f"host {third_host_before} -> {third_host_after}",
    )
    for name in (project, routed or "none", third or "none"):
        run.local.den("kill", "--workspace", "--force", name)
        run.host.shell(f"den kill --workspace --force '{name}' >/dev/null 2>&1 || true")


def test_rmt_11_session_host_without_a_compositor(run):
    if not run.cfg.headless:
        run.skip_mode("needs --headless USER@HOST (a server without a compositor)")
        return
    bare = run.cfg.headless_machine
    den_path = bare.shell(
        'if command -v den >/dev/null 2>&1; then command -v den; '
        'else printf %s "$HOME/.local/bin/den"; fi'
    ).out.strip()

    def den(*args: str):
        return bare.run([den_path, *args])

    def rows() -> list[dict]:
        listing = den("list", "-j")
        try:
            value = json.loads(listing.out)
        except json.JSONDecodeError:
            return []
        return value if isinstance(value, list) else []

    pong = den("ping", "--json")
    try:
        ping = json.loads(pong.out)
    except json.JSONDecodeError:
        ping = None
    run.check(
        "the session host reports no compositor",
        isinstance(ping, dict) and ping.get("compositor") is False,
        pong.first(),
    )
    home = bare.shell('printf %s "$HOME"').out.strip()
    digest = hashlib.sha256(run.cfg.stamp.encode()).hexdigest()[:8]
    directory = f"{home}/ws/headless-{digest}"
    bare.shell(f"mkdir -p {shlex.quote(directory)}")
    opened = den("open", directory, "--", "sh", "-c", "sleep 60")
    project = next(
        (session_name(line) for line in opened.text.splitlines() if session_name(line)),
        "",
    )
    run.check(
        "a local open on the headless host creates a detached workspace",
        opened.code == 0 and bool(project),
        opened.first(),
    )
    if not project:
        return
    listed = bare.wait(
        lambda: any(row.get("name") == project for row in rows()),
        timeout=15,
    )
    run.check("the headless workspace is listed", bool(listed), project)
    tabbed = den("tab", "lazygit", directory, "--", "sh", "-c", "sleep 60")
    tab = next(
        (session_name(line) for line in tabbed.text.splitlines() if session_name(line)),
        "",
    )
    run.check(
        "a local tab on the headless host creates a detached session",
        tabbed.code == 0 and bool(tab),
        tabbed.first(),
    )
    if tab:
        run.check(
            "the headless tab is listed",
            bool(
                bare.wait(
                    lambda: any(row.get("name") == tab for row in rows()),
                    timeout=15,
                )
            ),
            tab,
        )
    own = [row for row in rows() if row.get("name") in {project, tab}]
    run.check(
        "headless listings leave screen ownership unknown",
        len(own) == 2 and all("screen_alive" not in row for row in own),
        str(own)[:300],
    )
    for command, session in (("focus", project), ("attach", project), ("restore", project)):
        run.expect_code(
            f"the headless host refuses {command} without changes",
            2,
            den(command, session),
        )
    remaining = {row.get("name") for row in rows()}
    run.check(
        "the refused screen actions preserve the sessions",
        {project, tab}.issubset(remaining),
        str(sorted(remaining)),
    )
    den("kill", "--workspace", "--force", project)
    gone = bare.wait(
        lambda: not any(row.get("name") in {project, tab} for row in rows()),
        timeout=10,
    )
    run.check("the headless workspace kills cleanly", bool(gone), project)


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

    fingerprint = known_hosts_fingerprint(run.local, bare.hostname())
    run.check("this screen pinned the server's host key", bool(fingerprint), fingerprint or "no key")

    with force_copy_provisioning(run.local, bare):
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
        isinstance(ping, dict) and ping.get("protocol_version") == 2,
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
        bool(ping.get("arch")) and ping.get("protocol_min") == 2,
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
    run.check(
        "the host is gone from hosts.toml",
        address not in registered_hosts(hosts),
        hosts.strip() or "empty",
    )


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
    run.local.shell(f"ssh -o StrictHostKeyChecking=accept-new {address} true")
    fingerprint = known_hosts_fingerprint(run.local, hostname)
    if "yes" not in bare.shell(f"test -x {den} && echo yes || echo no").out:
        with force_copy_provisioning(run.local, bare):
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
    run.local.shell(f"ssh -o StrictHostKeyChecking=accept-new {address} true")
    fingerprint = known_hosts_fingerprint(run.local, hostname)
    if "yes" not in bare.shell(f"test -x {den} && echo yes || echo no").out:
        with force_copy_provisioning(run.local, bare):
            added = run.local.den("host", "add", address, "--fingerprint", fingerprint)
        run.check("the host was registered and provisioned", added.code == 0, added.text)

    resolved_den = bare.shell(
        'if command -v den >/dev/null 2>&1; then command -v den; '
        'else printf %s "$HOME/.local/bin/den"; fi'
    ).out.strip()
    if resolved_den != den:
        run.skip(
            f"host status resolves {resolved_den}, not managed {den}; "
            "the deletion probe needs an isolated remote PATH",
            gap=True,
        )
        return
    run.check(
        "host status resolves the managed den for the deletion probe",
        resolved_den == den,
        resolved_den,
    )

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

    with force_copy_provisioning(run.local, bare):
        updated = run.local.den("host", "update", address, "--fingerprint", fingerprint)
    run.check("den host update re-applies the install", updated.code == 0, updated.text[:400])
    fzf_present = bare.shell(
        'command -v fzf >/dev/null 2>&1 || [ -x "$HOME/.local/bin/fzf" ]'
    ).code == 0
    again = run.local.den("host", "status", address)
    structured = run.local.den("host", "status", address, "--json")
    try:
        status_json = json.loads(structured.out)
    except json.JSONDecodeError:
        status_json = {}
    if not isinstance(status_json, dict):
        status_json = {}
    items = {item.get("item"): item for item in status_json.get("items", [])}
    den_item = items.get("den", {})
    fzf_item = items.get("fzf", {})
    unexpected = [
        item.get("item")
        for name, item in items.items()
        if name != "fzf" and item.get("drift") is not None
    ]
    expected_drift = 0 if fzf_present else 1
    run.check(
        "the second status repairs den and isolates optional fzf drift",
        again.code == expected_drift
        and status_json.get("drift") == expected_drift
        and not unexpected
        and den_item.get("present") == "installed"
        and den_item.get("drift") is None
        and (fzf_item.get("drift") is None) == fzf_present
        and bare.shell(f"test -x {den} && echo yes || echo no").out.strip() == "yes",
        f"{again.text[:300]} {structured.text[:300]}",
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
    run.local.shell(f"ssh -o StrictHostKeyChecking=accept-new {address} true")
    fingerprint = known_hosts_fingerprint(run.local, hostname)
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
        with force_copy_provisioning(run.local, bare):
            added = run.local.den("host", "add", address, "--fingerprint", fingerprint)
        run.check("the host was registered and provisioned", added.code == 0, added.text)
    digits = re.sub(r"\D", "", run.cfg.stamp)
    directory = f"{home}/ws/attach-{digits}"
    created = bare.shell(
        f"mkdir -p {shlex.quote(directory)} && {den} open {shlex.quote(directory)} "
        "-- sh -c 'sleep 60'"
    )
    session = next(
        (session_name(line) for line in created.text.splitlines() if session_name(line)),
        "",
    )
    run.check(
        "the headless workspace was created for attach",
        created.code == 0 and bool(session),
        created.text[:300],
    )
    if not session:
        return
    pid = run.spawn_detached(f"script -qec 'den host attach {address} {session}' /dev/null")

    def attached() -> bool:
        listing = bare.shell(f"{den} list -j")
        try:
            rows = json.loads(listing.out)
        except json.JSONDecodeError:
            return False
        return isinstance(rows, list) and any(
            row.get("name") == session and row.get("viewed_from") is not None
            for row in rows
        )

    landed = run.local.wait(attached, timeout=20)
    run.stop_detached(pid)
    out = run.detached_output()
    run.check(
        "the attach reused the session on the server",
        landed,
        out[:300] or f"{session} has no viewer",
    )
    run.check(
        "the attach did not fail to exec zmx on the server",
        "could not attach" not in out and "No such file or directory" not in out,
        out[:300],
    )
    bare.shell(
        f"{den} kill --workspace --force {session} 2>/dev/null; "
        f"pkill -f 'zmx attac[h].*{session}' 2>/dev/null; "
        f"pkill -f 'den gat[e].*{session}' 2>/dev/null; true"
    )
    run.local.den("kill", "--force", f"{address}/{session}")
    run.close_screens()


def test_rmt_17_ssh_reuses_the_current_window(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    if not run.local.has("fzf"):
        run.skip("the ssh picker needs fzf", gap=True)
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
    def window_ids() -> list[int]:
        return sorted(window["id"] for window in run.local.screens())

    def wrapper_ids() -> list[int]:
        return sorted(attach_wrapper_pids(run, pick))

    def recovery_identity() -> bool:
        pids = wrapper_ids()
        expected = {
            f"DEN_REMOTE_HOST={run.cfg.remote}",
            f"DEN_REMOTE_SESSION={pick}",
        }
        return bool(pids) and all(
            expected.issubset(
                run.local.shell(
                    f"xargs -0 -n1 < /proc/{pid}/environ 2>/dev/null"
                ).out.splitlines()
            )
            for pid in pids
        )

    before = window_ids()
    picker_command = f"den ssh {run.cfg.remote}"
    picker_env = (
        f"GHOSTTY_SURFACE_ID={shlex.quote(surface)} "
        f"FZF_DEFAULT_OPTS={shlex.quote(f'--filter={display}')} "
    )
    pid = run.spawn_detached(
        f"{picker_env}script -qec {shlex.quote(picker_command)} /dev/null"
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
    attached = run.local.wait(lambda: bool(wrapper_ids()), timeout=10)
    time.sleep(1)
    first_windows = window_ids()
    first_wrappers = wrapper_ids()
    run.check(
        "the first picker kept the exact windows and one attach wrapper",
        bool(attached) and first_windows == before and len(first_wrappers) == 1,
        f"windows {before} -> {first_windows}; wrappers={first_wrappers}",
    )
    run.check(
        "the attach wrapper carries its recovery identity",
        recovery_identity(),
        f"wrappers={first_wrappers}",
    )
    second = run.local.shell(
        f"{picker_env}timeout 15 script -qec {shlex.quote(picker_command)} /dev/null "
        "</dev/null"
    )
    time.sleep(1)
    second_windows = window_ids()
    second_wrappers = wrapper_ids()
    run.check(
        "the second picker exited and reused the exact window and attach wrapper",
        second.code == 0
        and second_windows == first_windows == before
        and second_wrappers == first_wrappers
        and len(second_wrappers) == 1,
        f"exit={second.code}; windows {first_windows} -> {second_windows}; "
        f"wrappers {first_wrappers} -> {second_wrappers}; out={second.text[:160]}",
    )
    if run.cfg.restart:
        run.check("dend restarted for the direct attach", run.dend_restart())
        direct_command = f"den host attach {run.cfg.remote} {pick}"
        direct = run.local.shell(
            f"GHOSTTY_SURFACE_ID={shlex.quote(surface)} timeout 15 "
            f"script -qec {shlex.quote(direct_command)} /dev/null </dev/null"
        )
        time.sleep(1)
        direct_windows = window_ids()
        direct_wrappers = wrapper_ids()
        run.check(
            "the direct attach after a restart reused the exact window and wrapper",
            direct.code == 0
            and direct_windows == first_windows == before
            and direct_wrappers == first_wrappers
            and len(direct_wrappers) == 1,
            f"exit={direct.code}; windows {first_windows} -> {direct_windows}; "
            f"wrappers {first_wrappers} -> {direct_wrappers}; out={direct.text[:160]}",
        )
    else:
        run.skip_mode("the direct post-restart half needs --restart")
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
