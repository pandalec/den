from __future__ import annotations

import json
import os
import time
from pathlib import Path

from common import ROOT


def config_path() -> Path:
    return Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config") / "den" / "den.toml"


def test_err_04_version_skew_and_malformed_input(run):
    if not run.local.has("socat"):
        run.skip("needs socat")
    else:
        runtime = run.local.prep()["XDG_RUNTIME_DIR"]
        run.local.run(
            ["socat", "-", f"UNIX-CONNECT:{runtime}/den.sock"], input="not json\n")
        run.check("the daemon survives a malformed request", run.local.den("daemon", "status").code == 0)
    project = run.open_workspace(run.workspace_dir("a"))
    run.check("the workspace is open", bool(project) and run.wait_listed(project), project)
    previous = ROOT / "target" / "prev" / "den"
    if not os.access(previous, os.X_OK):
        run.skip_mode("no previous release CLI kept aside")
        if project:
            run.kill_workspace(project)
        return
    listing = run.local.run([str(previous), "list"])
    run.check(
        "the previous CLI lists the sessions of this daemon",
        listing.code == 0 and ("project" in listing.text or "tool" in listing.text),
        listing.first(),
    )
    status = run.local.run([str(previous), "status", project])
    run.check(
        "the previous CLI survives a status request",
        status.code == 0
        or any(word in status.text.lower() for word in ("malformed", "protocol", "no status", "no session")),
        f"exit {status.code}: {status.first()}",
    )
    if project:
        run.kill_workspace(project)


def test_rob_01_many_sessions_and_churn(run):
    root = run.workspace_dir("a")
    project = run.open_workspace(root)
    run.check("the workspace is open", bool(project) and run.wait_listed(project), project)
    if not project:
        return
    opened = 0
    for index in range(1, 11):
        if run.local.den("tab", f"t{index}", str(root), "--", "sh", "-c", "sleep 60").code == 0:
            opened += 1
    run.check("10 tabs opened", opened >= 10, f"{opened} of 10")
    listed = run.local.wait(lambda: len(run.session_names(project)) >= 11, timeout=10)
    run.check("all sessions are listed", bool(listed), f"{len(run.session_names(project))} listed")
    run.kill_workspace(project)
    run.check("the workspace cleaned up", bool(run.local.wait(lambda: not run.session_names(project), timeout=10)))


def test_pnl_01_client_socket_operations(run):
    if not run.cfg.remote or not run.local.has("socat"):
        run.skip_mode("needs --remote USER@HOST and socat")
        return
    directory = f"/home/{run.cfg.remote.split('@')[0]}/ws/panel-{run.cfg.stamp}"
    run.host.shell(f"mkdir -p '{directory}'")
    project = run.open_remote_workspace(directory)
    run.check("the host's workspace is drawn here", bool(project), project or "no workspace")
    if not project:
        return
    def host_members() -> list[str]:
        return [
            row["name"].split("/", 1)[-1]
            for row in run.local.den_list()
            if row.get("host") == run.cfg.remote
            and row.get("name", "").endswith(f"panel-{run.cfg.stamp}")
        ]

    members = run.local.wait(host_members, timeout=15) or []
    run.check("the host's workspace reaches this listing", bool(members), "no row for the host's workspace")
    run.check("a client socket answers", bool(run.client_socket()), run.client_socket() or "none")
    if not run.client_socket():
        return
    before = run.local.screen_count()
    run.client_request(json.dumps({"op": "close", "project": project}))

    def drawn_tabs() -> list[dict]:
        return [
            row
            for row in run.local.den_list()
            if row.get("name", "").startswith(project + ":") and row.get("window_alive")
        ]

    taken_down = run.local.wait(lambda: not drawn_tabs(), timeout=10)
    drawn = drawn_tabs()
    run.check("close took the tabs down", bool(taken_down) and not drawn, f"{len(drawn)} drawn")
    reply = run.client_request(
        json.dumps({"op": "open-project", "project": project, "members": members[:2]})
    )
    reopened = run.local.wait(lambda: run.local.screen_count() > before, timeout=10)
    run.check(
        "open-project brought the members back",
        bool(reopened),
        f"{before} -> {run.local.screen_count()} members={members[:2]} reply={reply.strip()[:120]}",
    )
    first = members[0] if members else project
    run.client_request(json.dumps({"op": "ensure-tab", "project": project, "session": first}))
    time.sleep(3)
    once = run.local.screen_count()
    run.client_request(json.dumps({"op": "ensure-tab", "project": project, "session": first}))
    time.sleep(3)
    run.check(
        "ensure-tab twice added no second screen",
        run.local.screen_count() == once,
        f"{once} -> {run.local.screen_count()}",
    )
    run.check(
        "the sessions outlive the closed tabs",
        bool(run.session_names(project)),
        f"no rows for {project}",
    )
    run.local.den("kill", "--workspace", "--force", project)
    run.host.shell(f"den kill --workspace --force '{project}'")


