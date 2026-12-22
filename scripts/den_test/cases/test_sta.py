from __future__ import annotations

import json


def test_sta_01_status_recording(run):
    root = run.workspace_dir("a")
    project = run.open_workspace(root)
    run.check(
        "the workspace is open and listed",
        bool(project)
        and run.wait_listed(project)
        and (run.cfg.headless_local or run.wait_shown(project)),
        project,
    )
    if not run.cfg.headless_local:
        run.wait_screen_id(project, timeout=30)
    if not project:
        return
    emitter = "while :; do printf '\\033]7501;state=working;app=demo;msg=hello\\007'; sleep 1; done"
    session = run.open_tab("stat", root, "sh", "-c", emitter)
    run.check("a status tab session exists", bool(session) and run.wait_listed(session), session or "no name")
    if not session:
        run.kill_workspace(project)
        return
    recorded = run.local.wait(
        lambda: "state=working" in run.local.den("status", session).text, timeout=30
    )
    run.check("OSC 7501 status is recorded", bool(recorded))
    as_json = run.local.den_json("status", "-j")
    run.check("status -j is an object", isinstance(as_json, dict), str(as_json)[:120])
    run.kill_workspace(project)


def test_sta_02_status_relay(run):
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST")
        return
    remote = run.host
    user = run.cfg.remote.split("@", 1)[0]
    directory = f"/home/{user}/ws/relay-{run.cfg.stamp}"
    remote.shell(f"mkdir -p '{directory}'")
    project = run.open_remote_workspace(directory)
    run.check("the workspace opened here", bool(project), project or "no name")
    if not project:
        return
    run.check(
        "the host has the workspace screen id",
        run.wait_host_screen_id(project),
        project,
    )
    emitter = "while :; do printf '\\033]7501;state=working;app=relay\\007'; sleep 2; done"
    tabbed = remote.shell(f"cd '{directory}' && den tab relay -- sh -c {json.dumps(emitter)}")
    run.check("the tab command succeeded on the host", tabbed.code == 0, tabbed.text[:200])
    tool = f"{project}:relay"
    run.check("the tab session is listed here", run.wait_listed(tool, timeout=20), tool)
    run.local.den("attach", f"{run.cfg.remote}/{tool}")
    relayed = run.local.wait(
        lambda: "state=working" in run.local.den("status", f"{run.cfg.remote}/{tool}").text,
        timeout=25,
    )
    run.check("the screen that draws it reads the status", bool(relayed))
    run.kill_workspace(project)
    remote.shell(f"den kill --workspace --force '{project}'")
