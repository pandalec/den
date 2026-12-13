# den

Where the panda's sessions live while it's away — a niri-native session
multiplexer over [zmx](https://github.com/neurosnap/zmx) + Ghostty.
Stateless CLI client (`den`), state-owning daemon (`dend`).

Design docs:

- [docs/den-design.md](docs/den-design.md) — system overview:
  architecture, session model, coupler, remotes, security
- [docs/dend-design.md](docs/dend-design.md) — the daemon
- [docs/den-cli-design.md](docs/den-cli-design.md) — the CLI client

Not yet implemented — M1 (core daemon + reliable focus) is next.
