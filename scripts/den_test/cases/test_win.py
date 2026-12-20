from __future__ import annotations

import json
import time

from common import config_file


def write_config(text: str) -> None:
    path = config_file("den.toml")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


def first_output_name(run) -> str:
    proc = run.local.run(["niri", "msg", "--json", "outputs"])
    try:
        return next(iter(json.loads(proc.out)))
    except (json.JSONDecodeError, StopIteration):
        return ""


def test_win_01_focus_a_live_window(run):
    if not run.local.has("niri"):
        run.skip_mode("niri is not on PATH")
        return
    session = run.open_workspace(run.workspace_dir("a"))
    run.check(
        "the workspace is open, listed and shown",
        bool(session) and run.wait_listed(session) and run.wait_shown(session),
        session,
    )
    if not session:
        return
    before = run.local.screen_count()
    run.check("focus the workspace answers", run.local.den("focus", session).code == 0)
    after = run.local.screen_count()
    run.check("focus did not open a screen", after <= before, f"was {before}, now {after}")
    run.kill_workspace(session)


def test_win_02_attach_and_restore(run):
    session = run.open_workspace(run.workspace_dir("a"))
    run.check("the workspace is open", bool(session) and run.wait_listed(session), session)
    if not session:
        return
    run.check("a tab opens", run.local.den("tab", "shell", str(run.workspace_dir("a"))).code == 0)
    restored = run.local.den("restore", session)
    run.check("restore reports what it restored", restored.out.startswith("restored "), restored.first())
    run.check("attach answers", run.local.den("attach", session).code == 0)
    run.close_screens()
    run.kill_workspace(session)
    run.kill_workspace(session)


def test_win_03_titles_and_launcher(run):
    if not run.local.has("niri"):
        run.skip_mode("niri is not on PATH")
        return
    work = run.cfg.work("win03")
    launcher = work / "launcher"
    launcher.write_text(
        f'#!/bin/sh\nprintf "%s" "$*" > "{work}/launcher.out"\nsleep 8\n'
    )
    launcher.chmod(0o755)
    launch_dir = work / "proj"
    launch_dir.mkdir(parents=True, exist_ok=True)
    with run.config_saved():
        for mode in ("keep", "tab", "icon"):
            write_config(
                f'[tab_title]\nmode = "{mode}"\n'
                f'[launcher]\ncommand = ["{launcher}", "two"]\n'
            )
            run.check(f"config reload accepts mode={mode}", run.local.den("config", "reload").code == 0)
        write_config(
            f'[tab_title]\nmode = "icon"\n\n[launcher]\ncommand = ["{launcher}", "two words"]\n'
        )
        run.check(
            "config reload accepts an array launcher", run.local.den("config", "reload").code == 0
        )
        session = run.open_workspace(launch_dir)
        run.check("the workspace is open", bool(session) and run.wait_listed(session), session)
        out = work / "launcher.out"
        run.check(
            "the array launcher ran with one argument ('two words')",
            bool(run.local.wait(lambda: out.exists() and out.stat().st_size > 0, timeout=10))
            and out.read_text() == "two words",
            f"launcher got {out.read_text()!r}" if out.exists() else "no launcher.out",
        )
        run.kill_workspace(session)
        run.check("the workspace is gone", bool(run.local.wait(lambda: not run.session_names(session), timeout=10)))
        write_config(f'[launcher]\ncommand = "{launcher} three"\n')
        run.check(
            "config reload accepts a string launcher", run.local.den("config", "reload").code == 0
        )
        out.unlink(missing_ok=True)
        session = run.open_workspace(launch_dir)
        run.check("the workspace is open again", bool(session) and run.wait_listed(session), session)
        run.check(
            "the string launcher ran, split on whitespace",
            bool(run.local.wait(lambda: out.exists() and out.stat().st_size > 0, timeout=10))
            and out.read_text() == "three",
            f"launcher got {out.read_text()!r}" if out.exists() else "no launcher.out",
        )
        run.kill_workspace(session)


def test_win_04_takeover_and_claim(run):
    session = run.open_workspace(run.workspace_dir("a"))
    run.check(
        "the workspace is open, listed and shown",
        bool(session) and run.wait_listed(session) and run.wait_shown(session),
        session,
    )
    if not session:
        return
    if run.cfg.remote:
        listed = run.host.den_json("list", "-j")
        run.check(
            "the other PC answers den list -j with an array",
            isinstance(listed, list),
            repr(listed)[:80],
        )
    before = run.local.screen_count()
    claimed = run.local.den("claim", session)
    run.check("claim answers", claimed.code == 0, claimed.first())
    closed = run.local.wait(lambda: run.local.screen_count() < before, timeout=10)
    run.check(
        "the local screen closes",
        bool(closed),
        f"{before} -> {run.local.screen_count()}",
    )
    run.check("the sessions survive", run.wait_listed(session, timeout=10))
    run.kill_workspace(session)
    run.close_screens()


