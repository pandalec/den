from __future__ import annotations

import os
import shutil
from pathlib import Path


def config_path() -> Path:
    return Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config") / "den" / "den.toml"


def save_config() -> str | None:
    path = config_path()
    return path.read_text() if path.exists() else None


def write_config(text: str) -> None:
    path = config_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


def restore_config(saved: str | None) -> None:
    path = config_path()
    if saved is None:
        path.unlink(missing_ok=True)
    else:
        path.write_text(saved)


def test_prj_01_open_and_focus(run):
    root = run.workspace_dir("a")
    first = run.open_workspace(root)
    run.check("the first open created a session", bool(first) and run.wait_listed(first), first)
    before = len(run.session_names(first))
    run.check("opening again reuses it", run.open_workspace(root) == first)
    run.check("opening again adds no row", len(run.session_names(first)) == before)
    run.check("a third open keeps one session", run.open_workspace(root) == first and len(run.session_names(first)) == before)
    other = run.workspace_dir("b")
    marker = run.cfg.work("cmd") / "mark"
    proc = run.local.den(
        "open", str(other), "--", "sh", "-c", f"echo CMDMARK >'{marker}'; sleep 60")
    run.check("open with an explicit command answers", proc.code == 0, proc.first())
    run.check(
        "the given command ran",
        bool(
            run.local.wait(
                lambda: marker.exists() and "CMDMARK" in marker.read_text(), timeout=10
            )
        ),
    )
    run.kill_workspace(first)
    for row in run.local.den_list():
        if row.get("name", "").endswith("-b"):
            run.kill_workspace(row["name"])


def test_prj_02_dirs_and_picker(run):
    dirs = run.local.den("dirs")
    lines = [line for line in dirs.out.splitlines() if line.strip()]
    run.check(
        "dirs lists only absolute paths without duplicates",
        bool(lines)
        and all(line.startswith("/") for line in lines)
        and len(lines) == len(set(lines)),
        dirs.first(),
    )
    as_json = run.local.den_json("dirs", "-j")
    run.check(
        "dirs -j is an object with dirs",
        isinstance(as_json, dict) and isinstance(as_json.get("dirs"), list),
        str(as_json)[:120],
    )
    json_dirs = as_json.get("dirs", []) if isinstance(as_json, dict) else []
    run.check(
        "the JSON form answers the same set",
        isinstance(as_json, dict)
        and len(json_dirs) == len(lines)
        and set(json_dirs) == set(lines),
        f"{len(lines)} lines against {len(json_dirs)} entries",
    )
    session = run.open_workspace(run.workspace_dir("picker"))
    run.check("a session exists for the picker", bool(session) and run.wait_listed(session), session)
    if not session:
        return
    if not run.local.has("fzf"):
        run.skip("the picker needs fzf", gap=True)
        run.kill_workspace(session)
        return
    picked = run.local.shell(
        f'cd "$HOME" && FZF_DEFAULT_OPTS="--filter={session}" script -qec "den pick" '
        "/dev/null </dev/null",
        
    )
    focused = run.local.wait(lambda: run.local.focused_title() == "picker", timeout=10)
    run.check(
        "the picker chose the session and focused it",
        bool(focused),
        f"{picked.first()} title={run.local.focused_title()!r}",
    )
    run.kill_workspace(session)


def test_prj_03_autostart(run):
    saved = save_config()
    try:
        write_config('[[workspace.autostart]]\nname = "shell"\ncmd = ["sh", "-c", "sleep 120"]\n')
        run.check("config reload accepts autostart", run.local.den("config", "reload").code == 0)
        session = run.open_workspace(run.workspace_dir("a"))
        run.check("the workspace is open and listed", bool(session) and run.wait_listed(session), session)
        started = run.local.wait(
            lambda: any(
                row.get("kind") == "tab" and row.get("name", "").endswith(":shell")
                for row in run.local.den_list()
            ),
            timeout=15,
        )
        run.check("the autostart tab session exists", bool(started))
        run.kill_workspace(session)
    finally:
        restore_config(saved)
        run.local.den("config", "reload")


def test_prj_04_picker_without_fzf(run):
    if not run.cfg.headless_local:
        run.skip_mode("needs --headless-local with a controlled PATH")
        return
    project = run.open_workspace(run.workspace_dir("no-fzf"))
    run.check("a session exists for the picker", bool(project) and run.wait_listed(project), project)
    if not project:
        return
    bin_dir = run.cfg.work("no-fzf") / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    for program in ("den", "zmx", "bash", "sh"):
        source = shutil.which(program)
        if source:
            (bin_dir / program).symlink_to(source)
    picked = run.local.run(["den", "pick"], env={"PATH": str(bin_dir)})
    run.expect_code("den pick without fzf exits 1", 1, picked)
    run.check("the error names fzf", "fzf not installed" in picked.text, picked.first())
    run.check("the session survives the refused picker", run.is_listed(project))
    run.kill_workspace(project)


def test_prj_05_headless_detached_workspace(run):
    if not run.cfg.headless_local:
        run.skip_mode("needs --headless-local")
        return
    root = run.workspace_dir("detached")
    project = run.open_workspace(root)
    run.check("the headless open creates a workspace", bool(project) and run.wait_listed(project), project)
    if not project:
        return
    row = next((row for row in run.local.den_list() if row.get("name") == project), {})
    run.check(
        "the workspace is detached and claims no screen",
        row.get("attached") is False and "screen_alive" not in row,
        str(row),
    )
    labels = run.local.zmx_labels(project)
    run.check(
        "the detached workspace carries only frozen kind labels",
        "kind=workspace" in labels
        and not any(
            label in {"kind=project", "kind=tool"}
            or label.startswith(("project=", "tool="))
            for label in labels
        ),
        " ".join(labels),
    )
    identity = run.local.den_json("env", project, "DEN_WORKSPACE")
    run.check(
        "the detached workspace keeps its identity environment",
        isinstance(identity, dict) and identity.get("value") == project,
        str(identity),
    )
    kind = run.local.den_json("env", project, "DEN_KIND")
    run.check(
        "the detached workspace has frozen DEN_KIND",
        isinstance(kind, dict) and kind.get("value") == "workspace",
        str(kind),
    )
    run.expect_code(
        "DEN_PROJECT is absent from the detached workspace",
        1,
        run.local.den("env", project, "DEN_PROJECT"),
    )
    launched = run.local.den_json("env", project, "DEN_LAUNCH")
    run.check(
        "the detached process environment remains readable",
        isinstance(launched, dict) and bool(launched.get("value")),
        str(launched),
    )
    before = run.session_names(project)
    run.check("a repeated open reuses the workspace", run.open_workspace(root) == project)
    run.check("the repeated open adds no session", run.session_names(project) == before)
    for command in ("focus", "attach", "restore"):
        run.expect_code(
            f"headless {command} refuses cleanly",
            2,
            run.local.den(command, project),
        )
    run.check("the refused screen actions preserve the workspace", run.is_listed(project))
    run.kill_workspace(project)
