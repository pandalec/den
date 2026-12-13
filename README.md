# den

Where the panda's sessions live while it's away — a niri-native session
multiplexer over [zmx](https://github.com/neurosnap/zmx) + Ghostty.
Stateless CLI client (`den`), state-owning daemon (`dend`).

## What den is — and isn't

den is an **integration layer, not a product**. It replaces nothing: zmx
stays the PTY server, Ghostty stays the renderer, Neovim demotes to one
launcher among many. Its scope is the one thing a terminal product
structurally cannot have — **compositor-native control**: window focus
verified by the compositor's focus event, per-project windows, WM-pluggable
placement, and reliable session reopen fixed at the orchestration layer.

Products like [Rex](https://www.superlogical.com/rex/docs/what-is-rex)
(terminal + multiplexer + clients, cross-platform) must render their own
everything and can never own window management. den is deliberately ~1% of
that surface — orchestration only — in exchange for what Rex will never do
on a Wayland tiling compositor. If your need is "my sessions everywhere,
from any device", Rex already ships that; den serves "my sessions, *this
compositor*, reliably".

## Install & run

```
cargo build --release
cp target/release/den target/release/dend ~/.local/bin/
```

Run dend at login the designed way — one line in niri's config, next to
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

Design docs:

- [docs/den-design.md](docs/den-design.md) — system overview:
  architecture, session model, coupler, remotes, security
- [docs/dend-design.md](docs/dend-design.md) — the daemon
- [docs/den-cli-design.md](docs/den-cli-design.md) — the CLI client

Not yet implemented — M1 (core daemon + reliable focus) is next.
