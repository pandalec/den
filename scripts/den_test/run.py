#!/usr/bin/env python3
from __future__ import annotations

import argparse
import importlib
import json
import os
import pkgutil
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import traceback
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import common
import policy

PLAN: list[tuple[str, str]] = [
    ("ENV-01", "daemon health and socket privacy"),
    ("ENV-02", "CLI commands, version and help"),
    ("ENV-03", "daemon down"),
    ("SES-01", "listings"),
    ("SES-02", "kill semantics"),
    ("SES-03", "session input and capture"),
    ("SES-04", "session kinds and gate"),
    ("SES-05", "a hand-killed session cascades"),
    ("SES-06", "a tab end preserves a shared screen"),
    ("PRJ-01", "open and focus a workspace"),
    ("PRJ-02", "dirs and picker"),
    ("PRJ-03", "autostart"),
    ("PRJ-04", "picker without fzf"),
    ("PRJ-05", "headless detached workspace"),
    ("TOOL-01", "tab basics"),
    ("TOOL-02", "tab environment"),
    ("TOOL-03", "headless detached tabs"),
    ("TOOL-04", "derived and configured tab presence"),
    ("WIN-01", "focus a live screen"),
    ("WIN-02", "attach and restore"),
    ("WIN-03", "titles and launcher"),
    ("WIN-04", "claim and hand-back"),
    ("WIN-05", "focus with no active output"),
    ("WIN-06", "a reopened screen shows the plain title"),
    ("STA-01", "status recording"),
    ("STA-02", "status relay"),
    ("EVT-01", "event stream"),
    ("CFG-01", "config validation"),
    ("CFG-02", "config reload and colours"),
    ("CFG-03", "config option behaviors"),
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
    ("RMT-15", "session labels carry no user text"),
    ("RMT-16", "attach finds the tools outside the ssh PATH"),
    ("RMT-17", "ssh reuses the current screen"),
    ("CLP-01", "text stays with the terminal"),
    ("CLP-02", "images both ways"),
    ("CLP-03", "images after a restart"),
    ("CLP-04", "the clipboard follows the session"),
    ("EDT-01", "editor integration"),
    ("EDT-02", "editor without nvim"),
    ("REC-01", "tabs after a restart"),
    ("REC-02", "listings name the screen"),
    ("REC-03", "restore and no auto-restore"),
    ("REC-04", "stale client sockets"),
    ("REC-05", "a session moves between the screens"),
    ("REC-06", "the screen re-binds after a restart"),
    ("REC-07", "a third machine hosts a session alongside the move"),
    ("ERR-01", "local error codes"),
    ("ERR-02", "remote error codes"),
    ("ERR-03", "host key errors"),
    ("ERR-04", "version skew and malformed input"),
    ("ERR-05", "unasserted error codes"),
    ("ERR-06", "host and config error paths"),
    ("ERR-07", "dead registered host after restart"),
    ("ROB-01", "many sessions and churn"),
    ("PNL-01", "client socket operations"),
    ("PNL-02", "focus-tab and notify"),
    ("ROB-02", "budgets and viewers"),
    ("PKG-01", "version after install"),
    ("PKG-02", "upgrade keeps sessions"),
    ("PKG-03", "release artefacts and packaging"),
    ("DOC-01", "doctor reads the journal"),
    ("RMT-18", "port forward to a host service"),
    ("DOCKER-01", "docker machine smoke"),
    ("DOCKER-02", "no systemd or optional tools"),
]

TITLES = dict(PLAN)


@dataclass
class Worker:
    name: str
    case_ids: list[str]
    code: int
    results: list[common.Result]
    output: str
    log: Path


def case_id_of(function_name: str) -> str | None:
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


def collect() -> list[policy.Case]:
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
            cases.append(
                policy.make_case(case_id, TITLES.get(case_id, ""), getattr(module, name))
            )
    order = {case_id: index for index, (case_id, _) in enumerate(PLAN)}
    cases.sort(key=lambda case: order.get(case.id, 10_000))
    return cases


