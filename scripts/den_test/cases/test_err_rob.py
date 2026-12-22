from __future__ import annotations

import json
import os
import time
from pathlib import Path

from common import ROOT
from cases.test_rmt import attach_wrapper_pids
import policy


def config_path() -> Path:
    return Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config") / "den" / "den.toml"


def wait_for_budget_expiry(deadline: float) -> None:
    remaining = deadline - time.monotonic()
    if remaining > 0:
        time.sleep(remaining)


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
    def window_ids() -> list[int]:
        return sorted(window["id"] for window in run.local.screens())

    baseline_windows = window_ids()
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
    before_windows = window_ids()
    run.check(
        "the initial open added exactly one window",
        len(before_windows) == len(baseline_windows) + 1,
        f"{baseline_windows} -> {before_windows}",
    )
    run.client_request(json.dumps({"op": "close", "project": project}))

    def drawn_tabs() -> list[dict]:
        return [
            row
            for row in run.local.den_list()
            if row.get("name", "").startswith(project + ":") and row.get("window_alive")
        ]

    taken_down = run.local.wait(lambda: not drawn_tabs(), timeout=10)
    drawn = drawn_tabs()
    closed = run.local.wait(lambda: window_ids() == baseline_windows, timeout=10)
    time.sleep(0.5)
    closed = bool(closed) and window_ids() == baseline_windows
    run.check(
        "close took the tabs down and restored the original windows",
        bool(taken_down) and not drawn and closed,
        f"{len(drawn)} drawn; {before_windows} -> {window_ids()} baseline={baseline_windows}",
    )
    reply = run.client_request(
        json.dumps({"op": "open-project", "project": project, "members": members[:2]})
    )
    reopened = run.local.wait(
        lambda: len(window_ids()) == len(baseline_windows) + 1,
        timeout=10,
    )
    run.check(
        "open-project brought the members back in exactly one window",
        bool(reopened),
        f"{baseline_windows} -> {window_ids()} members={members[:2]} reply={reply.strip()[:120]}",
    )
    first = members[0] if members else project
    run.client_request(json.dumps({"op": "ensure-tab", "project": project, "session": first}))
    time.sleep(3)
    once = window_ids()
    run.client_request(json.dumps({"op": "ensure-tab", "project": project, "session": first}))
    time.sleep(3)
    run.check(
        "ensure-tab twice added no second screen",
        window_ids() == once,
        f"{once} -> {window_ids()}",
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
        before = run.local.screen_count()
        closed = run.close_screens()
        drained = run.local.wait(lambda: not attach_wrapper_pids(run, member), timeout=5)
        host_alive = run.host.wait(
            lambda: any(
                row.get("name") == member
                for row in (run.host.den_json("list", "-j") or [])
            ),
            timeout=5,
        )
        run.check(
            "the initial screen closes without killing the host session",
            closed >= 1
            and run.local.screen_count() < before
            and drained
            and host_alive,
            f"closed={closed} screens={before}->{run.local.screen_count()} "
            f"drained={drained} host_alive={host_alive}",
        )
        tinted = run.local.shell(
            f"script -qec 'timeout 7 den host attach {run.cfg.remote} {member}' /dev/null </dev/null"
        )
        run.check(
            "the tab of the host is tinted (OSC 11 #112233)",
            tinted.code == 124 and "]11;#112233" in tinted.text,
            f"exit={tinted.code} out={tinted.text[:120]}",
        )
        drained = run.local.wait(lambda: not attach_wrapper_pids(run, member), timeout=5)
        run.check("the tinted attach leaves no wrapper", drained, "attach wrapper is still alive")
        path.write_text('[tab_title]\nmode = "tab"\n')
        run.local.den("config", "reload")
        plain = run.local.shell(
            f"script -qec 'timeout 7 den host attach {run.cfg.remote} {member}' /dev/null </dev/null"
        )
        run.check(
            "without the entry the tint is gone",
            plain.code == 124 and "]11;" not in plain.text and "#112233" not in plain.text,
            f"exit={plain.code} out={plain.text[:120]}",
        )
        drained = run.local.wait(lambda: not attach_wrapper_pids(run, member), timeout=5)
        run.check("the plain attach leaves no wrapper", drained, "attach wrapper is still alive")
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
    baseline = run.local.screen_count()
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

    def request() -> str:
        return run.client_request(
            json.dumps({"op": "open-project", "project": project, "members": members})
        )

    def wrappers() -> dict[str, list[int]]:
        return {member: sorted(attach_wrapper_pids(run, member)) for member in members}

    def wrapper_counts() -> dict[str, int]:
        return {member: len(pids) for member, pids in wrappers().items()}

    rounds = 60 // max(len(members), 1) + 3
    first_reply = request()
    settled = run.local.wait(
        lambda: all(attach_wrapper_pids(run, member) for member in members),
        timeout=20,
    )
    first_wrappers = wrappers()
    first_windows = run.local.screen_count()
    run.check(
        "the first open draws every member once in one window",
        settled
        and all(len(pids) == 1 for pids in first_wrappers.values())
        and first_windows == baseline + 1,
        f"windows {baseline} -> {first_windows}; wrappers={first_wrappers}; "
        f"reply={first_reply.strip()[:120]}",
    )
    before_windows = sorted(window["id"] for window in run.local.screens())
    before_wrapper_counts = wrapper_counts()
    refused = 1 if "too many" in first_reply.lower() else 0
    for _ in range(rounds - 1):
        reply = request()
        if "too many" in reply.lower():
            refused += 1
    budget_deadline = time.monotonic() + policy.BUDGET_QUIET_SECONDS
    run.check(
        f"the budget refused {refused} of {rounds} requests of {len(members)} member(s)",
        refused >= 1,
        f"no refusal after {rounds} requests",
    )
    time.sleep(2)
    settled_after = run.local.wait(
        lambda: all(count == 1 for count in wrapper_counts().values()),
        timeout=10,
    )
    after_windows = sorted(window["id"] for window in run.local.screens())
    after_wrapper_counts = wrapper_counts()
    run.check(
        "repeated opens add no window or attach wrapper",
        settled_after
        and before_windows == after_windows
        and before_wrapper_counts == after_wrapper_counts
        and all(count == 1 for count in after_wrapper_counts.values()),
        f"windows {before_windows} -> {after_windows}; "
        f"wrapper counts {before_wrapper_counts} -> {after_wrapper_counts}",
    )
    run.check(
        "the daemon is healthy after the burst",
        run.local.den("ping").code == 0 and isinstance(run.local.den_json("list", "-j"), list),
    )
    run.client_request(json.dumps({"op": "close", "project": project}))
    run.kill_workspace(project)
    run.host.shell(f"den kill --workspace --force '{project}' >/dev/null 2>&1 || true")
    run.close_screens()
    wait_for_budget_expiry(budget_deadline)
