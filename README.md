# den

Where the panda's sessions live while the panda is away.

> [!NOTE]
> den was developed with the help of AI assistants.

The name has three readings. A den is where a panda sleeps - and this panda
works in sessions, not in trees. A den is also the small room at home where
you read and work. And D.E.N. can stand for **Durable Environments for
Niri**, or just Durable Environment, or whatever else you make of the three
letters: sessions that stay alive when things around them break, built for
the compositor.

## Why den exists

I started with toggleterm inside Neovim. When I restarted Neovim, every TUI
in it died. I moved the TUIs into terminal tabs and joined them with shell
scripts. But they still belonged to Neovim, so a restart killed them too.
zmx fixed that - it keeps PTYs alive on its own. But it also added more
glue: scripts to create, attach and focus sessions, and a panel that polled
zmx and guessed which screen belonged to which session.

The real problem was that the control plane lived in Neovim and in shell
scripts. It only worked while the editor was running. den moves it into one
small daemon. The daemon owns the registry, watches the compositor and
speaks one socket protocol. Editor, panel, scripts and agents are all
clients. Some glue remains - programs still call each other through small
scripts (see [integrations](integrations/)) - but it is thin. It no longer
decides where sessions live. Neovim is one configurable launcher among
others, so I can restart it and nothing breaks.

