from __future__ import annotations

import json
import struct
import time
import zlib
from pathlib import Path

from common import config_file


def parse_events(text: str) -> tuple[list[dict], list[str]]:
    lines = [line for line in text.splitlines() if line.strip()]
    if text and not text.endswith("\n") and lines:
        lines = lines[:-1]
    events = []
    bad = []
    for line in lines:
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            bad.append(line)
            continue
        if (
            not isinstance(event, dict)
            or not isinstance(event.get("seq"), int)
            or not isinstance(event.get("type"), str)
        ):
            bad.append(line)
            continue
        events.append(event)
    return events, bad


def test_evt_01_event_stream(run):
    project = run.open_workspace(run.workspace_dir("a"))
    run.check("the workspace is open", bool(project), project or "no name")
    text = run.stream_until("den events -j", project, span=15)
    events, bad = parse_events(text)
    run.check(
        "events emits NDJSON with seq and type on every line",
        bool(events) and not bad,
        (bad or text.splitlines() or ["no line"])[0][:160],
    )
    run.check(
        "the open is visible as an event",
        any(
            event.get("session") == project
            and event.get("type") in {"window-opened", "session-updated"}
            for event in events
        ),
        project,
    )
    mark = max(event["seq"] for event in events)
    other = run.open_workspace(run.workspace_dir("b"))
    run.check("a second workspace is open", bool(other), other or "no name")
    replay = run.stream_until(f"den events -j --since {mark}", other, span=15)
    later, bad_later = parse_events(replay)
    run.check(
        "events --since replays only later events",
        bool(later) and not bad_later and all(event["seq"] > mark for event in later),
        f"since {mark}: {(replay.splitlines() or ['no line'])[0][:160]}",
    )
    run.check(
        "the replay reaches the later open",
        any(event.get("session") == other for event in later),
        other,
    )
    human = run.stream_until("den events", other, span=15)
    human_lines = [line for line in human.splitlines() if line.strip()]
    json_lines = 0
    for line in human_lines:
        try:
            json.loads(line)
            json_lines += 1
        except json.JSONDecodeError:
            pass
    run.check(
        "the human form prints readable text, not JSON",
        bool(human_lines) and json_lines == 0,
        (human_lines or ["no line"])[0][:160],
    )
    run.check(
        "the human form lines carry a sequence number and an event kind",
        bool(human_lines) and all(line.split()[0].isdigit() for line in human_lines),
        (human_lines or ["no line"])[0][:160],
    )
    run.kill_workspace(project)
    run.kill_workspace(other)


def test_cfg_01_config_validation(run):
    work = run.cfg.work("config")
    run.check("the default config checks", run.local.den("config", "check").code == 0)
    cases = {
        "unknown key is rejected": '[launcher]\ncomand = "nvim"\n',
        "unknown backend is rejected": '[wm]\nbackend = "sway"\n',
        "unknown terminal backend is rejected": '[terminal]\nbackend = "unknown"\n',
        "unknown title mode is rejected": '[tab_title]\nmode = "banner"\n',
        "invalid colour is rejected": '[remote.colors]\n"box" = "red"\n',
    }
    for index, (label, text) in enumerate(cases.items()):
        path = work / f"bad{index}.toml"
        path.write_text(text)
        run.expect_code(label, 1, run.local.den("config", "check", str(path)))


def write_png(path: Path, extra: bytes) -> None:
    def chunk(kind: bytes, data: bytes) -> bytes:
        return (
            struct.pack(">I", len(data))
            + kind
            + data
            + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
        )

    header = struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0)
    body = zlib.compress(b"\x00\x11\x22\x33")
    path.write_bytes(
        b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", body) + chunk(b"IEND", b"") + extra
    )


def test_cfg_03_config_option_behaviors(run):
    if run.local.has("niri"):
        with run.config_saved():
            for mode in ("tab", "keep"):
                config_file("den.toml").write_text(
                    f'[tab_title]\nmode = "{mode}"\n\n'
                    '[[workspace.autostart]]\nname = "zzqtab"\ncmd = ["sh", "-c", "sleep 300"]\n'
                )
                run.check(
                    f"reload accepts tab_title mode={mode}",
                    run.local.den("config", "reload").code == 0,
                )
                project = run.open_workspace(run.workspace_dir("cfg03"))
                editor = f"{project}:zzqtab" if project else ""
                run.check(
                    "the autostart tab session exists",
                    bool(project) and run.wait_listed(editor, timeout=15),
                    editor or "no workspace",
                )
                if not editor or not run.is_listed(editor):
                    if project:
                        run.kill_workspace(project)
                    continue
                run.check(
                    "focus the tab answers",
                    run.local.den("focus", editor).code == 0,
                )
                time.sleep(2)
                title = run.local.focused_title()
                if mode == "tab":
                    run.check(
                        "mode=tab: the title shows the tab name",
                        "zzqtab" in title,
                        title or "no screen",
                    )
                else:
                    run.check(
                        "mode=keep: the title is not forced to the tab name",
                        "zzqtab" not in title,
                        title or "no screen",
                    )
                run.kill_workspace(project)
                run.close_screens()
    else:
        run.skip_mode("tab_title behavior needs niri")
    if not run.cfg.restart:
        run.skip_mode("wm backend = none needs --restart (daemon restart)")
    else:
        path = config_file("den.toml")
        saved = path.read_text() if path.exists() else None
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text('[wm]\nbackend = "none"\n')
            run.check("the daemon restarts with wm.backend = none", run.dend_restart())
            status = run.local.den_json("daemon", "status") or {}
            run.check(
                "daemon status reports backend none",
                status.get("backend") == "none",
                f"backend={status.get('backend')!r}",
            )
            ping = run.local.den("ping")
            run.check(
                "ping reports no compositor",
                "compositor no" in ping.text,
                ping.first(),
            )
        finally:
            if saved is None:
                path.unlink(missing_ok=True)
            else:
                path.write_text(saved)
            run.dend_restart()
    if not run.cfg.remote or not run.local.has("wl-paste"):
        run.skip_mode("clipboard bridge-off needs --remote USER@HOST and wl-clipboard")
        return
    directory = f"/home/{run.cfg.remote.split('@')[0]}/ws/cfgoff-{run.cfg.stamp}"
    run.host.shell(f"mkdir -p '{directory}'")
    project = run.open_remote_workspace(directory)
    run.check("the host's workspace is drawn here", bool(project), project or "no workspace")
    if not project:
        return
    run.local.shell("wl-copy --type text/plain 'cfg03-marker' >/dev/null 2>&1")
    image = run.cfg.work("cfg03") / "pixel.png"
    write_png(image, b"cfgoff")
    run.remote_clip_put(image)
    crossed = bool(
        run.local.wait(
            lambda: "image/png" in run.local.shell("wl-paste --list-types 2>/dev/null").out,
            timeout=8,
        )
    )
    run.check(
        "with clipboard = false (default) the image does not cross",
        not crossed,
        "image/png offered locally although the bridge is off",
    )
    run.local.den("kill", "--workspace", "--force", project)
    run.host.shell(f"den kill --workspace --force '{project}' >/dev/null 2>&1 || true")
