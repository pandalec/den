# den how-to

Recipes, the `den.toml` reference, remote hosts and troubleshooting. To learn
what den is and how to install it, read the [README](../README.md). For the
wire format, see [protocol.md](protocol.md).

- [Use your own editor and programs](#use-your-own-editor-and-programs)
- [den.toml reference](#dentoml-reference)
- [Remote hosts](#remote-hosts)
- [Copied images across machines](#copied-images-across-machines)
- [Clicked links open where you are looking](#clicked-links-open-where-you-are-looking)
- [Status badges for your tabs](#status-badges-for-your-tabs)
- [Scripts and agents](#scripts-and-agents)
- [Making tabs talk to your editor](#making-tabs-talk-to-your-editor)
- [Integrating a panel or editor](#integrating-a-panel-or-editor)
- [Upgrading](#upgrading)
- [Troubleshooting](#troubleshooting)

Names, concepts and the everyday command list are in the
[README](../README.md#commands).

## Use your own editor and programs

den does not assume an editor, a file manager or a git UI. Everything is a
command that you configure.

### Pick the editor (the "launcher")

The launcher is the program that `den open` starts in a new workspace session.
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

### Pick the tabs

`den tab <name>` runs `<name>` as the command. So any program is a tab, and
you register nothing:

```bash
den tab yazi          # file manager as a tab
den tab scooter       # search and replace
den tab lazygit
den tab shell         # your $SHELL
den tab build ~/Git/foo -- cargo build     # custom argv, tab named "build"
```

The name without `-- argv` must be a program on PATH (`shell` is your
$SHELL); den refuses a name it cannot run instead of opening a tab that
never appears - pass `-- argv` to choose the command under a label name.

With `-- argv`, the tab runs that command under the given name. Say you call
`den tab build ... -- <different argv>` again. Then den kills the running
`build` session and starts the new command. Whatever ran in the old one is
lost. `--env KEY=VALUE` adds one variable when the tab is created; an
existing tab keeps the environment it started with.

### Open a set of tabs with every workspace

`[[workspace.autostart]]` lists the tabs that den starts when it opens a
workspace with no live sessions. The first entry becomes the screen's first tab.
The others follow as more tabs. If autostart is configured, it replaces
`[launcher] command`.

Which entries start depends on how you ask:

- `den restore`, and `den open` from a panel or a key binding (no terminal),
  open the screen with the first entry and then try to add the others as
  tabs. To add a tab, dend needs the screen id of the session it just
  started. It reads it with `zmx print-env` and retries for about two
  seconds. If it misses, `den restore` prints the error and `den open`
  writes it only to the dend log and still reports success. Open a missing
  tab afterwards with `den tab <name>`.
- `den open` with its stdout on a terminal attaches one session in that
  terminal and starts no others. It takes the workspace's first live session,
  else the first autostart entry, and only when neither exists your `-- cmd`.
- `den open dir -- cmd` on a workspace with no live sessions, opened as a
  screen (no terminal, or `--screen`), runs `cmd` instead of the autostart
  tabs.

```toml
[[workspace.autostart]]
name = "editor"
cmd = "nvim"

[[workspace.autostart]]
name = "files"
cmd = "yazi"
```

`cmd` follows the same rule as the launcher: a string is split on whitespace
(no quoting), and an array is exact. den replaces placeholders in each word
after the split. So a workspace directory with spaces stays one argument. The
placeholders are `{dir}` (workspace directory), `{hash}` (the workspace's
short hash) and `{runtime}` (`$XDG_RUNTIME_DIR`).

Example for neovim with a per-workspace server socket:

```toml
[[workspace.autostart]]
name = "neovim"
cmd = "nvim --listen {runtime}/nvim/{hash}.sock"
```

### Configured tools

`[[tools]]` gives a tab name a configured command. When `den tab <name>`
matches a tool name, den uses its `cmd` instead of looking up the name on
`PATH`. This lets clients list the available tools and open them by name.
Names must be unique and non-empty, and `cmd` must name a program.

```toml
[[tools]]
name = "lazygit"
cmd = "lazygit"

[[tools]]
name = "editor"
cmd = ["my editor", "{dir}"]
```

`cmd` follows the autostart rules: a string splits on whitespace, an array is
exact, and `{dir}`, `{hash}` and `{runtime}` are replaced in each argument.
`den tools` prints the sorted names, one per line. `den tools --json` prints
the same names as a JSON array. Run `den config reload` after editing the file.

### Changing what runs

| you want                            | change                                                                |
| ----------------------------------- | --------------------------------------------------------------------- |
| a plain shell instead of the editor | `[launcher] command = "fish"` and/or the `autostart` entry            |
| another editor setup                | `[launcher] command = "nvim --clean"`, or an array with a config path |
| another file manager or tab         | `den tab <program>` - or rebind the key that runs `den tab yazi`      |
| other tab icons                     | `[tab_title.icons]`, one line per tab name                           |

The examples in this guide use neovim, yazi, lazygit, scooter, jitui, gratui
and fish. These are the programs I run. den only starts the command you give
it. So another editor or file manager follows the same pattern. But I have
tried nothing else here.

Run `den config check`, then `den config reload`. Sessions that already run
keep their old program. New sessions use the new settings.

### Tab titles and icons

```toml
[tab_title]
mode = "icon"        # keep | tab | icon

[tab_title.icons]
nvim = "nv"
lazygit = "lg"
yazi = "yz"
```

- `keep`: den sets no tab title of its own.
- `tab` (default): the title is the tab or workspace name.
- `icon`: `<icon>  <name>`. If the tab has no icon, den uses the plain name.
  den looks up the icon by tab name, or by program name for a workspace
  session. Use a Nerd Font glyph (or any text).

A screen's title is the plain name above from the first frame, also while the
tab is still starting. dend finds the screen that belongs to a session by the
`DEN_LAUNCH` marker in the session's environment, never by the title, so what
you read is never an identifier. `keep` suppresses the title den would set for
the tabs.

## den.toml reference

Location: `$XDG_CONFIG_HOME/den/den.toml` (default `~/.config/den/den.toml`).
A missing file means all defaults. Unknown keys are errors. So you notice
typos. Run `den config check` after every edit.

| key                                                 | default  | meaning                                                      |
| --------------------------------------------------- | -------- | ------------------------------------------------------------ |
| `[screen] backend`                                      | `"auto"` | `auto`, `niri` or `none`; `auto` takes the compositor it finds and falls back to `none` |
| `[terminal] backend`                                | `"ghostty"` | terminal emulator backend; `ghostty` is the only implementation today |
| `[launcher] command`                                | `"nvim"` | program for new workspace sessions: string or array            |
| `[tab_title] mode`                                  | `"tab"`  | `keep`, `tab` or `icon`                                     |
| `[tab_title.icons]`                                 | empty    | map of tab name to icon text                                |
| `[remote.colors]` `"user@host" = "#rrggbb"`         | none     | background color of that host's tabs (OSC 11), `#rgb` or `#rrggbb`; the bare host name works too |
| `[remote] clipboard`                                | `false`  | carry copied images between this machine and the hosts its tabs view (needs wl-clipboard on both) |
| `[port.<name>]` `host`, `remote`                    | none     | forward `host:remote` to `127.0.0.1` here for every session den starts; the session env carries `DEN_PORT_<NAME>` (uppercased name) |
| `[[workspace.autostart]] name, cmd` (string or array) | none     | tabs started when a workspace with no live sessions is opened |
| `[[tools]] name, cmd` (string or array)               | none     | named commands for `den tab <name>` and tool pickers             |

`den config reload` applies everything except `[screen] backend` and
`[terminal] backend`, which the daemon reads once at startup: a reload
reports them as notes, and changing either needs a daemon restart. `[port]`
changes apply to the next session start.

### Port forwards

`[port.pg]` with `host = "server"` and `remote = 5432` forwards server:5432
to 127.0.0.1 on this machine through the ssh connection den already keeps,
and every session den starts here gets `DEN_PORT_PG=127.0.0.1:<port>` in its
environment. The local port derives from the name, so every machine picks the
same one. The forward is created when the first session carrying the name
starts, re-created when the ssh connection drops, and released when the last
session holding the name ends. A host that does not answer fails the launch
with an error naming the port instead of leaving the session hanging. Only
127.0.0.1 is ever bound, and no new credentials are involved.

`den port host:port` is the one-off form: it prints the local endpoint and
leaves the forward on the ssh connection, where it dies with the
connection's idle timeout. Names are alphanumeric plus underscore.

Other files that den uses:

| file                               | purpose                                                                                                              |
| ---------------------------------- | -------------------------------------------------------------------------------------------------------------------- |
| `~/.config/den/hosts.toml`         | registered remote hosts, written by `den host add` (a plain `hosts = ["user@host"]` list; safe to sync via dotfiles) |
| `~/.local/state/den/registry.json` | session-to-screen mapping, so a restarted daemon picks up where it left off                                          |
| `$XDG_RUNTIME_DIR/den.sock`        | the socket                                                                                                           |

## Remote hosts

den adds nothing to ssh: no credentials, no ports.

```bash
den host add panda@server       # once per host
den ssh panda@server            # a shell that lives in the server's zmx
den open panda@server:~/Git/demo      # a workspace on the server
den list --host panda@server
den focus panda@server/<session>
```

den matches hosts by the exact string that you registered. If you added
`panda@server`, every later command uses `panda@server`, not `server`. A
session name is `<host>/<name>`, and a unique suffix works here too.

Workspaces are addressable the same way. `den list --kind workspace` prints
workspaces only, here and on your hosts, including workspaces that exist only
through their tabs; `--host` narrows it to one host. One command ends a
workspace with every tab of it:

```bash
den list --kind workspace                       # workspaces only, local and remote
den kill --workspace panda@server/<workspace>   # that workspace and all its tabs
```

`den list` prints a header row so the columns are named: KIND, STATE, SCREEN,
TITLE, NAME. SCREEN is `yes` when a screen on this machine shows the session,
`no` when none here does, and `remote` for a session that lives on a host
(NAME then reads `<host>/<name>`). A local session that carries a host identity
(a plain `den ssh` launch or a mount-backed workspace) still shows its local
screen state and its bare name; only rows from a remote host table show
`remote`. In `den list -j` the `remote` field carries that distinction:
`remote: true` marks a remote table row, while `host` alone is identity
metadata that local rows can also have. Rows sort by kind, then name.
`den list -j` keeps the raw fields, including `screen_alive`.

`den host add` does these steps:

1. It resolves the host the way ssh will (`ssh -G`) and scans its host keys.
2. It shows the fingerprints and asks you to confirm one (non-interactive:
   `--fingerprint SHA256:...`). Then it pins that key in `known_hosts`, unless
   ssh already knows the host, in which case there is nothing to pin.
3. It turns `loginctl enable-linger` on, so the host's user manager (and
   with it dend) survives your logout. If the host refuses, it warns.
4. It gets `zmx` onto the host and installs the Ghostty terminfo entry.
   zmx comes from the host itself when it can: the host downloads the
   upstream release that matches your `zmx version` for its own architecture,
   checks the release checksum, and installs it in `~/.local/bin`. den
   remembers that checksum in `~/.cache/den/zmx/<version>/<arch>.sha256` and
   checks every later host of the same pair against it, so a second host is
   verified against the bytes the first one was verified against. When the
   host cannot download (no curl or wget, no route out), den copies your
   local binary if the architecture matches, and otherwise only warns: the
   host is registered, its sessions just will not survive your laptop. A
   terminfo push that fails is a warning too. `den host add --zmx PATH` copies
   that binary instead of fetching anything.
5. It gets `den` and `dend` onto the host from den's own release for the
   host's architecture (`den-v<version>-linux-<arch>.tar.gz`, x86_64 as
   `amd64`, aarch64 as `arm64`), checked against the release's `checksums.txt`
   the first time and against the hash den remembered per version and arch
   every time after; a mismatch installs nothing. So an x86_64 laptop can set
   up an aarch64 server. When the host cannot download (no curl or wget, no
   route out) den copies its own binaries, which only works on the same
   architecture; on another one it says so and leaves the host as it was.
   `den host add` prints which of the two happened. The repository den is
   released from is private, so a host without credentials for it cannot
   download and den copies instead; on a public fork the fetch is what runs.
   Then it installs
   `~/.config/systemd/user/den.service`, a user unit that runs dend with
   `Restart=on-failure`. On a host without a compositor session it enables and
   starts that unit, so the host is drivable right away; on a host that runs a
   compositor it installs the unit but does not start it, because dend there
   needs the session's `WAYLAND_DISPLAY` and `NIRI_SOCKET`. A `den` the host
   already has is left alone rather than replaced, and a host of another
   architecture gets no binaries at all: build den there.
6. It records what it installed in `~/.local/state/den/host-add` on the host,
   one line per item with whether it was there before.

Host add currently requires direct `ssh-keyscan` reachability. A ProxyJump-only
alias fails before registration even when ssh itself works and the key is already
pinned; a confirmed fingerprint does not bypass that scan. ProxyJump-only targets
are therefore not covered by host add.

`den` lands in `~/.local/bin` on the host, which is where ssh commands look for
it whether or not it is on the PATH of a login shell. If you want to type `den`
in a shell on the server yourself, put `~/.local/bin` on that shell's PATH.

`den host status [user@host]` is the other direction: one row per provisioned
item, what den wants there, what the host has, and what differs. Status resolves
binaries through the remote PATH like a session does. When the managed copy is
the resolved path or the fallback, deleting `~/.local/bin/den` by hand shows the
drift and `den host update <host>` puts it back; an earlier PATH installation
can satisfy the probe instead. `update` is `add` again, without the host key
question when the key is already pinned. With no host it reports every registered one, and the
exit code is non-zero while anything drifted, so a script can gate on it:

```bash
den host status panda@server
# panda@server [x86_64]
#   den     want 0.10.1  have missing: `den host update panda@server` puts it back
#   dend    want 0.10.1  have installed (dend 0.10.1)
#   zmx     want installed  have installed (zmx 0.4.0)
#   unit    want den.service  have active
#   linger  want on  have on
#   arch    want x86_64  have x86_64
```

`den host remove <user@host>` undoes step 6 first: it stops and disables the
unit, deletes the files it recorded as its own (den, dend, zmx and the terminfo
entry it pushed), turns linger off again if add turned it on, and leaves
everything that was there before. Each path is reported once, and a binary still
present but missing from the record (an add by an older den) is left in place
and named in a warning. Then it drops the
host from `~/.config/den/hosts.toml`. `den host remove --keep` only forgets the
host and touches nothing on it.

Registration is a statement about the machine, not about a single command:
after it, den may leave zmx there and keep sessions running on it. A host you
do not register gets nothing written to it - there is no mount mode yet, so
it is the plain `den ssh` shell or your own ssh.

If your `~/.ssh/config` sets `RemoteCommand` for the host (the zmx docs
suggest `RemoteCommand zmx attach %k`), `den host add` warns: ssh refuses to
combine a remote command with a command line, and every call den makes is one.
den passes `RemoteCommand=none` itself, so its own calls work; a plain `ssh`
from your shell still attaches the session.

If your ssh config sends `known_hosts` to `/dev/null` for a host (often with
`StrictHostKeyChecking no`, for lab networks), `den host add` cannot pin the
key. It registers the host anyway and warns you: ssh checks no host key for
that host, with or without den. den does not change this.

Daemon-side ssh calls use `BatchMode=yes`. A host that needs a password
prompt shows up as unreachable and does not hang. Remote sessions show
liveness but no working/blocked status.

A registered host needs `zmx` (den pushes it) and the `xterm-ghostty`
terminfo entry (den pushes it), nothing else. `den open host:path`,
`den focus host/session` and `den list --host` work with that alone: they
run `zmx` on the host over ssh. den does not install itself there - copy the
binaries and run dend on the host yourself if you want the mode below.

### A host without a compositor

A server that runs sessions and has no screen is the normal case for the
mode below, not an exception. It needs Linux, `zmx`, the terminfo entry,
`den` and `dend` - and no compositor, no Ghostty, no Wayland session. Start
`dend` there from a systemd user unit with lingering enabled:

```
systemctl --user enable --now den
loginctl enable-linger "$USER"
```

That is the reverse of a desktop, where dend must inherit `NIRI_SOCKET` and
`WAYLAND_DISPLAY` from niri (see [First run](../README.md#first-run)). On
the server there is nothing to inherit: `screen.backend = "auto"` finds no
`NIRI_SOCKET` and falls back to `none`, with one line in the log. You can
also say `[screen] backend = "none"` yourself.

A daemon on backend `none` never draws:

- `den daemon status` reports `"backend": "none"` and `den ping` answers
  `"compositor": false` - information for you, not a gate. This machine's
  `den ssh <server>` still offers the server's workspaces and draws them here.
- Nothing that would need a screen happens there. `den open`, `den tab` and
  `den focus` on the server itself fail with
  `the screen that shows this session did not answer; nothing was changed`
  and exit 2, and so does a request routed to a screen that is asleep.
- `den attach-session`, `remote-argv` and the listings keep working: those
  are how a screen draws the server's sessions.
- `den list` on the server shows `no` in the SCREEN column for every session:
  a screen is never known there, which is not the same as closed (that would
  mean "re-attach it"; `den list -j` tells the two apart, `screen_alive` is
  absent rather than `false`).

`den ssh --plain <host>` asks for the plain shell even on a host that runs
den, which is the way back if the picker is not what you want. Arguments after
`--` are the initial remote command when a plain durable session is created.
An existing session answers `already open` and does not run a second command or
return one-off command stdout; use plain `ssh <host> <command>` for that.

`den ssh` to a host you did not register is a plain `ssh`, without a route
and without workspaces or tabs on your screen, but it still runs in a local
zmx session (`ssh-<host>`): the shell survives its screen, and `den ssh` to
the same host attaches that session again. From a terminal it takes the
terminal; from a panel or a key binding it opens a screen. den prints a hint
about `den host add` and about `den open host:<path>`, which mounts the
files instead when a shell is not what you want.

### Mount mode: the remote files here, your tabs here

Some hosts should not get anything installed, and some hosts are not worth a
session on (`den host add` would be overkill). For those, den mounts the
remote directory with sshfs and works on it locally:

```bash
den open server:~/Git/demo                 # mode from den.toml (or the registration)
den open fremd:~/src --mode mount          # mount, whatever the config says
den open server:~/Git/demo --reopen        # switch a running workspace's mode
den mount server:~/Git/demo                 # mount and print where it is
cd "$(den mount server:~/Git/demo)"         # then use your own programs there
```

The host needs an ssh account and the sftp subsystem, nothing else: no zmx,
no den, no terminfo. den writes nothing there, which is what makes this the
mode for machines that are not yours.

Its host key must already be known: den connects with `BatchMode=yes` and
never adds a key on its own, so the first contact has to be your own
`ssh fremd` once (which also asks you the question). After that, mount mode
works without any further paperwork.

**One mount per host, not per workspace.** The mirror lives under
`$XDG_RUNTIME_DIR/den/mnt/<host>-<root>/`, and the remote path is appended
below it, so `..` climbs to the host's home instead of into a dead end:

```
server:~/Git/demo   ->  $XDG_RUNTIME_DIR/den/mnt/server-home/Git/demo
server:/etc/hosts   ->  only with root = "fs"
```

A mount exists exactly as long as a session of that host exists: dend
reconciles it (after a kill, on its poll, after a restart) and unmounts what
nothing works on any more. `den mount` keeps its mount for thirty minutes
without a session, so a `cd` into it has time to happen. `den daemon status`
reports `absent`, `mounted` or `stale` per host.

The mode is a property of the access, not of the workspace: the workspace
keeps its name (the host's machine key and path), its tab color and its entry
in `den list`, with `(mount)` behind it. A workspace runs in one mode at a
time; `--reopen` ends its sessions and opens it again in the other.

```toml
[host."fremd.example"]      # or the bare host name
mode = "mount"              # auto (default), ssh, mount
root = "home"               # home (default) or fs
```

Without `mode`, a registered host opens over ssh and an unregistered one can
only be mounted - that is the whole policy: registered means yours, so den
may write there, unregistered means read-only. `--mode` overrides it per call.

What a mount costs: no inotify (watchers and hot reload do not see remote
edits), one round trip per file operation, and a rename across the mount is a
copy. Builds belong on the host (ssh mode) or need their artifact directories
redirected locally (`CARGO_TARGET_DIR`, `npm_config_cache`, ...).

### Use a den host from here

If the host runs den (a dend inside its niri session), `den ssh` does more
than start a shell. Run it in a **fresh terminal**, not inside a den
session: inside one it refuses, like tmux does for nested sessions.

```bash
den ssh panda@desktop     # pick a workspace; this terminal becomes its screen
```

- You pick one of the host's workspaces. This terminal becomes the
  workspace's first tab, and its other tabs open as tabs beside it. Every tab
  runs on the host; what you see is drawn here.
- A host with no workspace yet still gets the picker, with `+ new workspace`
  as its only row: Enter opens the folder picker on the host. Only without
  `fzf` (on your side) does an empty host fall back to a plain shell, and it
  says why.
- `den tab lazygit`, `den open`, `den focus` and `n` in those tabs work as
  on the host, but open their tabs and screens here.
- If you close a tab with `q`, the host session ends. If you close only
  the tab (Ctrl+W), the session keeps running and `den tab lazygit`
  reattaches it.
- If the connection drops, each tab shows "reconnecting" and retries. A
  link that never connected (wrong key, changed host key) is not retried.
- With no workspaces on the host you land in a shell on the host. `n` there
  starts a workspace on your screen.
- Opening a workspace from here closes the host's own screen of it, and
  opening it on the host closes the tabs here: the last opener owns it.
- A host without den gets the plain remote session described above. A host
  with den but no compositor gets everything above - the compositor only
  decides where screens are drawn, and they are drawn here.

The host's den reaches your screen through a socket that ssh forwards
(`ssh -R`). Anything running as you on the host, and root there, can ask
your den to open a tab or a workspace. It names sessions and members of a
workspace, never a command line, and your den builds the command from its own
config.

A tab is only opened for a workspace your dend shows from that host. Upgrading
den restarts dend, which forgets that in-memory while the tabs keep running;
your dend then takes it back from the tab wrappers themselves (their argv and
their screen), so `den tab` inside a remote tab keeps working across an
upgrade. The host rebuilds its side the same way: the tab's `zmx attach` and
the ssh command above it say which screen draws the session and where its
images go, so a listing on the host still reads `on <client-hostname>` after a restart.

To use two PCs, run `den host add` on each side. Every machine names its own
workspaces, from the machine and the path relative to its own home directory.
So the same directory on both machines is two sessions under two names, and
nothing here can claim or hide the other machine's copy by accident. Open
it explicitly:

```bash
den open panda@desktop:~/Git/demo      # the desktop's own workspace session
den focus panda@desktop/<session>
den list --host panda@desktop
```

A workspace outside the home directory hashes its absolute path, still per
machine. Nothing is shared: address a session on the other machine as
`host/<name>`.

## Copied images across machines

ssh has no clipboard channel, so a tab that runs on a host reads the host's
clipboard, not yours. den bridges the two while a remote-driven tab is open
(see [Use a den host from here](#use-a-den-host-from-here)):

- Copy a screenshot here, press your tab's paste key in a tab that runs on
  the host: the image is on the host's clipboard and the tab finds it.
- Copy an image inside the remote session: it lands on this machine's
  clipboard.

Both machines need `wl-clipboard` (`wl-paste`, `wl-copy`) and a Wayland
session: den reads its own clipboard and writes the image the other side
sent. Only images cross (text already travels with the terminal's own
selection), only up to 16 MiB, and the same image is never sent back where it
came from. The bridge is off by default; turn it on with `[remote] clipboard =
true` in `den.toml`. With it off, nothing is read from either clipboard.

Mind what that means: while a tab of a host is open, **every image you copy
here goes to that host**, and every image copied there lands here. Images
only, not text, and nothing is sent to a host that has no tab open.

It mirrors on copy, it does not sync on connect: an image you copied before
the tab was opened does not follow, and an image copied twice in a row is
already known. What else does not cross: anything a host program reads from
stdin after the terminal's own paste key, because that text never was on a
clipboard.

## Clicked links open where you are looking

A link clicked in a TUI app that runs in a den session on a host (vibe opens
http/https links through `$BROWSER`) should open on the machine you are
looking at, not on the host. den sets `BROWSER=<path to den> open-url` in the
session environment (only when the inherited environment does not already set
`BROWSER`), so a `$BROWSER`-respecting app runs `den open-url <url>` there.
The host's dend forwards the link to every client that views a session - the
den-android app, or another PC's dend, which runs `xdg-open` on that machine.
When nobody views a session, or the daemon is unreachable, `den open-url`
falls back to `xdg-open` on the host itself.

Only `http`, `https` and `mailto` links are forwarded (any letter case), at
most 2048 characters and without control characters; anything else is
refused. The viewing machine needs a desktop session with `xdg-open` for the
link to open there.

## Status badges for your tabs

dend watches the terminal output of tab sessions for status sequences. So
`den status` and `den events` can tell what needs you. dend recognizes:

| tab prints                              | status                              |
| ---------------------------------------- | ----------------------------------- |
| `printf '\e]7501;building\a'`            | `building` (any text; empty clears) |
| OSC 9;4 progress (Claude Code does this) | working / idle / error / paused     |
| OSC 9 or OSC 777 notification            | blocked, and the text is shown      |

```bash
den status                       # all tab sessions, remote ones as host/name
den events -j | jq 'select(.type=="status-changed")'
```

dend watches only tab sessions (`den tab ...`). It sees only the changes
after dend started, and a remote status stays until the session leaves the
host's session table. Tab sessions a client screen views report through the
host's dend: `den status` lists them as `host/<name>`, so a tab that waits
for you on the host shows `blocked` here too.

The notification text crosses as well: a tab on a host that prints `ESC ] 9`
(or OSC 777) makes a toast on the screen that draws its session, through that
screen's `notify-send`, because that is where you are looking. The host needs
no notifier for it, and a session nobody draws shows nothing.

## Scripts and agents

```bash
den open demo -- make test                 # runs as a tracked session
den send demo:build "cargo test"           # type into a session
den capture demo:build --visible | tail -20
den list --kind tab -j | jq '.[].name'     # names of the tab sessions
den events -j | jq 'select(.type=="status-changed")'
```

`--json` exists on `list`, `status`, `dirs`, `ping` and `events`, as `-j`
everywhere except on `ping`; `events -j` prints the daemon's own NDJSON.
Errors go to stderr as plain text, and the exit code carries the reason. The
wire protocol is versioned and its payloads are pinned by fixtures, so a
client that reads the socket sees the same shapes - see
[protocol.md](protocol.md).

Other commands, mostly for clients and wrappers: `den attach <session>`
(reattach in a new screen), `den env <session> <key>`, `den dirs`,
`den ping`, `den claim <workspace>`, and `den attach-session`,
`den host attach` and `den gate`,
which remote tabs and autostart entries
run (`den pick-workspace` is the same kind of command, hidden from the help).

`den send` passes its text as a process argument. So the text is visible in
the process list for a moment. Do not send secrets on a shared machine.

## Making tabs talk to your editor

den starts your tabs and tells each one which workspace it belongs to
(`DEN_WORKSPACE`, `DEN_SESSION`). It does not connect one tab to another. "Open this file from yazi
in my Neovim" is a small convention between the two programs. It keeps
working when dend is down.

The pattern has three steps:

1. **The editor listens on a socket derived from the workspace.** An
   autostart entry creates it (`{hash}` is the part of the workspace name
   before the first `-`):

   ```toml
   [[workspace.autostart]]
   name = "neovim"
   cmd = "nvim --listen {runtime}/nvim/{hash}.sock"
   ```

2. **Tabs inherit the workspace variables.** Everything that you start with
   `den tab` gets `DEN_WORKSPACE`.
   So `DEN_WORKSPACE=0123abcd-den` maps to
   `$XDG_RUNTIME_DIR/nvim/0123abcd.sock`.
3. **A script turns "open this" into a call on that socket.**
   [integrations/nvim/nvim-open](../integrations/nvim/nvim-open) does exactly
   that. [integrations/yazi/keymap.toml](../integrations/yazi/keymap.toml)
   binds it in yazi: Enter or `e` opens the selection in the workspace's
   Neovim, and `v` and `s` open a split. The same script serves lazygit
   ([config](../integrations/lazygit/config.yml)) and scooter
   ([config](../integrations/scooter/config.toml)).

Know these limits. `nvim-open` needs the `den.nvim` plugin inside
Neovim (published separately from den). The autostart entry must be the one
that starts your Neovim (a Neovim that you launch by hand has no workspace
socket). The script tries `$NVIM` first (set when Neovim itself started the
tab). Then it tries the socket derived from the workspace variable.
Otherwise, it starts a plain `nvim` when you run it in a terminal. I have
tried only neovim as the editor and yazi, lazygit and scooter as programs.
Their settings are copied from my configuration, and I did not run them end
to end. See [integrations/](../integrations/).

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

0.10.9 is a breaking vocabulary release. Before upgrading, change `[project]`
to `[workspace]`, `[[project.autostart]]` to `[[workspace.autostart]]`, `[wm]`
to `[screen]`, and tab_title mode `tool` to `tab`; update wrappers to use
`DEN_WORKSPACE` and the frozen command names. The old forms are rejected.
Protocol version 2 refuses v1-only peers for den-routed mode, so upgrade den and
dend on every machine before remote use. Plain SSH remains available with an
upgrade hint. Rollback requires reinstalling 0.10.8 on every machine. Sessions
identified only by legacy zmx labels must be recreated; standard 0.10.8 sessions
also carry frozen labels and remain readable. Use the matching 0.10.9 CLI for
all mutations. A preserved 0.10.8 CLI can read some v2 listings, but it is not
mutation-safe: retired optional fields can be ignored, so a mutation can fail or
apply only to the named session. Do not use it for kill, restore, tab, or other
changes.

The Arch packages restart dend for you when they upgrade it. The package
checks how each running dend was started:

- as the `den.service` user unit: it restarts that unit;
- from niri (`spawn-at-startup "den" "daemon"`) or by hand: it stops dend and
  starts the new `/usr/bin/dend` as the same user with the same environment,
  so it still finds niri.

Your sessions and screens stay: they live in zmx and in the registry file. A
dend that does not run `/usr/bin/dend` (for example one built into
`~/.local/bin`) is left alone; restart that one yourself. If the automatic
restart fails, the package prints a note and you run `den daemon`.

Registry entries written with the retired `window` key are read without their
former screen binding; that key is not honored as the current `screen` key.
Reopen or attach those workspaces to recreate the mapping. The local CLI also
does not check the local daemon's protocol version before sending v2 requests,
so use the matching CLI and restart dend after every upgrade.

Workspace names have changed twice. Up to 0.2.x the hash was the absolute
path; then it became the path relative to `$HOME`; now the machine is part of
it as well. Sessions that you created before keep the names they were started
with, and `den open` no longer finds them: it creates a new workspace session
next to the old one. Clean up once with `den list`, then
`den kill <old-session>` (add `--workspace` for a workspace and its tabs). Or
just let the old ones end with their programs.

## Troubleshooting

| symptom                                | check                                                                                                                                                          |
| -------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `dend not running`                     | start it: `den daemon` (from niri), then `den daemon status`                                                                                                   |
| `screen.backend = "niri" but NIRI_SOCKET is not set` | dend was started outside the niri session with an explicit `niri` backend; start it from niri or import the environment (see [First run](../README.md#first-run)), or let `auto` fall back to `none` |
| `den daemon status` says `"backend": "none"` on the wrong machine | dend found no `NIRI_SOCKET`, so it draws nothing there. Import the environment, restart dend from niri, and `den list` shows `yes` in the SCREEN column again instead of `no` |
| `den open` does nothing visible        | `RUST_LOG=debug den daemon` in a terminal, watch the log; check that `ghostty` and `zmx` are on `PATH`                                                         |
| a tab of a workspace never appears     | the terminal did not report the tab's screen id. den hands `ZMX_TRACK_ENV=GHOSTTY_SURFACE_ID,...` to the terminal it spawns so zmx records it; a terminal process started before that, or one that strips the variable, leaves dend blind. `den tab <name>` opens the tab afterwards, and restarting the terminal once fixes it |
| `focus-unverified`                     | the compositor accepted the focus action but never reported the focus change; check `den daemon status` and the dend log, and report it with your niri version |
| `the screen that shows this session did not answer` | a tab here shows a session on another screen and that screen's dend is not listening. `den daemon status` shows each host's `client_socket` and whether it is `client_socket_bound`. Reopen the workspace from that host (`den ssh <host>`, then pick it) or restart dend there; the socket is bound again on the next start |
| config problems                        | `den config check` prints the exact error; the daemon keeps the previous config when a reload fails                                                            |
| host shows unreachable                 | `ssh -o BatchMode=yes host true` must work without prompts; `den daemon status` lists hosts it cannot reach                                                    |
| no toast from a remote tab             | the tab must print OSC 9 or OSC 777 (a BEL is not one), the tab must be drawn by a client screen, and that screen needs `notify-send` (libnotify) |
| copied images do not cross             | both machines need `wl-clipboard` and dend must run inside their Wayland session; the dend log says `no clipboard to watch here` when this end cannot read one, and `[remote] clipboard` must not be `false` |
| remote sessions disappear on logout    | enable lingering on the host: `loginctl enable-linger $USER`                                                                                                   |
| after upgrading, odd behavior          | restart dend: an old daemon keeps running after the binaries change                                                                                            |
| after upgrading, a workspace opens twice | see [Upgrading](#upgrading)                                                                                                                                    |

Logs go to stderr (or the journal under systemd). `RUST_LOG` filters them
(default `info`). den never logs session output or environment values.