def positive_int(value: str) -> int:
    parsed = int(value)
    if parsed < 1:
        raise argparse.ArgumentTypeError("must be at least 1")
    return parsed


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(add_help=True)
    parser.add_argument("--local", action="store_true", help="only what this machine can do")
    parser.add_argument("--remote", metavar="USER@HOST", help="the other PC")
    parser.add_argument(
        "--headless",
        metavar="USER@HOST",
        help="a server without a compositor (den-c host install cases)",
    )
    parser.add_argument(
        "--docker",
        metavar="USER@HOST",
        help="a docker container as extra machine (DOCKER-01 smoke case)",
    )
    parser.add_argument(
        "--headless-local",
        action="store_true",
        help="run without a compositor and without screenshots",
    )
    parser.add_argument(
        "--isolated",
        action="store_true",
        help="use a disposable runtime, config, state and daemon",
    )
    parser.add_argument("--jobs", type=positive_int, default=1, metavar="N")
    parser.add_argument("--restart", action="store_true", help="the pass that stops the daemon")
    parser.add_argument("--only", metavar="CASES", help="ENV,SES-03,...")
    parser.add_argument("--out", metavar="DIR", help="where the report goes")
    parser.add_argument("--list", action="store_true", help="print the plan")
    parser.add_argument("--worker-root", metavar="DIR", help=argparse.SUPPRESS)
    parser.add_argument("--worker", metavar="NAME", help=argparse.SUPPRESS)
    args = parser.parse_args()
    targets = [args.remote, args.headless, args.docker]
    if args.local and (any(targets) or args.headless_local or args.isolated):
        parser.error("--local cannot be combined with another machine or headless mode")
    if args.isolated and not args.headless_local:
        parser.error("--isolated requires --headless-local")
    if args.isolated and any(targets):
        parser.error("--isolated cannot be combined with --remote, --headless or --docker")
    if args.jobs > 1:
        if not args.headless_local:
            parser.error("--jobs requires --headless-local")
        if args.isolated:
            parser.error("--jobs and --isolated are alternative entry modes")
        if any(targets):
            parser.error("--jobs supports local isolated cases only")
    if args.worker_root and not args.isolated:
        parser.error("--worker-root requires --isolated")
    if args.worker and not args.isolated:
        parser.error("--worker requires --isolated")
    return args


def make_config(args: argparse.Namespace) -> common.Config:
    cfg = common.Config(
        remote=args.remote,
        headless=args.headless,
        docker=args.docker,
        restart=args.restart,
        only=args.only,
        headless_local=args.headless_local,
        isolated=args.isolated,
        jobs=args.jobs,
        worker=args.worker,
    )
    if args.out:
        cfg.out = Path(args.out).resolve()
    if os.environ.get("DEN_TEST_STAMP"):
        cfg.stamp = os.environ["DEN_TEST_STAMP"]
    return cfg


def local_visual_available() -> bool:
    return bool(
        os.environ.get("WAYLAND_DISPLAY")
        and common.niri_socket()
        and common.Local().has("niri")
    )


def activate_headless(cfg: common.Config) -> None:
    cfg.headless_local = cfg.headless_local or not local_visual_available()
    if cfg.headless_local:
        os.environ["DEN_TEST_HEADLESS_LOCAL"] = "1"
    else:
        os.environ.pop("DEN_TEST_HEADLESS_LOCAL", None)


def container_host() -> bool:
    return Path("/.dockerenv").exists() or Path("/run/.containerenv").exists()


def check_start(cfg: common.Config) -> int:
    if not cfg.local.has("den"):
        print("den is not on PATH here: run this inside the test machine", file=sys.stderr)
        return 2
    hostname = socket.gethostname()
    known_vms = {"den-a", "den-b", "den-c"}
    allowed = (
        cfg.isolated
        or hostname in known_vms
        or cfg.headless_local and container_host()
        or bool(os.environ.get("DEN_TEST_ALLOW_HOST"))
    )
    if not allowed:
        print(
            f"refusing to run on host '{hostname}': the harness runs destructive steps "
            "(kills sessions, closes screens, edits config). Run inside a test VM "
            "(den-a, den-b, den-c), a headless container, or use --isolated / --jobs "
            "for disposable workers. DEN_TEST_ALLOW_HOST=1 overrides the check.",
            file=sys.stderr,
        )
        return 2
    if not cfg.headless_local and common.close_confirmation(cfg.local):
        print(
            "ghostty asks before closing a screen (confirm-close-surface = true): every close in a "
            "case would hang, so the pass stops here. Put 'confirm-close-surface = false' into "
            "~/.config/ghostty/config and restart ghostty.",
            file=sys.stderr,
        )
        return 2
    cfg.capture()
    return 0


def run_cases(
    cfg: common.Config, cases: list[policy.Case]
) -> tuple[list[common.Result], int]:
    results: list[common.Result] = []
    for index, case in enumerate(cases, start=1):
        print(
            f"\n[{index}/{len(cases)}] {case.id} {case.title}",
            file=sys.stderr,
            flush=True,
        )
        run = common.Run(case.id, case.title, cfg, results, visual=case.visual)
        skip_visual = cfg.headless_local and case.visual
        try:
            if skip_visual:
                run.skip_mode("needs a compositor and a Wayland display")
            else:
                run.reset()
                run.baseline()
                case.function(run)
        except common.CaseFailed:
            pass
        except Exception:
            try:
                run.fail(
                    "the case itself raised: "
                    + traceback.format_exc(limit=2).replace("\n", " ")
                )
            except common.CaseFailed:
                pass
        finally:
            run.finish(clean=not skip_visual)
    return results, len(cases)


