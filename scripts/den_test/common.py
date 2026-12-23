from __future__ import annotations

import base64
import contextlib
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

OK = "OK"
FAIL = "FAIL"
SKIP = "SKIP"

HOST_POLL_INTERVAL = 5.0
HOST_POLL_WITHIN = HOST_POLL_INTERVAL + 1.5
HOST_TABLE_SETTLE = HOST_POLL_WITHIN + HOST_POLL_INTERVAL


class CaseFailed(Exception):
    pass


def runtime_dir() -> str:
    return os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}"


def session_name(line: str) -> str:
    if line.startswith("opened "):
        return line.split()[1]
    if line.endswith(" already open"):
        return line.split()[0]
    return ""


def known_hosts_fingerprint(local, hostname: str) -> str:
    found = local.shell(
        f"ssh-keygen -F {shlex.quote(hostname)} -f ~/.ssh/known_hosts | "
        "grep -v '^#' | ssh-keygen -lf - | awk '{print $2}'"
    )
    lines = [line for line in found.out.splitlines() if line.strip()]
    return lines[-1] if lines else ""


@contextlib.contextmanager
def force_copy_provisioning(local, remote):
    base = (
        "test ! -e /usr/local/bin/curl && sudo install -d /usr/local/bin && "
        "sudo tee /usr/local/bin/curl >/dev/null && sudo chmod 755 /usr/local/bin/curl"
    )
    commands = (
        (
            local,
            base
            + " && rm -f \"$HOME\"/.cache/den/den/*/*.sha256"
            + " \"$HOME\"/.cache/den/zmx/*/*.sha256",
        ),
        (remote, base),
    )
    staged = []
    for machine, command in commands:
        setup = machine.shell(command, input="#!/bin/sh\nexit 1\n")
        if setup.code != 0:
            for installed in staged:
                installed.shell("sudo rm -f /usr/local/bin/curl")
            raise RuntimeError(f"could not stage the copy-only provisioning fixture: {setup.text}")
        staged.append(machine)
    try:
        yield
    finally:
        for machine in reversed(staged):
            machine.shell("sudo rm -f /usr/local/bin/curl")


def close_confirmation(machine) -> bool:
    proc = machine.shell("ghostty +show-config 2>/dev/null | grep -m1 '^confirm-close-surface'")
    return proc.out.strip().endswith("true")


def worker_owns_pid(pid: int, root: str | None = None, proc: Path | None = None) -> bool:
    worker = root if root is not None else os.environ.get("DEN_TEST_WORKER_ROOT")
    if not worker:
        return True
    process = (proc or Path("/proc")) / str(pid)
    try:
        entries = process.joinpath("environ").read_bytes().split(b"\0")
    except OSError:
        return False
    return f"DEN_TEST_WORKER_ROOT={worker}".encode() in entries


def watcher_pids(machine) -> dict[int, int]:
    proc = machine.shell("ps -eo pid,ppid,args | grep '[w]l-paste --watch' || true")
    found = {}
    for line in proc.out.splitlines():
        fields = line.split(None, 2)
        if (
            len(fields) >= 2
            and fields[0].isdigit()
            and fields[1].isdigit()
            and worker_owns_pid(int(fields[0]))
        ):
            found[int(fields[0])] = int(fields[1])
    return found


def orphan_watchers(machine) -> list[int]:
    return sorted(pid for pid, parent in watcher_pids(machine).items() if parent == 1)


def socket_files(machine) -> list[str]:
    runtime = runtime_dir()
    proc = machine.shell(f"ls {runtime}/den-client-*.sock {runtime}/client-*.sock 2>/dev/null || true")
    return [line.strip() for line in proc.out.splitlines() if line.strip()]


def deaf_sockets(machine) -> list[str]:
    files = socket_files(machine)
    if not files:
        return []
    listening = machine.shell("ss -xl 2>/dev/null || true").out
    return [path for path in files if path not in listening]


SHOT_PROGRAM = "grim"
OCR_PROGRAM = "tesseract"
ERROR_MARKS = (
    "panic",
    "Traceback (most recent call last)",
    "error:",
    "Error:",
    "command not found",
    "No such file or directory",
)
_TOOLS: dict[str, bool] = {}


def have_program(name: str) -> bool:
    if name not in _TOOLS:
        _TOOLS[name] = Local().has(name)
    return _TOOLS[name]


def ocr(path: Path) -> list[str]:
    proc = Local().run([OCR_PROGRAM, str(path), "stdout", "--psm", "6"])
    if proc.code != 0:
        return []
    return [line.strip() for line in proc.out.splitlines() if line.strip()]


def error_line(text: str) -> bool:
    return any(mark in text for mark in ERROR_MARKS)


def png_size(path: Path) -> tuple[int, int]:
    if not path.exists():
        return 0, 0
    head = path.read_bytes()[:24]
    if len(head) < 24 or not head.startswith(b"\x89PNG\r\n\x1a\n") or head[12:16] != b"IHDR":
        return 0, 0
    return int.from_bytes(head[16:20], "big"), int.from_bytes(head[20:24], "big")


def wrapper_pids(machine) -> list[int]:
    proc = machine.shell("ps -eo pid,args | grep -E '[d]en host attach' || true")
    found = [
        int(line.split(None, 1)[0])
        for line in proc.out.splitlines()
        if line.split(None, 1)[:1]
    ]
    return sorted(pid for pid in found if worker_owns_pid(pid))


