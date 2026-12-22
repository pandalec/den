from __future__ import annotations

import hashlib
import os
from pathlib import Path

from common import config_file


def hosts_file() -> Path:
    base = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
    return base / "den" / "hosts.toml"


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest() if path.exists() else ""


def test_err_01_local_error_codes(run):
    run.expect_code("not-found (focus)", 1, run.local.den("focus", "nosuchsession"))
    run.expect_code("not-found (capture)", 1, run.local.den("capture", "nosuchsession"))
    run.expect_code("invalid-argument (open a file)", 1, run.local.den("open", "/etc/hostname"))
    first_dir = run.workspace_dir("x") / "testdir"
    first_dir.mkdir(parents=True, exist_ok=True)
    first = run.open_workspace(first_dir)
    second_dir = run.workspace_dir("y") / "testdir"
    second_dir.mkdir(parents=True, exist_ok=True)
    second = run.open_workspace(second_dir)
    run.check(
        "the two workspaces named testdir are open",
        bool(first)
        and bool(second)
        and first != second
        and run.wait_listed(first)
        and run.wait_listed(second),
        f"{first or 'no name'} {second or 'no name'}",
    )
    ambiguous = run.local.den("focus", "testdir")
    run.expect_code("ambiguous (two workspaces named testdir)", 3, ambiguous)
    run.expect_code("invalid-argument (host name)", 1, run.local.den("host", "add", "bad host name"))
    run.kill_workspace(first)
    run.kill_workspace(second)


def ssh_config_path() -> Path:
    return Path(os.environ.get("HOME", "~")).expanduser() / ".ssh" / "config"


def ensure_ssh_entry(marker: str, entry: str) -> None:
    config = ssh_config_path()
    text = config.read_text() if config.exists() else ""
    if marker not in text:
        config.parent.mkdir(parents=True, exist_ok=True)
        config.write_text(text + entry)


def ssh_config_entry() -> str:
    return (
        "Host den-z\n"
        "  HostName 127.0.0.1\n"
        "  Port 2299\n"
        "  BatchMode yes\n"
        "  ConnectTimeout 1\n"
        "  StrictHostKeyChecking no\n"
        "  UserKnownHostsFile /dev/null\n"
    )


def live_ssh_config_entry() -> str:
    home = Path(os.environ.get("DEN_TEST_REAL_HOME") or Path.home())
    key = home / ".ssh" / "id_ed25519"
    return (
        "Host den-live\n"
        "  HostName 127.0.0.1\n"
        "  Port 22\n"
        "  User panda\n"
        f'  IdentityFile "{key}"\n'
        "  IdentitiesOnly yes\n"
        "  BatchMode yes\n"
        "  ConnectTimeout 2\n"
        "  StrictHostKeyChecking no\n"
        "  UserKnownHostsFile /dev/null\n"
    )


def test_err_03_host_key_errors(run):
    ensure_ssh_entry("Host den-live", live_ssh_config_entry())
    before = digest(hosts_file())
    wrong = run.local.run(
        [
            "timeout",
            "15",
            "den",
            "host",
            "add",
            "panda@den-live",
            "--fingerprint",
            "SHA256:AAAAnotakey",
        ],
        input="",
    )
    run.expect_code("a wrong fingerprint is refused", 1, wrong)
    no_terminal = run.local.run(
        ["timeout", "15", "den", "host", "add", "panda@den-live"],
        input="",
    )
    run.expect_code("no fingerprint without a terminal is refused", 1, no_terminal)
    run.check(
        "the refusal lists the scanned fingerprint and names the missing terminal",
        "not a terminal" in no_terminal.text and "SHA256:" in no_terminal.text,
        no_terminal.first(3),
    )
    run.check("hosts.toml unchanged by the refusals", digest(hosts_file()) == before)


def test_err_02_remote_error_codes(run):
    ensure_ssh_entry("Host den-z", ssh_config_entry())
    before = digest(hosts_file())
    add = run.local.den(
        "host", "add", "panda@den-z", "--fingerprint", "SHA256:AAAAnotakey", input=""
    )
    run.expect_code("host add to a host that does not answer", 2, add)
    run.check("the failed add wrote nothing to hosts.toml", digest(hosts_file()) == before)
    opened = run.local.den("open", "--mode", "ssh", "panda@den-z:/tmp", input="")
    run.expect_code("an open onto a host that does not answer is unreachable-host", 2, opened)
    run.skip("the claim-refusal half needs the move of RMT-07, which needs the viewer of REC-02", gap=True)


