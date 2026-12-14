# den

Where the panda's sessions live while it's away.

The name works three ways: a den is where a bear dens up - and this bear
works in sessions, not trees. A den is also the small room at home where
you read and work. And D.E.N. stands for **Durable Environments for
Niri**: sessions that survive whatever happens around them, native to the
compositor.

## Why den exists

den is what is left after three workarounds, each fixing the weakness of the
one before. The dates come from the author's dotfiles history.

1. **Neovim with toggleterm** (in the config since August 2025). The editor
   hosted its TUIs - lazygit, yazi, a shell - in terminal splits. Restarting
   Neovim killed every one of them.
2. **Ghostty tabs driven from Neovim** (October to December 2026). A
   homegrown module replaced toggleterm in October; in December the TUIs
   moved into real Ghostty tabs, with shell wrappers, a tab registry that
   survives `:restart` and a watchdog that probed the Neovim socket. The
   TUIs were still owned by Neovim's process tree, so a restart or a crash
   still took them down.
3. **zmx** (9 December 2026). It keeps PTYs alive on its own, so a session
   outlives its window, its terminal and Neovim. That fixed the dying
   sessions and added glue: 33 "workspace:" commits in three days for zmx
   timeouts, retries and start-up gates, shell functions to create, attach
   and focus, and a panel (noctalia) that polled zmx and had to guess which
   window belonged to which session.

By then the real problem was visible: the control plane lived in Neovim and
in shell scripts. Every question - "which window is this session in", "is
that tool still running", "reopen the project" - was answered by glue that
only worked while the editor was alive. The design doc, written on 13
December, lists those couplings (`n.fish`, `__zmx_resume`,
`workspace/tabs.lua`, labels that encode which Neovim owns a tool) and two
findings that made the case: Ghostty's `present-surface` reports success for
any surface ID, so "focus the session" could silently focus nothing, and zmx
itself was never the weak part ([design doc, section 1](docs/den-design.md#1-problem)).

den moves that control plane into one small daemon that owns the registry,
watches the compositor (niri window IDs, not terminal pointers) and speaks
one socket protocol. Editor, panel, scripts and agents are all just
clients. Once den ran, the author's Neovim setup dropped
`tabs.lua`, `zmx.lua` and the start-up gate - 434 lines removed, 184 added -
and became a thin den client. Neovim is one configurable launcher among
others, so restarting it is boring again.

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
socket. No editor, file manager or git UI is hardwired; the terminal
(Ghostty) and compositor (niri) are the two fixed parts today.

## What it should be

- Sessions I can close and reopen without thinking. Focus that never lies
  - the compositor confirms it, not a terminal pointer.
- One window per project, tools as tabs in it, managed by the compositor.
- ssh sessions that live on the server, not in my terminal. Close
  everything, come back later, everything is still there.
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

den is young: it works daily for its author, and the interfaces below are
the ones meant to stay stable. Known limits are listed under
[Limits](#limits).

## Your tools, not mine

den ships no opinion about your editor, file manager or git UI. They are
commands in a config file:

```toml
# ~/.config/den/den.toml
[launcher]
command = "nvim"                    # the program for new project sessions

[[project.autostart]]               # tools opened with every project
name = "files"
cmd = "yazi"
```

```
den tool yazi          # any program is a tool tab
den tool lazygit
```

Changing the launcher (for example to a plain shell: `command = "fish"`) or
the tool tabs is a one-line change. The examples are the tools the author
runs; any other program follows the same pattern. See the
[how-to](docs/howto.md) for the complete configuration reference.

## Install & run

Requirements: Linux, [niri](https://github.com/YaLTeR/niri),
[Ghostty](https://ghostty.org), [zmx](https://github.com/neurosnap/zmx) and
`gdbus` (glib2). Optional: `fzf` for `den pick`, `ssh`/`scp` for remote
hosts.

Arch Linux: [packaging/aur](packaging/aur/) holds the PKGBUILD for the
packages `den-session` (source build) and `den-session-bin` (prebuilt), not
yet published to the AUR. The AUR's `den` is an unrelated tool that installs
the same `/usr/bin/den`, so these packages conflict with it and have another
name.

From source (Rust 1.88 or newer):

```
cargo build --release
install -Dm755 -t ~/.local/bin target/release/den target/release/dend
```

Start the daemon from niri, next to your other `spawn-at-startup` entries:

```kdl
spawn-at-startup "den" "daemon"
```

dend must inherit the compositor session environment (`WAYLAND_DISPLAY`,
`NIRI_SOCKET`, session bus), so it starts from niri, not from a bare
systemd unit. For systemd supervision use [dist/den.service](dist/den.service)
(source install; the Arch package ships its own `den.service` for `/usr/bin`)
*and* import the environment first:

```kdl
spawn-at-startup "systemctl" "--user" "import-environment" "WAYLAND_DISPLAY" "NIRI_SOCKET"
```

Then:

```
den daemon status
den open ~/Git/some-project
```

Everything else - remote hosts, status badges, scripting, troubleshooting -
is in the [how-to](docs/howto.md).

## Documentation

- [docs/howto.md](docs/howto.md) - recipes and the `den.toml` reference
- [integrations/](integrations/) - the yazi-to-Neovim setup as a copyable
  pattern
- [docs/protocol.md](docs/protocol.md) - the socket protocol, for writing
  clients (panels, editor plugins, scripts)
- design: [overview](docs/den-design.md), [dend](docs/dend-design.md),
  [CLI](docs/den-cli-design.md) - why it is built the way it is. Where a
  design doc and the code disagree, the code is right; please report it.

## Limits

- One compositor (niri) and one terminal (Ghostty) are implemented. Each
  sits behind a small trait (`coupler.rs`, `terminal.rs`), so another
  backend is a new implementation of that trait, but nothing selects one by
  config yet. A terminal must be able to open a tab in an existing window.
- Remote sessions show liveness but no working/blocked status.
- Project identity is a hash of the path relative to `$HOME` (absolute
  outside it), so two machines find each other's projects when the project
  sits at the same place below each home directory. Upgrading from den
  0.2.x renames projects: sessions created before keep their old names, see
  [Upgrading](docs/howto.md#upgrading).
- `den host add` copies your local zmx to the host: same CPU architecture
  only.
- `den send` text is visible in the process list while the command runs.

## Dependencies and trust

Everything else is plain local sockets and env vars. No ports, no telemetry,
no second credential store - remote security is your ssh config, unweakened.
Details in the security section of the [design overview](docs/den-design.md).

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). den links niri's own IPC crate
(`niri-ipc`, GPL-3.0-or-later), so the project as a whole is GPL.
Programs that merely talk to `dend` over its socket are not covered.
