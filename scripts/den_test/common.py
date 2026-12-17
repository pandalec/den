"""Shared machinery for the DEN-STD-001 cases: machines, den, results, report.

One case is one pytest test in `cases/`. A failing case stops at its first
failure, so a wedged surface cannot be waited out: the first FAIL raises and
`run.py` moves on to the next case.
"""

from __future__ import annotations

import contextlib
import json
import os
import shlex
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

OK = "OK"
FAIL = "FAIL"
SKIP = "SKIP"

HOST_POLL_WITHIN = 5.0 + 1.5
HOST_TABLE_SETTLE = HOST_POLL_WITHIN + 1.5


class CaseFailed(Exception):
    """The case stopped: its first failure is already recorded."""


def runtime_dir() -> str:
    return os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}"


def session_name(line: str) -> str:
    """The session named by an `open`/`tool` reply, either form of it."""
    if line.startswith("opened "):
        return line.split()[1]
    if line.endswith(" already open"):
        return line.split()[0]
    return ""


def token_windows(machine) -> dict[int, str]:
    """Windows still wearing den's correlation token: their tab never drew."""
    return {
        window["id"]: (window.get("title") or "")
        for window in machine.windows()
        if (window.get("title") or "").startswith("den:")
    }


def close_confirmation(machine) -> bool:
    """Whether ghostty asks before closing a surface with a running process."""
    proc = machine.shell("ghostty +show-config 2>/dev/null | grep -m1 '^confirm-close-surface'")
    return proc.out.strip().endswith("true")


def watcher_pids(machine) -> dict[int, int]:
    """`wl-paste --watch` processes as {pid: ppid}: one per clipboard bridge."""
    proc = machine.shell("ps -eo pid,ppid,args | grep '[w]l-paste --watch' || true")
    found = {}
    for line in proc.out.splitlines():
        fields = line.split(None, 2)
        if len(fields) >= 2 and fields[0].isdigit() and fields[1].isdigit():
            found[int(fields[0])] = int(fields[1])
    return found


def orphan_watchers(machine) -> list[int]:
    return sorted(pid for pid, parent in watcher_pids(machine).items() if parent == 1)


def socket_files(machine) -> list[str]:
    runtime = runtime_dir()
    proc = machine.shell(f"ls {runtime}/den-client-*.sock {runtime}/client-*.sock 2>/dev/null || true")
    return [line.strip() for line in proc.out.splitlines() if line.strip()]


def deaf_sockets(machine) -> list[str]:
    """Socket files on disk that nobody listens on."""
    files = socket_files(machine)
    if not files:
        return []
    listening = machine.shell("ss -xl 2>/dev/null || true").out
    return [path for path in files if path not in listening]


SHOT_TOOL = "grim"
OCR_TOOL = "tesseract"
# Text a green screen never shows. Anything else a case expects to read is its
# own business, and a case says so with `run.expect_errors()`.
ERROR_MARKS = (
    "panic",
    "Traceback (most recent call last)",
    "error:",
    "Error:",
    "command not found",
    "No such file or directory",
)
_TOOLS: dict[str, bool] = {}


def have_tool(name: str) -> bool:
    if name not in _TOOLS:
        _TOOLS[name] = Local().has(name)
    return _TOOLS[name]


def ocr(path: Path) -> list[str]:
    """The text a screenshot shows, one stripped line each."""
    proc = Local().run([OCR_TOOL, str(path), "stdout", "--psm", "6"])
    if proc.code != 0:
        return []
    return [line.strip() for line in proc.out.splitlines() if line.strip()]


def error_line(text: str) -> bool:
    return any(mark in text for mark in ERROR_MARKS)


def png_size(path: Path) -> tuple[int, int]:
    """(width, height) of a PNG file, or (0, 0) when it is not one."""
    if not path.exists():
        return 0, 0
    head = path.read_bytes()[:24]
    if len(head) < 24 or not head.startswith(b"\x89PNG\r\n\x1a\n") or head[12:16] != b"IHDR":
        return 0, 0
    return int.from_bytes(head[16:20], "big"), int.from_bytes(head[20:24], "big")


