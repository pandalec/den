# den

Where the panda's sessions live while the panda is away.

> [!NOTE]
> den was developed with the help of AI assistants.

The name has three readings. A den is where a panda sleeps - and this panda
works in sessions, not in trees. A den is also the small room at home where
you read and work. And D.E.N. can stand for **Durable Environments for
Niri**, or just Durable Environment, or whatever else you make of the three
letters: sessions that stay alive when things around them break.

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
clients. Neovim is one configurable launcher among others, so I can restart
it and nothing breaks.

This is my personal workflow, refined over years: sessions I can close and
reopen without thinking about it; focus that the compositor confirms; one
screen per workspace with tabs in it; ssh sessions that live on the server.
den-android and den.nvim are clients of the same daemon.

## What it is

Not a terminal. Not a multiplexer. den replaces nothing:

- **zmx** keeps the PTYs
- **Ghostty** renders
- **niri** manages the screens
- **whatever you work in** - editor, shell, anything - is a configured
  launcher, not an assumption

den is the glue between them: a stateless CLI (`den`) and a daemon that
owns the state (`dend`). The daemon owns the registry, polls zmx, watches
the compositor, and speaks one small JSON protocol over a local socket.

## Concepts

- A **workspace** is a directory. `den open ~/Git/foo` creates the
  workspace's screen, or focuses it if it exists.
- The screen holds one **session** per tab. The workspace session runs your
  launcher (an editor, a shell, anything). More **tab sessions** are tabs in
  the same screen (`den tab lazygit`).
- Every session is a [zmx](https://github.com/neurosnap/zmx) session. You can
  close the screen, restart the daemon or restart the compositor. The programs
  keep running. `den focus` or `den restore` brings the screen back.
- `dend` is the daemon. It owns all state. `den` is a stateless client.

## Requirements

**A screen machine** (has a display): Linux, [niri](https://github.com/YaLTeR/niri),
[Ghostty](https://ghostty.org), [zmx](https://github.com/neurosnap/zmx), `gdbus`.
Optional: `fzf`, `ssh`/`scp`, `sshfs`, `notify-send`, `wl-clipboard`.

**A session host** (no display, keeps sessions alive): Linux, `zmx`,
`xterm-ghostty` terminfo, `dend`. `den host add` sets all of this up.

## Install

Arch Linux: packages are built, signed, and published to the
[pandalec/arch-repo](https://github.com/pandalec/arch-repo) repository by the
release workflow. Add the repo and install with `pacman -S den`.

From source (Rust 1.88+):

```
cargo build --release
install -Dm755 -t ~/.local/bin target/release/den target/release/dend
```

## First run

Start the daemon from niri in `~/.config/niri/config.kdl`:

```kdl
spawn-at-startup "den" "daemon"
```

On a session host, use systemd instead:

```
systemctl --user enable --now den
loginctl enable-linger "$USER"
```

Then:

```
den daemon status
den open ~/Git/demo
```

## Commands

| command                                      | what it does                                                                         |
| -------------------------------------------- | ------------------------------------------------------------------------------------ |
| `den open [dir] [-- cmd...]`                 | focus or create the workspace screen                                                   |
| `den tab <name> [dir] [-- argv...]`          | focus or create a tab; with no `-- argv` the tab name is the command                  |
| `den focus <session>`                        | focus the screen; reopen it if it is gone                                             |
| `den restore [workspace]`                    | reattach a workspace's screen and all its tabs                                        |
| `den list [-j] [--kind k] [--host h]`        | all sessions, local and remote                                                        |
| `den pick`                                   | fzf picker over the session list (needs `fzf`)                                        |
| `den tools [-j]`                             | sorted configured tool names from `den.toml`                                          |
| `den kill <session...> [--workspace]`        | end sessions; `--workspace` takes the tabs too                                        |
| `den host add <user@host>`                   | register a remote; installs den, dend, zmx there                                      |
| `den host remove <user@host> [--keep]`       | forget a host and take back what `add` installed                                      |
| `den ssh <host> [--plain]`                   | a durable shell on a host                                                             |
| `den send <session> [text...]`               | type text into a session                                                              |
| `den capture <session> [--visible] [--html]` | dump scrollback or what is visible                                                    |
| `den status [session]`                       | idle / working / blocked state of tab sessions                                        |
| `den daemon [status]`                        | start dend / show its health as JSON                                                  |
| `den config check [file]`                    | validate `den.toml` without the daemon                                                |
| `den completions bash\|fish`                 | print a shell completion script                                                       |

Inside a den-managed session `DEN_SESSION` and `DEN_WORKSPACE` are set, so a
program there can call `den tab lazygit` and get a tab in its own workspace.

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

## Remote hosts

Everything runs over your normal `ssh` setup: keys, `ProxyJump`,
`~/.ssh/config`. den adds no credentials and opens no ports.

```
den host add panda@server             # once per host: installs what it needs
den ssh panda@server                  # a shell that lives in the server's zmx
den open panda@server:~/Git/demo      # a workspace on the server
den host remove panda@server          # take it back
```

## Documentation

- [docs/howto.md](docs/howto.md) - recipes, remote hosts, the `den.toml`
  reference, troubleshooting
- [docs/protocol.md](docs/protocol.md) - the socket protocol, for writing
  clients (panels, editor plugins, scripts)
- [integrations/](integrations/) - the yazi-to-Neovim setup as a pattern

## License

GPL-3.0-or-later, see [LICENSE](LICENSE).
