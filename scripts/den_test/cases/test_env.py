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
        and status.get("protocol_version") == 2
        and isinstance(status.get("hosts"), list),
        str(status)[:160],
    )
    ping = run.local.den("ping")
    run.check(
        "ping reports protocol 2 and a den version",
        ping.out.startswith("protocol 2 - den "),
        ping.first(),
    )
    pong = run.local.den_json("ping", "--json")
    run.check(
        "ping --json reports the v2 protocol range",
        isinstance(pong, dict)
        and pong.get("protocol_version") == 2
        and pong.get("protocol_min") == 2,
        str(pong)[:160],
    )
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
        payload = '{"op":"list"}'
        own = run.local.run(
            ["timeout", "10", "socat", "-", f"UNIX-CONNECT:{socket}"],
            input=payload,
        )
        run.check(
            "the own uid gets an ok reply to a valid request",
            '"ok"' in own.text,
            own.first(),
        )
        foreign = run.local.run(
            ["sudo", "-n", "-u", "nobody", "socat", "-", f"UNIX-CONNECT:{socket}"],
            input=payload,
        )
        run.check(
            "another user gets no ok reply while the socket is mode 600",
            '"ok"' not in foreign.text,
            foreign.first(),
        )
        run.local.run(["chmod", "666", socket])
        try:
            peer = run.local.run(
                ["sudo", "-n", "-u", "nobody", "socat", "-", f"UNIX-CONNECT:{socket}"],
                input=payload,
            )
            run.check(
                "the daemon drops a foreign peer uid even on a world-writable socket",
                '"ok"' not in peer.text,
                peer.first(),
            )
        finally:
            run.local.run(["chmod", "600", socket])
    else:
        run.skip("foreign uid check needs socat and passwordless sudo", gap=True)


def command_names(text: str) -> list[str]:
    names = []
    in_commands = False
    for line in text.splitlines():
        if line == "Commands:":
            in_commands = True
            continue
        if not in_commands:
            continue
        if line and not line.startswith(" "):
            break
        if line.strip():
            names.append(line.strip().split(None, 1)[0])
    return names


def test_env_02_cli_surface(run):
    version = run.local.den("--version").out.strip()
    run.check("den --version names the version", version.startswith("den "), version)
    helped = run.local.den("--help")
    commands = command_names(helped.out)
    run.check(
        "--help lists the commands",
        {"open", "tab", "pick", "port", "doctor", "host", "config", "daemon"}.issubset(commands),
        helped.first(),
    )
    for command in commands:
        helped_command = (
            run.local.den("help")
            if command == "help"
            else run.local.den(command, "--help")
        )
        run.check(
            f"help of {command} answers",
            helped_command.code == 0,
        )
    for group in ("host", "config", "daemon"):
        helped_group = run.local.den(group, "--help")
        for command in command_names(helped_group.out):
            if command == "help":
                continue
            run.check(
                f"help of {group} {command} answers",
                run.local.den(group, command, "--help").code == 0,
            )
    run.check(
        "help of hidden pick-workspace answers",
        run.local.den("pick-workspace", "--help").code == 0,
    )
    for command in ("tool", "path", "pick-dir", "remote-attach"):
        run.expect_code(
            f"legacy {command} is rejected",
            2,
            run.local.den(command, "--help"),
        )
    bash_compl = run.local.shell("den completions bash | bash -n")
    run.expect_code("completions bash parses", 0, bash_compl)
    if run.local.has("fish"):
        fish_compl = run.local.shell("den completions fish | fish -n")
        run.expect_code("completions fish parses", 0, fish_compl)
    else:
        run.skip("fish is not installed", gap=True)
    unknown = run.local.den("nosuchcommand")
    run.expect_code("an unknown subcommand is refused by the argument parser", 2, unknown)
    legacy_flags = (
        ("open", "--window", "/tmp"),
        ("kill", "--project", "--force", "nosuchsession"),
        ("capture", "--screen", "nosuchsession"),
    )
    for argv in legacy_flags:
        run.expect_code(
            f"legacy {argv[1]} is rejected",
            2,
            run.local.den(*argv),
        )
    for kind in ("project", "tool"):
        result = run.local.den("list", "--kind", kind)
        run.check(
            f"legacy list kind {kind} is rejected",
            result.code != 0,
            f"exit {result.code}: {result.first()}",
        )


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
