# den

Where the panda's sessions live while it's away.

`den` is the sessions layer for my desktop: one panel, one command, sessions
that survive closed windows, dead terminals, daemon restarts - and my other
machines are just more session sources.

## What it is

Not a terminal. Not a multiplexer. den replaces nothing:

- **zmx** keeps the PTYs
- **Ghostty** renders
- **niri** manages the windows
- **whatever you work in** - editor, shell, anything - is a configured
  launcher, not an assumption

den is the glue between them: a stateless CLI (`den`), a state-owning
daemon (`dend`). The daemon owns the registry, polls zmx, watches the
compositor, and speaks one small JSON protocol over a local socket. The
panel, editors, scripts, agents - everyone is a client of the same
socket. Nothing is hardwired to a specific editor or terminal.

## What it should be

- Sessions I can close and reopen without thinking. Focus that never lies
  - the compositor confirms it, not a terminal pointer.
- One window per project, tools as tabs in it, managed by the compositor.
- ssh sessions that live on the server, not in my terminal. Close
  everything, come back later, everything is still there.
- My two PCs know each other's sessions: `den open proj` finds the project
  wherever it is running. No addresses from memory.
- A panel that shows what needs me - which agent is working, which build
  is blocked - and pings me when that changes.

## What works

| | Milestone | You get |
| --- | --- | --- |
| ✓ | M1 | `den open/ssh/focus/kill`, reliable reopen after window close, fish wrappers swapped (`s`, `n`, `ns`) |
| ✓ | M2 | tools as tabs in the project window, any launcher, `den restore` |
| ✓ | M3a | `den events` NDJSON stream with resubscribe + gap resync; every state change publishes |
| ✓ | M3b | `den host add` (zmx push, linger check), remote polls, `host/session` addressing, `den ssh` on registered hosts creates the session on the remote, two-PC pickup |
| | M4 | OSC 7501 status badges + attention pings |
| | later | `tools = "local"` (sshfs), Hyprland/Sway couplers, agent skill |

M1, M2 and M3 are in and smoke-tested against the real stack (niri + zmx +
Ghostty, plus a live remote host for M3b). Design:
[docs/](docs/) ([overview](docs/den-design.md),
[dend](docs/dend-design.md), [CLI](docs/den-cli-design.md)).

## Install & run

```
cargo build --release
cp target/release/den target/release/dend ~/.local/bin/
```

Run dend at login the designed way - one line in niri's config, next to
your other `spawn-at-startup` entries:

```kdl
spawn-at-startup "den" "daemon"
```

dend must inherit the compositor session environment (`WAYLAND_DISPLAY`,
`NIRI_SOCKET`, session bus), so it starts from niri, not from a bare
systemd unit. If you prefer systemd supervision, use
[dist/den.service](dist/den.service) *and* import the environment first:

```kdl
spawn-at-startup "systemctl" "--user" "import-environment" "WAYLAND_DISPLAY" "NIRI_SOCKET"
```

## Dependencies

Hard: [zmx](https://github.com/neurosnap/zmx) (PTY server), ghostty
(renderer), niri (coupler backend v1).

Optional: fzf (`den pick`), ssh/scp (remote hosts).

Everything else is plain local sockets and env vars. No ports, no telemetry,
no second credential store - remote security is your ssh config, unweakened.
