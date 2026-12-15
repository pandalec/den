# Software Test Description - den

Document ID: DEN-STD-001
Version: 2.0
Date: 2026-12-15
Applies to: den 0.7.6 and later
Companion to: DEN-STP-001 (Software Test Plan)

Structure follows the MIL-STD-498 data item "Software Test Description": Scope,
Referenced documents, Test preparations, Test descriptions, Notes. Version 2.0
merges the 117 single-assertion cases of 1.0 into 50 cases that follow a user
workflow end to end, and marks each one as automated (`scripts/test-release.sh`,
check ID = case ID) or manual.

## 1. Scope

### 1.1 Identification

One case per feature cluster. Every case states how it is run: `auto` (the script
does it and records the result), `auto+remote` (the script does it with
`--remote USER@HOST`), or `manual` (a person at both screens). The script writes a
draft Software Test Report; this document says what each result means.

### 1.2 Case groups

| group | area | cases |
| --- | --- | --- |
| ENV | daemon, protocol, CLI surface, socket privacy, daemon down | 3 |
| SES | sessions: listing, kill, input and capture, kinds and gate | 4 |
| PRJ | projects: open, dirs and picker, autostart | 3 |
| TOOL | tool sessions and their environment | 2 |
| WIN | windows, tabs, focus, attach, restore, takeover, no-output case | 5 |
| STA | tool status and its relay | 2 |
| EVT | event stream | 1 |
| CFG | `den.toml`: validation, reload, colours | 2 |
| RMT | hosts, ssh, mounts, modes, routing, picker, unreachable viewer | 10 |
| CLP | clipboard text and images | 3 |
| REC | restart and upgrade recovery | 4 |
| ERR | error codes, exit codes, host keys, version skew | 4 |
| EDT | editor integration | 1 |
| PNL | client socket operations | 1 |
| ROB | load, churn, limits | 2 |
| PKG | release artefacts and packaging | 3 |

## 2. Referenced documents

| document | why |
| --- | --- |
| DEN-STP-001 | features, environment, pass/fail criteria, traceability |
| `scripts/test-release.sh` | runs the automated cases, writes the report draft |
| `docs/howto-test.md` | the short routine for a normal release |
| `docs/howto.md`, `docs/protocol.md` | documented behaviour a case asserts |

## 3. Test preparations

### 3.1 Machine preparation

Both machines: `den --version` is the version under test, `den ping` answers,
`niri` runs with at least one active output, `ghostty`, `zmx`, `ssh`, `jq`,
`curl`, `wl-clipboard`, `fzf`, `nvim` on `PATH`.

The automated cases create their own project under a scratch directory, back up
`den.toml` and `hosts.toml`, and restore both on exit. They never kill a session
they did not create.

```
scripts/test-release.sh --local              # one machine, no restart
scripts/test-release.sh --remote USER@HOST       # plus the two-machine cases
scripts/test-release.sh --all --remote USER@HOST  # plus restart cases
scripts/test-release.sh --only SES,TOOL      # a subset
scripts/test-release.sh --list               # the case list
```

Output: `target/test-reports/<stamp>/software-test-report.md` (draft STR) and
`results.ndjson` (raw). Exit code 1 if any case failed.

### 3.2 Manual preparation

For the manual cases: a second screen you can watch (the notebook), the editor
with `den.nvim` installed, `fzf`, and a terminal window on each machine. Keep
`den daemon status` and `den list` in a side terminal on each machine.

### 3.3 Notation

| notation | meaning |
| --- | --- |
| `<session>` | a session name as `den list` prints it |
| `<project>` | the project session name, `<session>` of kind project |
| `<client>` | the other machine's host name, e.g. `notebook` |
| `niri windows` | `niri msg --json windows` |
| `dom` | the machine in front of the user |

## 4. Test descriptions

### 4.1 ENV

#### ENV-01 daemon health and socket privacy - `auto`