def test_err_05_unasserted_error_codes(run):
    run.expect_code(
        "invalid-argument (mount bogus target)", 1, run.local.den("mount", "bogus-target")
    )
    run.expect_code("restore without a workspace exits 1", 1, run.local.den("restore"))
    run.expect_code(
        "invalid-argument (tab with a nonexistent program)",
        1,
        run.local.den("tab", "nonexistent-program", str(run.workspace_dir("err5"))),
    )
    ensure_ssh_entry("Host den-z", ssh_config_entry())
    ensure_ssh_entry("Host den-live", live_ssh_config_entry())
    reachable = run.local.run(["ssh", "panda@den-live", "true"], input="")
    if reachable.code != 0:
        run.skip(
            f"the reachable unregistered host needs the VM test ssh key: {reachable.first(3)}",
            gap=True,
        )
        return
    before = digest(hosts_file())
    unregistered = run.local.den(
        "open", "--mode", "ssh", "panda@den-live:/tmp", input=""
    )
    run.expect_code(
        "a reachable unregistered host is not-provisioned",
        1,
        unregistered,
    )
    dead = run.local.den("open", "--mode", "ssh", "panda@den-z:/tmp", input="")
    run.expect_code(
        "an unreachable unregistered host reports unreachable-host",
        2,
        dead,
    )
    run.check("both refused opens leave hosts.toml unchanged", digest(hosts_file()) == before)


def test_err_06_host_and_config_error_paths(run):
    hosts_path = hosts_file()
    saved = hosts_path.read_text() if hosts_path.exists() else None
    try:
        hosts_path.parent.mkdir(parents=True, exist_ok=True)
        hosts_path.write_text('hosts = ["broken"\n')
        broken = run.local.den("host", "remove", "--keep", "nobody@127.0.0.1")
        run.expect_code("host remove with a broken hosts.toml is an io error", 1, broken)
        run.check(
            "the io error names hosts.toml",
            "hosts.toml" in broken.text,
            broken.first(),
        )
    finally:
        if saved is None:
            hosts_path.unlink(missing_ok=True)
        else:
            hosts_path.write_text(saved)
    gone = run.local.den("host", "remove", "--keep", "nobody@127.0.0.1")
    run.check(
        "host remove of an unregistered host warns but exits 0",
        gone.code == 0 and "warning" in gone.text.lower() and "not in hosts.toml" in gone.text,
        f"exit {gone.code}: {gone.first()}",
    )
    config = config_file("den.toml")
    saved_config = config.read_text() if config.exists() else None
    try:
        config.parent.mkdir(parents=True, exist_ok=True)
        config.write_text('[tab_title]\nmode = "tab"\n')
        run.check(
            "reload accepts a valid config",
            run.local.den("config", "reload").code == 0,
        )
        config.write_text('[tab_title]\nmode = "bogus"\n')
        bad = run.local.den("config", "reload")
        run.check(
            "reload of an invalid file fails and keeps the old config",
            bad.code == 1 and "keeping" in bad.text.lower(),
            f"exit {bad.code}: {bad.first()}",
        )
        run.check(
            "the daemon still answers after the bad reload",
            run.local.den("ping").code == 0,
        )
        config.write_text('[tab_title]\nmode = "tab"\n')
        run.check(
            "reload accepts the valid config again",
            run.local.den("config", "reload").code == 0,
        )
    finally:
        if saved_config is None:
            config.unlink(missing_ok=True)
        else:
            config.write_text(saved_config)
        run.local.den("config", "reload")


def test_err_07_dead_registered_host_after_restart(run):
    if not run.cfg.restart:
        run.skip_mode("needs --restart (daemon restart)")
        return
    ensure_ssh_entry("Host den-z", ssh_config_entry())
    hosts_path = hosts_file()
    saved = hosts_path.read_text() if hosts_path.exists() else None
    try:
        hosts_path.parent.mkdir(parents=True, exist_ok=True)
        hosts_path.write_text('hosts = ["panda@den-z"]\n')
        run.check("the daemon restarts with the dead host registered", run.dend_restart())
        dead = run.local.den("ssh", "panda@den-z", input="")
        run.expect_code("ssh to a dead registered host is unreachable-host", 2, dead)
    finally:
        if saved is None:
            hosts_path.unlink(missing_ok=True)
        else:
            hosts_path.write_text(saved)
        run.dend_restart()
