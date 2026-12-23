from __future__ import annotations

import re
import shlex

from common import session_name


def test_docker_01_smoke(run):
    if not run.cfg.docker:
        run.skip_mode("needs --docker USER@HOST (the docker test machine)")
        return
    machine = run.cfg.docker_machine
    answered = machine.run(["hostname"])
    run.check(
        "the docker machine answers ssh",
        answered.code == 0 and bool(answered.out.strip()),
        answered.first(),
    )
    pong = machine.wait(lambda: machine.den_json("ping", "--json"), timeout=20)
    run.check(
        "the docker machine's dend answers den ping",
        isinstance(pong, dict) and pong.get("protocol_version") == 2,
        str(pong)[:200],
    )
    digits = re.sub(r"\D", "", run.cfg.stamp)
    session = f"ssh-docker-{digits}"
    machine.shell(
        f"setsid nohup den attach-session {session} >/tmp/{session}.log 2>&1 </dev/null &"
    )
    listed = machine.wait(
        lambda: any(row.get("name") == session for row in machine.den_list()),
        timeout=15,
    )
    run.check(
        "a bare session opens on the docker machine and is listed",
        bool(listed),
        session,
    )
    machine.shell(
        f"den kill --force {session} >/dev/null 2>&1; "
        f"pkill -f 'den gat[e].*{session}' 2>/dev/null; "
        f"rm -f /tmp/{session}.log; true"
    )
    gone = machine.wait(
        lambda: not any(row.get("name") == session for row in machine.den_list()),
        timeout=10,
    )
    run.check("the bare session kills cleanly", bool(gone), session)


def test_docker_02_no_systemd_or_optional_tools(run):
    if not run.cfg.docker:
        run.skip_mode("needs --docker USER@HOST (the disposable docker test machine)")
        return
    machine = run.cfg.docker_machine
    manager = machine.shell("systemctl is-system-running 2>&1 || true").out.strip()
    run.check("the container has no running systemd manager", manager != "running", manager)
    unit = machine.shell("systemctl --user is-active den.service 2>/dev/null || true").out.strip()
    run.check("dend is not supervised by a user unit", unit != "active", unit or "no user manager")
    pong = machine.wait(lambda: machine.den_json("ping", "--json"), timeout=20)
    run.check(
        "the manually started daemon answers without systemd or a compositor",
        isinstance(pong, dict) and pong.get("compositor") is False,
        str(pong)[:200],
    )
    digits = re.sub(r"\D", "", run.cfg.stamp)
    home = machine.shell('printf %s "$HOME"').out.strip()
    directory = f"{home}/ws/docker-{digits}"
    machine.shell(f"mkdir -p {shlex.quote(directory)}")
    opened = machine.den("open", directory, "--", "sh", "-c", "sleep 60")
    project = next(
        (session_name(line) for line in opened.text.splitlines() if session_name(line)),
        "",
    )
    run.check(
        "a detached workspace opens without systemd",
        opened.code == 0 and bool(project),
        opened.first(),
    )
    if project:
        listed = machine.wait(
            lambda: any(row.get("name") == project for row in machine.den_list()),
            timeout=15,
        )
        machine.den("kill", "--workspace", "--force", project)
        run.check("the no-systemd workspace is listed", bool(listed), project)
    sources = {
        tool: machine.shell(f"command -v {tool}").out.strip()
        for tool in ("fzf", "nvim")
    }
    if not all(sources.values()):
        run.skip("the docker image needs fzf and nvim for the with-tools half", gap=True)
        return
    moved = {}
    try:
        for tool, source in sources.items():
            disabled = f"{source}.den-test-disabled"
            proc = machine.shell(
                f"sudo mv {shlex.quote(source)} {shlex.quote(disabled)}"
            )
            moved[source] = disabled
            run.check(f"{tool} is absent for the without-tools half", proc.code == 0, proc.first())
        picked = machine.den("pick", input="")
        run.expect_code("den pick without fzf exits 1", 1, picked)
        target = f"{directory}/file.txt"
        machine.shell(f"printf 'one\\n' > {shlex.quote(target)}")
        edited = machine.shell(
            f"DEN_WORKSPACE=0123abcd-ws "
            f"XDG_RUNTIME_DIR=/tmp/den-no-nvim-{digits} "
            f"/opt/den-test/integrations/nvim/nvim-open {shlex.quote(target)} </dev/null"
        )
        run.expect_code("nvim-open without nvim exits 1", 1, edited)
        run.check(
            "the no-nvim error is actionable",
            "nvim-open: no Neovim" in edited.text,
            edited.first(),
        )
    finally:
        for source, disabled in reversed(list(moved.items())):
            machine.shell(
                f"sudo mv {shlex.quote(disabled)} {shlex.quote(source)}"
            )
    for tool, source in sources.items():
        restored = machine.shell(f"test -x {shlex.quote(source)} && echo yes || echo no").out.strip()
        run.check(f"{tool} is restored after the case", restored == "yes", source)
