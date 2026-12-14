# den how-to

Practical recipes and the full `den.toml` reference. To learn the ideas behind
den, read the [README](../README.md). For the wire format, see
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

- A **project** is a directory. `den open ~/Git/foo` creates the project's
  window, or focuses it if it exists.
- The window holds one **session** per tool. The project session runs your
  launcher (an editor, a shell, anything). More **tool sessions** are tabs
  in the same window (`den tool lazygit`).
- Every session is a [zmx](https://github.com/neurosnap/zmx) session. You can
  close the window, restart the daemon or restart the compositor. The programs
  keep running. `den focus` or `den restore` brings the window back.
- Session names look like `<hash>-<dir>` (project) and `<hash>-<dir>:<tool>`
  (tool). The hash comes from the directory's path relative to your home
  (`~/Git/foo`). For directories outside your home, it comes from the absolute
  path. So the same place always maps to the same project - also on another
  machine with a different home directory. You rarely type names. Any unique
  suffix of at least four characters works (`den focus lazygit`).
- `dend` is the daemon. It owns all state. `den` is a stateless client. If
  `dend` is down, `den` says so and does nothing else.

## First run

1. Install den and its dependencies (see the README).
2. Start the daemon from your niri session. Add this to
   `~/.config/niri/config.kdl`:

   ```kdl
   spawn-at-startup "den" "daemon"
   ```

   dend needs the compositor's environment (`WAYLAND_DISPLAY`, `NIRI_SOCKET`).
   So you must start it from niri, not from a bare systemd unit. If you want
   systemd to supervise it, install `dist/den.service` (the Arch package
   already ships a unit for `/usr/bin/dend`). Then import the environment
   first:

   ```kdl
   spawn-at-startup "systemctl" "--user" "import-environment" "WAYLAND_DISPLAY" "NIRI_SOCKET"
   ```

3. Check that it runs: `den daemon status`.
4. Open a project: `den open ~/Git/foo`.

## Everyday commands

| command                                     | what it does                                                                        |
| ------------------------------------------- | ----------------------------------------------------------------------------------- |
| `den open [dir] [-- cmd...]`                | focus or create the project window; `-- cmd` replaces the launcher for this session |
| `den tool <name> [dir] [-- argv...]`        | focus or create a tool tab; with no `-- argv` the tool name is the command          |
| `den focus <session>`                       | focus the window; reopen it if it is gone                                           |
| `den restore [project]`                     | reattach a project's window and all its tool tabs                                   |
| `den list [-j] [--kind k] [--host h]`       | all sessions, local and remote                                                      |
| `den pick`                                  | fzf picker over the session list (needs `fzf`)                                      |
| `den kill <session...> [--project]`         | end sessions; `--project` takes the tools too                                       |
| `den ssh <host>`                            | a shell on `host` that lives in the host's zmx                                      |
| `den send <session> [text...]`              | type text into a session (argv or stdin)                                            |
| `den capture <session> [--screen] [--html]` | dump scrollback or the visible screen                                               |
| `den status [session]`                      | idle / working / blocked state of tool sessions                                     |
| `den events [-j]`                           | stream daemon events until Ctrl-C                                                   |
| `den config check`                          | validate `den.toml` without the daemon                                              |
| `den config reload`                         | make the running daemon re-read `den.toml`                                          |
| `den daemon [status]`                       | start dend / show its health                                                        |

If you run `den open` from a terminal, it attaches in that terminal. If you run
it from a panel or a key binding (no terminal), it opens a new window.
`--window` forces a window.

`den kill` asks for confirmation when you run it interactively. `--force`
skips the question. Exit codes: 0 ok, 1 error, 2 host unreachable, 3 ambiguous
address (den prints the matches).

Inside a den-managed session, `DEN_SESSION`, `DEN_PROJECT` and `DEN_KIND` are
set. So a program there can call `den tool lazygit` and get a tab in its own
project's window (the tool starts in the current directory).

## Use your own editor and tools

den does not assume an editor, a file manager or a git UI. Everything is a
command that you configure.

### Pick the editor (the "launcher")

The launcher is the program that `den open` starts in a new project session.
The default is `nvim`. You change it in `~/.config/den/den.toml`:

```toml
[launcher]
command = "fish"      # a plain shell instead of an editor
```

`command` is the program (on `PATH`) plus optional arguments. If you write it
as a string, den splits it on whitespace. If you write it as an array, den
takes it exactly. So paths and arguments may contain spaces:

```toml
[launcher]
command = "nvim --clean"
# or
command = ["nvim", "-u", "/home/me/My Configs/init.lua"]
```

You can also give the command for one call: `den open ~/Git/foo -- fish`.

### Pick the tools

`den tool <name>` runs `<name>` as the command. So any program is a tool, and
you register nothing:

```
den tool yazi          # file manager as a tab
den tool scooter       # search and replace
den tool lazygit
den tool shell         # your $SHELL
den tool build ~/Git/foo -- cargo build     # custom argv, tab named "build"
```

With `-- argv`, the tab runs that command under the given name. Say you call
`den tool build ... -- <different argv>` again. Then den kills the running
`build` session and starts the new command. Whatever ran in the old one is
lost.

### Open a set of tools with every project

`[[project.autostart]]` lists the tools that den starts when it opens a
project with no live sessions. The first entry becomes the window's first tab.
The others follow as more tabs. If autostart is configured, it replaces
`[launcher] command`. `den open dir -- cmd` always bypasses both.

Which entries start depends on how you ask. `den restore` and `den open` from
a panel or key binding (no terminal) open the window with the first entry.
Then they try to add the others as tabs. To add a tab, dend must know the
window's tab id. It learns the id from its two-second session poll, and it
waits only about two seconds for it. If dend misses the id, it writes the
failure only to the dend log, and `den open` still reports success. Open a
missing tab afterwards with `den tool <name>`. If you run `den open` inside a
terminal, it attaches only the first entry in that terminal. It starts no
others.

```toml
[[project.autostart]]
name = "editor"
cmd = "nvim"

[[project.autostart]]
name = "files"
cmd = "yazi"
```

`cmd` follows the same rule as the launcher: a string is split on whitespace
(no quoting), and an array is exact. den replaces placeholders in each word
after the split. So a project directory with spaces stays one argument. The
placeholders are `{dir}` (project directory), `{hash}` (the project's short
hash) and `{runtime}` (`$XDG_RUNTIME_DIR`).

Example for neovim with a per-project server socket:

```toml
[[project.autostart]]
name = "neovim"
cmd = "nvim --listen {runtime}/nvim/{hash}.sock"
```

### Changing what runs

| you want                            | change                                                                |
| ----------------------------------- | --------------------------------------------------------------------- |
| a plain shell instead of the editor | `[launcher] command = "fish"` and/or the `autostart` entry            |
| another editor setup                | `[launcher] command = "nvim --clean"`, or an array with a config path |
| another file manager or tool tab    | `den tool <program>` - or rebind the key that runs `den tool yazi`    |
| other tab icons                     | `[tab_title.icons]`, one line per tool name                           |

The examples in this guide use neovim, yazi, lazygit, scooter, jitui, gratui
and fish. These are the tools I run. den only starts the command you give it.
So another editor or file manager follows the same pattern. But I have tried
nothing else here.

Run `den config check`, then `den config reload`. Sessions that already run
keep their old program. New sessions use the new settings.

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
- `icon`: `<icon>  <name>`. If the tool has no icon, den uses the plain name.
  den looks up the icon by tool name, or by program name for a project
  session. Use a Nerd Font glyph (or any text).

## den.toml reference

Location: `$XDG_CONFIG_HOME/den/den.toml` (default `~/.config/den/den.toml`).
A missing file means all defaults. Unknown keys are errors. So you notice
typos. Run `den config check` after every edit.

| key                                                 | default  | meaning                                                      |
| --------------------------------------------------- | -------- | ------------------------------------------------------------ |
| `[wm] backend`                                      | `"auto"` | `auto` or `niri`; niri is the only compositor backend        |
| `[launcher] command`                                | `"nvim"` | program for new project sessions: string or array            |
| `[tab_title] mode`                                  | `"tool"` | `keep`, `tool` or `icon`                                     |
| `[tab_title.icons]`                                 | empty    | map of tool name to icon text                                |
| `[remote.colors]` `"user@host" = "#rrggbb"`         | none     | background color of that host's tabs (OSC 11), `#rgb` or `#rrggbb`; the bare host name works too |
| `[[project.autostart]] name, cmd` (string or array) | none     | tools started when a project with no live sessions is opened |

Other files that den uses:

| file                               | purpose                                                                                                              |
| ---------------------------------- | -------------------------------------------------------------------------------------------------------------------- |
| `~/.config/den/hosts.toml`         | registered remote hosts, written by `den host add` (a plain `hosts = ["user@host"]` list; safe to sync via dotfiles) |
| `~/.local/state/den/registry.json` | session-to-window mapping, so a restarted daemon picks up where it left off                                          |
| `$XDG_RUNTIME_DIR/den.sock`        | the socket                                                                                                           |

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

den matches hosts by the exact string that you registered. If you added
`panda@server`, every later command uses `panda@server`, not `server`.

`den host add` does these steps:

1. It resolves the host the way ssh will (`ssh -G`) and scans its host keys.
2. It shows the fingerprints and asks you to confirm one (non-interactive:
   `--fingerprint SHA256:...`). Then it pins that key in `known_hosts`.
3. It checks `loginctl enable-linger` and warns you if sessions would die on
   logout.
4. It copies your local `zmx` binary and the Ghostty terminfo to the host
   (same CPU architecture only; otherwise install zmx there yourself).

If your ssh config sends `known_hosts` to `/dev/null` for a host (often with
`StrictHostKeyChecking no`, for lab networks), `den host add` cannot pin the
key. It registers the host anyway and warns you: ssh checks no host key for
that host, with or without den. den does not change this.

Daemon-side ssh calls use `BatchMode=yes`. A host that needs a password
prompt shows up as unreachable and does not hang. Remote sessions show
liveness but no working/blocked status.

### Use a den host from here

If the host runs den (a dend inside its niri session), `den ssh` does more
than start a shell. Run it in a **fresh terminal**, not inside a den
project: inside one it refuses, like tmux does for nested sessions.

```
den ssh panda@desktop     # pick a project; this terminal becomes its window
```

- You pick one of the host's projects. This terminal becomes the project's
  first tab, and its other tools open as tabs beside it. Every tab runs on
  the host; the windows are on your screen.
- `den tool lazygit`, `den open`, `den focus` and `n` in those tabs work as
  on the host, but open their tabs and windows here.
- If you close a tool with `q`, the host session ends. If you close only
  the tab (Ctrl+W), the session keeps running and `den tool lazygit`
  reattaches it.
- If the connection drops, each tab shows "reconnecting" and retries. A
  link that never connected (wrong key, changed host key) is not retried.
- With no projects on the host you land in a shell on the host. `n` there
  starts a project on your screen.
- Opening a project from here closes the host's own window of it, and
  opening it on the host closes the tabs here: the last opener owns it.
- A host without den (or without a compositor) gets the plain remote
  session described above.

The host's den reaches your screen through a socket that ssh forwards
(`ssh -R`). Anything running as you on the host, and root there, can ask
your den to open a tab for a session of a project that you opened from that
host. It cannot run commands or name another host.

To use two PCs, run `den host add` on each side. Session names contain a hash
of the project path relative to the home directory (each machine uses its own
home). So `den open ~/Git/proj` finds the other machine's session when the
project sits at the same place below both homes. Projects outside the home
directory hash their absolute path, and the paths must match exactly. In other
cases, address the session explicitly (`den focus user@pcA/<session>`).

## Status badges for your tools

dend watches the terminal output of tool sessions for status sequences. So
`den status` and `den events` can tell what needs you. dend recognizes:

| tool prints                              | status                              |
| ---------------------------------------- | ----------------------------------- |
| `printf '\e]7501;building\a'`            | `building` (any text; empty clears) |
| OSC 9;4 progress (Claude Code does this) | working / idle / error / paused     |
| OSC 9 or OSC 777 notification            | blocked                             |

```
den status                       # all tool sessions
den events -j | jq 'select(.type=="status-changed")'
```

dend watches only tool sessions (`den tool ...`). It sees only the changes
after dend started. It works only locally.

## Scripts and agents

```
den open proj -- make test                 # runs as a tracked session
den send proj:build "cargo test"           # type into a session
den capture proj:build --screen | tail -20
den list -j | jq '.[] | select(.kind=="tool")'
den events -j | jq 'select(.type=="status-changed")'
```

Every `--json` output and every exit code is part of the stable script
contract. `den send` passes its text as a process argument. So the text is
visible in the process list for a moment. Do not send secrets on a shared
machine.

## Making tools talk to your editor

den starts your tools and tells each one which project it belongs to
(`DEN_PROJECT`, `DEN_SESSION`). It does not connect one tool to another.
"Open this file from yazi in my Neovim" is a small convention between the two
tools. It keeps working when dend is down.

The pattern has three steps:

1. **The editor listens on a socket derived from the project.** An autostart
   entry creates it (`{hash}` is the part of the project name before the first
   `-`):

   ```toml
   [[project.autostart]]
   name = "neovim"
   cmd = "nvim --listen {runtime}/nvim/{hash}.sock"
   ```

2. **Tools inherit `DEN_PROJECT`.** Everything that you start with `den tool`
   has it. So `DEN_PROJECT=0123abcd-den` maps to
   `$XDG_RUNTIME_DIR/nvim/0123abcd.sock`.
3. **A script turns "open this" into a call on that socket.**
   [integrations/nvim/nvim-open](../integrations/nvim/nvim-open) does exactly
   that. [integrations/yazi/keymap.toml](../integrations/yazi/keymap.toml)
   binds it in yazi: Enter or `e` opens the selection in the project's
   Neovim, and `v` and `s` open a split. The same script serves lazygit
   ([config](../integrations/lazygit/config.yml)) and scooter
   ([config](../integrations/scooter/config.toml)).

Know these limits. `nvim-open` needs the `den.nvim` plugin inside
Neovim (published separately from den). The autostart entry must be the one
that starts your Neovim (a Neovim that you launch by hand has no project
socket). The script tries `$NVIM` first (set when Neovim itself started the
tool). Then it tries the socket derived from `DEN_PROJECT`. Otherwise, it
starts a plain `nvim` when you run it in a terminal. I have tried only neovim
as the editor and yazi, lazygit and scooter as tools. Their settings are
copied from my configuration, and I did not run them end to end. See
[integrations/](../integrations/).

## Integrating a panel or editor

Talk to the socket directly. See [protocol.md](protocol.md). The usual
pattern for a panel is this. Subscribe to `events`. Call `list` once at start
and on every `gap`. Also call `list` on a timer as a fallback if the stream
dies. Never assume that a long-running child process stays alive.

These examples come from my own setup (none of it is required). The
noctalia panel uses `den events` plus `den focus` / `den open`. The
fish wrappers `s` and `n` are one-liners around `den ssh` and `den open`.

## Upgrading

A running daemon keeps the old code until it restarts. `den daemon status`
shows its version.

The Arch packages restart dend for you when they upgrade it. The package
checks how each running dend was started:

- as the `den.service` user unit: it restarts that unit;
- from niri (`spawn-at-startup "den" "daemon"`) or by hand: it stops dend and
  starts the new `/usr/bin/dend` as the same user with the same environment,
  so it still finds niri.

Your sessions and windows stay: they live in zmx and in the registry file. A
dend that does not run `/usr/bin/dend` (for example one built into
`~/.local/bin`) is left alone; restart that one yourself. If the automatic
restart fails, the package prints a note and you run `den daemon`.

From 0.2.x to the next release, the project hash changed. It now comes from
the path relative to `$HOME`, so two machines with different home directories
agree on names. Sessions that you created before keep their old names. `den
open` does not find them any more. If you open the same directory, den creates
a new project session next to the old one. Clean up once with `den list`, then
`den kill <old-session>` (add `--project` for a project and its tools). Or
just let the old ones end with their programs.

## Troubleshooting

| symptom                                | check                                                                                                                                                          |
| -------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `dend not running`                     | start it: `den daemon` (from niri), then `den daemon status`                                                                                                   |
| `no supported compositor detected`     | dend was started outside the niri session: it needs `NIRI_SOCKET`; start it from niri or import the environment (see First run)                                |
| `den open` does nothing visible        | `RUST_LOG=debug den daemon` in a terminal, watch the log; check that `ghostty` and `zmx` are on `PATH`                                                         |
| `focus-unverified`                     | the compositor accepted the focus action but never reported the focus change; check `den daemon status` and the dend log, and report it with your niri version |
| config problems                        | `den config check` prints the exact error; the daemon keeps the previous config when a reload fails                                                            |
| host shows unreachable                 | `ssh -o BatchMode=yes host true` must work without prompts; `den daemon status` lists the last error per host                                                  |
| remote sessions disappear on logout    | enable lingering on the host: `loginctl enable-linger $USER`                                                                                                   |
| after upgrading, odd behavior          | restart dend: an old daemon keeps running after the binaries change                                                                                            |
| after upgrading, a project opens twice | see [Upgrading](#upgrading)                                                                                                                                    |

Logs go to stderr (or the journal under systemd). `RUST_LOG` filters them
(default `info`). den never logs session output or environment values.
