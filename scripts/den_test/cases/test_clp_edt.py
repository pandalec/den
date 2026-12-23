from __future__ import annotations

import os
import shlex
import shutil
import struct
import zlib


def nvim_open() -> str:
    from common import ROOT

    return str(ROOT / "integrations" / "nvim" / "nvim-open")


def write_png(path, extra: bytes) -> None:
    def chunk(kind: bytes, data: bytes) -> bytes:
        return (
            struct.pack(">I", len(data))
            + kind
            + data
            + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
        )

    header = struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0)
    body = zlib.compress(b"\x00\x11\x22\x33")
    path.write_bytes(
        b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", body) + chunk(b"IEND", b"") + extra
    )


def test_clp_01_text_stays_with_the_terminal(run):
    if run.cfg.headless_local or not os.environ.get("WAYLAND_DISPLAY"):
        run.skip_mode("needs a Wayland display for wl-clipboard")
        return
    if not run.local.has("wl-copy") or not run.local.has("wl-paste"):
        run.skip_mode("needs wl-clipboard")
        return
    text = f"den-clip-{run.cfg.stamp}"
    copied = run.local.shell(f"wl-copy {shlex.quote(text)} >/dev/null 2>&1")
    pasted = run.local.shell("wl-paste --no-newline")
    run.check(
        "text copied here is readable here",
        copied.code == 0 and pasted.code == 0 and pasted.out.strip() == text,
        f"copy={copied.code} paste={pasted.code} {pasted.first()}",
    )
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST for the other half")
        return
    other_text = f"den-host-clip-{run.cfg.stamp}"
    seeded = run.host.shell(f"wl-copy {shlex.quote(other_text)} >/dev/null 2>&1")
    other = run.host.shell("wl-paste --no-newline")
    run.check(
        "the other clipboard keeps its own text and never receives the unique string",
        seeded.code == 0
        and other.code == 0
        and other.out.strip() == other_text
        and text not in other.out,
        f"seed={seeded.code} paste={other.code} {other.first()}",
    )


def test_clp_02_images_both_ways(run):
    if not run.cfg.remote or not run.local.has("wl-paste"):
        run.skip_mode("needs --remote USER@HOST and wl-clipboard")
        return
    with run.clipboard_opt_in():
        directory = f"/home/{run.cfg.remote.split('@')[0]}/ws/clip-{run.cfg.stamp}"
        run.host.shell(f"mkdir -p '{directory}'")
        project = run.open_remote_workspace(directory)
        drawn = bool(project) and bool(
            run.host.wait(
                lambda: any(row.get("viewed_from") for row in (run.host.den_json("list", "-j") or [])),
                timeout=10,
            )
        )
        run.check("a tab of the host draws a session here", drawn, project or "no workspace")
        if not drawn:
            return
        image = run.cfg.work("clip") / "pixel.png"
        write_png(image, b"den")
        host_types = run.remote_clip_put(image)
        run.check(
            "the image is on the host's clipboard",
            "image/png" in host_types,
            host_types.strip() or "the host clipboard offers nothing",
        )
        def offered() -> str:
            return run.local.shell("wl-paste --list-types 2>/dev/null").out

        attempts = 0
        arrived = False
        while attempts < 3 and not arrived:
            attempts += 1
            if attempts > 1:
                run.remote_clip_put(image)
            arrived = bool(run.local.wait(lambda: "image/png" in offered(), timeout=10))
        detail = f"after {attempts} copies this clipboard offers: {offered().strip() or 'nothing'}"
        if not arrived:
            status = run.host.den_json("daemon", "status") or {}
            sockets = [
                f"{entry.get('host')} {entry.get('client_socket')} bound={entry.get('client_socket_bound')}"
                for entry in status.get("hosts", [])
            ]
            detail += "; the host's client sockets: " + ("; ".join(sockets) or "none")
        run.check("an image copied on the host reached this clipboard", arrived, detail)
        received_size = run.local.shell("wl-paste 2>/dev/null | wc -c").out.strip()
        run.check(
            "the image received here has the same byte count",
            arrived and received_size == str(image.stat().st_size),
            f"expected {image.stat().st_size}, got {received_size or 'no readback'}",
        )
        local_image = run.cfg.work("clip") / "pixel-local.png"
        write_png(local_image, b"local")
        run.local.shell(f"wl-copy --type image/png < {local_image} >/dev/null 2>&1")

        def host_shell(command: str):
            uid = run.host.shell("id -u").out.strip() or "1000"
            display = run.host.shell('printf %s "${WAYLAND_DISPLAY:-wayland-1}"').out.strip()
            return run.host.shell(
                f"export XDG_RUNTIME_DIR=/run/user/{uid} WAYLAND_DISPLAY={display or 'wayland-1'}; "
                + command
            )

        def host_offered() -> str:
            return host_shell("wl-paste --list-types 2>/dev/null").out

        arrived_back = bool(run.host.wait(lambda: "image/png" in host_offered(), timeout=10))
        run.check(
            "an image copied here reached the host's clipboard",
            arrived_back,
            f"the host clipboard offers: {host_offered().strip() or 'nothing'}",
        )
        host_size = host_shell("wl-paste 2>/dev/null | wc -c").out.strip()
        run.check(
            "the image received on the host has the same byte count",
            arrived_back and host_size == str(local_image.stat().st_size),
            f"expected {local_image.stat().st_size}, got {host_size or 'no readback'}",
        )
        if project:
            run.local.den("kill", "--workspace", "--force", project)
            run.host.shell(f"den kill --workspace --force '{project}'")