def ensure_anchor(machine) -> set[int] | None:
    if not machine.compositor():
        return None
    if machine.screens():
        return None
    for _ in range(2):
        machine.run(["niri", "msg", "action", "spawn", "--", "ghostty"])
        screens = machine.wait(lambda: machine.screens(), timeout=10)
        if screens:
            return {window["id"] for window in screens}
    return set()


def config_file(name: str) -> Path:
    base = os.environ.get("XDG_CONFIG_HOME") or str(Path.home() / ".config")
    return Path(base) / "den" / name


def clipboard_opt_in_text(text: str) -> str:
    out: list[str] = []
    in_remote = False
    seen_remote = False
    wrote = False
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            if in_remote and not wrote:
                out.append("clipboard = true")
                wrote = True
            in_remote = stripped == "[remote]"
            seen_remote = seen_remote or in_remote
        if in_remote and stripped.startswith("clipboard"):
            if not wrote:
                out.append("clipboard = true")
                wrote = True
            continue
        out.append(line)
    if in_remote and not wrote:
        out.append("clipboard = true")
    if not seen_remote:
        if out and out[-1].strip():
            out.append("")
        out.extend(["[remote]", "clipboard = true"])
    return "\n".join(out) + "\n"


def niri_socket() -> str | None:
    try:
        names = sorted(
            n for n in os.listdir(runtime_dir()) if n.startswith("niri.") and n.endswith(".sock")
        )
    except OSError:
        return None
    return str(Path(runtime_dir(), names[0])) if names else None


@dataclass
class Result:
    case: str
    status: str
    note: str | None = None
    step: int = 0
    seconds: float = 0.0
    shot: str | None = None

    def as_json(self) -> str:
        return json.dumps(
            {
                "case": self.case,
                "step": self.step,
                "status": self.status,
                "note": self.note,
                "seconds": round(self.seconds, 1),
                "shot": self.shot,
            },
            ensure_ascii=False,
        )


@dataclass
class Proc:
    argv: list[str]
    code: int
    out: str
    err: str
    seconds: float

    @property
    def text(self) -> str:
        return self.out + self.err

    def first(self, lines: int = 1) -> str:
        parts = [ln for ln in self.text.splitlines() if ln.strip()]
        return " ".join(parts[:lines])[:300]


class Machine:
    name = "local"

    def run(
        self,
        argv: list[str],
        input: str | None = None,
        env: dict[str, str] | None = None,
    ) -> Proc:
        raise NotImplementedError

    def shell(self, command: str, **kw) -> Proc:
        return self.run(["bash", "-c", command], **kw)

    def den(self, *args: str, **kw) -> Proc:
        return self.run(["den", *args], **kw)

    def den_json(self, *args: str, **kw):
        proc = self.den(*args, **kw)
        try:
            return json.loads(proc.out)
        except json.JSONDecodeError:
            return None

    def has(self, program: str) -> bool:
        return self.run(["bash", "-c", f"command -v {program}"]).code == 0

    def compositor(self) -> bool:
        return self.run(
            [
                "bash",
                "-c",
                'command -v niri >/dev/null 2>&1 && test -n "${NIRI_SOCKET:-}" && test -S "$NIRI_SOCKET"',
            ]
        ).code == 0

    def screens(self) -> list[dict]:
        proc = self.run(["niri", "msg", "--json", "windows"])
        try:
            return json.loads(proc.out)
        except json.JSONDecodeError:
            return []

    def screens_strict(self) -> list[dict]:
        proc = self.run(["niri", "msg", "--json", "windows"])
        if proc.code != 0:
            raise RuntimeError(f"niri windows failed on {self.name}: {proc.first(3)}")
        try:
            windows = json.loads(proc.out)
        except json.JSONDecodeError as error:
            raise RuntimeError(f"niri windows returned invalid JSON on {self.name}: {error}") from error
        if not isinstance(windows, list) or not all(isinstance(window, dict) for window in windows):
            raise RuntimeError(f"niri windows returned a non-list on {self.name}")
        return windows

    def screen_count(self) -> int:
        return len(self.screens())

    def focused_title(self) -> str:
        for window in self.screens():
            if window.get("is_focused"):
                return window.get("title") or ""
        return ""

    def zmx(self) -> list[dict]:
        proc = self.run(["zmx", "list"])
        sessions = []
        for line in proc.out.splitlines():
            fields = dict(
                part.split("=", 1) for part in line.strip().split("\t") if "=" in part
            )
            if fields.get("name"):
                sessions.append(fields)
        return sessions

    def zmx_labels(self, name: str) -> list[str]:
        proc = self.run(["zmx", "get", name])
        return proc.out.split()

    def den_list(self) -> list[dict]:
        value = self.den_json("list", "-j")
        return value if isinstance(value, list) else []

    def wait(self, predicate, timeout: float = 8, interval: float = 0.25):
        deadline = time.monotonic() + timeout
        value = predicate()
        while not value and time.monotonic() < deadline:
            time.sleep(interval)
            value = predicate()
        return value

    def prep(self) -> dict[str, str]:
        env = {"XDG_RUNTIME_DIR": runtime_dir()}
        if os.environ.get("WAYLAND_DISPLAY"):
            env["WAYLAND_DISPLAY"] = os.environ["WAYLAND_DISPLAY"]
        socket = niri_socket()
        if socket:
            env["NIRI_SOCKET"] = socket
        return env


