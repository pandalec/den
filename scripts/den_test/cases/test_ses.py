"""SES: listings, killing, input and the session kinds."""

from __future__ import annotations

import json


def test_ses_01_listings(run):
    project = run.open_workspace(run.workspace_dir("a"))
    run.check("open reported the session", bool(project), project or "no name")
    run.check("the workspace row is listed", run.wait_listed(project))
    listing = run.local.den_json("list", "-j")
    run.check("list -j is an array", isinstance(listing, list), str(listing)[:120])
    projects = run.local.den_json("list", "--kind", "workspace", "-j") or []
    run.check(
        "list --kind workspace filters",
        bool(projects) and all(row.get("kind") == "project" for row in projects),
        str(projects)[:160],
    )
    run.check("list --kind tab answers", run.local.den("list", "--kind", "tab").code == 0)
    unknown = run.local.den("list", "--host", "nosuchhost")
    run.check("list --host nosuchhost is empty", not unknown.out.strip(), unknown.first())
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
    run.kill_workspace(project)


def test_ses_04_session_kinds_and_gate(run):
    project = run.open_workspace(run.workspace_dir("d"))
    run.wait_listed(project)
    rows = {row.get("name"): row for row in run.local.den_list()}
    kinds = {name: row.get("kind") for name, row in rows.items() if name == project or name.startswith(project + ":")}
    run.check("the workspace row has a kind", bool(kinds), str(kinds)[:160])
    run.check(
        "the kinds are the documented ones",
        all(kind in {"project", "tool", "ssh"} for kind in kinds.values() if kind),
        str(kinds)[:160],
    )
    gate_name = f"gate-{run.cfg.stamp}"
    run.local.run(
        ["zmx", "run", gate_name, "den", "gate", "--", "sh", "-c", f"printf DEN-GATE-{run.cfg.stamp}"]
    )
    printed = run.local.wait(
        lambda: f"DEN-GATE-{run.cfg.stamp}"
        in run.local.run(["zmx", "history", gate_name, "--screen"]).out,
        timeout=15,
    )
    run.check(
        "a gated command runs without a client",
        bool(printed),
        run.local.run(["zmx", "history", gate_name, "--screen"]).out[:160],
    )
    run.local.run(["zmx", "kill", gate_name, "--force"])
    run.local.wait(lambda: not any(row.get("name") == gate_name for row in run.local.zmx()), timeout=10)
    run.kill_workspace(project)
