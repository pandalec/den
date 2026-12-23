from __future__ import annotations

import hashlib
import shlex
import time


def test_ses_01_listings(run):
    project = run.open_workspace(run.workspace_dir("a"))
    run.check("open reported the session", bool(project), project or "no name")
    run.check("the workspace row is listed", run.wait_listed(project))
    listing = run.local.den_json("list", "-j")
    run.check("list -j is an array", isinstance(listing, list), str(listing)[:120])
    workspaces = run.local.den_json("list", "--kind", "workspace", "-j") or []
    run.check(
        "list --kind workspace filters",
        bool(workspaces) and all(row.get("kind") == "workspace" for row in workspaces),
        str(workspaces)[:160],
    )
    run.check("list --kind tab answers", run.local.den("list", "--kind", "tab").code == 0)
    for kind in ("project", "tool"):
        rejected = run.local.den("list", "--kind", kind)
        run.check(
            f"list --kind {kind} is rejected",
            rejected.code != 0,
            f"exit {rejected.code}: {rejected.first()}",
        )
    text = run.local.den("list")
    lines = [line for line in text.out.splitlines() if line.strip()]
    run.check(
        "den list prints the header row first",
        bool(lines) and lines[0].startswith("KIND") and "SCREEN" in lines[0],
        text.first(),
    )
    unknown = run.local.den("list", "--host", "nosuchhost")
    unknown_lines = [line for line in unknown.out.splitlines() if line.strip()]
    run.check(
        "list --host nosuchhost shows only the header row",
        unknown.code == 0 and len(unknown_lines) == 1 and unknown_lines[0].startswith("KIND"),
        unknown.first(),
    )
    run.step()
    run.kill_workspace(project)
    gone = run.local.wait(lambda: not run.is_listed(project), timeout=10)
    run.check("the workspace is gone after its own kill", gone)


def test_ses_02_kill_semantics(run):
    project = run.open_workspace(run.workspace_dir("b"))
    run.wait_listed(project)
    run.wait_screen_id(project, timeout=30)
    tool = run.open_tab("shell", run.workspace_dir("b"))
    run.check("a tab session exists", bool(tool), tool or "no name")
    if not tool:
        run.kill_workspace(project)
        return
    run.check("the tab session is listed here", run.wait_listed(tool))
    run.step()
    declined = run.local.shell(f"printf 'n\\n' | script -qec \"den kill {tool}\" /dev/null")
    run.check(
        "a declined kill leaves the session",
        run.is_listed(tool),
        declined.first(),
    )
    run.check(
        "kill --force ends it",
        run.wait_listed(tool) and run.local.den("kill", "--force", tool).code == 0,
    )
    run.check(
        "the session is gone after --force",
        run.local.wait(lambda: not run.is_listed(tool), timeout=8),
    )
    run.check(
        "kill --workspace takes the whole workspace",
        run.wait_listed(project)
        and run.local.den("kill", "--workspace", "--force", project).code == 0,
    )
    run.check(
        "no session of the workspace is left",
        run.local.wait(lambda: not run.session_names(project), timeout=8),
    )


def test_ses_03_input_and_capture(run):
    project = run.open_workspace(run.workspace_dir("c"))
    run.wait_listed(project)
    shell = run.open_tab("t", run.workspace_dir("c"), "sh")
    run.check("a shell tab session exists", bool(shell), shell or "no name")
    if not shell:
        run.kill_workspace(project)
        return
    run.wait_listed(shell)
    mark = f"DENMARK-{run.cfg.stamp}"
    run.local.den("send", shell, f"echo {mark}\r")
    seen = run.local.wait(
        lambda: mark in run.local.den("capture", shell).text, timeout=20
    )
    run.check("the sent text reached the session", bool(seen))
    run.check(
        "capture --visible shows the sent text",
        mark in run.local.den("capture", "--visible", shell).text,
    )
    html = run.local.shell(f"den capture --html {shell} | head -1")
    run.check("capture --html answers markup", html.out.strip().startswith("<"), html.first())
    env = run.local.den("env", shell, "DEN_LAUNCH")
    run.expect_code("env DEN_LAUNCH answers", 0, env)
    run.check("env DEN_LAUNCH returns a value", bool(env.out.strip()), env.first())
    missing = run.local.den("env", shell, "NOSUCHVAR")
    run.expect_code("env NOSUCHVAR exits 1", 1, missing)
    run.check("env NOSUCHVAR reports the miss", "not found" in missing.text, missing.first())
    if run.cfg.remote:
        directory = f"/home/{run.cfg.remote.split('@')[0]}/ws/env-{run.cfg.stamp}"
        run.host.shell(f"mkdir -p '{directory}'")
        remote_project = run.open_remote_workspace(directory)
        if remote_project:
            remote_env = run.local.den(
                "env", f"{run.cfg.remote}/{remote_project}", "DEN_WORKSPACE"
            )
            run.expect_code("env on a remote session is unsupported", 1, remote_env)
            run.local.den("kill", "--workspace", "--force", remote_project)
            run.host.shell(f"den kill --workspace --force '{remote_project}' >/dev/null 2>&1 || true")
    run.kill_workspace(project)