def test_pnl_02_focus_tab_and_notify(run):
    if not run.cfg.remote or not run.local.has("socat"):
        run.skip_mode("needs --remote USER@HOST and socat")
        return
    directory = f"/home/{run.cfg.remote.split('@')[0]}/ws/panel2-{run.cfg.stamp}"
    run.host.shell(f"mkdir -p '{directory}'")
    project = run.open_remote_workspace(directory)
    run.check("the host's workspace is drawn here", bool(project), project or "no workspace")
    if not project:
        return
    run.check(
        "the host has the workspace screen id",
        run.wait_host_screen_id(project),
        project,
    )

    tab = run.host.den("tab", "probe", directory, "--", "sh", "-c", "sleep 300")
    run.check("a tab opens on the host", tab.code == 0, tab.text[:120])

    def host_tab() -> str:
        for row in run.local.den_list():
            if row.get("host") == run.cfg.remote and ":" in row.get("name", ""):
                return row["name"].split("/", 1)[-1]
        return ""

    session = run.local.wait(host_tab, timeout=15) or ""
    run.check("the host's tab reaches this listing", bool(session), "no tab row for the host")
    if not session or not run.client_socket():
        run.local.den("kill", "--workspace", "--force", project)
        run.host.shell(f"den kill --workspace --force '{project}' >/dev/null 2>&1 || true")
        return
    reply = run.client_request(json.dumps({"op": "focus-tab", "session": session}))
    run.check("focus-tab answers ok", '"ok"' in reply, reply.strip()[:120])
    unknown = run.client_request(json.dumps({"op": "focus-tab", "session": "nosuchsession"}))
    run.check(
        "focus-tab for an unknown session is not-found",
        '"not-found"' in unknown,
        unknown.strip()[:120],
    )
    notified = run.client_request(
        json.dumps({"op": "notify", "session": session, "body": "test"})
    )
    run.check("notify answers ok", '"ok"' in notified, notified.strip()[:120])
    empty = run.client_request(
        json.dumps({"op": "notify", "session": session, "body": ""})
    )
    run.check(
        "notify with an empty body is invalid-argument",
        '"invalid-argument"' in empty,
        empty.strip()[:120],
    )
    run.local.den("kill", "--workspace", "--force", project)
    run.host.shell(f"den kill --workspace --force '{project}' >/dev/null 2>&1 || true")


def test_cfg_02_config_reload_and_colours(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    path = config_path()
    saved = path.read_text() if path.exists() else None
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text('[tab_title]\nmode = "tab"\n')
        run.check("reload accepts a valid config", run.local.den("config", "reload").code == 0)
        path.write_text('[screen]\nbackend = "niri"\n')
        note = run.local.den("config", "reload")
        run.check("reload notes that screen.backend needs a restart", "note" in note.text.lower(), note.first())
        directory = f"/home/{run.cfg.remote.split('@')[0]}/ws/tint-{run.cfg.stamp}"
        run.host.shell(f"mkdir -p '{directory}'")
        member = run.open_remote_workspace(directory)
        run.check("the host's workspace is drawn here", bool(member), member or "no workspace")
        if not member:
            return
        path.write_text(f'[remote.colors]\n"{run.cfg.remote}" = "#112233"\n')
        run.check("reload accepts a per-host colour", run.local.den("config", "reload").code == 0)
        tinted = run.stream_until(
            f"den host attach {run.cfg.remote} {member}", "]11;#112233"
        )
        run.check("the tab of the host is tinted (OSC 11 #112233)", "]11;#112233" in tinted, tinted[:120])
        path.write_text('[tab_title]\nmode = "tab"\n')
        run.local.den("config", "reload")
        plain = run.stream_until(f"den host attach {run.cfg.remote} {member}", "]11")
        run.check("without the entry the tint is gone", "]11" in plain and "#112233" not in plain, plain[:120])
        run.local.den("kill", "--workspace", "--force", member)
        run.host.shell(f"den kill --workspace --force '{member}'")
    finally:
        if saved is None:
            path.unlink(missing_ok=True)
        else:
            path.write_text(saved)
        run.local.den("config", "reload")


def test_rob_02_budgets_and_viewers(run):
    if not run.cfg.remote or not run.local.has("socat"):
        run.skip_mode("needs --remote USER@HOST and socat")
        return
    directory = f"/home/{run.cfg.remote.split('@')[0]}/ws/budget-{run.cfg.stamp}"
    run.host.shell(f"mkdir -p '{directory}'")
    project = run.open_remote_workspace(directory)
    run.check("the host's workspace is drawn here", bool(project), project or "no name")
    if not project:
        return
    run.check(
        "the host has the workspace screen id",
        run.wait_host_screen_id(project),
        project,
    )
    for index in range(1, 8):
        run.host.shell(
            f"cd '{directory}' && den tab t{index} -- sh -c 'sleep 300' >/dev/null 2>&1 || true",
            
        )

    def rows() -> list[dict]:
        return [
            row
            for row in run.local.den_list()
            if row.get("host") and f"budget-{run.cfg.stamp}" in row.get("name", "")
        ]

    listed = run.local.wait(lambda: len(rows()) >= 8, timeout=10)
    run.check(
        "the host's tabs reach this listing",
        bool(listed),
        f"only {len(rows())} member(s) listed",
    )
    members = [row["name"].split("/", 1)[-1] for row in rows()][:8]
    socket = run.client_socket()
    run.check(
        "a client socket and members to spend the budget on exist",
        bool(socket) and bool(members),
        f"socket={socket or 'none'} members={len(members)}",
    )
    rounds = 60 // max(len(members), 1) + 3
    refused = 0
    for _ in range(rounds):
        reply = run.client_request(
            json.dumps({"op": "open-project", "project": project, "members": members})
        )
        if "too many" in reply.lower():
            refused += 1
    run.check(
        f"the budget refused {refused} of {rounds} requests of {len(members)} member(s)",
        refused >= 1,
        f"no refusal after {rounds} requests",
    )
    run.check(
        "the daemon is healthy after the burst",
        run.local.den("ping").code == 0 and isinstance(run.local.den_json("list", "-j"), list),
    )
    run.client_request(json.dumps({"op": "close", "project": project}))
    run.kill_workspace(project)
    run.host.shell(f"den kill --workspace --force '{project}' >/dev/null 2>&1 || true")
    run.close_screens()