def result_code(results: list[common.Result]) -> int:
    failed = sorted({result.case for result in results if result.status == common.FAIL})
    if failed:
        print(f"{len(failed)} case(s) failed: {', '.join(failed)}", file=sys.stderr)
        return 1
    return 0


def run_standard(cfg: common.Config, cases: list[policy.Case]) -> int:
    code = check_start(cfg)
    if code:
        return code
    results, executed = run_cases(cfg, cases)
    if executed == 0:
        print("no case matched: is it ported yet?", file=sys.stderr)
        return 2
    common.write_report(cfg, results, PLAN)
    return result_code(results)


def new_worker_root() -> Path:
    return Path(tempfile.mkdtemp(prefix="den-e2e-", dir="/tmp"))


def prepare_worker(root: Path) -> None:
    if root.exists() and any(root.iterdir()):
        raise RuntimeError(f"worker root is not empty: {root}")
    os.environ.setdefault("DEN_TEST_REAL_HOME", os.environ.get("HOME", str(Path.home())))
    for name in ("home", "run", "config", "state", "zmx", "work", "tmp", "bin"):
        (root / name).mkdir(parents=True, exist_ok=True)
    os.chmod(root / "run", 0o700)
    ssh_config = root / "home" / ".ssh" / "config"
    ssh_config.parent.mkdir(parents=True, exist_ok=True)
    ssh_config.touch()
    real_ssh = shutil.which("ssh") or "/usr/bin/ssh"
    wrapper = root / "bin" / "ssh"
    wrapper.write_text(
        f'#!/bin/sh\nexec {shlex.quote(real_ssh)} -F "$DEN_TEST_SSH_CONFIG" "$@"\n'
    )
    wrapper.chmod(0o755)
    os.environ.update(
        {
            "HOME": str(root / "home"),
            "PATH": f"{root / 'bin'}:{os.environ.get('PATH', '')}",
            "DEN_TEST_SSH_CONFIG": str(ssh_config),
            "XDG_RUNTIME_DIR": str(root / "run"),
            "XDG_CONFIG_HOME": str(root / "config"),
            "XDG_STATE_HOME": str(root / "state"),
            "ZMX_DIR": str(root / "zmx"),
            "DEN_TEST_WORK_DIR": str(root / "work"),
            "DEN_TEST_WORKER_ROOT": str(root),
            "DEN_TEST_HEADLESS_LOCAL": "1",
            "DEN_TEST_STAMP": f"{time.strftime('%Y%m%dT%H%M%S')}-{root.name}",
            "TMPDIR": str(root / "tmp"),
        }
    )
    for name in (
        "WAYLAND_DISPLAY",
        "DISPLAY",
        "NIRI_SOCKET",
        "GHOSTTY_SURFACE_ID",
        "DEN_SESSION",
        "DEN_WORKSPACE",
        "DEN_PROJECT",
        "DEN_ROUTE",
        "DEN_CLIENT",
    ):
        os.environ.pop(name, None)


def cleanup_worker_sessions() -> None:
    listing = subprocess.run(
        ["zmx", "list"],
        env=os.environ.copy(),
        capture_output=True,
        text=True,
        timeout=10,
    )
    for line in listing.stdout.splitlines():
        for field in line.split("\t"):
            if not field.strip().startswith("name="):
                continue
            name = field.strip()[5:]
            subprocess.run(
                ["zmx", "kill", name, "--force"],
                env=os.environ.copy(),
                capture_output=True,
                timeout=5,
            )


def run_isolated(args: argparse.Namespace, cfg: common.Config, cases: list[policy.Case]) -> int:
    root = (
        Path(args.worker_root)
        if args.worker_root
        else new_worker_root()
    )
    prepared = False
    code = 2
    try:
        prepare_worker(root)
        prepared = True
        cfg.stamp = os.environ["DEN_TEST_STAMP"]
        cfg.headless_local = True
        if not common.start_isolated_daemon():
            raise RuntimeError("the isolated dend did not start")
        cfg.capture()
        results, executed = run_cases(cfg, cases)
        if executed == 0:
            print("no case matched: is it ported yet?", file=sys.stderr)
        else:
            common.write_report(cfg, results, PLAN)
            code = result_code(results)
    except Exception as error:
        print(f"worker {cfg.worker or root.name}: {error}", file=sys.stderr)
        code = 2
    finally:
        if prepared:
            try:
                cleanup_worker_sessions()
            except Exception as error:
                print(f"worker session cleanup: {error}", file=sys.stderr)
            try:
                common.stop_all_isolated_daemons()
            except Exception as error:
                print(f"worker daemon cleanup: {error}", file=sys.stderr)
        if code == 0 and not os.environ.get("DEN_TEST_KEEP_WORKER"):
            shutil.rmtree(root, ignore_errors=True)
        elif root.exists():
            print(f"worker root retained: {root}", file=sys.stderr)
    return code


