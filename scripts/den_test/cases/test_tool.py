"""TOOL: what a tool session is and what it inherits."""

from __future__ import annotations


def test_tool_01_tool_basics(run):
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
    opened = run.local.den("tool", "shell", str(root))
    run.check("tool prints 'opened <project>:shell'", opened.out.startswith("opened "), opened.first())
    name = opened.out.strip().removeprefix("opened ").strip()
    run.check("the tool session is listed", bool(name) and run.wait_listed(name), name)
    again = run.local.den("tool", "shell", str(root))
    run.check("a second tool open reports 'already open'", "already open" in again.text, again.first())
    run.check(
        "tool with argv answers",
        run.local.den("tool", "viewer", str(root), "--", "sh", "-c", "sleep 60").code == 0,
    )
    hostile = run.local.den("tool", "a; rm -rf /", str(root), "--", "sh", "-c", "sleep 30")
    run.check(
        "a hostile tool name is slugified",
        not any(ch in hostile.text.splitlines()[0] for ch in ";") if hostile.text else True,
        hostile.first(),
    )
    empty = run.local.den("tool", "", str(root), "--", "sh", "-c", "sleep 30")
    run.check("an empty tool name is rejected", "needs a name" in empty.text, empty.first())
    run.expect_code(
        "a tool in a missing directory is invalid",
        1,
        run.local.den("tool", "shell", "/nonexistent-dir"),
    )
    run.kill_project(project)
    run.close_tabs()


def test_tool_02_tool_environment(run):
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
    mark = f"MARK-{run.cfg.stamp}"
    out = run.cfg.work("env") / "foo"
    run.check(
        "tool with --env answers",
        run.local.den(
            "tool", "envtool", str(root), "--env", f"FOO={mark}", "--",
            "sh", "-c", f"echo $FOO >'{out}'; sleep 60",
        ).code
        == 0,
    )
    run.check(
        "--env reached the tool",
        bool(
            run.local.wait(
                lambda: out.exists() and mark in out.read_text(), timeout=10
            )
        ),
    )
    run.kill_project(project)
    run.close_tabs()
