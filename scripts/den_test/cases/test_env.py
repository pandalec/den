"""ENV: the daemon, the CLI and the socket."""

from __future__ import annotations

import json
import os


def test_env_01_daemon_health(run):
    if not run.local.has("den"):
        run.skip("den is not on PATH")
        return
    status = run.local.den_json("daemon", "status")
    run.check(
        "daemon status is JSON with version, protocol and a hosts array",
        isinstance(status, dict)
        and status.get("version")
        and status.get("protocol_version")
        and isinstance(status.get("hosts"), list),
        str(status)[:160],
    )
    ping = run.local.den("ping")
    run.check(
        "ping reports protocol 1 and a den version",
        ping.out.startswith("protocol ") and " - den " in ping.out,
        ping.first(),
    )
    run.check("ping --json parses", isinstance(run.local.den_json("ping", "--json"), dict))
    socket = f"{os.environ.get('XDG_RUNTIME_DIR') or '/run/user/%d' % os.getuid()}/den.sock"
    mode = run.local.run(["stat", "-c", "%a", socket]).out.strip()
    run.check("daemon socket is mode 600", mode == "600", f"mode {mode or 'missing'}")
    second = run.local.den("daemon")
    run.check(
        "a second daemon refuses to start",
        second.code != 0,
        f"exit {second.code}: {second.first()}",
    )
    if run.local.has("socat") and run.local.run(["sudo", "-n", "true"]).code == 0:
        foreign = run.local.run(
            ["sudo", "-n", "-u", "nobody", "socat", "-", f"UNIX-CONNECT:{socket}"],
            input='{"request":"list"}',
            
        )
        run.check(
            "another user gets no reply from the socket",
            '"ok"' not in foreign.text,
            foreign.first(),
        )
    else:
        run.skip_mode("foreign uid check needs socat and passwordless sudo")


def test_env_02_cli_surface(run):
    version = run.local.den("--version").out.strip()
    run.check("den --version names the version", version.startswith("den "), version)
    helped = run.local.den("--help")
    run.check("--help lists the commands", "open" in helped.out and "tool" in helped.out, helped.first())
    for command in ("open", "tool", "list", "kill", "focus", "capture", "status", "ssh"):
        run.check(f"help of {command} answers", run.local.den(command, "--help").code == 0)
    unknown = run.local.den("nosuchcommand")
    run.expect_code("an unknown subcommand is refused by the argument parser", 2, unknown)


def test_env_03_daemon_down(run):
    if not run.cfg.restart:
        run.skip_mode("needs --restart (stops the daemon)")
        return
    run.check("the daemon stopped", run.dend_stop())
    listing = run.local.den("list")
    run.check(
        "den list fails fast with the daemon down",
        listing.code != 0 and "timed out" not in listing.err,
        f"exit {listing.code}: {listing.first()}",
    )
    run.check("config check works with the daemon down", run.local.den("config", "check").code == 0)
    run.check("the daemon is back", run.dend_start())
