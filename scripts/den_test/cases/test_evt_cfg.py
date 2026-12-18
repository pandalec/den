"""EVT and CFG: the event stream and the configuration."""

from __future__ import annotations

import json


def test_evt_01_event_stream(run):
    root = run.workspace_dir("a")
    opener = run.local.shell(f"sleep 1; den open {root} >/dev/null 2>&1 &")
    del opener
    first = run.stream_head("den events -j", 3)
    parsed = None
    for line in first:
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(event, dict) and ("seq" in event or "type" in event):
            parsed = event
            break
    run.check(
        "events emits NDJSON with seq/type",
        parsed is not None,
        (first or ["no line"])[0][:160],
    )
    since = run.stream_head("den events --since 1", 2)
    run.check("events --since answers", bool(since), (since or ["no line"])[0][:160])
    for row in run.local.den_list():
        if row.get("name", "").endswith("-a"):
            run.kill_workspace(row["name"])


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