- Objective: the daemon answers, reports itself, and refuses strangers.
- Procedure:
    1. `den daemon status | jq -e '.version and .protocol_version and (.hosts|type=="array")'`
    2. `den ping`; `den ping --json | jq -e .version`
    3. `stat -c '%a' $XDG_RUNTIME_DIR/den.sock`
    4. `den daemon` (a second instance)
    5. `sudo -u nobody socat - UNIX-CONNECT:$XDG_RUNTIME_DIR/den.sock` with a `list` line
- Expected: status carries version, protocol, backend, session counts and a hosts
  array with `client_socket_bound`; ping prints `protocol 1 - den <v> - compositor
  yes`; socket mode 600; the second daemon refuses with the socket named; the
  foreign user gets no reply.
- Pass: all five as stated; a refusal never takes the running daemon down.

#### ENV-02 CLI surface, version and help - `auto`

- Objective: every command is documented and the installed binary is the tree
  under test.
- Procedure: `den --version`; `den <cmd> --help` for every command in
  `den --help`; `den completions bash | bash -n`; `den completions fish | fish -n`.
- Expected: version equals the tree's; no command fails `--help`; both completion
  scripts parse.
- Pass: no missing help, version matches.

#### ENV-03 daemon down - `auto` with `--restart`

- Objective: commands fail fast and usefully without a daemon, and nothing is lost.
- Procedure: stop the user unit; `den list`; `den config check`; start it again;
  `den list`.
- Expected: `den list` exits non-zero within a few seconds naming the daemon;
  `config check` still works; after the start every session is listed again.
- Pass: no hang, sessions survive.

### 4.2 SES

#### SES-01 listings - `auto`

- Objective: listings are complete, filterable and machine readable.
- Procedure:
    1. open a scratch project, note the name the command reports
    2. `den list`, `den list --kind project|tool|ssh|other`, `den list -j`,
       `den list --host nosuchhost`
    3. compare the address column with `zmx list`
- Expected: one row per session with kind, state (`attached`, `detached` or
  `on <client>`), a window flag, display name and address; filters show only their
  kind, `project` including one whose live sessions are tools only; `-j` is an
  array; an unknown host gives no rows and exit 0.
- Pass: sets agree with `zmx list`; no invented or missing row.

#### SES-02 kill semantics - `auto`

- Objective: a kill ends exactly what was asked, and asks first at a terminal.
- Procedure: `den kill <tool>` declined at a pty (`n`); `den kill --force <tool>`;
  `den kill --project --force <project>`.
- Expected: the declined kill prints `den: aborted`, exits non-zero and leaves the
  session; `--force` ends it without a prompt; `--project` ends the project session
  and every tool session of it, nothing else.
- Pass: after each step `den list` shows exactly the expected survivors.

#### SES-03 session input and capture - `auto`

- Objective: scripts can type into a session and read it back.
- Procedure: `den send <session> 'echo MARK'`; `den capture --screen <session>`;
  `den capture --html <session>`; `den capture nosuchsession`; `den env <session>
  NOSUCHVAR`.
- Expected: the text arrives (visible in the capture); `--html` starts with a tag;
  the missing session and the missing variable exit 1 with a message naming it.
- Pass: text observed, both error exits 1.

#### SES-04 session kinds and gate - `auto` + `manual` (gate)

- Objective: classification, and a command that waits for a client.
- Procedure:
    1. open a project and a tool; read `kind` for both in `den list -j`
    2. `zmx attach <free name>` for a plain shell and check it is `other`
    3. manual: create `den gate -- <cmd>` as a session command, attach later,
       and watch that the command runs only after the attach
- Expected: project and tool are classified, the plain attach is `other`; the gated
  command does not run before a client appears.
- Pass: no session under two kinds; gated command runs after the attach only.

### 4.3 PRJ

#### PRJ-01 open and focus a project - `auto`

- Objective: first open creates, later opens reuse, `-- CMD` and `--window` work.
- Procedure: `den open <dir>`; repeat twice; `den open <dir> -- <cmd>` that writes a
  marker; `den open <dir> --window`.
