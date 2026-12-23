#!/usr/bin/env python3
import argparse
import base64
import json
import os
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time

TAB = "abcd1234-den:vibe"
PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d4948445200000002000000020802000000fdd4"
    "9a730000001349444154789c63f8cfc0f09f81010cfe3330000b7d02fe391d"
    "216e0000000049454e44ae426082"
)
PNG2 = bytes.fromhex(
    "89504e470d0a1a0a0000000d49484452000000010000000108020000009077"
    "3d780000000c49444154789c63f8cfc000000301010018dd8db00000000049454e44ae426082"
)

failures = []
route_lines = []


def check(name, ok, detail=""):
    print(("ok    " if ok else "FAIL  ") + name + (f"  {detail}" if detail else ""), flush=True)
    if not ok:
        failures.append(name)


def read_line(sock, timeout=10):
    sock.settimeout(timeout)
    buf = b""
    while not buf.endswith(b"\n"):
        chunk = sock.recv(1)
        if not chunk:
            break
        buf += chunk
    return buf.decode()


def ask(path, request):
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(10)
    s.connect(path)
    s.sendall((json.dumps(request) + "\n").encode())
    reply = json.loads(read_line(s))
    s.close()
    return reply


def start_zmx_session(state, arrival):
    path = os.path.join(state, "zmx", TAB)
    if os.path.exists(path):
        os.unlink(path)
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(path)
    srv.listen(4)

    def frame(payload):
        return bytes([1, 1, 0, 0]) + struct.pack("<I", len(payload)) + payload

    def handle(conn):
        header = conn.recv(8)
        check("dend tails the tab session", header[:1] == b"\x17", f"tag={header[:1]}")
        conn.sendall(frame(b"\x1b]9;build needs you\x07"))
        for _ in range(300):
            if os.path.exists(arrival):
                break
            time.sleep(0.1)
        conn.sendall(frame(b"\x1b]9;4;1;0\x07"))
        time.sleep(30)

    while True:
        conn, _ = srv.accept()
        threading.Thread(target=handle, args=(conn,), daemon=True).start()


def start_route(state):
    path = os.path.join(state, "route.sock")
    if os.path.exists(path):
        os.unlink(path)
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(path)
    srv.listen(4)

    def handle(conn):
        while True:
            line = read_line(conn)
            if not line:
                return
            route_lines.append(line.strip())
            conn.sendall(b'{"ok":{}}\n')

    while True:
        conn, _ = srv.accept()
        threading.Thread(target=handle, args=(conn,), daemon=True).start()


def clip_image():
    types = subprocess.run(["wl-paste", "--list-types"], capture_output=True, text=True).stdout
    for mime in types.split():
        if mime.startswith("image/"):
            data = subprocess.run(["wl-paste", "--type", mime], capture_output=True).stdout
            return mime, data
    return None, None


def saved_clipboard():
    mime, data = clip_image()
    if mime:
        return mime, data
    text = subprocess.run(["wl-paste", "--no-newline"], capture_output=True).stdout
    return (None, text) if text else (None, None)


def restore_clipboard(saved):
    mime, data = saved
    if mime:
        subprocess.run(["wl-copy", "--type", mime], input=data)
    elif data:
        subprocess.run(["wl-copy"], input=data)
    else:
        subprocess.run(["wl-copy", "--clear"])


def set_clip_image(mime, data):
    subprocess.run(["wl-copy", "--type", mime], input=data, check=True)


def wait_for(fn, tries=100):
    for _ in range(tries):
        found = fn()
        if found:
            return found
        time.sleep(0.1)
    return None


def first(route_lines, op):
    for line in route_lines:
        parsed = json.loads(line)
        if parsed.get("op") == op:
            return parsed
    return None