def wrapper_pids(machine) -> list[int]:
    proc = machine.shell("ps -eo pid,args | grep '[d]en remote-attach' || true")
    return sorted(
        int(line.split(None, 1)[0]) for line in proc.out.splitlines() if line.split(None, 1)[:1]
    )


def ensure_anchor(machine) -> set[int] | None:
    """ghostty quits with its last window, so the pass keeps one window of its own.

    Returns the ids it put up, an empty set when ghostty would not start, and
    None when ghostty was already running.
    """
    if machine.shell("pgrep -x ghostty").out.strip():
        return None
    machine.run(["niri", "msg", "action", "spawn", "--", "ghostty"])
    if not machine.wait(lambda: bool(machine.shell("pgrep -x ghostty").out.strip()), timeout=20):
        return set()
    machine.wait(lambda: bool(machine.windows()), timeout=20)
    return {window["id"] for window in machine.windows()}


def config_file(name: str) -> Path:
    base = os.environ.get("XDG_CONFIG_HOME") or str(Path.home() / ".config")
    return Path(base) / "den" / name


def niri_socket() -> str | None:
    """niri names its socket after the wayland display, so it has to be found."""
    try:
        names = sorted(
            n for n in os.listdir(runtime_dir()) if n.startswith("niri.") and n.endswith(".sock")
        )
    except OSError:
        return None
    return str(Path(runtime_dir(), names[0])) if names else None


@dataclass
class Result:
    """One line of results.ndjson, as the bash harness wrote them."""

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
    """A machine the cases drive. `Local` runs here, `Ssh` runs over ssh."""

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

    def windows(self) -> list[dict]:
        proc = self.run(["niri", "msg", "--json", "windows"])
        try:
            return json.loads(proc.out)
        except json.JSONDecodeError:
            return []

    def window_count(self) -> int:
        return len(self.windows())

    def focused_title(self) -> str:
        for window in self.windows():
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

    def den_list(self) -> list[dict]:
        value = self.den_json("list", "-j")
        return value if isinstance(value, list) else []

    def wait(self, predicate, timeout: float = 8, interval: float = 0.25):
        """Poll until predicate() is truthy; returns its last value either way."""
        deadline = time.monotonic() + timeout
        value = predicate()
        while not value and time.monotonic() < deadline:
            time.sleep(interval)
            value = predicate()
        return value

    def prep(self) -> dict[str, str]:
        """The environment a graphical command needs on this machine."""
        env = {
            "XDG_RUNTIME_DIR": runtime_dir(),
            "WAYLAND_DISPLAY": os.environ.get("WAYLAND_DISPLAY", "wayland-1"),
        }
        socket = niri_socket()
        if socket:
            env["NIRI_SOCKET"] = socket
        return env


class Local(Machine):
    name = "local"

    def run(self, argv, input=None, env=None):
        full_env = {**os.environ, **self.prep(), **(env or {})}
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
    """The other PC, reached the way a client reaches a host: over ssh."""

    def __init__(self, address: str) -> None:
        self.address = address
        self.name = address

    def run(self, argv, input=None, env=None):
        remote_env = " ".join(f"{shlex.quote(k)}={shlex.quote(v)}" for k, v in (env or {}).items())
        command = shlex.join(argv)
        if remote_env:
            command = f"{remote_env} {command}"
        # The env a graphical command needs there is the same shape as here.
        command = (
            f"export XDG_RUNTIME_DIR=\"{runtime_dir()}\" "
            f"WAYLAND_DISPLAY=\"${{WAYLAND_DISPLAY:-wayland-1}}\"; "
            f"export NIRI_SOCKET=$(ls \"$XDG_RUNTIME_DIR\" 2>/dev/null | grep '^niri\\.' "
            f"| head -1 | sed \"s|^|$XDG_RUNTIME_DIR/|\"); {command}"
        )
        return Local().run(["ssh", self.address, command], input=input)

    def hostname(self) -> str:
        return self.run(["hostname"]).out.strip()