class Local(Machine):
    name = "local"

    def run(self, argv, input=None, env=None):
        full_env = {**os.environ, **self.prep(), **(env or {})}
        if os.environ.get("DEN_TEST_HEADLESS_LOCAL"):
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
                full_env.pop(name, None)
        started = time.monotonic()
        try:
            proc = subprocess.run(
                argv,
                input=input,
                capture_output=True,
                text=True,
                errors="replace",
                env=full_env,
            )
            return Proc(argv, proc.returncode, proc.stdout, proc.stderr, time.monotonic() - started)
        except FileNotFoundError as missing:
            return Proc(argv, 127, "", str(missing), time.monotonic() - started)


class Ssh(Machine):
    def __init__(self, address: str) -> None:
        self.address = address
        self.name = address

    def run(self, argv, input=None, env=None):
        remote_env = " ".join(f"{shlex.quote(k)}={shlex.quote(v)}" for k, v in (env or {}).items())
        command = shlex.join(argv)
        if remote_env:
            command = f"{remote_env} {command}"
        if os.environ.get("DEN_TEST_HEADLESS_LOCAL"):
            command = (
                "unset WAYLAND_DISPLAY DISPLAY NIRI_SOCKET GHOSTTY_SURFACE_ID "
                "DEN_SESSION DEN_WORKSPACE DEN_PROJECT DEN_ROUTE DEN_CLIENT; "
                f"export XDG_RUNTIME_DIR={shlex.quote(runtime_dir())}; {command}"
            )
        else:
            command = (
                f"export XDG_RUNTIME_DIR=\"{runtime_dir()}\" "
                f"WAYLAND_DISPLAY=\"${{WAYLAND_DISPLAY:-wayland-1}}\"; "
                f"export NIRI_SOCKET=$(ls \"$XDG_RUNTIME_DIR\" 2>/dev/null | grep '^niri\\.' "
                f"| head -1 | sed \"s|^|$XDG_RUNTIME_DIR/|\"); {command}"
            )
        return Local().run(["ssh", self.address, command], input=input)

    def hostname(self) -> str:
        return self.run(["hostname"]).out.strip()


_WORKER_DAEMONS = []


@dataclass(frozen=True)
class DaemonLaunch:
    systemd: bool
    executable: str = ""
    pids: tuple[int, ...] = ()


def daemon_uses_systemd(machine: Machine) -> bool:
    return machine.shell("systemctl --user is-active den").out.strip() in (
        "active",
        "activating",
    )


def daemon_socket_pids(machine: Machine) -> tuple[int, ...]:
    socket = shlex.quote(f"{runtime_dir()}/den.sock")
    proc = machine.shell(f"ss -xlpn | grep -F {socket}")
    return tuple(sorted({int(pid) for pid in re.findall(r"pid=(\d+)", proc.out)}))


def detect_daemon_launch(machine: Machine) -> DaemonLaunch | None:
    pids = daemon_socket_pids(machine)
    if pids:
        launches = []
        for pid in pids:
            executable = machine.run(["readlink", f"/proc/{pid}/exe"]).out.strip()
            if executable.endswith(" (deleted)"):
                executable = executable[:-10]
            if not executable:
                return None
            systemd = machine.run(
                ["grep", "-q", "/den\\.service$", f"/proc/{pid}/cgroup"]
            ).code == 0
            launches.append(DaemonLaunch(systemd, executable, (pid,)))
        first = launches[0]
        if any(
            launch.systemd != first.systemd or launch.executable != first.executable
            for launch in launches[1:]
        ):
            return None
        return DaemonLaunch(first.systemd, first.executable, pids)
    if daemon_uses_systemd(machine):
        return DaemonLaunch(True)
    return None


def recorded_daemon_launch(cfg: Config, key: str, machine: Machine) -> DaemonLaunch | None:
    recorded = cfg.daemon_launches.get(key)
    detected = detect_daemon_launch(machine)
    if detected is not None:
        if recorded is None:
            cfg.daemon_launches[key] = detected
            return detected
        if detected.systemd != recorded.systemd:
            return None
        if not detected.systemd and detected.executable != recorded.executable:
            return None
        merged = DaemonLaunch(
            recorded.systemd,
            recorded.executable or detected.executable,
            detected.pids,
        )
        cfg.daemon_launches[key] = merged
        return merged
    if recorded is None or daemon_socket_pids(machine):
        return None
    for pid in recorded.pids:
        if machine.run(["kill", "-0", str(pid)]).code == 0:
            return None
    return DaemonLaunch(recorded.systemd, recorded.executable, recorded.pids)


def live_daemon_pids(machine: Machine, pids: tuple[int, ...]) -> list[int]:
    return [
        pid
        for pid in pids
        if machine.run(["kill", "-0", str(pid)]).code == 0
    ]


def stop_daemon(machine: Machine, launch: DaemonLaunch) -> bool:
    if launch.systemd:
        stopped = machine.run(["systemctl", "--user", "stop", "den"])
        if stopped.code != 0:
            return False
    for _ in range(20):
        alive = live_daemon_pids(machine, launch.pids)
        if not alive:
            return True
        for pid in alive:
            machine.run(["kill", "-TERM", str(pid)])
        time.sleep(0.25)
    alive = live_daemon_pids(machine, launch.pids)
    for pid in alive:
        machine.run(["kill", "-KILL", str(pid)])
    for _ in range(20):
        if not live_daemon_pids(machine, launch.pids):
            return True
        time.sleep(0.25)
    return not live_daemon_pids(machine, launch.pids)


