from __future__ import annotations

import json
import shlex

from cases.test_prj import restore_config, save_config, write_config


def slug(text: str) -> str:
    return "".join(
        ch if ch.isascii() and (ch.isalnum() or ch in "._-") else "_" for ch in text
    )


def test_tool_01_tool_basics(run):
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
    opened = run.local.den("tab", "shell", str(root))
    run.check("tab prints 'opened <session>'", opened.out.startswith("opened "), opened.first())
    name = opened.out.strip().removeprefix("opened ").strip()
    run.check("the tab session is listed", bool(name) and run.wait_listed(name), name)
    labels = run.local.zmx_labels(name)
    run.check(
        "the tab carries only frozen identity labels",
        "kind=tab" in labels
        and any(label.startswith("workspace=") for label in labels)
        and any(label.startswith("tab=") for label in labels)
        and not any(
            label in {"kind=project", "kind=tool"}
            or label.startswith(("project=", "tool="))
            for label in labels
        ),
        " ".join(labels),
    )
    again = run.local.den("tab", "shell", str(root))
    run.check("a second tab open reports 'already open'", "already open" in again.text, again.first())
    run.check(
        "tab with argv answers",
        run.local.den("tab", "viewer", str(root), "--", "sh", "-c", "sleep 60").code == 0,
    )
    hostile = run.local.den("tab", "a; rm -rf /", str(root), "--", "sh", "-c", "sleep 30")
    slugged = f"{project}:{slug('a; rm -rf /')}"
    run.check(
        "a hostile tab name is slugified",
        hostile.code == 0 and f"opened {slugged}" in hostile.text,
        hostile.first(),
    )
    run.check(
        "the session exists under its sanitized name",
        run.wait_listed(slugged, timeout=15),
        slugged,
    )
    empty = run.local.den("tab", "", str(root), "--", "sh", "-c", "sleep 30")
    run.check("an empty tab name is rejected", "needs a name" in empty.text, empty.first())
    run.expect_code(
        "a tab in a missing directory is invalid",
        1,
        run.local.den("tab", "shell", "/nonexistent-dir"),
    )
    run.kill_workspace(project)
    run.close_screens()


def test_tool_02_tool_environment(run):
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
    mark = f"MARK-{run.cfg.stamp}"
    out = run.cfg.work("env") / "foo"
    run.check(
        "tab with --env answers",
        run.local.den(
            "tab", "envtool", str(root), "--env", f"FOO={mark}", "--",
            "sh", "-c", f"echo $FOO >'{out}'; sleep 60",
        ).code
        == 0,
    )
    run.check(
        "--env reached the tab",
        bool(
            run.local.wait(
                lambda: out.exists() and mark in out.read_text(), timeout=10
            )
        ),
    )
    tab = f"{project}:envtool"
    workspace = run.local.den_json("env", tab, "DEN_WORKSPACE")
    kind = run.local.den_json("env", tab, "DEN_KIND")
    run.check(
        "the tab carries frozen identity environment",
        isinstance(workspace, dict)
        and workspace.get("value") == project
        and isinstance(kind, dict)
        and kind.get("value") == "tab",
        f"{workspace} {kind}",
    )
    run.expect_code(
        "DEN_PROJECT is not emitted",
        1,
        run.local.den("env", tab, "DEN_PROJECT"),
    )
    legacy = run.local.shell(
        f"DEN_WORKSPACE= DEN_PROJECT={shlex.quote('missing-' + run.cfg.stamp)} "
        f"den tab legacy {shlex.quote(str(root))} -- sh -c 'sleep 60'"
    )
    run.check(
        "DEN_PROJECT does not select a workspace",
        legacy.code == 0
        and f"opened {project}:legacy" in legacy.text
        and run.wait_listed(f"{project}:legacy"),
        legacy.first(),
    )
    run.kill_workspace(project)
    run.close_screens()