- Expected: the first open reports a session and it is listed; a repeat reports
  `already open` and adds nothing; the given command runs (marker file); `--window`
  adds exactly one window.
- Pass: session count unchanged by repeats, marker present, window count +1 for
  `--window`.

#### PRJ-02 dirs and picker - `auto` (dirs) + `manual` (pick)

- Objective: the picker's data source and the picker itself.
- Procedure: `den dirs`; `den dirs -j | jq -e '.dirs|type=="array"'`; manual:
  `den pick`, choose a project.
- Expected: absolute paths, no duplicates; the JSON form carries the same set;
  the picker focuses the chosen project.
- Pass: sets agree; picked project focused.

#### PRJ-03 autostart - `auto`

- Objective: tools listed under `[[project.autostart]]` start with the project.
- Procedure: write the config, `den config reload`, kill the project, open it,
  `den list --kind tool`; remove the entry, reload, repeat.
- Expected: the autostart tool exists right after the open, and does not after the
  entry is removed.
- Pass: presence follows the config.

### 4.4 TOOL

#### TOOL-01 tool basics - `auto`

- Objective: tools open as tabs, twice is idempotent, argv and names behave.
- Procedure: `den tool shell <dir>`; repeat; `den tool viewer <dir> -- <argv>`;
  `den tool 'a; rm -rf /' <dir>`; `den tool '' <dir>`; `den tool shell /nonexistent`.
- Expected: the first reports `opened <project>:shell`, the repeat `already open`
  with one session; the custom argv runs; a hostile name is slugified into a safe
  session name; an empty name is rejected or recorded as known deviation KI-03; a
  missing directory exits 1.
- Pass: one session per tool name, no shell characters in a generated name, no
  window opened by a tool.

#### TOOL-02 tool environment - `auto`

- Objective: `--env` reaches the tool process.
- Procedure: `den tool envtool <dir> --env FOO=MARK -- sh -c 'echo $FOO > file'`,
  then read the file.
- Expected: the file contains `MARK`.
- Pass: variable present.

### 4.5 WIN

#### WIN-01 focus a live window - `auto`

- Objective: focus moves, does not recreate.
- Procedure: open a project, focus another window, `den focus <project>`; then close
  the project window and `den focus <project>` again.
- Expected: `focused <project>` and the project window is focused with no new
  window; after the close exactly one window comes back with the live tabs.
- Pass: window count unchanged in the first step, exactly one window in the second.

#### WIN-02 attach and restore - `auto`

- Objective: reattach one session, restore a whole project.
- Procedure: `den attach <session>`; `den restore <project>`.
- Expected: attach answers and shows the session; restore prints `restored` per live
  session and gives one window with one tab per session.
- Pass: tab count equals live session count.

#### WIN-03 titles and launcher - `auto` (config) + `manual` (look)

- Objective: `[tab_title] mode` and `[launcher] command` in both forms.
- Procedure: set each of `keep`, `tool`, `icon`, reload, open a tool, read the tab
  title; set the launcher as a string, then as an array with two arguments.
- Expected: the three modes differ as documented; both launcher forms run with the
  right argv.
- Pass: title follows the mode, argv matches the config.

#### WIN-04 takeover and claim - `auto+remote`

- Objective: exactly one screen draws a project; `claim` gives it up.
- Procedure: with the project drawn on `<client>`, `den open <project>` on the dom
  machine; then `den claim <project>` on the machine that has it.
- Expected: the new opener takes it, the other screen's tabs close (`taken-over`),
  `claim` closes the local window without touching the sessions.
- Pass: one screen draws it, sessions survive.

#### WIN-05 focus with no active output - `manual` (deviation KI-01)

- Objective: an honest failure when the target window cannot be shown.
- Procedure: `niri msg output DP-2 off`; from a shell outside a session,
  `den focus <project>`; `niri msg output DP-2 on`; repeat.
- Expected today: exit 1 with `compositor accepted the focus action for window <id>
  but no focus event followed`; with the output on the same command succeeds.
- Expected after the KI-01 fix: a message naming workspace and output, or the window
  moved to the focused workspace.
