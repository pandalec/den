# den

Where the panda's sessions live while the panda is away.

> [!NOTE]
> This project was developed with the help of AI tools.

The name has three meanings. A den is where a bear sleeps - and this bear
works in sessions, not in trees. A den is also the small room at home where
you read and work. And D.E.N. stands for **Durable Environments for
Niri**: sessions that stay alive when things around them break, built for
the compositor.

## Why den exists

I started with toggleterm inside Neovim. When I restarted Neovim, every TUI
in it died. I moved the TUIs into terminal tabs and joined them with shell
scripts. But they still belonged to Neovim, so a restart killed them too.
zmx fixed that - it keeps PTYs alive on its own. But it also added more
glue: scripts to create, attach and focus sessions, and a panel that polled
zmx and guessed which window belonged to which session.

The real problem was that the control plane lived in Neovim and in shell
scripts. It only worked while the editor was running. den moves it into one
small daemon. The daemon owns the registry, watches the compositor and
speaks one socket protocol. Editor, panel, scripts and agents are all
clients. Some glue remains - tools still call each other through small
scripts (see [integrations](integrations/)) - but it is thin. It no longer
decides where sessions live. Neovim is one configurable launcher among
others, so I can restart it and nothing breaks. The couplings that den
replaces and the findings behind it are in the
[design doc](docs/den-design.md#1-problem).

## What it is

Not a terminal. Not a multiplexer. den replaces nothing:

- **zmx** keeps the PTYs
- **Ghostty** renders
- **niri** manages the windows
- **whatever you work in** - editor, shell, anything - is a configured
  launcher, not an assumption

den is the glue between them: a stateless CLI (`den`) and a daemon that
owns the state (`dend`). The daemon owns the registry, polls zmx, watches
the compositor, and speaks one small JSON protocol over a local socket. The
panel, editors, scripts and agents are all clients of the same socket. den
does not fix any editor, file manager or git UI. Today, two parts are
fixed: the terminal (Ghostty) and the compositor (niri).

## What it should be

- Sessions I can close and reopen without thinking about it. Focus that is
  always correct - the compositor confirms it, not a terminal pointer.
- One window per project, with tools as tabs in it, managed by the
  compositor.
- ssh sessions that live on the server, not in my terminal. I close
  everything, come back later, and everything is still there.
- A panel that shows what needs me - which agent is working, which build
  is blocked - and tells me when that changes.

## What you get

- `den open <dir>`: a directory as a persistent session, in your editor
  of choice or a plain shell
- `den focus <session>`: reopen after a window close, a daemon restart, even
  a compositor restart - the registry reconciles and the session comes back
- `den tool <name>`: tools as tabs in the project window, one window per
  project
- `den ssh <host>`: remote sessions that live in the server's zmx, not in
  your terminal
- `den restore <project>`: everything a project owns, reattached with one
  command
- `den status`: what each tool session is doing (idle / working /
  blocked), read from the terminal escapes that tools already send - OSC 9;4
  progress (Claude Code), OSC 9 / 777 notifications - or den's own OSC 7501
- `den host add user@host`: register a remote; you confirm its host key,
  den pins it and provisions zmx there
- `den config check` / `den config reload`: check den.toml without the
  daemon, apply it without a restart
- one JSON API and event stream on a local socket: panel, editor,
  scripts and agents are all the same kind of client

den is young. It works every day for me, and I plan to keep the interfaces
below stable. Known limits are listed under [Limits](#limits).

## Your tools, not mine

den has no opinion about your editor, file manager or git UI. They are
commands in a config file:

```toml
# ~/.config/den/den.toml
[launcher]
command = "nvim"                    # the program for new project sessions

[[project.autostart]]               # tools opened with every project
name = "files"
cmd = "yazi"
```

```bash
den tool yazi          # any program is a tool tab
den tool lazygit
```

To change the launcher (for example to a plain shell: `command = "fish"`)
or the tool tabs, you change one line. The examples are the tools I use.
Any other program works the same way. See the
[how-to](docs/howto.md) for the complete configuration reference.

## Install & run

Requirements: Linux, [niri](https://github.com/YaLTeR/niri),
[Ghostty](https://ghostty.org), [zmx](https://github.com/neurosnap/zmx) and
`gdbus` (glib2). Optional: `fzf` for `den pick`, `ssh`/`scp` for remote
hosts.

Arch Linux: [packaging/aur](packaging/aur/) has the PKGBUILD for the
packages `den-session` (source build) and `den-session-bin` (prebuilt). They
are not yet published to the AUR. The `den` package in the AUR is an
unrelated tool. It installs the same `/usr/bin/den`, so these packages
conflict with it and have another name.

From source (Rust 1.88 or newer):

```
cargo build --release
install -Dm755 -t ~/.local/bin target/release/den target/release/dend
```

Shell completion for bash and fish ships with the packages. For a source
install, generate it yourself:

```
den completions bash > ~/.local/share/bash-completion/completions/den
den completions fish > ~/.config/fish/completions/den.fish
```

Start the daemon from niri, next to your other `spawn-at-startup` entries:

```kdl
spawn-at-startup "den" "daemon"
```

dend must inherit the compositor session environment (`WAYLAND_DISPLAY`,
`NIRI_SOCKET`, session bus). So start it from niri, not from a bare
systemd unit. If you want systemd to supervise it, use
[dist/den.service](dist/den.service)
(source install; the Arch package has its own `den.service` for `/usr/bin`)
_and_ import the environment first:

```kdl
spawn-at-startup "systemctl" "--user" "import-environment" "WAYLAND_DISPLAY" "NIRI_SOCKET"
```

Then:

```
den daemon status
den open ~/Git/some-project
```

You find everything else - remote hosts, status badges, scripting,
troubleshooting - in the [how-to](docs/howto.md).

## Documentation

- [docs/howto.md](docs/howto.md) - recipes and the `den.toml` reference
- [integrations/](integrations/) - the yazi-to-Neovim setup as a pattern
  you can copy
- [docs/protocol.md](docs/protocol.md) - the socket protocol, for writing
  clients (panels, editor plugins, scripts)
- design: [overview](docs/den-design.md), [dend](docs/dend-design.md),
  [CLI](docs/den-cli-design.md) - why it is built this way. If a design doc
  and the code disagree, the code is right. Please report it.

## Limits

- den implements one compositor (niri) and one terminal (Ghostty). Each
  sits behind a small trait (`coupler.rs`, `terminal.rs`). So another
  backend is a new implementation of that trait. `[wm] backend` in den.toml
  selects which one the daemon uses, but niri is the only implementation
  today. A terminal must be able to open a tab in an existing window.
- Remote sessions show if they are alive, but they show no working/blocked
  status.
- Project identity is a hash of the path relative to `$HOME` (absolute
  outside it). Two machines find each other's projects when the project
  is at the same place below each home directory. If you upgrade from den
  0.2.x, projects get new names: sessions created before keep their old
  names, see [Upgrading](docs/howto.md#upgrading).
- `den host add` copies your local zmx to the host: same CPU architecture
  only.
- `den send` text is visible in the process list while the command runs.

## Dependencies and trust

Everything else is plain local sockets and env vars. No ports, no telemetry,
no second credential store - remote security is your ssh config, and den
does not weaken it.
Details are in the security section of the [design overview](docs/den-design.md).

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). den links niri's own IPC crate
(`niri-ipc`, GPL-3.0-or-later), so the project as a whole is GPL.
Programs that only talk to `dend` over its socket are not covered.
