# den

Where the panda's sessions live while it's away.

`den` is the sessions layer for my desktop: one panel, one command, sessions
that survive closed windows, dead terminals, daemon restarts — and my other
machines are just more session sources.

## What it is

Not a terminal. Not a multiplexer. den replaces nothing:

- **zmx** keeps the PTYs
- **Ghostty** renders
- **niri** manages the windows
- **nvim** is just a launcher, one among many

den is the glue between them: a stateless CLI (`den`), a state-owning
daemon (`dend`). The daemon owns the registry, polls zmx, watches the
compositor, and speaks one small JSON protocol over a local socket. The
panel, nvim, scripts, agents — everyone is a client of the same socket.
Nothing is nvim-centric anymore.

## What it should be

- Sessions I can close and reopen without thinking. Focus that never lies
  — the compositor confirms it, not a terminal pointer.
- One window per project, tools as tabs in it, managed by the compositor.
- ssh sessions that live on the server, not in my terminal. Close
  everything, come back later, everything is still there.
- My two PCs know each other's sessions: `den open proj` finds the project
  wherever it is running. No addresses from memory.
- A panel that shows what needs me — which agent is working, which build
  is blocked — and pings me when that changes.

## What works (after all milestones)

| Milestone | You get |
| --- | --- |
| M1 | `den open/ssh/focus/kill`, reliable reopen after window close, fish wrappers swapped (`s`, `n`, `ns`) |
| M2 | tools as tabs in the project window, any launcher, `den restore` |
| M3a | socket API + event stream; noctalia panel on the bus |
| M3b | `den host add`, remote sessions in the panel, two-PC pickup |
| M4 | OSC 7501 status badges + attention pings |
| later | `tools = "local"` (sshfs), Hyprland/Sway couplers, agent skill |

Status: not implemented. The design is done and reviewed — see
[docs/](docs/). M1 (core daemon + reliable focus) is next.

## Dependencies

Hard: [zmx](https://github.com/neurosnap/zmx) (PTY server), ghostty
(renderer), niri (coupler backend v1).

Optional: fzf (`den pick`), ssh/scp (remote hosts).

Everything else is plain local sockets and env vars. No ports, no telemetry,
no second credential store — remote security is your ssh config, unweakened.