- Pass: with an output, focus works; without one, no hang.

### 4.6 STA

#### STA-01 status recording - `auto`

- Objective: tool status reaches `den status` in both output forms.
- Procedure: send an OSC 7501 to a tool session; `den status <session>`;
  `den status`; `den status -j`; then OSC 9;4 progress and OSC 9 notification.
- Expected: `state=working:app=demo:msg=<base64>`; the all-sessions form prints one
  line per reporting session, the hint on stderr when none did; `-j` is an object.
- Pass: the fields match what was sent.

#### STA-02 status relay - `manual`

- Objective: the screen that draws a session sees its status.
- Procedure: with a remote project on `<client>`, send a status on the host; read
  `den status` and the panel view on the client.
- Expected: the status appears for `<host>/<session>` within a few seconds.
- Pass: visible on the screen that draws it.

### 4.7 EVT

#### EVT-01 event stream - `auto`

- Objective: events are streamed and can be replayed.
- Procedure: `timeout 8 den events -j` while a project opens; `den events --since N`;
  `den events` (human form).
- Expected: NDJSON with `seq` per line, the open visible as an event; `--since`
  replays only later events; the human form prints `1 daemon-started` style lines.
- Pass: JSON parses, replay respects the sequence, old clients do not crash on
  unknown types (see ERR-04).

### 4.8 CFG

#### CFG-01 config validation - `auto`

- Objective: bad config fails loudly, a good one loads.
- Procedure: `den config check`; then files with an unknown key, an unknown
  `[wm] backend`, an unknown title mode, an invalid `[remote.colors]` value.
- Expected: the default file passes; each bad file exits 1 naming the key, the
  running daemon keeps its config.
- Pass: four rejections, each naming its key.

#### CFG-02 config reload and colours - `auto` + `manual` (colours)

- Objective: changes apply without a restart, and the one exception says so.
- Procedure: change `[tab_title] mode`, reload, open a tab; set `[wm] backend`,
  reload; manual: set `[remote.colors]` for `<client>`, open a remote project, look
  at the tab background; remove it, look again.
- Expected: `reloaded <path>` and the new mode in effect; a note that
  `wm.backend` needs a restart; the tint appears and disappears with the config.
- Pass: no restart needed except for the backend.

### 4.9 RMT

#### RMT-01 host registration - `auto+remote`

- Objective: a host is registered with a confirmed key, scriptable or interactive.
- Procedure: interactive `den host add <user@host>` answered `y`, then `n`; then
  `--fingerprint <fp>`; then a wrong fingerprint; then `--zmx <path>`.
- Expected: registration only after confirmation; `hosts.toml` gains the host;
  wrong fingerprint is `not-provisioned`, exit 1, nothing written; `--zmx` copies the
  local binary and the versions match.
- Pass: exactly one registration per confirmed key, refusals leave the file alone.

#### RMT-02 ssh sessions - `auto+remote`

- Objective: `den ssh` gives a session that survives the window, and reuses it.
- Procedure: `den ssh <host>` from the client; `den list --kind ssh` on the host;
  run it again; `den ssh <host> -- uptime`.
- Expected: one `ssh` session per host, reused on the second run; arguments reach
  the remote command; the caller's terminal is free afterwards.
- Pass: one session, output of the remote command visible.

#### RMT-03 attach-session - `auto` (local) + `manual` (attach)

- Objective: the primitive a remote tab runs.
- Procedure: `den attach-session <free name>` in a pty twice.
- Expected: one session, the second call attaches to it (same content).
- Pass: one session, two clients.

#### RMT-04 mount path - `auto+remote`

- Objective: `den path` mounts a remote directory and is idempotent.
- Procedure: `den path <host>:/tmp`; list it; run it again; check `findmnt`.
- Expected: an absolute local path with the remote content, the same path on the
  second call.
- Pass: readable mount, same path twice.

#### RMT-05 open modes - `manual`