def start_daemon(machine: Machine, launch: DaemonLaunch, attempts: int, interval: float) -> bool:
    if launch.systemd:
        started = machine.run(["systemctl", "--user", "start", "den"])
    else:
        if not launch.executable.startswith("/"):
            return False
        started = machine.run(
            ["niri", "msg", "action", "spawn", "--", launch.executable]
        )
    if started.code != 0:
        return False
    for _ in range(attempts):
        if machine.den("daemon", "status").code == 0:
            detected = detect_daemon_launch(machine)
            if (
                detected is not None
                and detected.pids
                and not set(detected.pids).intersection(launch.pids)
                and detected.systemd == launch.systemd
                and (launch.systemd or detected.executable == launch.executable)
            ):
                return True
        time.sleep(interval)
    return False


def worker_root() -> Path:
    value = os.environ.get("DEN_TEST_WORKER_ROOT")
    if not value:
        raise RuntimeError("DEN_TEST_WORKER_ROOT is not set")
    return Path(value)


def start_isolated_daemon() -> bool:
    existing = Local().den_json("ping", "--json")
    if isinstance(existing, dict) and existing.get("compositor") is False:
        return True
    root = worker_root()
    log = (root / f"dend-{time.time_ns()}.log").open("wb")
    proc = subprocess.Popen(
        ["dend"],
        env=os.environ.copy(),
        stdout=log,
        stderr=subprocess.STDOUT,
        start_new_session=True,
    )
    _WORKER_DAEMONS.append((proc, log))
    (root / "daemon.pid").write_text(str(proc.pid))
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            break
        ping = Local().den_json("ping", "--json")
        if isinstance(ping, dict) and ping.get("compositor") is False:
            return True
        time.sleep(0.1)
    stop_isolated_daemon()
    return False


def stop_isolated_daemon() -> bool:
    root = worker_root()
    pidfile = root / "daemon.pid"
    if not pidfile.exists():
        return Local().den("daemon", "status").code != 0
    pid = int(pidfile.read_text().strip())
    for index, (proc, log) in enumerate(_WORKER_DAEMONS):
        if proc.pid != pid:
            continue
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
        log.close()
        _WORKER_DAEMONS.pop(index)
        break
    pidfile.unlink(missing_ok=True)
    return Local().den("daemon", "status").code != 0


def stop_all_isolated_daemons() -> None:
    for proc, log in list(_WORKER_DAEMONS):
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
        log.close()
    _WORKER_DAEMONS.clear()
    worker_root().joinpath("daemon.pid").unlink(missing_ok=True)


@dataclass
class Config:
    remote: str | None = None
    headless: str | None = None
    docker: str | None = None
    restart: bool = False
    only: str | None = None
    headless_local: bool = False
    isolated: bool = False
    jobs: int = 1
    worker: str | None = None
    out: Path = field(default_factory=lambda: ROOT / "target" / "test-reports" / "pytest")
    stamp: str = field(
        default_factory=lambda: f"{time.strftime('%Y%m%dT%H%M%S')}-{os.getpid()}"
    )
    band: str = "pytest"
    baseline_sessions: set[str] = field(default_factory=set)
    baseline_host_sessions: set[str] = field(default_factory=set)
    baseline_screens: set[int] = field(default_factory=set)
    baseline_host_screens: set[int] = field(default_factory=set)
    pristine: dict[str, str | None] = field(default_factory=dict)
    daemon_launches: dict[str, DaemonLaunch] = field(default_factory=dict)

    def capture(self) -> None:
        host = self.host if self.remote else None
        ensure_anchor(self.local)
        if host is not None:
            ensure_anchor(host)
        self.baseline_sessions = {row.get("name", "") for row in Local().den_list()}
        if host is not None:
            self.baseline_host_sessions = {row.get("name", "") for row in host.den_list()}
        self.baseline_screens = {window["id"] for window in Local().screens()}
        self.baseline_host_screens = (
            {window["id"] for window in host.screens()} if host is not None else set()
        )
        self.pristine = {
            str(path): (path.read_text() if path.exists() else None)
            for path in (config_file("den.toml"), config_file("hosts.toml"))
        }

    @property
    def local(self) -> Machine:
        return Local()

    @property
    def host(self) -> Machine:
        return Ssh(self.remote) if self.remote else Local()

    @property
    def headless_machine(self) -> Machine:
        return Ssh(self.headless) if self.headless else Local()

    @property
    def docker_machine(self) -> Machine:
        return Ssh(self.docker) if self.docker else Local()

    def work(self, name: str) -> Path:
        if os.environ.get("DEN_TEST_WORK_DIR"):
            base = Path(os.environ["DEN_TEST_WORK_DIR"])
        else:
            base = Path("/tmp") / f"dentest-{self.stamp}"
        path = base / name
        path.mkdir(parents=True, exist_ok=True)
        return path

    @property
    def shots(self) -> Path:
        path = self.out / "shots"
        path.mkdir(parents=True, exist_ok=True)
        return path


