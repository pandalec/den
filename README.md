# den

Where the panda's sessions live while it's away.

The name works three ways: a den is where a bear dens up - and this bear
works in sessions, not trees. A den is also the small room at home where
you read and work. And D.E.N. stands for **Durable Environments for
Niri**: sessions that survive whatever happens around them, native to the
compositor.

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

## What you get

- `den open <dir>`: a directory as a persistent session, in your editor
  of choice or a plain shell
- `den focus <session>`: reopen after window close, daemon restart, even
  compositor restart - the registry reconciles, the session comes back
- `den tool <name>`: tools as tabs in the project window, one window per
  project
- `den ssh <host>`: remote sessions that live in the server's zmx, not in
  your terminal
- `den restore <project>`: everything a project owns, reattached in one
  command
- `den status`: what each tool session is doing (idle / working /
  blocked), read from the terminal escapes tools already emit - OSC 9;4
  progress (Claude Code), OSC 9 / 777 notifications - or den's own OSC 7501
- `den host add user@host`: register a remote; you confirm its host key,
  den pins it and provisions zmx there
- `den config check` / `den config reload`: validate den.toml without the
  daemon, apply it without a restart
- one JSON API and event stream on a local socket: panel, editor,
  scripts and agents are all the same kind of client

Early but working; the design docs in [docs/](docs/) describe the design
and its reasoning ([overview](docs/den-design.md), [dend](docs/dend-design.md),
[CLI](docs/den-cli-design.md)).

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
(renderer), niri (coupler backend v1), gdbus from glib2 (focusing an
existing Ghostty tab).

The Arch packages from the pandale repo declare these (`zmx` is satisfied
by the AUR's `zmx-bin`).

Optional: fzf (`den pick`), ssh/scp (remote hosts).

Everything else is plain local sockets and env vars. No ports, no telemetry,
no second credential store - remote security is your ssh config, unweakened.

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). den links niri's own IPC crate
(`niri-ipc`, GPL-3.0-or-later), so the project as a whole is GPL.
Programs that merely talk to `dend` over its socket are not covered.
