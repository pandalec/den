from __future__ import annotations

import json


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
    run.kill_workspace(project)
    run.kill_workspace(other)


def test_cfg_01_config_validation(run):
    work = run.cfg.work("config")
    run.check("the default config checks", run.local.den("config", "check").code == 0)
    cases = {
        "unknown key is rejected": '[launcher]\ncomand = "nvim"\n',
        "unknown backend is rejected": '[wm]\nbackend = "sway"\n',
        "unknown title mode is rejected": '[tab_title]\nmode = "banner"\n',
        "invalid colour is rejected": '[remote.colors]\n"box" = "red"\n',
    }
    for index, (label, text) in enumerate(cases.items()):
        path = work / f"bad{index}.toml"
        path.write_text(text)
        run.expect_code(label, 1, run.local.den("config", "check", str(path)))