- Objective: `auto`, `ssh` and `mount`, and `--reopen` switching between them.
- Procedure: `den open --mode mount <target>`; `den open --mode ssh <target>`;
  `den open --reopen --mode ssh <target>`; `den list -j` on both machines.
- Expected: mount mode gives a local project over the mount, ssh mode gives
  `<host>/<project>` rows with the host owning the sessions; `--reopen` leaves one
  mode in effect and no leftovers.
- Pass: exactly one mode per project afterwards.

#### RMT-06 reconnect after a drop - `auto+remote`

- Objective: a tab survives a dead link.
- Procedure: `pkill -f 'den remote-attach'` on the client; wait; check the tab and
  `den list` on the host.
- Expected: the wrapper reconnects, the same session is attached, no second session.
- Pass: same session, one tab.

#### RMT-07 takeover refusal - `manual`

- Objective: a tab of a screen that lost the project does not take it back.
- Procedure: with the project on the client, `den open <project>` on the dom
  machine; watch the client tab.
- Expected: the tab ends with `taken-over` and a hint to `den ssh <host>`; no
  re-attach loop.
- Pass: exit path `taken-over`, one screen owns it.

#### RMT-08 routed open, tool and focus - `manual`

- Objective: requests from inside a session are drawn where that session is.
- Procedure: in a remote tab (host shell, client screen): `den open <dir>`,
  `den tool <name> <dir>`, `den focus <project>`; watch both screens.
- Expected: all three act on the client screen, nothing appears on the host's own
  screen.
- Pass: no window on the host.

#### RMT-09 ssh picker - `manual`

- Objective: the project picker inside `den ssh`.
- Procedure: `den ssh <host>` on the client and choose a project.
- Expected: the list is populated on the first try (also right after
  `den host add`), including projects with only tool tabs; the chosen project opens
  as tabs on the client.
- Pass: non-empty list, chosen project opens.

#### RMT-10 drawn elsewhere without a route - `manual` (deviation KI-01)

- Objective: a viewer whose route is gone is not drawn on the host.
- Procedure: with the project on the client, `pkill -f 'den remote-attach'` (the
  route socket goes with it, the attach process stays); from a host session
  `den focus <project>`; `niri windows` count before and after.
- Expected today: handled locally, i.e. focused or reopened on the host, ending in
  `focus-unverified` when the host has no output.
- Expected after the KI-01 fix: `unreachable-host`, exit 2, naming `<client>` and the
  two ways out; nothing drawn.
- Pass: the host's window count does not change.

### 4.10 CLP

#### CLP-01 text both ways - `manual`

- Objective: copy and paste across machines.
- Procedure: in a remote tab, yank a unique line (nvim `yy`); `wl-paste` on the
  client. Then `printf 'from-client' | wl-copy` on the client and paste into a
  remote shell; `den capture --screen` it.
- Expected: the yanked line is on the client's clipboard; the client's text arrives
  in the remote session.
- Pass: exact strings, and the host's own clipboard is not what the user pastes.

#### CLP-02 images both ways - `auto+remote`

- Objective: images cross machines.
- Procedure: `wl-copy < pixel.png` on the host, then `wl-paste --list-types` on the
  client; then the other way round.
- Expected: `image/png` with the same byte count on the receiving side.
- Pass: type and size match.

#### CLP-03 images after a restart - `auto+remote --restart`

- Objective: the forwards survive a daemon restart.
- Procedure: copy on the client, restart dend on the host, copy again, check the
  host; `ls $XDG_RUNTIME_DIR/clip-*.sock` on the client.
- Expected: the second image arrives without reopening the tab.
- Pass: image arrives, forward socket present.

### 4.11 REC

#### REC-01 tabs after a restart - `auto --restart`

- Objective: a restarted daemon does not cut a running project off.
- Procedure: open a project with a tool; `systemctl --user restart den`; `den list`;
  from the remote neovim open a tool through `den.nvim`.
- Expected: project and tool survive; the tool opens without
  `project ... is not open from ... here`.
- Pass: sessions survive, `den tool` works inside the session.