def test_ses_04_session_kinds_and_gate(run):
    root = run.workspace_dir("d")
    project = run.open_workspace(root)
    tab = run.open_tab("shell", root) if project else ""
    run.check(
        "the workspace and tab are listed",
        bool(project) and bool(tab) and run.wait_listed(project) and run.wait_listed(tab),
        f"{project} {tab}",
    )
    if not project or not tab:
        return
    rows = {row.get("name"): row for row in run.local.den_list()}
    kinds = {name: row.get("kind") for name, row in rows.items() if name == project or name.startswith(project + ":")}
    run.check("the workspace row has a kind", bool(kinds), str(kinds)[:160])
    run.check(
        "every row of the workspace carries a kind",
        bool(kinds) and all(kinds.values()),
        str(kinds)[:160],
    )
    run.check(
        "the kinds are the documented ones",
        kinds.get(project) == "workspace" and kinds.get(tab) == "tab",
        str(kinds)[:160],
    )
    workspace_labels = run.local.zmx_labels(project)
    tab_labels = run.local.zmx_labels(tab)
    labels = workspace_labels + tab_labels
    run.check(
        "den-written labels use only frozen vocabulary",
        "kind=workspace" in workspace_labels
        and "kind=tab" in tab_labels
        and any(label.startswith("workspace=") for label in tab_labels)
        and any(label.startswith("tab=") for label in tab_labels)
        and not any(
            label in {"kind=project", "kind=tool"}
            or label.startswith(("project=", "tool="))
            for label in labels
        ),
        " ".join(labels),
    )
    digest = hashlib.sha256(run.cfg.stamp.encode()).hexdigest()[:8]
    plain_name = f"plain-{digest}"
    plain = run.local.run(["zmx", "run", plain_name, "-d", "sh", "-c", "sleep 60"])
    run.check("the plain session starts", plain.code == 0, plain.first())
    run.check(
        "the plain session is other",
        bool(
            run.local.wait(
                lambda: any(
                    row.get("name") == plain_name and row.get("kind") == "other"
                    for row in run.local.den_list()
                ),
                timeout=10,
            )
        ),
        plain_name,
    )
    run.local.run(["zmx", "kill", plain_name, "--force"])
    gate_name = f"gate-{digest}"
    marker = run.cfg.work("gate") / "ran"
    mark = f"DEN-GATE-{run.cfg.stamp}"
    command = f"printf %s {shlex.quote(mark)} > {shlex.quote(str(marker))}; sleep 60"
    pid = ""
    try:
        launched = run.local.run(
            ["zmx", "run", gate_name, "-d", "den", "gate", "--", "sh", "-c", command]
        )
        run.check("the detached gate starts", launched.code == 0, launched.first())
        time.sleep(1)
        run.check("the gated command waits for a client", not marker.exists(), str(marker))
        pid = run.spawn_detached(
            f"script -qec {shlex.quote(f'zmx attach {gate_name}')} /dev/null"
        )
        printed = run.local.wait(
            lambda: marker.exists() and marker.read_text() == mark,
            timeout=15,
        )
        run.check("the gated command runs after a client attaches", bool(printed), str(marker))
    finally:
        run.stop_detached(pid)
        run.local.run(["zmx", "kill", gate_name, "--force"])
    gone = run.local.wait(
        lambda: not any(row.get("name") == gate_name for row in run.local.zmx()),
        timeout=10,
    )
    run.check("the gate session kills cleanly", bool(gone), gate_name)
    run.kill_workspace(project)