def test_win_05_focus_with_no_active_output(run):
    if not run.local.has("niri"):
        run.skip_mode("niri is not on PATH")
        return
    output = first_output_name(run)
    session = run.open_workspace(run.workspace_dir("a"))
    run.check("the workspace is open", bool(session) and run.wait_listed(session), session)
    if not session or not output:
        run.skip("no output name to switch off", gap=True)
        return
    run.local.run(["niri", "msg", "output", output, "off"])
    time.sleep(1.5)
    focused = run.local.run(["timeout", "25", "den", "focus", session])
    run.local.run(["niri", "msg", "output", output, "on"])
    time.sleep(1.5)
    run.check(
        "focus without an active output fails with exit 1, not a hang",
        focused.code == 1,
        f"exit {focused.code} after 25 s",
    )
    run.check(
        "the refusal is the focus-unverified message",
        "no focus event followed" in focused.text,
        focused.first(),
    )
    run.check(
        "focus with the output back on succeeds",
        run.local.den("focus", session).code == 0,
    )
    run.kill_workspace(session)


TOKEN_PREFIX = "den:"


def test_win_06_reopened_screen_shows_the_plain_title(run):
    if not run.local.has("niri"):
        run.skip_mode("niri is not on PATH")
        return
    with run.config_saved():
        write_config(
            '[tab_title]\nmode = "icon"\n[tab_title.icons]\neditor = "N"\n\n'
            '[[workspace.autostart]]\nname = "editor"\ncmd = ["sh", "-c", "sleep 300"]\n'
        )
        run.check(
            "config reload accepts an icon title and an autostart editor",
            run.local.den("config", "reload").code == 0,
        )
        before = {window["id"] for window in run.local.screens()}
        project = run.open_workspace(run.workspace_dir("a"))
        editor = f"{project}:editor" if project else ""
        run.check(
            "the autostart editor session exists",
            bool(project) and run.wait_listed(editor, timeout=15),
            editor or "no workspace",
        )
        if not editor or not run.is_listed(editor):
            return
        first = []

        def appeared() -> bool:
            for window in run.local.screens():
                if window["id"] not in before:
                    first.append(window.get("title") or "")
                    return True
            return False

        run.local.wait(appeared, timeout=15)
        run.check(
            "the open screen shows a plain title from its first frame",
            bool(first) and not first[0].startswith(TOKEN_PREFIX),
            first[0] if first else "no new screen",
        )
        previous = run.local.focused_title()
        seen = []

        def focused() -> bool:
            title = run.local.focused_title()
            if title and title not in seen:
                seen.append(title)
            return bool(title) and title != previous

        run.check("focus the editor tab answers", run.local.den("focus", editor).code == 0)
        run.local.wait(focused, timeout=10)
        title = run.local.focused_title()
        run.check(
            "icon mode puts the N in front of the tab title",
            title.startswith("N"),
            title or "no screen",
        )
        run.check(
            "every title read on the way is plain",
            all(not item.startswith(TOKEN_PREFIX) for item in seen),
            ", ".join(seen),
        )
        run.check("closing the focused screen answers", run.close_focused())
        run.check("closing the screen kept the session", run.wait_listed(editor, timeout=10))
        opened = {window["id"] for window in run.local.screens()}
        run.check("restore brings the tab back", run.local.den("restore", project).code == 0)
        redrawn = []

        def reappeared() -> bool:
            for window in run.local.screens():
                if window["id"] not in opened:
                    redrawn.append(window.get("title") or "")
                    return True
            return False

        run.local.wait(reappeared, timeout=15)
        again = []

        def refocused() -> bool:
            title = run.local.focused_title()
            if title and title not in again:
                again.append(title)
            return title.startswith("N")

        run.check("focus the editor tab again", run.local.den("focus", editor).code == 0)
        run.local.wait(refocused, timeout=10)
        title = run.local.focused_title()
        run.check(
            "the reopened screen shows a plain title from its first frame",
            bool(redrawn)
            and all(not item.startswith(TOKEN_PREFIX) for item in redrawn + again)
            and title.startswith("N"),
            ", ".join(redrawn + again) or "no screen",
        )
        before_count = run.local.screen_count()
        run.local.den("focus", editor)
        after_count = run.local.screen_count()
        run.check(
            "focus presents the screen instead of opening another",
            before_count == after_count,
            f"{before_count} -> {after_count}",
        )
        run.kill_workspace(project)
        run.close_screens()
