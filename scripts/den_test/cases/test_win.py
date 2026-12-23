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

    def window_ids() -> set[int]:
        return {window["id"] for window in run.local.screens_strict()}

    def focused_id() -> int | None:
        return next(
            (window["id"] for window in run.local.screens_strict() if window.get("is_focused")),
            None,
        )

    baseline = window_ids()
    session = run.open_workspace(run.workspace_dir("win01"))
    opened = window_ids() - baseline
    run.check(
        "the workspace is open, listed and shown on exactly one new screen",
        bool(session)
        and run.wait_listed(session)
        and run.wait_shown(session)
        and len(opened) == 1,
        f"{session} windows={sorted(opened)}",
    )
    if not session or not opened or not baseline:
        return
    other = min(baseline)
    run.local.run(["niri", "msg", "action", "focus-window", "--id", str(other)])
    run.check(
        "another screen is focused before the request",
        bool(run.local.wait(lambda: focused_id() == other, timeout=10)),
        f"focused={focused_id()} wanted={other}",
    )
    before = window_ids()
    focused = run.local.den("focus", session)
    landed = run.local.wait(lambda: focused_id() in opened, timeout=10)
    after = window_ids()
    run.check(
        "focus answers, presents the existing screen and adds no screen",
        focused.code == 0
        and focused.out.strip() == f"focused {session}"
        and bool(landed)
        and after == before,
        f"{focused.first()} focused={focused_id()} windows={sorted(before)}->{sorted(after)}",
    )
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

    def focused_title() -> str:
        return next(
            (
                window.get("title") or ""
                for window in run.local.screens_strict()
                if window.get("is_focused")
            ),
            "",
        )

    work = run.cfg.work("win03")
    launcher = work / "launcher"
    launcher.write_text(
        f'#!/bin/sh\nprintf "%s" "$*" > "{work}/launcher.out"\n'
        f'printf "launcher-argv=%s\\n" "$*"\nsleep 8\n'
    )
    launcher.chmod(0o755)
    launch_dir = work / "proj"
    launch_dir.mkdir(parents=True, exist_ok=True)
    with run.config_saved():
        for mode in ("keep", "tab", "icon"):
            write_config(
                f'[tab_title]\nmode = "{mode}"\n'
                f'[tab_title.icons]\ntitleprobe = "N"\n\n'
                f'[launcher]\ncommand = ["sh", "-c", "sleep 60"]\n'
            )
            run.check(f"config reload accepts mode={mode}", run.local.den("config", "reload").code == 0)
            session = run.open_workspace(launch_dir)
            tab = f"{session}:titleprobe"
            opened = run.local.den(
                "tab", "titleprobe", str(launch_dir), "--", "sh", "-c", "sleep 60"
            )
            run.check(
                f"mode {mode} opens a unique tab on a shown workspace",
                bool(session)
                and run.wait_listed(session)
                and run.wait_shown(session)
                and opened.code == 0
                and run.wait_listed(tab),
                f"{session} {opened.first()}",
            )
            focused = run.local.den("focus", tab)
            if mode == "keep":
                title_ok = lambda title: title != "titleprobe" and title.split() != ["N", "titleprobe"]
                label = "keep mode does not pin the unique tab name"
            elif mode == "tab":
                title_ok = lambda title: title == "titleprobe"
                label = "tab mode gives the exact focused tab title"
            else:
                title_ok = lambda title: title.split() == ["N", "titleprobe"]
                label = "icon mode gives the configured prefix and focused tab title"
            landed = run.local.wait(lambda: title_ok(focused_title()), timeout=10)
            title = focused_title()
            run.check(
                label,
                focused.code == 0
                and focused.out.strip() == f"focused {tab}"
                and bool(landed),
                f"{focused.first()} title={title!r}",
            )
            run.kill_workspace(session)
            run.check(
                f"mode {mode} workspace is gone before the next mode",
                bool(run.local.wait(lambda: not run.session_names(session), timeout=10)),
            )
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
    before = {window["id"] for window in run.local.screens_strict()}
    claimed = run.local.den("claim", session)
    run.check("claim answers", claimed.code == 0, claimed.first())

    def remaining() -> set[int]:
        return {window["id"] for window in run.local.screens_strict()}

    closed = run.local.wait(lambda: len(before - remaining()) == 1, timeout=10)
    after = remaining()
    run.check(
        "exactly the claimed local screen closes",
        bool(closed) and len(after) == len(before) - 1,
        f"{sorted(before)} -> {sorted(after)}",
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
        before = {window["id"] for window in run.local.screens_strict()}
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
            for window in run.local.screens_strict():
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
        opened = {window["id"] for window in run.local.screens_strict()}
        run.check("restore brings the tab back", run.local.den("restore", project).code == 0)
        redrawn = []

        def reappeared() -> bool:
            for window in run.local.screens_strict():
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
        before_count = len(run.local.screens_strict())
        run.local.den("focus", editor)
        after_count = len(run.local.screens_strict())
        run.check(
            "focus presents the screen instead of opening another",
            before_count == after_count,
            f"{before_count} -> {after_count}",
        )
        run.kill_workspace(project)
        run.close_screens()
