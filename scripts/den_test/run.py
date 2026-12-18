#!/usr/bin/env python3
"""Run the DEN-STD-001 cases that live in `scripts/den_test/cases`.

    scripts/den_test/run.py --local
    scripts/den_test/run.py --remote panda@den-b
    scripts/den_test/run.py --remote panda@den-b --restart
    scripts/den_test/run.py --remote panda@den-b --headless panda@den-c
    scripts/den_test/run.py --local --only ENV-01,SES-03

A case is a `test_*` function that takes a single `run` argument and records
what it saw. Its first failure stops that case; the pass goes on with the next
one. Each case that ran is photographed when it ends (`shots/<CASE>.png`): a
case without its screen is recorded as a failure, so green means the screen
proves it.
"""

from __future__ import annotations

import argparse
import importlib
import pkgutil
import sys
import traceback
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import common  # noqa: E402

PLAN: list[tuple[str, str]] = [
    ("ENV-01", "daemon health and socket privacy"),
    ("ENV-02", "CLI commands, version and help"),
    ("ENV-03", "daemon down"),
    ("SES-01", "listings"),
    ("SES-02", "kill semantics"),
    ("SES-03", "session input and capture"),
    ("SES-04", "session kinds and gate"),
    ("PRJ-01", "open and focus a workspace"),
    ("PRJ-02", "dirs and picker"),
    ("PRJ-03", "autostart"),
    ("TOOL-01", "tab basics"),
    ("TOOL-02", "tab environment"),
    ("WIN-01", "focus a live screen"),
    ("WIN-02", "attach and restore"),
    ("WIN-03", "titles and launcher"),
    ("WIN-04", "claim and hand-back"),
    ("WIN-05", "focus with no active output"),
    ("WIN-06", "a reopened screen drops the token"),
    ("STA-01", "status recording"),
    ("STA-02", "status relay"),
    ("EVT-01", "event stream"),
    ("CFG-01", "config validation"),
    ("CFG-02", "config reload and colours"),
    ("RMT-01", "host registration"),
    ("RMT-02", "ssh sessions"),
    ("RMT-03", "attach-session"),
    ("RMT-04", "mount a remote directory"),
    ("RMT-05", "open modes"),
    ("RMT-06", "reconnect after a drop"),
    ("RMT-07", "a lost workspace is not taken back"),
    ("RMT-08", "routed open and tab"),
    ("RMT-09", "ssh picker"),
    ("RMT-10", "no route on the host"),
    ("RMT-11", "session host without a compositor"),
    ("RMT-12", "host add on a bare server"),
    ("RMT-13", "a host without den"),
    ("RMT-14", "host status and update"),
    ("CLP-01", "text stays with the terminal"),
    ("CLP-02", "images both ways"),
    ("CLP-03", "images after a restart"),
    ("CLP-04", "the clipboard follows the session"),
    ("EDT-01", "editor integration"),
    ("REC-01", "tabs after a restart"),
    ("REC-02", "listings name the screen"),
    ("REC-03", "restore and no auto-restore"),
    ("REC-04", "stale client sockets"),
    ("REC-05", "a session moves between the screens"),
    ("ERR-01", "local error codes"),
    ("ERR-02", "remote error codes"),
    ("ERR-03", "host key errors"),
    ("ERR-04", "version skew and malformed input"),
    ("ROB-01", "many sessions and churn"),
    ("PNL-01", "client socket operations"),
    ("ROB-02", "budgets and viewers"),
    ("PKG-01", "version after install"),
    ("PKG-02", "upgrade keeps sessions"),
    ("PKG-03", "release artefacts and packaging"),
]

TITLES = dict(PLAN)


def case_id_of(function_name: str) -> str | None:
    """test_rmt_08_ssh_picker -> RMT-08."""
    parts = function_name.split("_")
    if len(parts) < 3 or parts[0] != "test":
        return None
    return f"{parts[1].upper()}-{parts[2]}"


def wanted(case_id: str, only: str | None) -> bool:
    if not only:
        return True
    for item in only.split(","):
        item = item.strip().upper()
        if not item:
            continue
        if item == case_id or "-" not in item and item == case_id.split("-")[0]:
            return True
    return False


def collect() -> list[tuple[str, object]]:
    cases = []
    package = importlib.import_module("cases")
    for module_info in pkgutil.iter_modules(package.__path__):
        module = importlib.import_module(f"cases.{module_info.name}")
        if not module_info.name.startswith("test_"):
            continue
        for name in sorted(dir(module)):
            if not name.startswith("test_"):
                continue
            case_id = case_id_of(name)
            if case_id is None:
                continue
            cases.append((case_id, getattr(module, name)))
    order = {case_id: index for index, (case_id, _) in enumerate(PLAN)}
    cases.sort(key=lambda entry: order.get(entry[0], 10_000))
    return cases


def main() -> int:
    parser = argparse.ArgumentParser(add_help=True)
    parser.add_argument("--local", action="store_true", help="only what this machine can do")
    parser.add_argument("--remote", metavar="USER@HOST", help="the other PC")
    parser.add_argument(
        "--headless",
        metavar="USER@HOST",
        help="a server without a compositor (den-11 host install cases)",
    )
    parser.add_argument("--restart", action="store_true", help="the pass that stops the daemon")
    parser.add_argument("--only", metavar="CASES", help="ENV,SES-03,...")
    parser.add_argument("--out", metavar="DIR", help="where the report goes")
    parser.add_argument("--list", action="store_true", help="print the plan")
    args = parser.parse_args()

    if args.list:
        for case_id, title in PLAN:
            print(f"{case_id} {title}")
        return 0

    cfg = common.Config(
        remote=args.remote,
        headless=args.headless,
        restart=args.restart,
        only=args.only,
    )
    if args.out:
        cfg.out = Path(args.out)
    if not cfg.local.has("den"):
        print("den is not on PATH here: run this inside the test machine", file=sys.stderr)
        return 2

    if common.close_confirmation(cfg.local):
        print(
            "ghostty asks before closing a screen (confirm-close-surface = true): every close in a "
            "case would hang, so the pass stops here. Put 'confirm-close-surface = false' into "
            "~/.config/ghostty/config and restart ghostty.",
            file=sys.stderr,
        )
        return 2
    cfg.capture()
    results: list[common.Result] = []
    executed = 0
    cases = [(case_id, function) for case_id, function in collect() if wanted(case_id, args.only)]
    for index, (case_id, function) in enumerate(cases, start=1):
        print(f"\n[{index}/{len(cases)}] {case_id} {TITLES.get(case_id, '')}", file=sys.stderr, flush=True)
        run = common.Run(case_id, TITLES.get(case_id, ""), cfg, results)
        try:
            run.reset()
            run.baseline()
            function(run)
        except common.CaseFailed:
            pass
        except Exception:  # a broken case is a failed case, not a dead pass
            run.fail("the case itself raised: " + traceback.format_exc(limit=2).replace("\n", " "))
        finally:
            run.finish()
        executed += 1

    if executed == 0:
        print("no case matched: is it ported yet?", file=sys.stderr)
        return 2
    common.write_report(cfg, results, PLAN)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