def read_results(path: Path) -> list[common.Result]:
    if not path.exists():
        return []
    results = []
    for line in path.read_text().splitlines():
        if not line.strip():
            continue
        data = json.loads(line)
        results.append(
            common.Result(
                case=data["case"],
                status=data["status"],
                note=data.get("note"),
                step=data.get("step", 0),
                seconds=data.get("seconds", 0.0),
                shot=data.get("shot"),
            )
        )
    return results


def run_worker(
    cfg: common.Config, cases: list[policy.Case], name: str
) -> Worker:
    case_ids = [case.id for case in cases]
    out = cfg.out / "workers" / name
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True, exist_ok=True)
    log = out / "output.log"
    root = new_worker_root()
    command = [
        sys.executable,
        str(Path(__file__).resolve()),
        "--headless-local",
        "--isolated",
        "--worker-root",
        str(root),
        "--worker",
        name,
        "--only",
        ",".join(case_ids),
        "--out",
        str(out),
    ]
    if cfg.restart:
        command.append("--restart")
    env = os.environ.copy()
    for key in (
        "DEN_TEST_HEADLESS_LOCAL",
        "DEN_TEST_WORK_DIR",
        "DEN_TEST_WORKER_ROOT",
        "DEN_TEST_STAMP",
    ):
        env.pop(key, None)
    try:
        completed = subprocess.run(command, env=env, capture_output=True, text=True)
        output = completed.stdout + completed.stderr
        code = completed.returncode
        results = read_results(out / "results.ndjson")
    except Exception as error:
        output = f"{type(error).__name__}: {error}"
        code = 2
        results = []
    if code != 0:
        finished = {result.case for result in results if result.note is None}
        for case_id in case_ids:
            if code == 2 or case_id not in finished:
                results.append(
                    common.Result(
                        case_id,
                        common.FAIL,
                        f"worker {name} exited {code}; see {log}",
                        1,
                    )
                )
                results.append(common.Result(case_id, common.FAIL, None, 0))
    log.write_text(output)
    return Worker(name, case_ids, code, results, output, log)


def run_parallel(args: argparse.Namespace, cfg: common.Config, cases: list[policy.Case]) -> int:
    cfg.out.mkdir(parents=True, exist_ok=True)
    parallel = [case for case in cases if case.parallel]
    serial = [case for case in cases if not case.parallel]
    workers: list[Worker] = []
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        futures = []
        for index, case in enumerate(parallel):
            name = f"parallel-{index:03d}-{case.id.lower()}"
            futures.append(pool.submit(run_worker, cfg, [case], name))
        for future in as_completed(futures):
            workers.append(future.result())
    if serial:
        workers.append(run_worker(cfg, serial, "serial"))
    for worker in sorted(workers, key=lambda item: item.name):
        if worker.code:
            print(
                f"\n--- {worker.name} (exit {worker.code}, log {worker.log}) ---\n{worker.output}",
                file=sys.stderr,
                flush=True,
            )
        else:
            print(f"{worker.name}: exit 0", file=sys.stderr)
    merged: list[common.Result] = []
    for case in cases:
        entries = [
            result
            for worker in workers
            for result in worker.results
            if result.case == case.id
        ]
        if not entries:
            owner = next((worker for worker in workers if case.id in worker.case_ids), None)
            detail = (
                f"worker {owner.name} exited {owner.code} without a result; see {owner.log}"
                if owner
                else "no worker returned a result"
            )
            entries = [
                common.Result(case.id, common.FAIL, detail, 1),
                common.Result(case.id, common.FAIL, None, 0),
            ]
        elif not any(result.note is None for result in entries):
            entries.append(common.Result(case.id, common.FAIL, None, 0))
        merged.extend(entries)
    common.write_report(cfg, merged, PLAN)
    return result_code(merged)


def main() -> int:
    args = parse_args()
    if args.list:
        for case_id, title in PLAN:
            print(f"{case_id} {title}")
        return 0
    cases = [case for case in collect() if wanted(case.id, args.only)]
    if not cases:
        print("no case matched: is it ported yet?", file=sys.stderr)
        return 2
    cfg = make_config(args)
    if args.jobs > 1:
        return run_parallel(args, cfg, cases)
    if args.isolated:
        return run_isolated(args, cfg, cases)
    activate_headless(cfg)
    return run_standard(cfg, cases)


if __name__ == "__main__":
    raise SystemExit(main())
