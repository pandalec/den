from __future__ import annotations


def slug(text: str) -> str:
    return "".join(
        ch if ch.isascii() and (ch.isalnum() or ch in "._-") else "_" for ch in text
    )


def test_tool_01_tool_basics(run):
    root = run.workspace_dir("a")
    project = run.open_workspace(root)
    run.check(
        "the workspace is open, listed and shown",
        bool(project) and run.wait_listed(project) and run.wait_shown(project),
        project,
    )
    run.wait_screen_id(project, timeout=30)
    if not project:
        return
    opened = run.local.den("tab", "shell", str(root))
    run.check("tab prints 'opened <session>'", opened.out.startswith("opened "), opened.first())
    name = opened.out.strip().removeprefix("opened ").strip()
    run.check("the tab session is listed", bool(name) and run.wait_listed(name), name)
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
        "the workspace is open, listed and shown",
        bool(project) and run.wait_listed(project) and run.wait_shown(project),
        project,
    )
    run.wait_screen_id(project, timeout=30)
    if not project:
        return
    mark = f"MARK-{run.cfg.stamp}"
    out = run.cfg.work("env") / "foo"
    run.check(
        "tab with --env answers",
        run.local.den(
            "tool", "envtool", str(root), "--env", f"FOO={mark}", "--",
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
    run.kill_workspace(project)
    run.close_screens()