class Run:
    def __init__(
        self,
        case_id: str,
        title: str,
        cfg: Config,
        results: list[Result],
        visual: bool = True,
    ) -> None:
        self.case = case_id
        self.title = title
        self.cfg = cfg
        self.results = results
        self.visual = visual
        self.steps = 0
        self.last_step = -1
        self.shot: str | None = None
        self.screen: set[str] = set()
        self.errors_ok = False
        self.status: str | None = None
        self.started = time.monotonic()
        self.start_state: dict[str, set[str]] = {}
        print(f"\n== {case_id} ({title})", file=sys.stderr, flush=True)

    @property
    def local(self) -> Machine:
        return self.cfg.local

    @property
    def host(self) -> Machine:
        return self.cfg.host

    def step(self) -> None:
        self.steps += 1

    def _record(self, status: str, note: str, abort: bool = True, errors_ok: bool = False, force: bool = False) -> None:
        if self.steps == self.last_step:
            self.steps += 1
        self.last_step = self.steps
        self.results.append(Result(self.case, status, note, self.steps))
        if status == FAIL:
            self.status = FAIL
        elif status == SKIP and self.status != FAIL and (self.status is None or force):
            self.status = SKIP
        elif status == OK and self.status is None:
            self.status = "PASS"
        print(f"  {status:<4} {note}", file=sys.stderr, flush=True)
        if status != SKIP:
            self.look(status, errors_ok)
        if status == FAIL and abort:
            raise CaseFailed(note)

    def expect_errors(self) -> None:
        self.errors_ok = True

    def baseline(self) -> None:
        self.look(SKIP, True, name="00-before")

    def look(self, status: str, errors_ok: bool, name: str | None = None) -> None:
        if (
            not self.visual
            or self.cfg.headless_local
            or not os.environ.get("WAYLAND_DISPLAY")
        ):
            return
        stem = name or f"{self.steps:02d}-{status.lower()}"
        path = self.cfg.shots / self.case / f"{stem}.png"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.unlink(missing_ok=True)
        for program, why in ((SHOT_PROGRAM, "grim"), (OCR_PROGRAM, "tesseract")):
            if have_program(program):
                continue
            self.results.append(
                Result(self.case, FAIL, f"no screenshot: {why} is not installed", self.steps)
            )
            self.status = FAIL
            raise CaseFailed(why)
        self.local.run([SHOT_PROGRAM, str(path)])
        width, height = png_size(path)
        if not width or not height:
            self.results.append(
                Result(self.case, FAIL, f"no screenshot: {path.name} is not a PNG", self.steps)
            )
            self.status = FAIL
            raise CaseFailed("no screenshot")
        self.shot = f"{self.case}/{path.name}"
        text = ocr(path)
        path.with_suffix(".txt").write_text("\n".join(text) + "\n")
        fresh = [line for line in text if line not in self.screen]
        self.screen = set(text)
        if status != OK or errors_ok or self.errors_ok:
            return
        seen = [line for line in fresh if error_line(line)]
        if seen:
            self.results.append(
                Result(self.case, FAIL, f"the screen shows an error: {seen[0][:160]}", self.steps)
            )
            self.status = FAIL
            raise CaseFailed("the screen shows an error")

    def ok(self, note: str) -> None:
        self._record(OK, note)

    def fail(self, note: str) -> None:
        self.step()
        self._record(FAIL, note)

    def skip(self, note: str, gap: bool = False) -> None:
        self.step()
        self._record(SKIP, f"gap: {note}", force=gap)

    def skip_mode(self, note: str) -> None:
        self.step()
        self._record(SKIP, f"mode: {note}")

    def check(self, label: str, condition, detail: str = "", errors_ok: bool = False) -> bool:
        self.step()
        if condition:
            self._record(OK, label, errors_ok=errors_ok)
        else:
            self._record(FAIL, f"{label}{(': ' + detail) if detail else ''}")
        return bool(condition)

    def ran_ok(self, label: str, proc: Proc) -> bool:
        self.step()
        if proc.code == 0:
            self.ok(label)
            return True
        self._record(FAIL, f"{label}: exit {proc.code}: {proc.first()}")
        return False

    def expect_code(self, label: str, want: int, proc: Proc) -> bool:
        self.step()
        if proc.code == want:
            self._record(OK, f"{label} (exit {proc.code})", errors_ok=want != 0)
            return True
        self._record(FAIL, f"{label}: exit {proc.code}, want {want}: {proc.first()}")
        return False

    def workspace_dir(self, name: str) -> Path:
        path = self.cfg.work(self.case) / "ws" / name
        path.mkdir(parents=True, exist_ok=True)
        return path

    def is_listed(self, name: str) -> bool:
        return any(row.get("name") == name for row in self.local.den_list())

    def wait_listed(self, name: str, timeout: float = 15) -> bool:
        return bool(self.local.wait(lambda: self.is_listed(name), timeout=timeout))

    def is_shown(self, name: str) -> bool:
        return any(
            row.get("name") == name and row.get("screen_alive") for row in self.local.den_list()
        )

    def wait_shown(self, name: str, timeout: float = 15) -> bool:
        return bool(self.local.wait(lambda: self.is_shown(name), timeout=timeout))

    def wait_screen_id(self, name: str, timeout: float = 10) -> bool:
        if self.cfg.headless_local:
            return False
        def has_screen_id() -> bool:
            proc = self.local.run(["zmx", "print-env", name, "GHOSTTY_SURFACE_ID"])
            return bool(proc.out.strip())

        return bool(self.local.wait(has_screen_id, timeout=timeout))

    def spawn_detached(self, command: str) -> str:
        pidfile = self.cfg.work(self.case) / "detached.pid"
        pidfile.unlink(missing_ok=True)
        out = self.cfg.work(self.case) / "detached.out"
        self.local.shell(f"{{ {command} > {out} 2>&1 & echo $! > {pidfile}; }}")
        return pidfile.read_text().strip() if pidfile.exists() else ""

    def detached_output(self) -> str:
        out = self.cfg.work(self.case) / "detached.out"
        return out.read_text() if out.exists() else ""

    def stop_detached(self, pid: str) -> None:
        if not pid:
            return
        self.local.run(["kill", pid])
        self.local.wait(lambda: self.local.shell(f"kill -0 {pid} 2>/dev/null").code != 0, timeout=10)

    def stream_head(self, command: str, lines: int) -> list[str]:
        out = self.cfg.work(self.case) / "stream.out"
        pidfile = self.cfg.work(self.case) / "stream.pid"
        out.unlink(missing_ok=True)
        pidfile.unlink(missing_ok=True)
        self.local.shell(f"{{ {command} > {out} 2>&1 & echo $! > {pidfile}; }}")
        self.local.wait(
            lambda: out.exists() and len(out.read_text().splitlines()) >= lines, timeout=20
        )
        if pidfile.exists():
            pid = pidfile.read_text().strip()
            if pid:
                self.local.run(["kill", pid])
        return out.read_text().splitlines()[:lines] if out.exists() else []

    def stream_until(self, command: str, marker: str, span: float = 10) -> str:
        out = self.cfg.work(self.case) / "stream.out"
        pidfile = self.cfg.work(self.case) / "stream.pid"
        out.unlink(missing_ok=True)
        pidfile.unlink(missing_ok=True)
        self.local.shell(f"{{ {command} > {out} 2>&1 & echo $! > {pidfile}; }}")
        self.local.wait(
            lambda: out.exists() and marker in out.read_text(errors="replace"), timeout=span
        )
        text = out.read_text(errors="replace") if out.exists() else ""
        if pidfile.exists() and (pid := pidfile.read_text().strip()):
            self.local.run(["kill", pid])
        return text

    def open_workspace(self, path: Path, *extra: str) -> str:
        proc = self.local.den("open", str(path), *extra)
        name = ""
        for line in proc.text.splitlines():
            if session_name(line):
                name = session_name(line)
                break
        if not name:
            tail = Path(path).name
            for row in self.local.den_list():
                if row.get("name", "").endswith("-" + tail) and row.get("kind") == "workspace":
                    name = row["name"]
        return name

    def open_remote_workspace(self, path: str, *extra: str) -> str:
        remote = self.cfg.remote or ""
        proc = self.local.den("open", f"{remote}:{path}", *extra)
        for line in proc.text.splitlines():
            if session_name(line):
                return session_name(line).split("/", 1)[-1]
        return ""

    @contextlib.contextmanager
    def config_saved(self):
        paths = [config_file("den.toml"), config_file("hosts.toml")]
        saved = {path: (path.read_text() if path.exists() else None) for path in paths}
        try:
            yield
        finally:
            for path, text in saved.items():
                if text is None:
                    path.unlink(missing_ok=True)
                else:
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text(text)
            self.local.den("config", "reload")

    @contextlib.contextmanager
    def clipboard_opt_in(self):
        machines = [self.local, self.host] if self.cfg.remote else [self.local]
        saved = []
        for machine in machines:
            probe = machine.shell("test -f ~/.config/den/den.toml && cat ~/.config/den/den.toml")
            saved.append(probe.out if probe.code == 0 else None)
        try:
            for machine, text in zip(machines, saved):
                self._write_host_config(machine, clipboard_opt_in_text(text or ""))
                machine.den("config", "reload")
            yield
        finally:
            for machine, text in zip(machines, saved):
                if text is None:
                    machine.shell("rm -f ~/.config/den/den.toml")
                else:
                    self._write_host_config(machine, text)
                machine.den("config", "reload")

    @staticmethod
    def _write_host_config(machine, text: str) -> None:
        encoded = base64.b64encode(text.encode()).decode()
        machine.run(
            ["bash", "-c", "mkdir -p ~/.config/den && base64 -d > ~/.config/den/den.toml"],
            input=encoded,
        )

    def close_focused(self) -> bool:
        for window in self.local.screens():
            if window.get("is_focused"):
                self.local.run(["niri", "msg", "action", "close-window", "--id", str(window["id"])])
                return True
        return False

    def client_socket(self, host: str = "") -> str:
        import hashlib

        runtime = self.local.prep()["XDG_RUNTIME_DIR"]
        target = host or self.cfg.remote or ""
        if target:
            key = hashlib.sha256(target.encode()).hexdigest()[:8]
            path = Path(runtime) / f"client-{key}.sock"
            if path.exists():
                return str(path)
        sockets = sorted(Path(runtime).glob("client-*.sock"))
        return str(sockets[0]) if sockets else ""

    def client_request(self, payload: str, host: str = "") -> str:
        socket = self.client_socket(host)
        if not socket:
            return ""
        return self.local.run(
            ["socat", "-t", "20", "-", f"UNIX-CONNECT:{socket}"], input=payload + "\n"
        ).out

    def remote_clip_put(self, path: Path) -> str:
        import base64

        encoded = base64.b64encode(path.read_bytes()).decode()
        uid = self.host.shell("id -u").out.strip() or "1000"
        display = self.host.shell('printf %s "${WAYLAND_DISPLAY:-wayland-1}"').out.strip()
        self.host.run(
            [
                "bash",
                "-c",
                f"base64 -d >/tmp/den-clip.in; export XDG_RUNTIME_DIR=/run/user/{uid} "
                f"WAYLAND_DISPLAY={display or 'wayland-1'}; "
                "setsid nohup wl-copy --type image/png --foreground </tmp/den-clip.in "
                ">/dev/null 2>&1 & sleep 1",
            ],
            input=encoded,
            
        )
        return self.host.shell(
            f"export XDG_RUNTIME_DIR=/run/user/{uid} WAYLAND_DISPLAY={display or 'wayland-1'}; "
            "wl-paste --list-types 2>/dev/null",
            
        ).out

    def remote_restart(self) -> bool:
        host = self.host
        launch = recorded_daemon_launch(self.cfg, "host", host)
        return (
            launch is not None
            and stop_daemon(host, launch)
            and start_daemon(host, launch, 60, 0.5)
        )

    def open_tab(self, tab: str, path: Path, *argv: str) -> str:
        proc = self.local.den("tab", tab, str(path), *(["--", *argv] if argv else []))
        for line in proc.text.splitlines():
            if session_name(line):
                return session_name(line)
        return ""

    def kill_started(self) -> None:
        for row in self.local.den_list():
            name = row.get("name") or ""
            if name and name not in self.start_state.get("sessions", set()):
                self.local.den("kill", "--workspace", "--force", name)
        if self.cfg.remote:
            for row in self.host.den_list():
                name = row.get("name") or ""
                if name and name not in self.cfg.baseline_host_sessions:
                    self.host.den("kill", "--workspace", "--force", name)

    def kill_workspace(self, name: str) -> None:
        if not name:
            return
        for _ in range(3):
            self.local.den("kill", "--workspace", "--force", name)
            if self.local.wait(lambda: not self.session_names(name), timeout=5):
                return

    def close_screens(self) -> int:
        mine = {int(ident) for ident in self.start_state.get("screens", set())}
        closed = 0
        for window in self.local.screens():
            if window["id"] not in mine:
                self.local.run(
                    ["niri", "msg", "action", "close-window", "--id", str(window["id"])])
                closed += 1
        if closed and not self.local.wait(lambda: not self.extra_screens(mine), timeout=15):
            self.restart_terminal()
        return closed

    def extra_screens(self, mine: set[int] | None = None) -> list[str]:
        mine = mine if mine is not None else {
            int(ident) for ident in self.start_state.get("screens", set())
        }
        return [str(window["id"]) for window in self.local.screens() if window["id"] not in mine]

    def restart_terminal(self) -> None:
        self.local.run(["pkill", "-x", "ghostty"])
        self.local.wait(lambda: not self.local.shell("pgrep -x ghostty").out.strip(), timeout=10)
        started = ensure_anchor(self.local)
        if not started:
            return
        self.cfg.baseline_screens |= started
        self.start_state["screens"] = {str(ident) for ident in started}

    def session_names(self, workspace: str) -> list[str]:
        return [
            row["name"]
            for row in self.local.den_list()
            if row.get("name") == workspace or row.get("name", "").startswith(workspace + ":")
        ]

    def dend_stop(self) -> bool:
        if self.cfg.isolated:
            return stop_isolated_daemon()
        launch = recorded_daemon_launch(self.cfg, "local", self.local)
        return launch is not None and stop_daemon(self.local, launch)

    def dend_start(self) -> bool:
        if self.cfg.isolated:
            return start_isolated_daemon()
        launch = recorded_daemon_launch(self.cfg, "local", self.local)
        return launch is not None and start_daemon(self.local, launch, 40, 0.25)

    def dend_restart(self) -> bool:
        if self.cfg.isolated:
            return stop_isolated_daemon() and start_isolated_daemon()
        launch = recorded_daemon_launch(self.cfg, "local", self.local)
        return (
            launch is not None
            and stop_daemon(self.local, launch)
            and start_daemon(self.local, launch, 40, 0.25)
        )

    def state(self) -> dict[str, set[str]]:
        local = self.local
        screens = {str(window["id"]) for window in local.screens()}
        sessions = {row.get("name") or "" for row in local.den_list()}
        return {
            "sessions": sessions - self.cfg.baseline_sessions,
            "screens": screens - {str(w) for w in self.cfg.baseline_screens},
            "orphan watchers": {str(pid) for pid in orphan_watchers(local)},
            "attach wrappers": {str(pid) for pid in wrapper_pids(local)},
            "sockets without a listener": set(deaf_sockets(local)),
        }

    def clean(self) -> None:
        for name, text in self.cfg.pristine.items():
            path = Path(name)
            if text is None:
                path.unlink(missing_ok=True)
            else:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text)
        self.local.den("config", "reload")
        for _ in range(2):
            for row in self.local.den_list():
                name = row.get("name") or ""
                if name and name not in self.cfg.baseline_sessions:
                    self.local.den("kill", name)
            if self.cfg.remote:
                for row in self.host.den_list():
                    name = row.get("name") or ""
                    if name and name not in self.cfg.baseline_host_sessions:
                        self.host.den("kill", name)
            time.sleep(0.5)
        baseline = {int(ident) for ident in self.cfg.baseline_screens}
        closing = False
        for window in self.local.screens():
            if window["id"] not in baseline:
                self.local.run(
                    ["niri", "msg", "action", "close-window", "--id", str(window["id"])])
                closing = True
        if closing and not self.local.wait(
            lambda: not self.extra_screens(baseline), timeout=15
        ):
            self.restart_terminal()
        for pid in orphan_watchers(self.local) + wrapper_pids(self.local):
            self.local.run(["kill", "-9", str(pid)])
        for path in deaf_sockets(self.local):
            Path(path).unlink(missing_ok=True)

    def ensure_terminal(self, abort: bool = True) -> None:
        machines = [(self.local, self.cfg.baseline_screens)]
        if self.cfg.remote:
            machines.append((self.host, self.cfg.baseline_host_screens))
        for machine, baseline in machines:
            started = ensure_anchor(machine)
            if started is None:
                continue
            if not started:
                note = f"{machine.name}: ghostty is not running and did not start"
                if abort:
                    self.fail(note)
                else:
                    self.step()
                    self._record(FAIL, note, abort=False)
                continue
            baseline |= started

    def reset(self) -> None:
        self.clean()
        if self.visual:
            self.ensure_terminal()
        self.start_state = self.state()

    def dirty(self, settle: float = HOST_TABLE_SETTLE) -> str:
        deadline = time.monotonic() + settle
        while True:
            left = {
                kind: sorted(items - self.start_state.get(kind, set()))
                for kind, items in self.state().items()
                if items - self.start_state.get(kind, set())
            }
            if not left or time.monotonic() >= deadline:
                break
            time.sleep(0.25)
        return "; ".join(f"{kind}: {', '.join(items)}" for kind, items in left.items())

    def finish(self, clean: bool = True) -> None:
        if clean:
            left = self.dirty()
            if left and self.status != FAIL:
                self.step()
                self._record(FAIL, f"left the machine dirty: {left}", abort=False)
            self.clean()
            if self.visual:
                self.ensure_terminal(abort=False)
        captures = (
            self.visual
            and not self.cfg.headless_local
            and bool(os.environ.get("WAYLAND_DISPLAY"))
        )
        executed = any(
            result.case == self.case and result.step > 0 and result.status != SKIP
            for result in self.results
        )
        if captures and not executed:
            self.shot = None
            shutil.rmtree(self.cfg.shots / self.case, ignore_errors=True)
        status = self.status or SKIP
        elapsed = time.monotonic() - self.started
        self.results.append(Result(self.case, status, None, 0, elapsed, self.shot))
        print(f"  -> {status} ({elapsed:.1f} s)", file=sys.stderr, flush=True)