@dataclass
class Config:
    remote: str | None = None
    headless: str | None = None
    restart: bool = False
    only: str | None = None
    out: Path = field(default_factory=lambda: ROOT / "target" / "test-reports" / "pytest")
    stamp: str = field(default_factory=lambda: time.strftime("%Y%m%dT%H%M%S"))
    band: str = "pytest"
    baseline_sessions: set[str] = field(default_factory=set)
    baseline_host_sessions: set[str] = field(default_factory=set)
    baseline_windows: set[int] = field(default_factory=set)
    pristine: dict[str, str | None] = field(default_factory=dict)

    def capture(self) -> None:
        """What the machine looked like before the first case ran."""
        ensure_anchor(self.local)
        self.baseline_sessions = {row.get("name", "") for row in Local().den_list()}
        if self.remote:
            self.baseline_host_sessions = {row.get("name", "") for row in self.host.den_list()}
        self.baseline_windows = {window["id"] for window in Local().windows()}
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
        """The server without a compositor: den-c in the vm rig."""
        return Ssh(self.headless) if self.headless else Local()

    def work(self, name: str) -> Path:
        path = Path("/tmp") / f"dentest-{self.stamp}" / name
        path.mkdir(parents=True, exist_ok=True)
        return path

    @property
    def shots(self) -> Path:
        path = self.out / "shots"
        path.mkdir(parents=True, exist_ok=True)
        return path


