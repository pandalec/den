from __future__ import annotations

import re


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
        isinstance(pong, dict) and "protocol_version" in pong,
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