def test_clp_03_images_after_a_restart(run):
    if not run.cfg.remote or not run.cfg.restart or not run.local.has("wl-paste"):
        run.skip_mode("needs --remote USER@HOST --restart and wl-clipboard")
        return
    with run.clipboard_opt_in():
        directory = f"/home/{run.cfg.remote.split('@')[0]}/ws/clipr-{run.cfg.stamp}"
        run.host.shell(f"mkdir -p '{directory}'")
        project = run.open_remote_workspace(directory)
        drawn = bool(project) and bool(
            run.host.wait(
                lambda: any(row.get("viewed_from") for row in (run.host.den_json("list", "-j") or [])),
                timeout=10,
            )
        )
        image = run.cfg.work("clip") / "pixel.png"
        write_png(image, b"one")
        run.remote_clip_put(image)
        arrived = run.local.wait(
            lambda: "image/png" in run.local.shell("wl-paste --list-types 2>/dev/null").out, timeout=25
        )
        run.check("an image copied on the host arrives here before the restart", bool(arrived))
        run.check("the daemon on the host stopped and came back", run.remote_restart())
        forwards = run.local.shell(f'ls "{run.local.prep()["XDG_RUNTIME_DIR"]}"/clip-*.sock 2>/dev/null | wc -l')
        run.check("clipboard forward sockets are on this screen", int(forwards.out.strip() or 0) >= 1, forwards.out.strip())
        second = run.cfg.work("clip") / "pixel2.png"
        write_png(second, b"two")
        run.remote_clip_put(second)
        run.check(
            "a second image arrives without reopening the tab",
            bool(
                run.local.wait(
                    lambda: "image/png" in run.local.shell("wl-paste --list-types 2>/dev/null").out,
                    timeout=25,
                )
            ),
        )
        if project:
            run.local.den("kill", "--workspace", "--force", project)
            run.host.shell(f"den kill --workspace --force '{project}'")


def test_edt_01_editor_integration(run):
    if not run.local.has("nvim"):
        run.skip("editor integration needs nvim", gap=True)
        return
    directory = run.workspace_dir("edt")
    target = directory / "file.txt"
    target.write_text("one\ntwo\n")
    project = run.open_workspace(directory)
    run.check("the workspace is open", bool(project) and run.wait_listed(project), project)
    if not project:
        return
    runtime = run.local.prep()["XDG_RUNTIME_DIR"]
    share = project.split("-", 1)[0]
    socket = f"{runtime}/nvim/{share}.sock"
    run.local.shell(f"mkdir -p '{runtime}/nvim'")
    stub = run.cfg.work("rt") / "lua"
    stub.mkdir(parents=True, exist_ok=True)
    (stub / "den.lua").write_text(
        "local M = {}\n"
        "function M.edit(files, opts)\n"
        "  vim.cmd('edit ' .. vim.fn.fnameescape(files[1]))\n"
        "  return true\n"
        "end\n"
        "return M\n"
    )
    pid = run.spawn_detached(
        f"nvim --headless --clean --listen {shlex.quote(socket)} "
        f"--cmd {shlex.quote(f'set runtimepath^={stub.parent}')}"
    )
    try:
        listening = run.local.wait(
            lambda: run.local.shell(f"test -S {shlex.quote(socket)}").code == 0,
            timeout=10,
        )
        run.check("the workspace's neovim listens on its socket", bool(listening), socket)
        opened = run.local.shell(
            f"DEN_WORKSPACE={shlex.quote(project)} {shlex.quote(nvim_open())} "
            f"{shlex.quote(str(target))}"
        )
        shown = run.local.shell(
            f"nvim --headless --server {shlex.quote(socket)} --remote-expr 'expand(\"%:p\")'"
        ).out.strip()
        run.check(
            "nvim-open put the file into the workspace's neovim",
            opened.code == 0 and shown == str(target),
            f"exit {opened.code}, opened '{shown}'",
        )
    finally:
        run.stop_detached(pid)
        run.local.run(["rm", "-f", socket])
    run.check(
        "the headless neovim went away",
        not pid or run.local.run(["kill", "-0", pid]).code != 0,
        pid or "no pid",
    )
    failed = run.local.shell(
        f"DEN_WORKSPACE={shlex.quote(project)} {shlex.quote(nvim_open())} "
        f"{shlex.quote(str(target))}"
    )
    run.check("with no neovim answering nvim-open fails loudly", failed.code != 0, f"exit {failed.code}")
    run.kill_workspace(project)


def test_edt_02_editor_without_nvim(run):
    if not run.cfg.headless_local:
        run.skip_mode("needs --headless-local with a controlled PATH")
        return
    directory = run.workspace_dir("no-nvim")
    target = directory / "file.txt"
    target.write_text("one\n")
    bin_dir = run.cfg.work("no-nvim") / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    for program in ("bash", "realpath"):
        source = shutil.which(program)
        if source:
            (bin_dir / program).symlink_to(source)
    runtime = run.cfg.work("no-nvim") / "runtime"
    runtime.mkdir(parents=True, exist_ok=True)
    failed = run.local.shell(
        f"PATH={shlex.quote(str(bin_dir))} "
        f"XDG_RUNTIME_DIR={shlex.quote(str(runtime))} "
        f"DEN_WORKSPACE=0123abcd-ws {shlex.quote(nvim_open())} "
        f"{shlex.quote(str(target))} </dev/null"
    )
    run.expect_code("nvim-open without nvim exits 1", 1, failed)
    run.check(
        "the error names nvim-open and the missing editor",
        "nvim-open: no Neovim" in failed.text,
        failed.first(),
    )
    run.check(
        "the missing optional tools stay quiet",
        "command not found" not in failed.text,
        failed.first(),
    )