class Run:
    """One case: records what it saw and stops at the first failure."""

    def __init__(self, case_id: str, title: str, cfg: Config, results: list[Result]) -> None:
        self.case = case_id
        self.title = title
        self.cfg = cfg
        self.results = results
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

    def _record(self, status: str, note: str, abort: bool = True, errors_ok: bool = False) -> None:
        if self.steps == self.last_step:
            self.steps += 1
        self.last_step = self.steps
        self.results.append(Result(self.case, status, note, self.steps))
        if status == FAIL:
            self.status = FAIL
        elif status == SKIP and self.status is None:
            self.status = SKIP
        elif status == OK and self.status is None:
            self.status = "PASS"
        print(f"  {status:<4} {note}", file=sys.stderr, flush=True)
        if status != SKIP:
            self.look(status, errors_ok)
        if status == FAIL and abort:
            raise CaseFailed(note)

    def expect_errors(self) -> None:
        """This case is about failures, so error text on screen is the point."""
        self.errors_ok = True

    def baseline(self) -> None:
        """The screen the case starts from, so only text it adds is judged."""
        self.look(SKIP, True, name="00-before")

    def look(self, status: str, errors_ok: bool, name: str | None = None) -> None:
        """Photograph the step and refuse an error the case did not expect.

        Only text that was not on the previous screen counts: an error a case
        asked for stays where it was printed and must not fail the step after
        it.
        """
        stem = name or f"{self.steps:02d}-{status.lower()}"
        path = self.cfg.shots / self.case / f"{stem}.png"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.unlink(missing_ok=True)
        for tool, why in ((SHOT_TOOL, "grim"), (OCR_TOOL, "tesseract")):
            if have_tool(tool):
                continue
            self.results.append(
                Result(self.case, FAIL, f"no screenshot: {why} is not installed", self.steps)
            )
            self.status = FAIL
            raise CaseFailed(why)
        self.local.run([SHOT_TOOL, str(path)])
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

    def skip(self, note: str) -> None:
        """A capability is missing, so the release is not verified for this case."""
        self.step()
        self._record(SKIP, f"gap: {note}")

    def skip_mode(self, note: str) -> None:
        """This pass does not run the case by nature."""
        self.step()
        self._record(SKIP, f"mode: {note}")

    def stray_titles(self) -> str:
        tokens = token_windows(self.local)
        if not tokens:
            return ""
        listed = ", ".join(f"{ident} {title}" for ident, title in sorted(tokens.items()))
        return f" [tabs that never drew: {listed}]"

    def check(self, label: str, condition, detail: str = "", errors_ok: bool = False) -> bool:
        self.step()
        if condition:
            self._record(OK, label, errors_ok=errors_ok)
        else:
            self._record(FAIL, f"{label}{(': ' + detail) if detail else ''}{self.stray_titles()}")
        return bool(condition)

    def ran_ok(self, label: str, proc: Proc) -> bool:
        self.step()
        if proc.code == 0:
            self.ok(label)
            return True
        self._record(FAIL, f"{label}: exit {proc.code}: {proc.first()}{self.stray_titles()}")
        return False

    def expect_code(self, label: str, want: int, proc: Proc) -> bool:
        self.step()
        if proc.code == want:
            self._record(OK, f"{label} (exit {proc.code})", errors_ok=want != 0)
            return True
        self._record(FAIL, f"{label}: exit {proc.code}, want {want}: {proc.first()}{self.stray_titles()}")
        return False

    # -- sessions -------------------------------------------------------
    def project_dir(self, name: str) -> Path:
        path = self.cfg.work(self.case) / "proj" / name
        path.mkdir(parents=True, exist_ok=True)
        return path

    def is_listed(self, name: str) -> bool:
        return any(row.get("name") == name for row in self.local.den_list())

    def wait_listed(self, name: str, timeout: float = 15) -> bool:
        return bool(self.local.wait(lambda: self.is_listed(name), timeout=timeout))

    def is_drawn(self, name: str) -> bool:
        return any(
            row.get("name") == name and row.get("window_alive") for row in self.local.den_list()
        )

    def wait_drawn(self, name: str, timeout: float = 15) -> bool:
        return bool(self.local.wait(lambda: self.is_drawn(name), timeout=timeout))

    def wait_surface(self, name: str, timeout: float = 10) -> bool:
        def has_surface() -> bool:
            proc = self.local.run(["zmx", "print-env", name, "GHOSTTY_SURFACE_ID"])
            return bool(proc.out.strip())

        return bool(self.local.wait(has_surface, timeout=timeout))

    def spawn_detached(self, command: str) -> str:
        """Start a command that may not return on its own; returns its pid."""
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
        """The first `lines` of a streaming command, then stop the producer.

        `den events` keeps streaming when its reader goes away, so a pipe into
        `head` would wait for a process that never ends.
        """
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

    def stream_until(self, command: str, marker: str, window: float = 10) -> str:
        """The output of an interactive command up to `marker`, then stop it.

        A tab command never returns on its own, so a case that wants to read
        what it prints has to watch it from the outside and end it.
        """
        out = self.cfg.work(self.case) / "stream.out"
        pidfile = self.cfg.work(self.case) / "stream.pid"
        out.unlink(missing_ok=True)
        pidfile.unlink(missing_ok=True)
        self.local.shell(f"{{ {command} > {out} 2>&1 & echo $! > {pidfile}; }}")
        self.local.wait(
            lambda: out.exists() and marker in out.read_text(errors="replace"), timeout=window
        )
        text = out.read_text(errors="replace") if out.exists() else ""
        if pidfile.exists() and (pid := pidfile.read_text().strip()):
            self.local.run(["kill", pid])
        return text

    def open_project(self, path: Path, *extra: str) -> str:
        proc = self.local.den("open", str(path), *extra)
        name = ""
        for line in proc.text.splitlines():
            if session_name(line):
                name = session_name(line)
                break
        if not name:
            tail = Path(path).name
            for row in self.local.den_list():
                if row.get("name", "").endswith("-" + tail) and row.get("kind") == "project":
                    name = row["name"]
        return name

    def open_remote_project(self, path: str, *extra: str) -> str:
        """`den open <host>:<path>` here; returns the host's project name."""
        remote = self.cfg.remote or ""
        proc = self.local.den("open", f"{remote}:{path}", *extra)
        for line in proc.text.splitlines():
            if session_name(line):
                return session_name(line).split("/", 1)[-1]
        return ""

    @contextlib.contextmanager
    def config_saved(self):
        """Put den's config files back the way the case found them."""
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

    def close_focused(self) -> bool:
        for window in self.local.windows():
            if window.get("is_focused"):
                self.local.run(["niri", "msg", "action", "close-window", "--id", str(window["id"])])
                return True
        return False

    def client_socket(self) -> str:
        """The panel socket of a host this screen draws sessions of."""
        runtime = self.local.prep()["XDG_RUNTIME_DIR"]
        sockets = sorted(Path(runtime).glob("client-*.sock"))
        return str(sockets[0]) if sockets else ""

    def client_request(self, payload: str) -> str:
        socket = self.client_socket()
        if not socket:
            return ""
        return self.local.run(
            ["socat", "-", f"UNIX-CONNECT:{socket}"], input=payload + "\n"
        ).out

    def remote_clip_put(self, path: Path) -> str:
        """Copy an image into the other PC's clipboard, the way a person would.

        Returns the types the host clipboard offers afterwards, so a case can
        tell a copy that failed from a forward that did not arrive.
        """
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
        """Stop and start dend on the other PC, the way a person would."""
        host = self.host
        host.run(["systemctl", "--user", "restart", "den"])
        for _ in range(60):
            if host.den("daemon", "status").code == 0:
                return True
            if not host.shell("pgrep -x dend").out.strip():
                host.run(["pkill", "-x", "dend"])
                time.sleep(1)
                host.run(["niri", "msg", "action", "spawn", "--", "den", "daemon"])
            time.sleep(0.5)
        return host.den("daemon", "status").code == 0

    def open_tool(self, tool: str, path: Path, *argv: str) -> str:
        proc = self.local.den("tool", tool, str(path), *(["--", *argv] if argv else []))
        for line in proc.text.splitlines():
            if session_name(line):
                return session_name(line)
        return ""

    def kill_started(self) -> None:
        """Kill every session this case started, here and on the other PC."""
        for row in self.local.den_list():
            name = row.get("name") or ""
            if name and name not in self.start_state.get("sessions", set()):
                self.local.den("kill", "--project", "--force", name)
        if self.cfg.remote:
            for row in self.host.den_list():
                name = row.get("name") or ""
                if name and name not in self.cfg.baseline_host_sessions:
                    self.host.den("kill", "--project", "--force", name)

    def kill_project(self, name: str) -> None:
        if not name:
            return
        for _ in range(3):
            self.local.den("kill", "--project", "--force", name)
            if self.local.wait(lambda: not self.session_names(name), timeout=5):
                return

    def close_tabs(self) -> int:
        """Close every window this case put on screen."""
        mine = {int(ident) for ident in self.start_state.get("windows", set())}
        closed = 0
        for window in self.local.windows():
            if window["id"] not in mine:
                self.local.run(
                    ["niri", "msg", "action", "close-window", "--id", str(window["id"])])
                closed += 1
        if closed and not self.local.wait(lambda: not self.extra_windows(mine), timeout=15):
            self.restart_terminal()
        return closed

    def extra_windows(self, mine: set[int] | None = None) -> list[str]:
        mine = mine if mine is not None else {
            int(ident) for ident in self.start_state.get("windows", set())
        }
        return [str(window["id"]) for window in self.local.windows() if window["id"] not in mine]

    def restart_terminal(self) -> None:
        """Start ghostty again: a burst of surfaces wedges it, closes stop taking effect."""
        self.local.run(["pkill", "-x", "ghostty"])
        self.local.wait(lambda: not self.local.shell("pgrep -x ghostty").out.strip(), timeout=10)
        started = ensure_anchor(self.local)
        if not started:
            return
        self.cfg.baseline_windows |= started
        self.start_state["windows"] = {str(ident) for ident in started}

    def session_names(self, project: str) -> list[str]:
        return [
            row["name"]
            for row in self.local.den_list()
            if row.get("name") == project or row.get("name", "").startswith(project + ":")
        ]

    # -- daemon ---------------------------------------------------------
    def dend_stop(self) -> bool:
        self.local.run(["systemctl", "--user", "stop", "den"])
        for _ in range(20):
            pid = self.local.shell("pgrep -x dend | head -1").out.strip()
            if not pid:
                return True
            self.local.run(["kill", "-TERM", pid])
            time.sleep(0.25)
        pid = self.local.shell("pgrep -x dend | head -1").out.strip()
        if pid:
            self.local.run(["kill", "-KILL", pid])
        return not self.local.shell("pgrep -x dend").out.strip()

    def dend_start(self) -> bool:
        self.local.run(["systemctl", "--user", "start", "den"])
        for _ in range(40):
            if self.local.den("daemon", "status").code == 0:
                return True
            if not self.local.shell("pgrep -x dend").out.strip():
                self.local.run(["niri", "msg", "action", "spawn", "--", "den", "daemon"])
            time.sleep(0.25)
        return self.local.den("daemon", "status").code == 0

    def dend_restart(self) -> bool:
        return self.dend_stop() and self.dend_start()

    def state(self) -> dict[str, set[str]]:
        """What this case would have to clean up: leftovers the pass started without."""
        local = self.local
        windows = {str(window["id"]) for window in local.windows()}
        sessions = {row.get("name") or "" for row in local.den_list()}
        return {
            "sessions": sessions - self.cfg.baseline_sessions,
            "windows": windows - {str(w) for w in self.cfg.baseline_windows},
            "orphan watchers": {str(pid) for pid in orphan_watchers(local)},
            "tabs that never drew": {
                f"{ident} {title}" for ident, title in token_windows(local).items()
            },
            "attach wrappers": {str(pid) for pid in wrapper_pids(local)},
            "sockets without a listener": set(deaf_sockets(local)),
        }

    def clean(self) -> None:
        """Put the machine back the way the pass found it, whatever the case did."""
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
        for window in self.local.windows():
            if window["id"] not in self.cfg.baseline_windows:
                self.local.run(
                    ["niri", "msg", "action", "close-window", "--id", str(window["id"])])
        for pid in orphan_watchers(self.local) + wrapper_pids(self.local):
            self.local.run(["kill", "-9", str(pid)])
        for path in deaf_sockets(self.local):
            Path(path).unlink(missing_ok=True)

    def ensure_terminal(self) -> None:
        started = ensure_anchor(self.local)
        if started is None:
            return
        if not started:
            self.fail(f"{self.local.name}: ghostty is not running and did not start")
        self.cfg.baseline_windows |= started

    def reset(self) -> None:
        """Start the case from a machine the pass would recognise."""
        self.clean()
        self.ensure_terminal()
        self.start_state = self.state()

    def dirty(self, settle: float = HOST_TABLE_SETTLE) -> str:
        """What the case left behind, as a sentence; empty when it cleaned up.

        A session killed on the other PC is gone from this listing only after
        its host table is polled again.
        """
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

    def finish(self) -> None:
        left = self.dirty()
        if left and self.status != FAIL:
            self.step()
            self._record(FAIL, f"left the machine dirty: {left}", abort=False)
        self.clean()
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
    with report.open("w") as handle:
        handle.write("# den software test report (draft)\n\n")
        handle.write(f"Run: {cfg.stamp}\n\n")
        handle.write(f"Version under test: {den_version}\n\n")
        handle.write(f"Modus: restart={int(cfg.restart)} remote={cfg.remote or 'none'} only={cfg.only or 'all'}\n\n")
        handle.write(
            "Every step is photographed in `shots/<CASE>/`, and tesseract reads the screen "
            "back: a step whose new text carries an error fails its case, unless the case "
            "expects failures. The screen below is the last step of the case.\n\n"
        )
        handle.write("| case | result | screen |\n| --- | --- | --- |\n")
        for case_id, title in plan:
            if case_id in per_case:
                handle.write(
                    f"| {case_id} {title} | {per_case[case_id]} | {shot_of.get(case_id, '-')} |\n"
                )
        handle.write(
            f"\ncases: {len(per_case)}  passed: {passed}  failed: {failed}  skipped: {skipped}\n"
            f"\nscreens: {cfg.shots}\n"
        )
    print(
        f"\n----------------------------------------\n"
        f"cases: {len(per_case)}  passed: {passed}  failed: {failed}  skipped: {skipped}\n"
        f"report: {report}\nraw:    {ndjson}\nscreens: {cfg.shots}",
        file=sys.stderr,
        flush=True,
    )
    return passed, failed, skipped
