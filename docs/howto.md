# den how-to

Practical recipes and the full `den.toml` reference. For the ideas behind
den read the [README](../README.md); for the wire format see
[protocol.md](protocol.md).

- [Concepts in one minute](#concepts-in-one-minute)
- [First run](#first-run)
- [Everyday commands](#everyday-commands)
- [Use your own editor and tools](#use-your-own-editor-and-tools)
- [den.toml reference](#dentoml-reference)
- [Remote hosts](#remote-hosts)
- [Status badges for your tools](#status-badges-for-your-tools)
- [Scripts and agents](#scripts-and-agents)
- [Making tools talk to your editor](#making-tools-talk-to-your-editor)
- [Integrating a panel or editor](#integrating-a-panel-or-editor)
- [Troubleshooting](#troubleshooting)

## Concepts in one minute

- A **project** is a directory. `den open ~/Git/foo` creates or refocuses the
  project's window.
- The window holds one **session** per tool: the project session runs your
  launcher (an editor, a shell, anything), further **tool sessions** are tabs
  in the same window (`den tool lazygit`).
- Every session is a [zmx](https://github.com/neurosnap/zmx) session. Close
  the window, restart the daemon or the compositor: the programs keep running
  and `den focus` / `den restore` brings the window back.
- Session names look like `<hash>-<dir>` (project) and `<hash>-<dir>:<tool>`
  (tool). The hash is taken over the directory's path relative to your home
  (`~/Git/foo`), or over the absolute path for directories outside it, so the
  same place always maps to the same project - also on another machine with
  a different home directory. You rarely type names: any unique
  suffix of at least four characters works (`den focus lazygit`).
- `dend` is the daemon that owns all state. `den` is a stateless client; if
  `dend` is down it says so and does nothing else.

## First run

1. Install den and its dependencies (see the README).
2. Start the daemon from your niri session - add to
   `~/.config/niri/config.kdl`:

   ```kdl
   spawn-at-startup "den" "daemon"
   ```

   dend needs the compositor's environment (`WAYLAND_DISPLAY`, `NIRI_SOCKET`),
   so it must be started from niri, not from a bare systemd unit. To use
   systemd supervision, install `dist/den.service` (the Arch package already
   ships a unit for `/usr/bin/dend`) and import the environment first:

   ```kdl
   spawn-at-startup "systemctl" "--user" "import-environment" "WAYLAND_DISPLAY" "NIRI_SOCKET"
   ```

3. Check it runs: `den daemon status`.
4. Open a project: `den open ~/Git/foo`.

## Everyday commands

| command | what it does |
| --- | --- |
| `den open [dir] [-- cmd...]` | focus or create the project window; `-- cmd` replaces the launcher for this session |
| `den tool <name> [dir] [-- argv...]` | focus or create a tool tab; with no `-- argv` the tool name is the command |
| `den focus <session>` | focus the window; reopen it if it is gone |
| `den restore [project]` | reattach a project's window and all its tool tabs |
| `den list [-j] [--kind k] [--host h]` | all sessions, local and remote |
| `den pick` | fzf picker over the session list (needs `fzf`) |
| `den kill <session...> [--project]` | end sessions; `--project` takes the tools too |
| `den ssh <host>` | a shell on `host` that lives in the host's zmx |
| `den send <session> [text...]` | type text into a session (argv or stdin) |
| `den capture <session> [--screen] [--html]` | dump scrollback or the visible screen |
| `den status [session]` | idle / working / blocked state of tool sessions |
| `den events [-j]` | stream daemon events until Ctrl-C |
| `den config check` | validate `den.toml` without the daemon |
| `den config reload` | make the running daemon re-read `den.toml` |
| `den daemon [status]` | start dend / show its health |

Run from a terminal, `den open` attaches in that terminal; run from a panel or
key binding (no terminal), it opens a new window. `--window` forces a window.

`den kill` asks for confirmation when run interactively; `--force` skips it.
Exit codes: 0 ok, 1 error, 2 host unreachable, 3 ambiguous address (the
matches are printed).

Inside a den-managed session `DEN_SESSION`, `DEN_PROJECT` and `DEN_KIND` are
set, so a program there can call `den tool lazygit` and get a tab in its own
project's window (the tool starts in the current directory).

## Use your own editor and tools

den does not assume an editor, a file manager or a git UI. Everything is a
command you configure.

### Pick the editor (the "launcher")

The launcher is the program `den open` starts in a new project session. The
default is `nvim`. Change it in `~/.config/den/den.toml`:

```toml
[launcher]
command = "fish"      # a plain shell instead of an editor
```

`command` is the program (on `PATH`) plus optional arguments. Written as a
string it is split on whitespace; written as an array it is taken exactly, so
paths and arguments may contain spaces:

```toml
[launcher]
command = "nvim --clean"
# or
command = ["nvim", "-u", "/home/me/My Configs/init.lua"]
```

You can also give the command per call: `den open ~/Git/foo -- fish`.

### Pick the tools

`den tool <name>` runs `<name>` as the command - so any program is a tool,
with nothing to register:

```
den tool yazi          # file manager as a tab
den tool scooter       # search and replace
den tool lazygit
den tool shell         # your $SHELL
den tool build ~/Git/foo -- cargo build     # custom argv, tab named "build"
```

With `-- argv` the tab runs that command under the given name. Calling
`den tool build ... -- <different argv>` again kills the running `build`
session and starts the new command: whatever ran in the old one is lost.

### Open a set of tools with every project

`[[project.autostart]]` lists the tools den starts when it opens a project
that has no live sessions. The first entry becomes the window's first tab,
the others follow as tabs. When autostart is configured it replaces
`[launcher] command`; `den open dir -- cmd` always bypasses both.

Which entries start depends on how you ask. `den restore` and `den open` from
a panel or key binding (no terminal) open the window with the first entry and
then try to add the others as tabs. Adding a tab needs dend to have seen the
window's tab id, which it learns from its two-second session poll, and it
waits only about two seconds for it; if that is missed, the failure is only
written to the dend log and `den open` still reports success. Open a missing
tab afterwards with `den tool <name>`. `den open` run inside a terminal
attaches only the first entry in that terminal and starts no others.

```toml
[[project.autostart]]
name = "editor"
cmd = "nvim"

[[project.autostart]]
name = "files"
cmd = "yazi"
```

`cmd` follows the same rule as the launcher: a string is split on whitespace
(no quoting), an array is exact. Placeholders are substituted per word after
splitting, so a project directory with spaces stays one argument: `{dir}`
(project directory), `{hash}` (the project's short hash), `{runtime}`
(`$XDG_RUNTIME_DIR`).

Example for neovim with a per-project server socket:

```toml
[[project.autostart]]
name = "neovim"
cmd = "nvim --listen {runtime}/nvim/{hash}.sock"
```

### Changing what runs

| you want | change |
| --- | --- |
| a plain shell instead of the editor | `[launcher] command = "fish"` and/or the `autostart` entry |
| another editor setup | `[launcher] command = "nvim --clean"`, or an array with a config path |
| another file manager or tool tab | `den tool <program>` - or rebind the key that runs `den tool yazi` |
| other tab icons | `[tab_title.icons]`, one line per tool name |

The examples in this guide use neovim, yazi, lazygit, scooter, jitui, gratui
and fish, the tools the author runs. den only starts the command you give it,
so another editor or file manager follows the same pattern, but nothing else
has been tried here.

Run `den config check`, then `den config reload`. Sessions that are already
running keep running their old program; new ones use the new settings.

### Tab titles and icons

```toml
[tab_title]
mode = "icon"        # keep | tool | icon

[tab_title.icons]
nvim = ""
lazygit = ""
yazi = ""
```

- `keep`: den never sets the tab title.
- `tool` (default): the title is the tool or project name.
- `icon`: `<icon>  <name>`, falling back to the plain name when the tool has
  no icon. The icon is looked up by tool name, or by the program name for a
  project session. Use a Nerd Font glyph (or any text).

## den.toml reference

Location: `$XDG_CONFIG_HOME/den/den.toml` (default `~/.config/den/den.toml`).
A missing file means all defaults. Unknown keys are errors, so typos do not go
unnoticed - run `den config check` after every edit.

| key | default | meaning |
| --- | --- | --- |
| `[wm] backend` | `"auto"` | `auto` or `niri`; niri is the only compositor backend |
| `[launcher] command` | `"nvim"` | program for new project sessions: string or array |
| `[tab_title] mode` | `"tool"` | `keep`, `tool` or `icon` |
| `[tab_title.icons]` | empty | map of tool name to icon text |
| `[[project.autostart]] name, cmd` (string or array) | none | tools started when a project with no live sessions is opened |

Other files den uses:

| file | purpose |
| --- | --- |
| `~/.config/den/hosts.toml` | registered remote hosts, written by `den host add` (a plain `hosts = ["user@host"]` list; safe to sync via dotfiles) |
| `~/.local/state/den/registry.json` | session-to-window mapping, so a restarted daemon picks up where it left off |
| `$XDG_RUNTIME_DIR/den.sock` | the socket |

## Remote hosts

Everything runs over your normal `ssh` setup: keys, `ProxyJump`, `~/.ssh/config`.
den adds no credentials and opens no ports.

```
den host add panda@server       # once per host
den ssh panda@server            # a shell that lives in the server's zmx
den open panda@server:~/Git/proj      # a project on the server
den list --host panda@server
den focus panda@server/<session>
```

Hosts are matched by the exact string you registered: if you added
`panda@server`, every later command uses `panda@server`, not `server`.

`den host add`:

1. resolves the host the way ssh will (`ssh -G`) and scans its host keys,
2. shows the fingerprints and asks you to confirm one (non-interactive:
   `--fingerprint SHA256:...`), then pins that key in `known_hosts`,
3. checks `loginctl enable-linger` and warns if sessions would die on
   logout,
4. copies your local `zmx` binary and the Ghostty terminfo to the host
   (same CPU architecture only; otherwise install zmx there yourself).

Daemon-side ssh calls use `BatchMode=yes`: a host that needs a password
prompt shows up as unreachable instead of hanging. Remote sessions show
liveness but no working/blocked status.

Using two PCs: run `den host add` on each side. Session names embed a hash of
the project path relative to the home directory (each machine uses its own
home), so `den open ~/Git/proj` finds the other machine's session when the
project sits at the same place below both homes. Projects outside the home
directory hash their absolute path and must match exactly. Otherwise address
the session explicitly (`den focus user@pcA/<session>`).

## Status badges for your tools

dend watches the terminal output of tool sessions for status sequences, so
`den status` and `den events` can tell what needs you. Recognized:

| tool prints | status |
| --- | --- |
| `printf '\e]7501;building\a'` | `building` (any text; empty clears) |
| OSC 9;4 progress (Claude Code does this) | working / idle / error / paused |
| OSC 9 or OSC 777 notification | blocked |

```
den status                       # all tool sessions
den events -j | jq 'select(.type=="status-changed")'
```

Only tool sessions (`den tool ...`) are watched, only the changes after dend
started are seen, and only locally.

## Scripts and agents

```
den open proj -- make test                 # runs as a tracked session
den send proj:build "cargo test"           # type into a session
den capture proj:build --screen | tail -20
den list -j | jq '.[] | select(.kind=="tool")'
den events -j | jq 'select(.type=="status-changed")'
```

Every `--json` output and exit code is part of the stable script contract.
`den send` passes its text as a process argument, so it is visible in the
process list for a moment - do not send secrets on a shared machine.

## Making tools talk to your editor

den starts your tools and tells each one which project it belongs to
(`DEN_PROJECT`, `DEN_SESSION`). It does not wire one tool to another: "open
this file from yazi in my Neovim" is a small convention between the two, and
it keeps working when dend is down.

The pattern, in three steps:

1. **The editor listens on a socket derived from the project.** An autostart
   entry creates it (`{hash}` is the part of the project name before the first
   `-`):

   ```toml
   [[project.autostart]]
   name = "neovim"
   cmd = "nvim --listen {runtime}/nvim/{hash}.sock"
   ```

2. **Tools inherit `DEN_PROJECT`.** Everything started with `den tool` has it,
   so `DEN_PROJECT=0123abcd-den` maps to `$XDG_RUNTIME_DIR/nvim/0123abcd.sock`.
3. **A script turns "open this" into a call on that socket.**
   [integrations/nvim/nvim-open](../integrations/nvim/nvim-open) does exactly
   that, and [integrations/yazi/keymap.toml](../integrations/yazi/keymap.toml)
   binds it in yazi: Enter or `e` opens the selection in the project's
   Neovim, `v` and `s` open a split. The same script serves lazygit
   ([config](../integrations/lazygit/config.yml)) and scooter
   ([config](../integrations/scooter/config.toml)).

Limits to know: `nvim-open` needs the `den-workspace.nvim` plugin inside
Neovim (published separately from den), the autostart entry must be the one that starts your
Neovim (a Neovim you launch by hand has no project socket). The script tries
`$NVIM` first (set when Neovim itself started the tool), then the socket
derived from `DEN_PROJECT`, and otherwise starts a plain `nvim` when run in a
terminal. Only neovim as the editor and yazi, lazygit and scooter as tools
have been tried; their settings are copied from the author's configuration
and were not run end to end by the documentation's author. See
[integrations/](../integrations/).

## Integrating a panel or editor

Talk to the socket directly; see [protocol.md](protocol.md). The usual
pattern for a panel: subscribe to `events`, call `list` once at start and on
every `gap`, and call `list` on a timer as a fallback if the stream dies.
Never assume a long-running child process stays alive.

Examples from the author's own setup (none of it is required): the
noctalia panel uses `den events` plus `den focus` / `den open`, and the
fish wrappers `s` and `n` are one-liners around `den ssh` and `den open`.

## Upgrading

Always restart dend after installing new binaries: a running daemon keeps the
old code. `den daemon status` shows its version.

From 0.2.x to the next release the project hash changed (it is now taken over
the path relative to `$HOME`, so two machines with different home directories
agree on names). Sessions created before keep their old names and are not
found by `den open` any more: opening the same directory creates a new
project session next to the old one. Clean up once with `den list`, then
`den kill <old-session>` (add `--project` for a project and its tools), or
simply let the old ones end with their programs.

## Troubleshooting

| symptom | check |
| --- | --- |
| `dend not running` | start it: `den daemon` (from niri), then `den daemon status` |
| `no supported compositor detected` | dend was started outside the niri session: it needs `NIRI_SOCKET`; start it from niri or import the environment (see First run) |
| `den open` does nothing visible | `RUST_LOG=debug den daemon` in a terminal, watch the log; check that `ghostty` and `zmx` are on `PATH` |
| `focus-unverified` | the compositor accepted the focus action but never reported the focus change; check `den daemon status` and the dend log, and report it with your niri version |
| config problems | `den config check` prints the exact error; the daemon keeps the previous config when a reload fails |
| host shows unreachable | `ssh -o BatchMode=yes host true` must work without prompts; `den daemon status` lists the last error per host |
| remote sessions disappear on logout | enable lingering on the host: `loginctl enable-linger $USER` |
| after upgrading, odd behavior | restart dend: an old daemon keeps running after the binaries change |
| after upgrading, a project opens twice | see [Upgrading](#upgrading) |

Logs go to stderr (or the journal under systemd); `RUST_LOG` filters them
(default `info`). Session output and environment values are never logged.
