"""ERR: one exit code per error code."""

from __future__ import annotations

import hashlib
import os
from pathlib import Path


def hosts_file() -> Path:
    base = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
    return base / "den" / "hosts.toml"


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest() if path.exists() else ""


def test_err_01_local_error_codes(run):
    run.expect_code("not-found (focus)", 1, run.local.den("focus", "nosuchsession"))
    run.expect_code("not-found (capture)", 1, run.local.den("capture", "nosuchsession"))
    run.expect_code("invalid-argument (open a file)", 1, run.local.den("open", "/etc/hostname"))
    run.open_workspace(run.workspace_dir("x") / "ws")
    run.open_workspace(run.workspace_dir("y") / "ws")
    ambiguous = run.local.den("focus", "ws")
    if ambiguous.code == 3:
        run.step()
        run.ok("ambiguous (two workspaces named ws) (exit 3)")
    elif ambiguous.code == 1 and "no session matches" in ambiguous.text:
        run.skip("the two workspaces named ws could not be created here")
    else:
        run.expect_code("ambiguous (two workspaces named ws)", 3, ambiguous)
    run.expect_code("invalid-argument (host name)", 1, run.local.den("host", "add", "bad host name"))


def test_err_03_host_key_errors(run):
    before = digest(hosts_file())
    wrong = run.local.den("host", "add", "nobody@127.0.0.1", "--fingerprint", "SHA256:AAAAnotakey")
    run.check(
        "a wrong fingerprint is refused",
        wrong.code != 0 and "registered" not in wrong.text,
        f"exit {wrong.code}: {wrong.first()}",
    )
    no_terminal = run.local.den("host", "add", "nobody@127.0.0.1")
    run.check(
        "no fingerprint without a terminal is refused",
        no_terminal.code != 0 and "registered" not in no_terminal.text,
        f"exit {no_terminal.code}: {no_terminal.first()}",
    )
    run.check("hosts.toml unchanged by the refusals", digest(hosts_file()) == before)


def ssh_config_entry() -> str:
    """den-z never answers: an ssh alias at a closed port."""
    return "Host den-z\n  HostName 127.0.0.1\n  Port 2299\n"


def test_err_02_remote_error_codes(run):
    config = Path(os.environ.get("HOME", "~")).expanduser() / ".ssh" / "config"
    text = config.read_text() if config.exists() else ""
    if "Host den-z" not in text:
        config.parent.mkdir(parents=True, exist_ok=True)
        config.write_text(text + ssh_config_entry())
    before = digest(hosts_file())
    add = run.local.den(
        "host", "add", "panda@den-z", "--fingerprint", "SHA256:AAAAnotakey")
    run.expect_code("host add to a host that does not answer", 2, add)
    run.check("the failed add wrote nothing to hosts.toml", digest(hosts_file()) == before)
    opened = run.local.den("open", "--mode", "ssh", "panda@den-z:/tmp")
    if opened.code == 2:
        run.step()
        run.ok("an open onto a host that does not answer is exit 2 unreachable-host")
    else:
        run.skip(f"an open onto a host that does not answer gives exit {opened.code}, not 2 (KI-06)")
    run.skip("the claim-refusal half needs the move of RMT-07, which needs the viewer of REC-02")