def main():
    parser = argparse.ArgumentParser(
        description=(
            "Start a dend with its own runtime, config and state directories and "
            "drive it over its socket: does the host relay a tab's status to the "
            "screen that views it, and do copied images cross both ways. Needs a "
            "Wayland session with wl-clipboard and a built dend."
        )
    )
    parser.add_argument("--dend", default="target/debug/dend")
    parser.add_argument("--dir", default="/tmp/den-e2e")
    parser.add_argument("--wayland", default=os.environ.get("WAYLAND_DISPLAY", ""))
    args = parser.parse_args()

    if not os.access(args.dend, os.X_OK):
        print(f"no dend at {args.dend} (build it first)", file=sys.stderr)
        return 2
    runtime = os.environ.get("XDG_RUNTIME_DIR")
    if not runtime:
        print("XDG_RUNTIME_DIR is not set", file=sys.stderr)
        return 2
    wayland = args.wayland
    if not wayland:
        print("WAYLAND_DISPLAY is not set, pass --wayland", file=sys.stderr)
        return 2
    if not wayland.startswith("/"):
        wayland = os.path.join(runtime, wayland)
    if not os.path.exists(wayland):
        print(f"no Wayland socket: {wayland}", file=sys.stderr)
        return 2
    os.environ["WAYLAND_DISPLAY"] = wayland

    saved = saved_clipboard()
    state = args.dir
    shutil.rmtree(state, ignore_errors=True)
    for sub in ("run", "cfg/den", "state", "zmx", "bin"):
        os.makedirs(os.path.join(state, sub), exist_ok=True)
    os.chmod(os.path.join(state, "run"), 0o700)
    fake_zmx = os.path.join(state, "bin", "zmx")
    with open(fake_zmx, "w") as f:
        f.write(
            "#!/bin/sh\ncase \"$1\" in\n"
            f"  list) printf 'name={TAB}\\tclients=0\\tcreated=1700000000\\tcwd=/home/p\\tcmd=vibe\\tkind=tab\\tworkspace=abcd1234-den\\ttab=vibe\\n' ;;\n"
            "esac\nexit 0\n"
        )
    os.chmod(fake_zmx, 0o755)
    with open(os.path.join(state, "cfg/den/hosts.toml"), "w") as f:
        f.write('hosts = ["testhost"]\n')

    sock = os.path.join(state, "run/den.sock")
    arrival = os.path.join(state, "arrival")
    threading.Thread(target=start_zmx_session, args=(state, arrival), daemon=True).start()
    threading.Thread(target=start_route, args=(state,), daemon=True).start()
    time.sleep(0.3)

    env = dict(os.environ)
    env.update(
        XDG_RUNTIME_DIR=os.path.join(state, "run"),
        XDG_CONFIG_HOME=os.path.join(state, "cfg"),
        XDG_STATE_HOME=os.path.join(state, "state"),
        ZMX_DIR=os.path.join(state, "zmx"),
        PATH=os.path.join(state, "bin") + ":" + env["PATH"],
        # Only the variable is read at startup; nothing serves it, so no
        # window of the real desktop is ever touched.
        NIRI_SOCKET=os.path.join(state, "no-niri.sock"),
        RUST_LOG="den_daemon=debug,info",
    )
    log = open(os.path.join(state, "dend.log"), "wb")
    dend = subprocess.Popen([args.dend], env=env, stdout=log, stderr=subprocess.STDOUT)
    try:
        if not wait_for(lambda: os.path.exists(sock)):
            print("dend did not bind its socket", file=sys.stderr)
            return 2

        reply = ask(
            sock,
            {
                "op": "attach-session",
                "session": TAB,
                "route": os.path.join(state, "route.sock"),
                "client": "notebook",
            },
        )
        check("attach-session with a route is accepted", "ok" in reply, str(reply)[:120])
        relayed = wait_for(lambda: first(route_lines, "status"))
        check(
            "a screen that attaches late learns the status already there",
            relayed == {"op": "status", "session": TAB, "status": "blocked"},
            str(relayed),
        )

        route_lines.clear()
        open(arrival, "w").close()
        relayed = wait_for(lambda: first(route_lines, "status"))
        check(
            "a later status change is relayed to the screen",
            relayed == {"op": "status", "session": TAB, "status": "working"},
            str(relayed),
        )
        local = ask(sock, {"op": "status", "session": TAB})
        check(
            "the host's own status table agrees",
            local.get("ok", {}).get("status") == "working",
            str(local)[:120],
        )

        reply = ask(sock, {"op": "clipboard", "mime": "image/png", "data": base64.b64encode(PNG).decode()})
        check("a clipboard request is accepted", "ok" in reply, str(reply)[:120])
        mime, data = clip_image()
        check("the image lands on this machine's clipboard", data == PNG, f"{mime} {len(data or b'')} bytes")

        route_lines.clear()
        set_clip_image("image/png", PNG2)
        relayed = wait_for(lambda: first(route_lines, "clipboard"))
        check(
            "an image copied here is pushed to the screen",
            relayed is not None
            and relayed["mime"] == "image/png"
            and base64.b64decode(relayed["data"]) == PNG2,
            "no clipboard request" if relayed is None else f"{len(relayed['data'])} base64 chars",
        )

        route_lines.clear()
        ask(sock, {"op": "clipboard", "mime": "image/png", "data": base64.b64encode(PNG).decode()})
        time.sleep(1.5)
        check("an image written here is not echoed back", not first(route_lines, "clipboard"))

        clients = [f for f in os.listdir(os.path.join(state, "run")) if f.startswith("client-")]
        check("a client socket is bound for the registered host", len(clients) == 1, str(clients))
        if clients:
            reply = ask(
                os.path.join(state, "run", clients[0]),
                {"op": "clipboard", "mime": "image/png", "data": base64.b64encode(PNG).decode()},
            )
            check("a client request is accepted", "ok" in reply, str(reply)[:120])
            mime, data = clip_image()
            check("the clipboard has that image", data == PNG, f"{mime} {len(data or b'')} bytes")
    finally:
        dend.terminate()
        try:
            dend.wait(timeout=5)
        except subprocess.TimeoutExpired:
            dend.kill()
        log.close()
        restore_clipboard(saved)

    print()
    if failures:
        print(f"{len(failures)} failed: {failures}", flush=True)
        sys.stdout.flush()
        os._exit(1)
    print("all checks passed", flush=True)
    sys.stdout.flush()
    os._exit(0)


if __name__ == "__main__":
    sys.exit(main())
