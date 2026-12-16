"""STA: what a tool session reports about itself."""

from __future__ import annotations

import json


def test_sta_01_status_recording(run):
    root = run.project_dir("a")
    project = run.open_project(root)
    run.check(
        "the project is open, listed and drawn",
        bool(project) and run.wait_listed(project) and run.wait_drawn(project),
        project,
    )
    run.wait_surface(project, timeout=30)
    if not project:
        return
    emitter = "while :; do printf '\\033]7501;state=working;app=demo;msg=hello\\007'; sleep 1; done"
    session = run.open_tool("stat", root, "sh", "-c", emitter)
    run.check("a status tool session exists", bool(session) and run.wait_listed(session), session or "no name")
    if not session:
        run.kill_project(project)
        return
    recorded = run.local.wait(
        lambda: "state=working" in run.local.den("status", session).text, timeout=30
    )
    run.check("OSC 7501 status is recorded", bool(recorded))
    as_json = run.local.den_json("status", "-j")
    run.check("status -j is an object", isinstance(as_json, dict), str(as_json)[:120])
    run.kill_project(project)


def test_sta_02_status_relay(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    remote = run.host
    user = run.cfg.remote.split("@", 1)[0]
    directory = f"/home/{user}/proj/relay-{run.cfg.stamp}"
    remote.shell(f"mkdir -p '{directory}'")
    project = run.open_remote_project(directory)
    run.check("the project opened here", bool(project), project or "no name")
    if not project:
        return
    emitter = "while :; do printf '\\033]7501;state=working;app=relay\\007'; sleep 2; done"
    remote.shell(f"cd '{directory}' && den tool relay -- sh -c {json.dumps(emitter)}")
    tool = f"{project}:relay"
    run.check("the tool session is listed here", run.wait_listed(tool, timeout=20), tool)
    run.local.den("attach", f"{run.cfg.remote}/{tool}")
    relayed = run.local.wait(
        lambda: "state=working" in run.local.den("status", f"{run.cfg.remote}/{tool}").text,
        timeout=25,
    )
    run.check("the screen that draws it reads the status", bool(relayed))
    run.kill_project(project)
    remote.shell(f"den kill --project --force '{project}'")