def write_report(cfg: Config, results: list[Result], plan: list[tuple[str, str]]) -> tuple[int, int, int]:
    cfg.out.mkdir(parents=True, exist_ok=True)
    ndjson = cfg.out / "results.ndjson"
    with ndjson.open("w") as handle:
        for result in results:
            handle.write(result.as_json() + "\n")

    per_case: dict[str, str] = {}
    shot_of: dict[str, str] = {}
    for result in results:
        if result.note is None:
            per_case[result.case] = result.status
            shot_of[result.case] = result.shot or "-"
    passed = sum(1 for status in per_case.values() if status == "PASS")
    failed = sum(1 for status in per_case.values() if status == FAIL)
    skipped = sum(1 for status in per_case.values() if status == SKIP)

    den_version = Local().den("--version").out.strip() or "unknown"
    report = cfg.out / "software-test-report.md"
    shots = sorted({result.shot for result in results if result.shot})
    evidence = f"\nscreens: {cfg.out / 'shots'}" if shots else ""
    with report.open("w") as handle:
        handle.write("# den software test report (draft)\n\n")
        handle.write(f"Run: {cfg.stamp}\n\n")
        handle.write(f"Version under test: {den_version}\n\n")
        handle.write(
            f"Mode: restart={int(cfg.restart)} remote={cfg.remote or 'none'} "
            f"headless={cfg.headless or 'none'} docker={cfg.docker or 'none'} "
            f"headless_local={int(cfg.headless_local)} isolated={int(cfg.isolated)} "
            f"jobs={cfg.jobs} worker={cfg.worker or 'none'} only={cfg.only or 'all'}\n\n"
        )
        handle.write(
            "Visual cases store grim screenshots in `shots/<CASE>/` and tesseract checks "
            "new screen text for errors. Headless cases use exit codes, JSON, zmx, sockets "
            "and files as evidence and do not take screenshots.\n\n"
        )
        handle.write("| case | result | screenshot |\n| --- | --- | --- |\n")
        for case_id, title in plan:
            if case_id in per_case:
                handle.write(
                    f"| {case_id} {title} | {per_case[case_id]} | {shot_of.get(case_id, '-')} |\n"
                )
        handle.write(
            f"\ncases: {len(per_case)}  passed: {passed}  failed: {failed}  skipped: {skipped}\n"
            f"{evidence}\n"
        )
    print(
        f"\n----------------------------------------\n"
        f"cases: {len(per_case)}  passed: {passed}  failed: {failed}  skipped: {skipped}\n"
        f"report: {report}\nraw:    {ndjson}{evidence}",
        file=sys.stderr,
        flush=True,
    )
    return passed, failed, skipped