#### REC-02 listings name the screen - `auto+remote --restart`

- Objective: the host knows which screen draws its sessions (0.7.6).
- Procedure: with remote tabs attached, restart dend on the host; `den list`;
  `den list -j | jq -r '.[] | select(.viewed_from != null) | .name'`; witness with
  `ss -xp | grep zmx` and the client's `ps`.
- Expected: those rows read `on <client>` and carry `viewed_from`, instead of plain
  `attached`.
- Pass: every session the client draws names it, and none claims to be local.

#### REC-03 restore and no auto-restore - `auto --restart`

- Objective: restore brings windows back, and a client-owned project is left alone.
- Procedure: close the project window, restart dend, `den restore <project>`; check
  that no window appeared without a command for a project the client draws.
- Expected: restore prints one line per session and opens one window; no spontaneous
  window on the host for a client-drawn project.
- Pass: tab count matches, window count unchanged without a command.

#### REC-04 stale client sockets - `auto --restart`

- Objective: no refused-connection confusion after a restart.
- Procedure: list `$XDG_RUNTIME_DIR/den-client-*.sock`, restart dend, list again,
  `den daemon status` for `client_socket_bound`.
- Expected: sockets without a listener are gone, the registered host's socket is
  bound.
- Pass: no orphan socket file.

### 4.12 ERR

#### ERR-01 local error codes - `auto`

- Objective: one exit code per error code.
- Procedure: `den focus nosuchsession`; `den capture nosuchsession`; `den open
  /etc/hostname`; `den focus proj` with two projects named `proj`; `den host add
  'bad host name'`.
- Expected: `not-found` 1, `not-found` 1, `invalid-argument` 1, `ambiguous` 3 with
  both addresses listed, `invalid-argument` 1.
- Pass: exact exit codes.

#### ERR-02 remote error codes - `manual`

- Objective: `unreachable-host` and `taken-over` behave as documented.
- Procedure: stop sshd (or cut the link) on `<client>` and `den focus
  <client>/<project>` from the host; then produce a `taken-over` (see RMT-07).
- Expected: exit 2 with a message that the host did not answer and nothing changed
  locally; `taken-over` exits 1, never 255, and is not retried.
- Pass: exit codes and no local side effect.

#### ERR-03 host key errors - `auto`

- Objective: unconfirmed and mismatched keys are refused.
- Procedure: `den host add <user@host> --fingerprint SHA256:AAAAnotakey`; and
  `den host add <user@host> </dev/null` without a fingerprint.
- Expected: exit 1 with `not-provisioned` and `unconfirmed` respectively, the
  fingerprints listed for the second; nothing written to `hosts.toml`.
- Pass: both refused, file unchanged.

#### ERR-04 version skew and malformed input - `auto` + `manual`

- Objective: old clients and junk input are survivable.
- Procedure: auto: `printf 'not json\n' | socat - UNIX-CONNECT:.../den.sock`, then
  `den daemon status`. Manual: keep the previous `den` binary and run `list`, `open`,
  `status`, plus a routed `den tool` from inside a session.
- Expected: an error reply per junk line and a healthy daemon; the old CLI works or
  fails with a clear message (`malformed request` handling lets a routed request
  fall back to plain).
- Pass: no hang, no panic, state still correct.

### 4.13 EDT

#### EDT-01 editor integration - `manual`

- Objective: `den.nvim` opens tools inside a session and copies through the screen.
- Procedure: in a project's neovim tab use the plugin's tool mapping; `yy` a unique
  line and `wl-paste` on the client; set an explicit `vim.g.clipboard` and start
  nvim again.
- Expected: the tool session and tab appear without an error notification; the line
  arrives on the client; the explicit clipboard is not overridden.
- Pass: tool opens, string arrives, user setting wins.

### 4.14 PNL

#### PNL-01 client socket operations - `manual`

- Objective: `open-project`, `ensure-tab`, `close` behave as documented.
- Procedure: send each `ClientRequest` (panel or `socat`) for a project the client
  draws; send `ensure-tab` twice for one session; `close` a project.