What I want from it: sessions I can close and reopen without thinking about
it; focus that the compositor confirms, not a terminal pointer; one screen
per workspace with the tabs in it; ssh sessions that live on the server
rather than in my terminal; and a panel that shows which agent is working
and which build is blocked. Most of that works today. What is missing is
under [Limits](#limits).

## What it is

Not a terminal. Not a multiplexer. den replaces nothing:

- **zmx** keeps the PTYs
- **Ghostty** renders
- **niri** manages the screens
- **whatever you work in** - editor, shell, anything - is a configured
  launcher, not an assumption

den is the glue between them: a stateless CLI (`den`) and a daemon that
owns the state (`dend`). The daemon owns the registry, polls zmx, watches
the compositor, and speaks one small JSON protocol over a local socket. The
panel, editors, scripts and agents are all clients of the same socket. den
does not fix any editor, file manager or git UI. Today, two parts are
fixed: the terminal (Ghostty) and the compositor (niri).

## Concepts

- A **workspace** is a directory. `den open ~/Git/foo` creates the
  workspace's screen, or focuses it if it exists.
- The screen holds one **session** per tab. The workspace session runs your
  launcher (an editor, a shell, anything). More **tab sessions** are tabs in
  the same screen (`den tab lazygit`).
- Every session is a [zmx](https://github.com/neurosnap/zmx) session. You can
  close the screen, restart the daemon or restart the compositor. The programs
  keep running. `den focus` or `den restore` brings the screen back.
- Session names look like `<hash>-<dir>` (workspace) and `<hash>-<dir>:<tab>`
  (tab). The hash comes from the machine and the directory's path relative to
  your home (`~/Git/foo`); for directories outside your home, from the absolute
  path. So a workspace keeps its name wherever your home directory sits, and
  two machines never share a name: `~/.dotfiles` on the notebook and on the
  desktop are two workspaces with two screens. You rarely type names. Any
  unique suffix of at least four characters works (`den focus lazygit`).
- `dend` is the daemon. It owns all state. `den` is a stateless client. If
  `dend` is down, `den` says so and does nothing else.

## Requirements

Two kinds of machine, with different requirements.

**A screen machine** has a display and draws on it. It needs Linux,
[niri](https://github.com/YaLTeR/niri), [Ghostty](https://ghostty.org),
[zmx](https://github.com/neurosnap/zmx) and `gdbus` (glib2) - den uses it to
bring an existing Ghostty tab forward. Optional here: `fzf` for `den pick`
and the `den ssh` workspace picker, `ssh`/`scp` for remote hosts, `sshfs`
(with fuse3) for mount mode, and `notify-send` (libnotify) for the
notifications a tab raises on a host.

**A session host** keeps sessions alive and draws nothing: no compositor, no
Ghostty, no Wayland session. It needs Linux, `zmx`, the `xterm-ghostty`
terminfo entry and `dend` - `den host add` puts all of that there for you,
`dend` included (see [Remote hosts](#remote-hosts)). Optional here: `fzf` for
the new-workspace picker of `den ssh` (it runs on the host); `wl-clipboard`
and `notify-send` only matter on the screen that shows the tabs.

Both machines need `wl-clipboard` (`wl-paste`, `wl-copy`) for
[copied images across machines](docs/howto.md#copied-images-across-machines).

## Install

Arch Linux: [packaging/aur](packaging/aur/) has the PKGBUILD for the
packages `den-session` (source build) and `den-session-bin` (prebuilt). They
are not yet published to the AUR. The `den` package in the AUR is an
unrelated package. It installs the same `/usr/bin/den`, so these packages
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

## First run

Start the daemon from niri, next to your other `spawn-at-startup` entries
in `~/.config/niri/config.kdl`:

```kdl
spawn-at-startup "den" "daemon"
```

On a machine with a screen, dend must inherit the compositor session
environment (`WAYLAND_DISPLAY`, `NIRI_SOCKET`, session bus). So start it from
niri, not from a bare systemd unit. If you want systemd to supervise it, use
[dist/den.service](dist/den.service)
(source install; the Arch package has its own `den.service` for `/usr/bin`)
_and_ import the environment first:

```kdl
spawn-at-startup "systemctl" "--user" "import-environment" "WAYLAND_DISPLAY" "NIRI_SOCKET"
```

On a session host it is the other way round: there is no compositor to
inherit, so a systemd user unit is exactly right, with lingering enabled so
the sessions outlive your login:

```
systemctl --user enable --now den
loginctl enable-linger "$USER"
```

dend notices that it has no compositor to watch (`NIRI_SOCKET` is unset, and
`wm.backend = "auto"` falls back to `none` with a line in its log). It then
draws nothing: `den daemon status` reports `"backend": "none"`, and every
session it holds is drawn on the screen that asks for it.

Then:

```
den daemon status
den open ~/Git/demo
```

## Commands

| command                                      | what it does                                                                         |
| -------------------------------------------- | ------------------------------------------------------------------------------------ |
| `den open [dir] [-- cmd...]`                 | focus or create the workspace screen (`--mode`, `--reopen` for remote workspaces)         |
| `den tab <name> [dir] [-- argv...]`          | focus or create a tab; with no `-- argv` the tab name is the command           |
| `den focus <session>`                        | focus the screen; reopen it if it is gone                                            |
| `den restore [workspace]`                    | reattach a workspace's screen and all its tabs                                    |
| `den list [-j] [--kind k] [--host h]`        | all sessions, local and remote; `--kind workspace` is workspaces only, `--host` one host |
| `den pick`                                   | fzf picker over the session list (needs `fzf`)                                       |
| `den kill <session...> [--workspace]`        | end sessions; `--workspace` takes the tabs too, also as `host/<workspace>`              |
| `den host add <user@host>`                   | register a remote; you confirm its host key, den pins it and installs den, dend, zmx, terminfo and the unit there |
| `den host remove <user@host> [--keep]`       | forget a host and take back exactly what `add` installed; `--keep` only forgets it |
| `den mount <host>:<path>`                    | mount a remote directory here and print where it is                                  |
| `den ssh <host> [--plain]`                   | a durable shell on a host (registered: its workspace picker; `--plain`: the shell)      |
| `den send <session> [text...]`               | type text into a session (argv or stdin)                                             |
| `den capture <session> [--visible] [--html]` | dump scrollback or what is visible                                                |
| `den status [session]`                       | idle / working / blocked state of tab sessions, remote ones as `host/name`          |
| `den events [-j] [--since seq]`              | stream daemon events until Ctrl-C                                                    |
| `den daemon [status]`                        | start dend / show its health as JSON                                                 |
| `den config check [file]`                    | validate `den.toml` without the daemon                                               |
| `den config reload`                          | make the running daemon re-read `den.toml`                                           |
| `den completions bash\|fish`                  | print a shell completion script                                                      |

If `den open` runs with its stdout on a terminal, it attaches the session in
that terminal. From a panel or a key binding (no terminal) it opens a new
screen. `--screen` forces a screen.

`den list --kind workspace` prints workspaces only: a workspace that has tabs
and no session named after it counts as one, on this machine and on a host.
One command ends a workspace with all of its tabs: `den kill --workspace
<workspace>`, or `den kill --workspace <host>/<workspace>` for a workspace on
a host.

`den kill` asks for confirmation when both stdin and stderr are terminals.
`--force` skips the question, and scripts and agents get no question at all.
Exit codes: 0 ok, 1 error, 2 host unreachable (also what a usage error from
the argument parser returns), 3 ambiguous address (den prints the matches).

Inside a den-managed session `DEN_SESSION` and `DEN_KIND` are set, and
`DEN_WORKSPACE` too unless the session is an ssh shell (older sessions also
set `DEN_PROJECT`, which the CLI reads as a fallback). So a program there can call
`den tab lazygit` and get a tab in its own workspace's screen (the tab starts
in the current directory).

## Your programs, not mine

den has no opinion about your editor, file manager or git UI. They are
commands in a config file:

`~/.config/den/den.toml`:

```toml
[launcher]
command = "nvim"

[[workspace.autostart]]
name = "files"
cmd = "yazi"
```

`command` is the program for new workspace sessions. Each
`[[workspace.autostart]]` entry is a tab that opens with the workspace (the
older `[[project.autostart]]` spelling is still read this release).

```bash
den tab yazi          # any program is a tab
den tab lazygit
```

To change the launcher (for example to a plain shell: `command = "fish"`)
or the tabs, you change one line. See the [how-to](docs/howto.md) for
the complete configuration reference.

## Remote hosts

Everything runs over your normal `ssh` setup: keys, `ProxyJump`,
`~/.ssh/config`. den adds no credentials and opens no ports.

```
den host add panda@server             # once per host: installs what it needs
den ssh panda@server                  # a shell that lives in the server's zmx
den open panda@server:~/Git/demo      # a workspace on the server
den host remove panda@server          # take it back: forgets the host, undoes the install
```

A host has one of three roles, and only the first needs nothing installed:

| on the host                                             | what you get                                                                     |
| ------------------------------------------------------- | -------------------------------------------------------------------------------- |
| key-based ssh, nothing else                             | mounts (`den open host:path --mode mount`) and your own `ssh`; den writes nothing |
| the above plus `zmx`, `xterm-ghostty` terminfo           | `den ssh`, `den open host:path`, `den focus`, `den list --host`                   |
| the above plus `den` and `dend`, no compositor needed   | the workspace picker of `den ssh`, tabs on your screen, take-back both ways |

`den host add` reaches the third row in one step: it pins the host key you
confirm (nothing to pin when ssh already knows the host), turns
`loginctl enable-linger` on, gets `zmx` onto the host, installs the Ghostty
terminfo entry, downloads pinned release artifacts for `den` and `dend` to
`~/.local/bin`, and
installs a user unit `~/.config/systemd/user/den.service` that runs `dend`. On
a host without a compositor it enables and starts that unit, so the host can
be driven right away; on a host with a compositor session it installs the
unit but leaves starting dend to that session, which has the environment dend
needs. A registered host whose `ping` answers with a matching protocol version
is driven from here, whether or not it has a compositor. The host's compositor
has nothing to do with where screens are drawn - they are drawn here.

Binaries land on a host only in that step. `den host add` records what it
installed in `~/.local/state/den/host-add` on the host, and `den host remove`
uses that record to take away exactly those files - `den`, `dend`, `zmx`, the
terminfo entry and the unit (stopping and disabling it, and turning linger off
again if add turned it on) - and leaves everything that was there before
untouched, including a `den` you installed yourself, which add does not
overwrite. Hosts of another architecture get a warning instead of
binaries: build den there. An unregistered host stays read-only: den mounts it
or you ssh yourself.

Only a registered host gets its sessions on the host's zmx. `den ssh` to any
other host is a plain `ssh`, but it runs in a local zmx session
(`ssh-<host>`), so that shell also survives its screen; den says so and
points at `den open host:<path>` for files. From a terminal `den ssh` takes
that terminal (and offers that host's workspaces to pick from), from a panel
or a key binding it opens a screen. `den ssh --plain` asks for the plain shell
on a host that runs den. Right after `den host add` the host has no sessions
yet; the next poll, about five seconds later, lists them.

Each machine names its own workspaces, so nothing is shared behind your back:
`den open host:~/Git/x` opens the host's copy, `den focus host/<name>` reaches
it again, and `den open ~/Git/x` only ever touches the machine you are on. See
the [how-to](docs/howto.md#remote-hosts).

## Security and trust

den invents no crypto and opens no ports: remote channels are plain
`ssh`/`scp` calls, so the security model is "your ssh config, never
weakened". No telemetry, no second credential store.

- Daemon-initiated ssh calls use `BatchMode=yes`, so a host that wants a
  password shows up as unreachable instead of hanging.
- den never adds `StrictHostKeyChecking no` or `UserKnownHostsFile
  /dev/null` itself. If your own ssh config already sends host keys to
  `/dev/null` for a host, den cannot pin that host's key and warns; ssh
  checks nothing for it with or without den.
- `den host add` is trust on first use with eyes open: it scans the host
  keys, you confirm one fingerprint, and den pins it - unless ssh already
  knows the host, where den pins nothing and ssh keeps deciding. Provisioning
  happens only in that step, never silently later, and it downloads pinned
  release artifacts for `den` and `dend` (checksum-verified before install):
  the host runs the same release you do. An
  existing `den` on the host is left alone rather than replaced, and a host of
  another architecture gets no binaries at all. `zmx` is the one binary den
  fetches from the network, pinned like the rest of what it downloads.
- The one new trust edge is the reverse socket of the den-to-den mode: a
  host reaches a per-host socket of your local dend. That socket speaks only
  workspace and tab names (`open-project`, `ensure-tab`, `focus-tab`,
  `close`, `status`, `clipboard`, `notify`), never a command line or a host
  name, the local dend builds every
  command itself, and the host is the socket it arrived on, so one host
  cannot act for another. Anything running as you on the host, root
  included, can use it; a compromised host can ask your screen to show its
  own sessions, up to 60 tabs a minute.
- A session host cannot draw: it has no screen, so `den open`, `den tab`
  and `den focus` there that would have to open a screen answer
  `unreachable-host` (exit 2) and change nothing. What it does serve is
  sessions - `den attach-session`, `remote-argv`, listings - to the screens
  that ask for them.
- `den send` passes its text as a process argument, so it is visible in the
  process list while the command runs. Do not send secrets on a shared
  machine.
- The socket is user-only: `$XDG_RUNTIME_DIR/den.sock`, mode 0600, and dend
  drops connections whose peer uid is not yours.

## Limits

- den implements one compositor (niri) and one terminal (Ghostty). Each
  sits behind a small trait (`screen.rs`, `terminal.rs`), so another
  backend is a new implementation of that trait. `[screen] backend` and
  `[terminal] backend` in den.toml select which ones the daemon uses;
  `niri` is the only compositor implementation today, `none` is the
  backend of a host without one, and `ghostty` is the only terminal
  implementation today. A change needs a daemon restart. A terminal must
  be able to open a tab in an existing screen.
- A daemon on backend `none` is a session host: it never draws, so `den list`
  there reports every screen as `?` (unknown) rather than closed, and the
  working/blocked status and copied images of its sessions only reach a
  screen while a tab there views them.
- A remote session's working/blocked status shows here only while a tab of
  that host views it: the host's dend tails the output and relays what it
  sees, so nothing reports a session nobody views. Copied images cross the
  same way, in both directions, only `image/*`, only up to 16 MiB, and only
  while such a tab is open; both machines need wl-clipboard and a Wayland
  session.
- Workspace identity is a hash of the machine (`/etc/machine-id`, else the
  hostname) and of the path relative to `$HOME` (absolute outside it). So the
  same directory on two machines is two workspaces. dend reads the key once,
  so a machine that has no `/etc/machine-id` names its workspaces from its
  hostname and renames them when that hostname changes and dend restarts.
  Sessions created before keep their names; see
  [Upgrading](docs/howto.md#upgrading).
- `den host add` prefers the host's own zmx: the host downloads the release
  matching your `zmx version` for its architecture and checks the release
  checksum (den pins it, so later hosts are checked against the same bytes).
  Without egress den copies your local binary, which needs the same CPU
  architecture. Either way the host is registered; a missing zmx or a failed
  terminfo push is a warning, not an error.
- `den tab --env` applies when a tab is created; an existing tab keeps the
  environment it started with.

## Documentation

- [docs/howto.md](docs/howto.md) - recipes, remote hosts, the `den.toml`
  reference, troubleshooting
- [docs/protocol.md](docs/protocol.md) - the socket protocol, for writing
  clients (panels, editor plugins, scripts)
- [docs/software-test-plan.md](docs/software-test-plan.md) - how to test a
  release, and the
  [test description](docs/software-test-description.md)
- [integrations/](integrations/) - the yazi-to-Neovim setup as a pattern
  you can copy

den is young. It works every day for me, and I mean to keep the commands,
the exit codes and the socket protocol stable.

Where these docs and the code disagree, the code is right. Please report it.

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). den links niri's own IPC crate
(`niri-ipc`, GPL-3.0-or-later), so den as a whole is GPL.
Programs that only talk to `dend` over its socket are not covered.
