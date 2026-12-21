from __future__ import annotations

import shlex
import struct
import zlib


def nvim_open() -> str:
    from common import ROOT

    return str(ROOT / "integrations" / "nvim" / "nvim-open")


def write_png(path, extra: bytes) -> None:
    """A real PNG: wl-copy advertises image/png only for a readable one."""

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
    if not run.local.has("wl-copy") or not run.local.has("wl-paste"):
        run.skip_mode("needs wl-clipboard")
        return
    text = f"den-clip-{run.cfg.stamp}"
    run.local.shell(f"wl-copy {shlex.quote(text)} >/dev/null 2>&1")
    run.check(
        "text copied here is readable here",
        run.local.shell("wl-paste --no-newline").out.strip() == text,
        "the text did not stay",
    )
    if not run.cfg.remote:
        run.skip_mode("needs --remote USER@HOST for the other half")
        return
    other = run.host.shell('wl-paste --no-newline 2>/dev/null').out.strip()
    run.check(
        "text did not cross, as documented",
        other != text,
        "text crossed although den carries image/png only",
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
        local_image = run.cfg.work("clip") / "pixel-local.png"
        write_png(local_image, b"local")
        run.local.shell(f"wl-copy --type image/png < {local_image} >/dev/null 2>&1")

        def host_offered() -> str:
            uid = run.host.shell("id -u").out.strip() or "1000"
            display = run.host.shell('printf %s "${WAYLAND_DISPLAY:-wayland-1}"').out.strip()
            return run.host.shell(
                f"export XDG_RUNTIME_DIR=/run/user/{uid} WAYLAND_DISPLAY={display or 'wayland-1'}; "
                "wl-paste --list-types 2>/dev/null"
            ).out

        arrived_back = bool(run.host.wait(lambda: "image/png" in host_offered(), timeout=10))
        run.check(
            "an image copied here reached the host's clipboard",
            arrived_back,
            f"the host clipboard offers: {host_offered().strip() or 'nothing'}",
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
        run.skip_mode("needs nvim")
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
    run.local.shell(
        f"nvim --headless --clean --listen '{socket}' --cmd 'set runtimepath^={stub.parent}' "
        ">/dev/null 2>&1 &",
        
    )
    run.check("the workspace's neovim listens on its socket", bool(run.local.wait(lambda: run.local.shell(f"test -S '{socket}'").code == 0, timeout=10)), socket)
    opened = run.local.shell(
        f"DEN_WORKSPACE='{project}' '{nvim_open()}' '{target}'",
        
    )
    shown = run.local.shell(f"nvim --server '{socket}' --remote-expr 'expand(\"%:p\")'").out.strip()
    run.check(
        "nvim-open put the file into the workspace's neovim",
        opened.code == 0 and shown == str(target),
        f"exit {opened.code}, opened '{shown}'",
    )
    run.local.shell("pkill -f 'nvim --headless --clean --listen'")
    if not run.local.wait(
        lambda: not run.local.shell("pgrep -f 'nvim --headless --clean --listen'").out.strip(),
        timeout=10,
    ):
        run.fail("the headless neovim did not go away")
    failed = run.local.shell(
        f"DEN_WORKSPACE='{project}' '{nvim_open()}' '{target}'",
        
    )
    run.check("with no neovim answering nvim-open fails loudly", failed.code != 0, f"exit {failed.code}")
    run.kill_workspace(project)