- Expected: members open as tabs, `ensure-tab` never duplicates and focuses, `close`
  closes the tabs and leaves the sessions running.
- Pass: counts as stated, sessions survive.

### 4.15 ROB

#### ROB-01 many sessions and churn - `auto`

- Objective: no leak or wedge under churn.
- Procedure: 10 tools in one project; list; kill them; `den restore`; repeat a
  create-and-kill loop; compare `ps -o rss= -p $(pgrep -x dend)` and the runtime dir
  entry count before and after.
- Expected: every session appears and disappears; RSS and entry count do not grow
  monotonically beyond a small margin.
- Pass: no stuck session, no unbounded growth.

#### ROB-02 budgets and viewers - `manual`

- Objective: a host cannot flood the screen; viewers are bounded.
- Procedure: emit 70 `open-project` requests within a minute; attach one session
  from five ptys; read `den list`.
- Expected: refusals begin near the documented budget (60/min); all viewers attach
  and listings stay consistent.
- Pass: refusal near the budget, no crash, listings correct.

### 4.16 PKG

#### PKG-01 version after install - `auto`

- Objective: the installed binary is the release.
- Procedure: `den --version`; `den ping`; compare with `Cargo.toml`.
- Expected: identical version strings.
- Pass: match.

#### PKG-02 upgrade keeps sessions - `auto --restart`

- Objective: the package restarts the daemon and sessions survive it.
- Procedure: note `uptime_secs`, upgrade the package, `den daemon status`, `den list`.
- Expected: uptime near zero, sessions from before the upgrade listed.
- Pass: new daemon, sessions preserved, no manual restart needed.

#### PKG-03 release artefacts and packaging - `auto`

- Objective: the release and the packaging agree.
- Procedure: `gh release view v<version>`; compare `checksums.txt` with
  `packaging/aur-bin/PKGBUILD` and the codeload tarball hash with `packaging/aur/PKGBUILD`;
  `pacman -Ql` for docs and the unit; `den completions` for both shells.
- Expected: release exists, three hashes match, docs and `den.service` installed.
- Pass: three matches, files present.

## 5. Notes

### 5.1 Automation status

`auto` cases are covered by `scripts/test-release.sh` with the case ID as check ID;
the script writes the draft report with PASS/FAIL/SKIP per case. `manual` cases and
the `manual` halves of `auto+remote` cases are listed in the report under "manual
residue" so nothing is silently dropped.

| group | auto | auto+remote | manual |
| --- | --- | --- | --- |
| ENV, SES, PRJ, TOOL, WIN, STA, EVT, CFG, REC, ERR, ROB, PKG | 26 | - | 6 |
| RMT | 2 | 4 | 5 |
| CLP | - | 2 | 1 |
| EDT, PNL | - | - | 2 |

### 5.2 Known deviations

Recorded so a run reports them once instead of as a new defect each time.

| ID | deviation | case | status |
| --- | --- | --- | --- |
| KI-01 | A session a client screen draws, but whose route is gone, is handled locally instead of refused; on a host whose output is disabled that ends as `focus-unverified` with a message that guesses the cause | WIN-05, RMT-10 | open |
| KI-02 | The window flag of `den list` reads `-` for a project whose window is on screen (identity rides on a title token that shells overwrite) and always `?` for tools | SES-01 | open |
| KI-03 | An empty tool name is accepted and yields a session named `<project>:` instead of `invalid-argument` | TOOL-01 | open |

### 5.3 Recording results

The script's draft report plus the manual results, reviewed and corrected, are the
Software Test Report for the run. Record: date, machines, versions, per-case status,
and for a failure the command, the observed output and the severity from
DEN-STP-001 section 6.

### 5.4 Cases that need a human

WIN-03 (look at the title), WIN-05 (turn the output off), STA-02, RMT-05, RMT-07,
RMT-08, RMT-09, RMT-10, CLP-01, ERR-02, EDT-01, PNL-01, ROB-02, and the pty prompts
inside RMT-01 and SES-02.
