# den

Where the panda's sessions live while it's away.

The name works three ways: a den is where a bear dens up - and this bear
works in sessions, not trees. A den is also the small room at home where
you read and work. And D.E.N. stands for **Durable Environments for
Niri**: sessions that survive whatever happens around them, native to the
compositor.

## Why den exists

I started with toggleterm inside Neovim: restart Neovim and every TUI in it
died. I moved the TUIs into terminal tabs, glued together with shell
scripts, but they still belonged to Neovim, so a restart killed them too.
zmx fixed that - it keeps PTYs alive on its own - and added more glue:
scripts to create, attach and focus sessions, and a panel that polled zmx
and guessed which window belonged to which session.

The real problem was that the control plane lived in Neovim and in shell
scripts, and only worked while the editor was alive. den moves it into one
small daemon that owns the registry, watches the compositor and speaks one
socket protocol. Editor, panel, scripts and agents are all clients. Some glue
remains - tools still call each other through small scripts (see
[integrations](integrations/)) - but it is thin and no longer decides where
sessions live. Neovim is one configurable launcher among others, so
restarting it is boring again. The couplings it replaces and the findings
behind it are in the [design doc](docs/den-design.md#1-problem).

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

den is young: it works daily for me, and the interfaces below are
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

```bash
den tool yazi          # any program is a tool tab
den tool lazygit
```

Changing the launcher (for example to a plain shell: `command = "fish"`) or
the tool tabs is a one-line change. The examples are the tools I
run; any other program follows the same pattern. See the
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
_and_ import the environment first:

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