def test_ses_05_hand_kill_cascade(run):
    if not run.local.has("niri"):
        run.skip_mode("niri is not on PATH")
        return
    start_ids = {window["id"] for window in run.local.screens()}
    before = {row.get("name") or "" for row in run.local.zmx()}
    project = run.open_workspace(run.workspace_dir("handkill"))
    run.check("the workspace is open", bool(project) and run.wait_listed(project), project or "no name")
    if not project:
        return

    def drawn_session() -> str:
        created = {row.get("name") or "" for row in run.local.zmx()} - before
        for row in run.local.den_list():
            name = row.get("name") or ""
            if name in created and row.get("screen_alive") is True:
                return name
        return ""

    victim = run.local.wait(drawn_session, timeout=20)
    run.check("a created session is listed and drawn", bool(victim), victim or "none drawn")
    if not victim:
        run.kill_workspace(project)
        return
    drawn_ids = {window["id"] for window in run.local.screens()} - start_ids
    run.check("the open drew a screen", bool(drawn_ids), f"{len(drawn_ids)} new screens")
    killed = run.local.run(["zmx", "kill", victim, "--force"])
    run.check("the hand-kill in zmx bypassed den and answered", killed.code == 0, killed.first())
    gone = run.local.wait(
        lambda: not any(row.get("name") == victim for row in run.local.den_list()), timeout=10
    )
    run.check("den list no longer shows the session", bool(gone), victim)

    def journal_entries() -> list:
        dump = run.local.den_json("doctor", "--json")
        if not isinstance(dump, dict):
            return []
        entries = dump.get("journal")
        return entries if isinstance(entries, list) else []

    def ended() -> bool:
        return any(
            isinstance(entry, dict)
            and entry.get("type") == "session_ended"
            and entry.get("session") == victim
            for entry in journal_entries()
        )

    run.check(
        "the journal marks the session ended",
        bool(run.local.wait(ended, timeout=15)),
        victim,
    )

    def route_left() -> bool:
        entries = journal_entries()
        bound = [
            index
            for index, entry in enumerate(entries)
            if isinstance(entry, dict)
            and entry.get("type") == "route_bound"
            and entry.get("session") == victim
        ]
        dropped = [
            index
            for index, entry in enumerate(entries)
            if isinstance(entry, dict)
            and entry.get("type") == "route_dropped"
            and entry.get("session") == victim
        ]
        return any(not any(later > earlier for later in dropped) for earlier in bound)

    run.check("no route remains bound for the session", not route_left(), victim)
    screens_gone = run.local.wait(
        lambda: not ({window["id"] for window in run.local.screens()} & drawn_ids), timeout=15
    )
    run.check("no stale screen is left", bool(screens_gone), ", ".join(str(i) for i in drawn_ids))
    back = run.local.wait(lambda: run.local.screen_count() == len(start_ids), timeout=15)
    run.check(
        "the screen count is back to the pre-open baseline",
        bool(back),
        f"{run.local.screen_count()} against {len(start_ids)}",
    )
    run.kill_workspace(project)


def test_ses_06_tab_end_preserves_shared_screen(run):
    if not run.local.has("niri"):
        run.skip_mode("niri is not on PATH")
        return
    root = run.workspace_dir("shared")
    start_ids = {window["id"] for window in run.local.screens()}
    project = run.open_workspace(root)
    run.check("the workspace is open", bool(project) and run.wait_listed(project), project or "no name")
    if not project:
        return
    run.wait_screen_id(project, timeout=30)
    workspace_ids = {window["id"] for window in run.local.screens()} - start_ids
    run.check("the workspace drew one screen", len(workspace_ids) == 1, str(workspace_ids))

    quit_flag = root / "second-quits"
    first = run.open_tab("first", root, "sh", "-c", "sleep 60")
    second = run.open_tab(
        "second", root, "sh", "-c", f'while [ ! -f "{quit_flag}" ]; do sleep 0.2; done'
    )
    run.check("two tabs are created", bool(first and second), f"{first} {second}")
    if not first or not second:
        run.kill_workspace(project)
        return
    run.check("both tabs are listed", run.wait_listed(first) and run.wait_listed(second), f"{first} {second}")
    run.check("both tabs are drawn", run.wait_shown(first) and run.wait_shown(second), f"{first} {second}")
    tab_ids = {window["id"] for window in run.local.screens()} - start_ids
    run.check("the tabs share the workspace screen", tab_ids == workspace_ids, str(tab_ids))

    quit_flag.write_text("quit")
    gone = run.local.wait(lambda: not run.is_listed(second), timeout=20)
    run.check("the second tab closes itself", bool(gone), second)
    time.sleep(3)
    rows = {row.get("name"): row for row in run.local.den_list()}
    run.check("the first tab remains listed", first in rows, first)
    run.check(
        "the first tab keeps its screen",
        rows.get(first, {}).get("screen_alive") is True,
        str(rows.get(first, {})),
    )
    run.check("the workspace remains listed", project in rows, project)
    remaining_ids = {window["id"] for window in run.local.screens()}
    run.check("the shared screen remains open", workspace_ids.issubset(remaining_ids), str(remaining_ids))

    run.kill_workspace(project)
    run.close_screens()
