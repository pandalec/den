from __future__ import annotations

import json
import time

from cases.test_rmt import routed_session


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
    if not run.host.compositor():
        run.skip_mode("needs a compositor on the remote host")
        return
    remote = run.host
    user = run.cfg.remote.split("@", 1)[0]
    directory = f"/home/{user}/ws/relay-{run.cfg.stamp}"
    remote.shell(f"mkdir -p '{directory}'")

    def window_ids() -> list[int]:
        return sorted(window["id"] for window in run.local.screens_strict())

    client_baseline = window_ids()
    host_baseline = sorted(window["id"] for window in remote.screens_strict())
    project = run.open_remote_workspace(directory, "--", "sh")
    run.check("the workspace opened here", bool(project), project or "no name")
    if not project:
        return
    inner = routed_session(run, project)
    shown = run.wait_shown(project, timeout=30)
    time.sleep(1)
    host_windows = sorted(window["id"] for window in remote.screens_strict())
    initial_client = window_ids()
    run.check(
        "the initial open adds one client window and no host window",
        bool(inner)
        and bool(shown)
        and len(initial_client) == len(client_baseline) + 1
        and set(client_baseline).issubset(initial_client)
        and host_windows == host_baseline,
        f"routed={bool(inner)} shown={bool(shown)} client {client_baseline} -> {initial_client} "
        f"host {host_baseline} -> {host_windows}",
    )
    if not inner:
        run.kill_workspace(project)
        remote.shell(f"den kill --workspace --force '{project}' >/dev/null 2>&1 || true")
        return
    emitter = "while :; do printf '\\033]7501;state=working;app=relay\\007'; sleep 2; done"
    tabbed = run.local.den(
        "send", inner, f"cd '{directory}' && den tab relay -- sh -c {json.dumps(emitter)}\r"
    )
    run.check("the tab command succeeded on the host", tabbed.code == 0, tabbed.text[:200])
    tool = f"{project}:relay"
    listed = run.wait_listed(tool, timeout=20)
    shown_tab = run.wait_shown(tool, timeout=10)
    before_attach = window_ids()
    run.check(
        "the routed tab is live in the same client window before an explicit attach",
        listed and shown_tab and before_attach == initial_client,
        f"listed={listed} shown={shown_tab} client {initial_client} -> {before_attach}",
    )
    run.local.den("attach", f"{run.cfg.remote}/{tool}")
    relayed = run.local.wait(
        lambda: "state=working" in run.local.den("status", f"{run.cfg.remote}/{tool}").text,
        timeout=25,
    )
    run.check("the screen that draws it reads the status", bool(relayed))
    time.sleep(1)
    after_attach = window_ids()
    run.check(
        "the explicit attach adds exactly one client window",
        len(after_attach) == len(initial_client) + 1
        and set(initial_client).issubset(after_attach),
        f"client {initial_client} -> {after_attach}",
    )
    run.check(
        "the status tab and explicit attach drew nothing on the host",
        sorted(window["id"] for window in remote.screens_strict()) == host_baseline,
        f"host {host_baseline} -> {sorted(window['id'] for window in remote.screens_strict())}",
    )
    run.kill_workspace(project)
    remote.shell(f"den kill --workspace --force '{project}'")