def test_tool_03_headless_detached_tabs(run):
    if not run.cfg.headless_local:
        run.skip_mode("needs --headless-local")
        return
    root = run.workspace_dir("detached")
    project = run.open_workspace(root)
    run.check("the workspace is open", bool(project) and run.wait_listed(project), project)
    if not project:
        return
    tab = run.open_tab("detached", root, "sh", "-c", "sleep 60")
    run.check("the detached tab is listed", bool(tab) and run.wait_listed(tab), tab)
    if not tab:
        run.kill_workspace(project)
        return
    row = next((row for row in run.local.den_list() if row.get("name") == tab), {})
    run.check(
        "the tab has no client and no claimed screen",
        row.get("attached") is False and "screen_alive" not in row,
        str(row),
    )
    again = run.local.den("tab", "detached", str(root), "--", "sh", "-c", "sleep 60")
    run.check("a repeated tab open reuses the session", "already open" in again.text, again.first())
    run.check(
        "the repeated open adds no session",
        run.session_names(project).count(tab) == 1,
        str(run.session_names(project)),
    )
    for command, session in (("focus", tab), ("attach", tab), ("restore", project)):
        run.expect_code(
            f"headless {command} refuses cleanly",
            2,
            run.local.den(command, session),
        )
    run.check("the refused screen actions preserve the tab", run.is_listed(tab), tab)
    run.kill_workspace(project)


def test_tool_04_derived_and_configured_tool_presence(run):
    if not run.cfg.headless_local:
        run.skip_mode("needs --headless-local")
        return
    root = run.workspace_dir("tools")
    project = run.open_workspace(root)
    run.check("the workspace is open", bool(project) and run.wait_listed(project), project)
    if not project:
        return
    missing = run.local.den("tab", "missing-tool", str(root))
    run.expect_code("a derived tab needs its program", 1, missing)
    run.check(
        "the missing program creates no session",
        not run.is_listed(f"{project}:missing-tool"),
        missing.first(),
    )
    marker = run.cfg.work("tools") / "marker"
    tool = root / "custom-tool"
    tool.write_text(
        "#!/bin/sh\n"
        f"printf '%s' {shlex.quote('TOOL-RAN')} > {shlex.quote(str(marker))}\n"
        "sleep 60\n"
    )
    tool.chmod(0o755)
    opened = run.local.den("tab", "./custom-tool", str(root))
    session = f"{project}:{slug('./custom-tool')}"
    run.check(
        "a derived tab resolves its program against the workspace",
        opened.code == 0 and session in opened.text,
        opened.first(),
    )
    ran = run.local.wait(
        lambda: marker.exists() and marker.read_text() == "TOOL-RAN",
        timeout=10,
    )
    run.check("the derived tool ran", bool(ran) and run.wait_listed(session), session)
    saved = save_config()
    try:
        configured_marker = run.cfg.work("tools") / "configured-marker"
        configured_program = root / "configured-program"
        configured_program.write_text(
            "#!/bin/sh\n"
            f"printf '%s' CONFIGURED-RAN > {shlex.quote(str(configured_marker))}\n"
            "sleep 60\n"
        )
        configured_program.chmod(0o755)
        write_config(
            '[[tools]]\nname = "configured-only"\n'
            f"cmd = [{json.dumps(str(configured_program))}]\n"
        )
        run.check(
            "config reload accepts a configured tool",
            run.local.den("config", "reload").code == 0,
        )
        listed = run.local.den("tools")
        run.check(
            "den tools lists the configured name",
            listed.code == 0 and listed.out.splitlines() == ["configured-only"],
            listed.first(),
        )
        run.check(
            "den tools --json returns the configured names",
            run.local.den_json("tools", "--json") == ["configured-only"],
        )
        configured = run.local.den("tab", "configured-only", str(root))
        configured_session = f"{project}:configured-only"
        run.check(
            "a configured tool opens by name",
            configured.code == 0 and configured_session in configured.text,
            configured.first(),
        )
        configured_ran = run.local.wait(
            lambda: configured_marker.exists()
            and configured_marker.read_text() == "CONFIGURED-RAN",
            timeout=10,
        )
        run.check(
            "the configured command ran and the tab is listed",
            bool(configured_ran) and run.wait_listed(configured_session),
            configured_session,
        )
    finally:
        restore_config(saved)
        run.local.den("config", "reload")
    run.kill_workspace(project)
