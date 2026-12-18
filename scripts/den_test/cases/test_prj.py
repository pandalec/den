"""PRJ: opening, focusing and the picker."""

from __future__ import annotations

import os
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
    run.check("dirs lists absolute paths", bool(lines) and lines[0].startswith("/"), dirs.first())
    as_json = run.local.den_json("dirs", "-j")
    run.check(
        "dirs -j is an object with dirs",
        isinstance(as_json, dict) and isinstance(as_json.get("dirs"), list),
        str(as_json)[:120],
    )
    run.check(
        "the JSON form answers the same set",
        isinstance(as_json, dict) and len(as_json.get("dirs", [])) == len(lines),
        f"{len(lines)} lines against {len((as_json or {}).get('dirs', []))} entries",
    )
    session = run.open_workspace(run.workspace_dir("a"))
    run.check("a session exists for the picker", bool(session) and run.wait_listed(session), session)
    if not session:
        return
    picked = run.local.shell(
        f'cd "$HOME" && FZF_DEFAULT_OPTS="--filter={session}" script -qec "den pick" '
        "/dev/null </dev/null",
        
    )
    run.check(
        "the picker chose the session and focused it",
        "focused" in picked.text.lower() or session.split("-", 1)[-1] in run.local.focused_title(),
        picked.first(),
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
                row.get("kind") == "tool" and row.get("name", "").endswith(":shell")
                for row in run.local.den_list()
            ),
            timeout=15,
        )
        run.check("the autostart tab session exists", bool(started))
        run.kill_workspace(session)
    finally:
        restore_config(saved)
        run.local.den("config", "reload")
