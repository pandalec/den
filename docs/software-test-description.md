# Software Test Description - den

Document ID: DEN-STD-001
Version: 3.1
Date: 2026-12-25
Applies to: den 0.10.12 and later
Companion to: DEN-STP-001 (Software Test Plan)

Structure follows the MIL-STD-498 data item "Software Test Description": Scope,
Referenced documents, Test preparations, Test descriptions, Notes. Version 3.1
covers 78 workflow cases, all automated by `scripts/den_test/run.py`. It adds
headless detached-session behavior, isolated parallel workers, disposable Docker
targets, configured tool listing and launch assertions, and explicit variants
with and without systemd, fzf, Neovim and other tools. RMT-11 is automated; no
case is recorded only by hand.

The Objective and Expected paragraphs state the feature contract and intended
procedure. Only assertions present in the case code and recorded in
`results.ndjson` are executed evidence. A top-level PASS never covers a half that
its Automated note or section 5.5 identifies as a gap; the Software Test Report
maps the actual proof instead of inferring it from the intended procedure.

Protocol v2 is the only accepted external contract: `protocol_min` and
`protocol_version` are 2, frozen workspace/tab/screen/host names are used on
the wire, and v1-only peers are refused for den-routed mode. Retired CLI, config, environment,
wire and zmx label forms are rejected or ignored as specified, never accepted
as aliases. The `MountReply` literal wire key `path` remains unchanged.

## 1. Scope

### 1.1 Identification

One case per feature cluster. Every case states how it is run, and the marker in its
heading says which pass it needs: `auto` (one machine), `auto+remote` (with
`--remote USER@HOST`), `auto+headless` (with `--headless USER@HOST`), `docker`
(with `--docker USER@HOST`), and `auto --restart` (in the pass that stops the
daemon). `--headless-local --isolated` runs local logic in a disposable worker;
`--jobs N` runs only explicitly parallel-safe cases concurrently. The runner
writes a draft Software Test Report; this document says what each result means.

### 1.2 Case groups

| group | area                                                                    | cases |
| ----- | ----------------------------------------------------------------------- | ----- |
| ENV   | daemon, protocol, CLI commands, socket privacy, daemon down              | 3     |
| SES   | sessions: listing, kill, input and capture, kinds and gate, hand-kill and shared-screen cascades | 6     |
| PRJ   | workspaces: open, dirs and picker, autostart, missing fzf, detached headless open | 5     |
| TOOL  | tab sessions, environment, detached headless tabs, derived and configured tab presence | 4     |
| WIN   | screens, tabs, titles, focus, attach, restore, claim, no-output case    | 6     |
| STA   | tab status and its relay                                                | 2     |
| EVT   | event stream                                                            | 1     |
| CFG   | `den.toml`: validation, reload, colours, option behaviors               | 3     |
| RMT   | hosts, ssh, mounts, modes, routing, picker, no-compositor host, label charset, screen reuse | 18    |
| CLP   | clipboard text and images                                               | 4     |
| REC   | restart and upgrade recovery, session moves                             | 7     |
| ERR   | error codes, exit codes, host keys, version skew, error paths           | 7     |
| EDT   | editor integration with and without Neovim                              | 2     |
| PNL   | client socket operations                                                | 2     |
| ROB   | load, churn, limits                                                     | 2     |
| PKG   | release artefacts and packaging                                         | 3     |
| DOC   | doctor: the journal read-out                                            | 1     |
| DOCKER | disposable container smoke, no systemd and no optional tools           | 2     |

The group IDs (ENV, SES, PRJ, TOOL, WIN, ...) and the case IDs below are stable
identifiers referenced by the test report; they are not renamed. The words in
the titles and procedures are the frozen vocabulary (see vocabulary.md).

## 2. Referenced documents

| document                            | why                                                     |
| ----------------------------------- | ------------------------------------------------------- |
| DEN-STP-001                         | features, environment, pass/fail criteria, traceability |
| `scripts/den_test/run.py`           | runs the cases, writes the report draft                 |
| `docs/software-test-plan.md`        | the routine for a normal release (sections 5 and 7)     |
| `docs/howto.md`, `docs/protocol.md` | documented behaviour a case asserts                     |

## 3. Test preparations

### 3.1 The machine you test on

Work through this list before a pass; each line is one command to check it.

1. The item is installed and it is the build under test: `den --version` matches
   `Cargo.toml`, `den daemon status` names that version, and the daemon carries a
   marker of the change (`strings /usr/bin/dend | grep -c journal.log`).
   `cargo build --release --workspace`, then install `target/release/den` and
   `target/release/dend` as `/usr/bin/den` and `/usr/bin/dend` and restart the
   daemon - or install the package and take it from there. The provisioned VMs
   also have `~/.local/bin` copies which niri can resolve first, so install both
   locations and start the explicit `/usr/bin/den` path. On the VM pair
   `scripts/vm-den-test.sh sync all` copies into `~/den` only, so the install
   follows it:

   ```bash
   for m in a b; do
     scripts/vm-den-test.sh ssh $m 'mkdir -p ~/.local/bin; sudo install -m755 ~/den/target/release/den /usr/bin/den; sudo install -m755 ~/den/target/release/dend /usr/bin/dend; install -m755 ~/den/target/release/den ~/.local/bin/den; install -m755 ~/den/target/release/dend ~/.local/bin/dend; pkill -x dend'
     scripts/vm-den-test.sh exec $m 'niri msg action spawn -- /usr/bin/den daemon'
   done
   ```

2. Exactly one daemon runs, and the compositor session started it: `pgrep -x dend`
   gives one pid. Starting `den.service` next to it is refused with a message
   that another dend is running, and the unit then retries every
   two seconds - `systemctl --user is-active den` says `activating` and no pass is
   stable. On the VM pair the unit is disabled for that reason.

3. A live compositor output exists: `niri msg outputs` lists at least one, and
   `niri msg --json workspaces` is not empty. Without it the screen cases skip
   themselves (KI-01).

4. `~/.config/ghostty/config` carries `confirm-close-surface = false`. Without it
   every screen the runner closes waits for an answer, so the run stops with a
   message instead of hanging.

5. The programs the cases need are on `PATH`: `ghostty`, `zmx`, `ssh` (client and
   server), `jq`, `curl`, `wl-clipboard`, `fzf`, `nvim`, `socat`, `script`.

6. The machine starts clean: `den list` shows nothing from an earlier run. The
   runner resets between cases and backs up `den.toml` and `hosts.toml` itself; it
   never kills a session it did not create. The dirty check waits longer than the
   five-second host poll plus jitter before calling leftover state dirty. Case
   cleanup also waits for extra niri windows to disappear before killing attach
   wrappers or starting the next case.

For local headless logic, the compositor, ghostty and screenshot preparations do
not apply. Run inside a disposable VM or container, never directly on a bare
metal workstation. A single worker uses `--headless-local --isolated`. The
parallel lane selects only cases explicitly marked parallel-safe:

```bash
CASES=$(python3 -c 'import sys; sys.path.insert(0, "scripts/den_test"); import policy; print(",".join(sorted(policy.PARALLEL_CASES)))')
scripts/den_test/run.py --headless-local --jobs 4 --only "$CASES" --out /tmp/den-parallel
```

Each worker has its own HOME, runtime directory, config, state, zmx directory,
work directory and daemon. Worker roots stay short so zmx and SSH ControlMaster
socket paths remain below the kernel limit. A worker-local `ssh` wrapper passes
`-F <worker-config>` because OpenSSH does not use the modified HOME to find its
config. Process inspection is restricted to the worker that owns the process.
Unknown cases default to visual and serial. Headless cases use
exit codes, JSON, files, sockets and zmx observations and take no screenshots.

### 3.2 The second machine, for the `--remote` passes

1. Both machines carry the same version and protocol v2: `den --version` and
   `den ping --json` on each must report `protocol_min` = 2 and
   `protocol_version` = 2. A v1-only peer is refused before remote cases run.
2. The trust exists in both directions: `den host add <user>@<host> --fingerprint
   SHA256:...` on each side, or `scripts/vm-den-test.sh pair` on the VM pair where
   `den-vm-pair` already does it at boot. RMT-01 asserts it, and every other
   `--remote` case needs it.
3. The second machine has the same programs as 3.1, plus the editor with `den.nvim`
   installed.
4. The pair is reset first (DEN-STP-001 3.5), so a run never inherits the previous
   one's sessions, screens or `hosts.toml`.
5. The cases need the compositor session, so they run inside the guest, never over a
   bare ssh; `exec` exports the session environment:

   ```bash
   scripts/vm-den-test.sh exec a 'cd ~/den && scripts/den_test/run.py --local'
   scripts/vm-den-test.sh exec a 'cd ~/den && scripts/den_test/run.py --remote panda@den-b --restart'
   ```

   Both guests boot in parallel, so den-a's daemon can probe den-b before its sshd
   is up and then report `Connection refused` with `reachable: false`; any command
   that uses the host re-probes and clears it
   (`scripts/vm-den-test.sh exec a 'den ssh panda@den-b -- true'`).
6. Keep `den daemon status` and `den list` open in a side terminal on each machine;
   they explain a failure faster than the report does.
7. For RMT-11, pass an already running headless target with
   `--headless USER@HOST`. Its `den ping --json` must answer
   `"compositor": false`; the case no longer stops or rearranges a compositor
   daemon. It checks detached local `den open` and `den tab`, listings with no
   `screen_alive` claim, and exit 2 from `focus`, `attach` and `restore`. The
   same target can be a headless VM or a disposable Docker SSH endpoint.
8. In a remote pass the runner keeps one anchor screen on each machine. It checks
   `niri msg --json windows` for a real screen and restores the anchor before and
   after every remote case, including on the host.

How a pass is started, what it writes and what its exit codes mean: DEN-STP-001 5.2
and 5.3.

### 3.3 Notation

| notation       | meaning                                               |
| -------------- | ----------------------------------------------------- |
| `<session>`    | a session name as `den list` prints it                |
| `<workspace>`  | the workspace session name, `<session>` of the workspace kind |
| `<client>`     | the other machine, `den-b` in the VM pair             |
| `niri windows` | `niri msg --json windows`                             |
| `dom`          | the machine in front of the user                      |

## 4. Test descriptions

### 4.1 ENV

#### ENV-01 daemon health and socket privacy - `auto`

- Objective: the daemon answers, reports protocol v2, and refuses strangers.
- Procedure:
  1. `den daemon status | jq -e '.version and .protocol_version == 2 and (.hosts|type=="array")'`
  2. `den ping`; `den ping --json | jq -e '.version and .protocol_version == 2 and .protocol_min == 2'`
  3. `stat -c '%a' $XDG_RUNTIME_DIR/den.sock`
  4. `den daemon` (a second instance)
  5. `sudo -u nobody socat - UNIX-CONNECT:$XDG_RUNTIME_DIR/den.sock` with a `list` line
- Expected: status carries version, protocol 2, backend, session counts and a hosts
  array with `client_socket_bound`; ping prints `protocol 2 - den <v> - compositor
yes` and its JSON reports both `protocol_min` and `protocol_version` as 2; socket
  mode 600; the second daemon refuses with the socket named; the foreign user gets
  no reply.
- Pass: all five as stated; a refusal never takes the running daemon down.

#### ENV-02 CLI commands, version and help - `auto`

- Objective: every frozen command is documented, the installed binary is the tree
  under test, and retired CLI forms are refused.
- Procedure: `den --version`; `den <cmd> --help` for every command in
  `den --help`; `den pick-workspace --help`; `den completions bash | bash -n`;
  `den completions fish | fish -n`. Probe the retired `den tool`, `den path`,
  `den pick-dir` and `den remote-attach` commands, `den open --window`,
  `den capture --screen`, `den kill --project`, `den list --kind project` and
  `den list --kind tool`.
- Expected: version equals the tree's; every frozen command, including the hidden
  `den pick-workspace`, answers `--help`; both completion scripts parse; every
  retired command, flag and kind value is rejected and changes no state. The
  frozen counterparts used by the other cases work.
- Pass: no missing help, version matches, and every legacy CLI probe is refused.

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
  1. open a scratch workspace, note the name the command reports
  2. `den list`, `den list --kind workspace|tab|ssh|other`, `den list -j`,
     `den list --host nosuchhost`
  3. compare the NAME column with `zmx list`
- Expected: a header row (KIND STATE SCREEN TITLE NAME), then one row per
  session with kind, state (`attached`, `detached` or `on <client>`), a screen
  flag (`yes`, `no` or `remote`), display name and address, sorted by kind then
  name; filters show only their kind, `workspace` including one whose live
  sessions are tabs only; `-j` is an array using only the frozen kind values and
  `screen_alive`, never the retired `window_alive` field; an unknown host gives only
  the header row and exit 0.
- Pass: sets agree with `zmx list`; no invented or missing row.

#### SES-02 kill semantics - `auto`

- Objective: a kill ends exactly what was asked, and asks first at a terminal.
- Procedure: `den kill <tab>` declined at a pty (`n`); `den kill --force <tab>`;
  `den kill --workspace --force <workspace>`.
- Expected: the declined kill prints `den: aborted`, exits non-zero and leaves the
  session; `--force` ends it without a prompt; `--workspace` ends the workspace
  session and every tab session of it, nothing else.
- Pass: after each step `den list` shows exactly the expected survivors.

#### SES-03 session input and capture - `auto`

- Objective: scripts can type into a session and read it back.
- Procedure: `den send <session> 'echo MARK'`; `den capture --visible <session>`;
  `den capture --html <session>`; `den capture nosuchsession`; `den env <session>
NOSUCHVAR`.
- Expected: the text arrives (visible in the capture); `--html` starts with a tag;
  the missing session and the missing variable exit 1 with a message naming it.
- Pass: text observed, both error exits 1.

#### SES-04 session kinds and gate - `auto`

- Objective: classification, and a command that waits for a client.
- Procedure:
  1. open a workspace and a tab; read `kind` for both in `den list -j` and
     inspect their den-written zmx labels
  2. `zmx run <free name> -d` for a plain session and check it is `other`
  3. `zmx run <name> -d den gate -- <cmd>`, check the command has not run,
     then attach a client and check it runs
- Expected: the workspace and tab are classified as `workspace` and `tab`, and the
  plain session is `other`; their kind and identity labels use `kind=workspace` or
  `kind=tab` and `workspace` or `tab`, never the retired `kind=project`,
  `kind=tool`, `project` or `tool` aliases; the gated command does not run before a
  client appears.
- Pass: no session under two kinds; gated command runs after the attach only.

#### SES-05 a hand-killed session cascades - `auto`

- Objective: a session killed outside den - by hand in zmx, bypassing den
  entirely - is noticed within one poll interval: the listing drops it, the
  journal marks it ended, the screen it drew closes and no route stays bound.
- Procedure:
  1. open a scratch workspace, confirm its session is listed and drawn
  2. `zmx kill <session> --force` - by hand, not through `den kill`
  3. wait one poll interval (the local poll is 2 s) plus margin
  4. `den list`, `den doctor --json`, `niri msg --json windows`
- Expected: `den list` no longer shows the session; the journal carries a
  `session_ended` entry for it; the screen it drew is gone (the screen count is
  back to the pre-open baseline, no stale screen); no `route_bound` entry for
  it is left without a later `route_dropped`. A local workspace never has a
  route, so the route check holds trivially here - the journal is the witness.
- Pass: all four hold within one poll plus margin.
- Automated: `SES-05` in `scripts/den_test/cases/test_ses.py`. The unit-level
  proof is `crates/daemon/src/server/tests/journal_cascade.rs`
  (`hand_kill_journals_session_ended`, `hand_kill_unbinds_the_screen`,
  `hand_kill_drops_the_route`, `hand_kill_issues_the_screen_close`).

#### SES-06 a tab end preserves a shared screen - `auto`

- Objective: a tab that closes itself must not close a screen still used by a
  live sibling tab; the screen stays open with the remaining tab.
- Procedure:
  1. open a scratch workspace and two tabs; confirm both are listed and drawn
     on the same niri screen
  2. let the second tab's command exit on its own (the run signals a flag file
     the command waits for; the process then exits normally, the scripted
     equivalent of quitting an app with ctrl-q - nothing kills the session
     from outside)
  3. wait one poll interval plus margin; inspect `den list -j` and
     `niri msg --json windows`
- Expected: the second tab is ended; the first tab remains listed with
  `screen_alive=true`; the workspace remains listed; the original niri screen
  remains open and is not closed.
- Pass: the screen and the remaining tab survive the self-closing tab.
  SES-05 continues to cover the single-session hand-kill cascade.
- Automated: `SES-06` in `scripts/den_test/cases/test_ses.py`. The deterministic
  unit proof is `crates/daemon/src/server/tests/journal_cascade.rs`
  (`a_tab_end_does_not_close_a_screen_shared_with_a_live_tab`).

### 4.3 PRJ

#### PRJ-01 open and focus a workspace - `auto`

- Objective: first open creates, later opens reuse, `-- CMD` and `--screen` work.
- Procedure: `den open <dir>`; repeat twice; `den open <dir> -- <cmd>` that writes a
  marker; `den open <dir> --screen`.
- Expected: the first open reports a session and it is listed; a repeat reports
  `already open` and adds nothing; the given command runs (marker file); `--screen`
  adds exactly one screen.
- Pass: session count unchanged by repeats, marker present, screen count +1 for
  `--screen`.

#### PRJ-02 dirs and picker - `auto`

- Objective: the picker's data source and the picker itself.
- Procedure: `den dirs`; `den dirs -j | jq -e '.dirs|type=="array"'`; then
  `den pick` with `FZF_DEFAULT_OPTS=--filter=<name>` so the picker chooses
  without a person.
- Expected: absolute paths, no duplicates; the JSON form carries the same set;
  the picker focuses the chosen workspace.
- Pass: sets agree; picked workspace focused.

#### PRJ-03 autostart - `auto`

- Objective: tabs listed under `[[workspace.autostart]]` start with the workspace.
- Procedure: write the config, `den config reload`, kill the workspace, open it,
  `den list --kind tab`; remove the entry, reload, repeat.
- Expected: the autostart tab exists right after the open, and does not after the
  entry is removed.
- Pass: presence follows the config.

#### PRJ-04 picker without fzf - `auto --headless-local`

- Objective: a missing optional picker is an error, not a successful no-op.
- Procedure: open a workspace, run `den pick` with a controlled PATH that has den,
  zmx and shells but no fzf, then inspect the exit code, error and session list.
- Expected: exit 1, an error naming fzf, and the existing session survives.
- Automated: `PRJ-04` in `scripts/den_test/cases/test_prj.py`; no screenshot is
  needed because all evidence is textual and machine readable.

#### PRJ-05 headless detached workspace - `auto --headless-local`

- Objective: local `den open` works without a compositor without claiming a screen.
- Procedure: open a workspace headlessly; inspect its row, zmx labels and process
  environment; open it again; run `den focus`, `den attach` and `den restore`.
- Expected: the workspace is listed with `attached=false` and no `screen_alive`;
  its den-written kind label is `kind=workspace`, and `DEN_WORKSPACE`, `DEN_KIND`
  and `DEN_LAUNCH` remain readable; `DEN_PROJECT` is absent and is not used as a
  fallback; a repeated open adds nothing; all three screen actions refuse with exit
  2 and change nothing.
- Automated: `PRJ-05` in `scripts/den_test/cases/test_prj.py`, plus the Rust
  headless tests in `crates/daemon/src/server/tests/headless.rs`.

### 4.4 TOOL

#### TOOL-01 tab basics - `auto`

- Objective: tabs open on a screen or detached headlessly, twice is idempotent,
  and argv and names behave.
- Procedure: `den tab shell <dir>`; repeat; `den tab viewer <dir> -- <argv>`;
  `den tab 'a; rm -rf /' <dir>`; `den tab '' <dir>`; `den tab shell /nonexistent`.
- Expected: the first reports `opened <workspace>:shell`, the repeat `already open`
  with one session; the custom argv runs; a hostile name is slugified into a safe
  session name; an empty name is refused with `invalid-argument`; a missing
  directory exits 1.
- Pass: one session per tab name, no shell characters in a generated name, no
  screen opened by a tab.

#### TOOL-02 tab environment - `auto`

- Objective: `--env` reaches the tab process and `DEN_PROJECT` is not a workspace fallback.
- Procedure: `den tab envtool <dir> --env FOO=MARK -- sh -c 'echo $FOO > file'`,
  then read the file; inspect the tab environment with `DEN_PROJECT` cleared;
  then set only `DEN_PROJECT` to another workspace and verify that it does not
  route the request.
- Expected: the file contains `MARK` in both visual and detached headless launches;
  `DEN_WORKSPACE` and frozen `DEN_KIND` values are present, `DEN_PROJECT` is not
  emitted, and `DEN_PROJECT` alone neither selects nor routes a workspace.
- Pass: variable present and no legacy environment fallback.

#### TOOL-03 headless detached tabs - `auto --headless-local`

- Objective: local `den tab` creates and reuses detached sessions without a screen.
- Procedure: open a workspace and tab headlessly; inspect the tab row; repeat the
  tab command; run `focus`, `attach` and `restore`.
- Expected: the tab has no client and no `screen_alive`; its den-written kind label
  is `kind=tab`, never `kind=tool`; the repeat adds no row; the screen actions exit 2
  and preserve the tab.
- Automated: `TOOL-03` in `scripts/den_test/cases/test_tool.py`.

#### TOOL-04 derived and configured tab presence - `auto --headless-local`

- Objective: a tab whose name is its command checks that the program exists, and
  a `[[tools]]` entry supplies a command and a listing for clients.
- Procedure: request a missing derived tab; create an executable in the workspace
  and request it as `./custom-tool`; observe the error, session name and marker.
  Configure `configured-only` with an explicit program path, reload, run
  `den tools` and `den tools --json`, then open that name and observe its marker.
- Expected: the missing program exits 1 and creates nothing; the existing program
  resolves against the workspace, runs, and is listed under its slugified name.
  Both listing forms name `configured-only`; the configured command runs and its
  tab is listed even though that name is not a program on `PATH`.
- Automated: `TOOL-04` in `scripts/den_test/cases/test_tool.py`, plus the Rust
  config, CLI and daemon configured-tool tests.

### 4.5 WIN

#### WIN-01 focus a live screen - `auto`

- Objective: focus moves to the existing screen and does not recreate it.
- Procedure: open a uniquely named workspace and record the strict niri window
  IDs; focus a baseline screen; run `den focus <workspace>`; read the focused ID
  and the complete window set again.
- Expected: `focused <workspace>` names the session, the focused ID is the one
  added by the open, and the before/after window sets are identical.
- Pass: exact focused ID and exact window-set equality. A failed niri query fails
  the case through `screens_strict`; it cannot become an empty-window pass.
- Automated: close-and-reopen title behavior is covered separately by WIN-06, not
  by this case.

#### WIN-02 attach and restore - `auto`

- Objective: reattach one session and request restoration of a whole workspace.
- Procedure: open a workspace and one shell tab, run `den restore <workspace>` and
  require output beginning with `restored `, then run `den attach <session>` and
  require exit 0 while the attached screen is visible in the step screenshot.
- Expected: restore reports at least one restored name and attach presents the session.
- Pass: the executed restore-output, attach-exit and visible-screen assertions hold.
- Automated: exact restored-line counts, one-screen/one-tab-per-session counts and
  equality with the live session count are not asserted by this case.

#### WIN-03 titles and launcher - `auto`

- Objective: `[tab_title] mode` and `[launcher] command` in both forms.
- Procedure: set each of `keep`, `tab`, `icon`, reload, open a workspace and a
  uniquely named `titleprobe` tab, request focus and read the focused title through
  strict niri JSON. Set the launcher as an array with one argument that holds a
  space, then as a string; the launcher writes its exact argv to a file and prints
  a `launcher-argv=` marker into the captured terminal before staying alive briefly.
- Expected: `tab` produces exactly `titleprobe`; `icon` produces the configured
  `N` prefix and that name; both launcher forms deliver the configured argv.
- Pass: exact title and file content match, and the launcher marker is visible in
  the step screenshot. For `keep`, the e2e assertion is that den does not pin the
  unique tab name; an empty or prior terminal title is valid. The Rust regression
  `tab_tab_title_respects_the_keep_mode` separately proves that no title flag is
  supplied, so the e2e frame is not claimed to prove focus through a title change.

#### WIN-04 claim and hand-back - `auto+remote`

- Objective: `claim` closes the local screen without ending the workspace sessions.
- Procedure: open and show a local workspace, record strict niri window IDs, run
  `den claim <workspace>`, wait for exactly one named window ID to disappear, then
  read the session listing. When `--remote` is present, the case also checks that
  the peer answers `den list -j` with an array.
- Expected: exactly the claimed local screen closes and the workspace remains listed.
- Pass: exact window-ID delta and session survival. The final frame is expected to
  show the empty desktop after the claim; session survival is NDJSON/listing proof,
  not something inferred from that blank frame. The two-machine takeover refusal
  and its `claimed-by-other` hint are covered by RMT-07, not by this local claim case.

#### WIN-06 a reopened screen shows the plain title - `auto`

- Objective: a screen's title is the plain human name from the first frame,
  also after the screen was closed and reopened; no title ever carries the
  launch token.
- Procedure: `[tab_title] mode = "icon"` with an icon for `editor` and one
  `[[workspace.autostart]]` entry named `editor` (array `cmd`); `den open <dir>`,
  read the new screen's title as soon as it appears; `den focus
  <workspace>:editor`, read every focused title on the way; close that screen
  with the compositor, `den restore <workspace>`, read the reopened screen's
  title as soon as it appears, `den focus` again, read the titles again; then
  `den focus` once more and count screens.
- Expected: every title read, from the first frame of each screen on, is the
  plain human name (the icon title `N  <name>`, or the workspace display),
  never a token title; the session survives the close; the last focus presents
  the screen instead of opening a second one.
- Pass: no title read carries the token prefix, session kept, screen count
  unchanged.

#### WIN-05 focus with no active output - `auto` (deviation KI-01)

- Objective: an honest failure when the target screen cannot be shown.
- Procedure: `niri msg output DP-2 off`; from a shell outside a session,
  `den focus <workspace>`; `niri msg output DP-2 on`; repeat.
- Expected today: exit 1 with the `focus-unverified` message (the compositor
  accepted the focus action but no focus event followed); with the output on the
  same command succeeds.
- Expected after the KI-01 fix: a message naming the niri workspace and output, or
  the screen moved to the focused niri workspace.
- Pass: with an output, focus works; without one, no hang.

### 4.6 STA

#### STA-01 status recording - `auto`

- Objective: tab status reaches `den status` in both output forms.
- Procedure: send an OSC 7501 to a tab session; `den status <session>`;
  `den status`; `den status -j`; then OSC 9;4 progress and OSC 9 notification.
- Expected: `state=working:app=demo:msg=<base64>`; the all-sessions form prints one
  line per reporting session, the hint on stderr when none did; `-j` is an object.
- Pass: the fields match what was sent.
- Automated: `STA-01` runs against a detached tab in the headless lane; status
  recording needs no screenshot. STA-02 remains the visual remote relay case.

#### STA-02 status relay - `auto+remote`

- Objective: the client that draws a session reads its relayed status without
  duplicate windows.
- Procedure: require a compositor on the host and successful strict niri window
  queries on both machines. Open a remote shell workspace on `<client>` and require
  exactly one additional client window and no host window. Create its status tab
  through the routed session and require that tab to be live in the same client
  window before any explicit attach. Send a status on the host and read
  `den status` on the client, then use explicit `den attach` and require exactly
  one additional client window. A failed query fails the case.
- Expected: the client status reply reports `state=working` for
  `<host>/<session>` within a few seconds and the host window IDs are unchanged.
  The routed tab reuses the initial client window; only explicit attach adds a
  second view, exactly one.
- Pass: the initial, routed-tab and explicit-attach window sets all match, the
  client status reply carries the emitted state, and there is no host-side
  duplicate. A separate panel implementation is not read by this case.

### 4.7 EVT

#### EVT-01 event stream - `auto`

- Objective: events are streamed and can be replayed.
- Procedure: `timeout 8 den events -j` while a workspace opens; `den events --since N`;
  `den events` (human form).
- Expected: NDJSON with `seq` per line, the open visible as `screen-opened` or
  `session-updated`; `--since` replays only later events; the human form prints
  `1 daemon-started` style lines. Event tags use frozen screen names; retired
  `window-opened`/`window-closed` tags are not emitted or accepted as aliases.
- Pass: JSON parses, replay respects the sequence, unknown types are skipped under
  the v2 rules, and no v1 compatibility fallback is assumed (see ERR-04).

### 4.8 CFG

#### CFG-01 config validation - `auto`

- Objective: bad or retired config fails loudly, and frozen config loads.
- Procedure: `den config check`; verify frozen `[workspace]`,
  `[[workspace.autostart]]`, `[screen]` and `tab_title` mode `tab`; then check
  files with an unknown key, an unknown `[screen] backend`, an unknown title mode,
  an invalid `[remote.colors]` value, and the retired `[project]`,
  `[[project.autostart]]`, `[wm]` and `tab_title` mode `tool` forms.
- Expected: the default and frozen files pass; each bad or retired file exits 1
  naming its key, section or mode, and the running daemon keeps its config.
- Pass: every bad or retired file is rejected; no legacy section or mode is an alias.

#### CFG-02 config reload and colours - `auto+remote`

- Objective: config reload and per-host colours apply without a restart, and the
  backend exception produces a note.
- Procedure: reload a valid `tab_title` mode and require exit 0; set
  `[screen] backend`, reload and require a note; set `[remote.colors]` for
  `<client>`, open a remote workspace, close its initial screen without killing
  the host session, and read the escape from a bounded
  `den host attach <client> <workspace>` in a PTY; remove the entry and repeat
  after the first attach wrapper has exited.
- Expected: the valid reload succeeds; a backend note is present; both probes
  stay attached until their bounded timeout and leave no wrapper; `OSC 11`
  carries the tint with the entry and carries none without it.
- Pass: no restart is needed for the colour change, and the executed reload,
  tint, timeout and wrapper-cleanup assertions hold.
- Automated: actual title rendering is covered by WIN-03. CFG-02 does not assert
  the exact `reloaded <path>` text or the backend note's full wording.

#### CFG-03 config option behaviors - `auto` (parts need `--restart`, `--remote`)

- Objective: config reload validation, the `screen.backend` escape hatch, and the
  clipboard bridge being off by default behave as documented.
- Procedure:
  1. reload `tab`, `keep` and `icon` title modes and require legacy `tool` to be
     rejected with exit 1
  2. set `[screen] backend = "none"`, restart dend, read `den daemon status` and
     `den ping`; restore the config and restart again
  3. with the clipboard bridge at its default (off), copy an image on the host
     of a remote workspace and check this machine's clipboard
- Expected: the reload replies match each acceptance or refusal; `daemon status`
  reports `"backend": "none"` and ping reports `compositor no`; with the bridge
  off the image does not cross.
- Pass: each executed reply, status and clipboard assertion holds.
- Automated: `CFG-03` in `scripts/den_test/cases/test_evt_cfg.py`. Actual title
  rendering is asserted once by WIN-03 and is not duplicated here. All CFG-03
  evidence is exit codes, JSON, ping text and clipboard queries, so this case is
  machine-evidence only and takes no screenshots.

### 4.9 RMT

#### RMT-01 host registration - `auto+remote`

- Objective: a host is registered with a confirmed key, scriptable or interactive.
- Procedure: interactive `den host add <user@host>` answered `y`, then `n`; then
  `--fingerprint <fp>`; then a wrong fingerprint; then `--zmx <path>`.
- Expected: registration only after confirmation; `hosts.toml` gains the host;
  wrong fingerprint is `not-provisioned`, exit 1, nothing written; `--zmx` copies the
  local binary and the versions match.
- Pass: exactly one registration per confirmed key, refusals leave the file alone.
- Automated: `RMT-01` in `scripts/den_test/cases/test_rmt.py`, run from den-c
  with `--remote panda@den-c-docker` for the #85 cutover. The container registers
  den-c with a fingerprint from an authenticated `known_hosts` entry before the
  pass; the assertions check the registration and daemon reply without a screenshot.
  ProxyJump-only aliases are outside host-add automation: provisioning uses direct
  `ssh-keyscan`, which does not traverse ProxyJump even when ssh and `known_hosts`
  work. A visual container registration arranged after an exact fingerprint match
  is not RMT-01 host-add evidence.

#### RMT-02 ssh sessions - `auto+remote`

- Objective: `den ssh` gives a durable session that survives the screen, reuses it,
  and passes initial argv when creating a plain session.
- Procedure: run `den ssh <host>` from the client and require one listed `ssh`
  session; run it again and require reuse; kill that session; run
  `den ssh <host> -- 'printf ssh-args-ok > <marker>'` with no terminal and require
  the marker on the remote machine.
- Expected: one `ssh` session per host is reused on the second run. Argv belongs to
  session creation; an existing session answers `already open` and does not run a
  second command or return one-off command stdout.
- Pass: exact session count and reuse, exit 0 on creation, and exact marker content.
  This is not a test of `ssh host command` as a one-off output API.

#### RMT-03 attach-session - `auto`

- Objective: the primitive a remote tab runs.
- Procedure: `den attach-session <workspace>:<tab>` in a pty twice, for a workspace
  that already has sessions (that is what a remote tab asks its host for).
- Expected: one session, the second call attaches to it (same content).
- Pass: one session, two clients.
- Automated: `RMT-03` in `scripts/den_test/cases/test_rmt.py`. It runs inside the
  disposable container through `scripts/docker/den-c.sh run --isolated --only
  RMT-03` and is also in the explicit parallel policy.

#### RMT-04 mount a remote directory - `auto+remote`

- Objective: `den mount` mounts a remote directory and is idempotent.
- Procedure: `den mount <host>:$HOME` (a path below the mount root, which is the
  user's home directory on the host); inspect the raw `mount` reply; list it; run
  it again; check `findmnt`.
- Expected: an absolute local path with the remote content, the same path on the
  second call; the raw reply keeps the literal `MountReply` key `path` alongside
  `host` and `mode`, not a renamed `mount_path` key.
- Pass: readable mount, same path twice, and the literal `path` key verified.
- Automated: `RMT-04` in `scripts/den_test/cases/test_rmt.py`, run from den-c
  with `--remote panda@den-c-docker` for the #85 cutover. The runner needs
  sshfs; on a fresh den-c install it with
  `sudo pacman -Syu --noconfirm --needed sshfs`. The case checks the printed
  path, idempotence and `findmnt`, not a screenshot.

#### RMT-05 open modes - `auto+remote`

- Objective: `auto`, `ssh` and `mount`, and `--reopen` switching between them.
- Procedure: `den open --mode mount <target>`; `den open --mode ssh <target>`;
  `den open --reopen --mode ssh <target>`; `den list -j` on both machines.
- Expected: mount mode gives a local workspace over the mount, ssh mode gives
  `<host>/<workspace>` rows with the host owning the sessions; `--reopen` removes
  the old host session and creates a fresh replacement after the old one is gone,
  leaving one mode in effect and no leftovers. A cached member alone does not
  count as the replacement. The hidden `open-detached` reuse check must recreate
  a cached member absent from a fresh zmx listing and reuse a live member without
  another launch.
- Pass: exactly one mode per workspace afterwards, with a new host creation
  sequence. The Rust regressions `open_detached_recreates_a_member_missing_from_the_fresh_listing`
  and `open_detached_reuses_a_member_in_the_fresh_listing` pin both sides of that
  reuse decision. The refresh-failure fallback, launcher-slot latency,
  non-detached creator race and claim-back interaction are documented limitations,
  not covered behavior.
- Automated: `RMT-05` in `scripts/den_test/cases/test_rmt.py`, with repeated
  focused remote runs and host/client journal sequences checked in the STR.

#### RMT-06 reconnect after a drop - `auto+remote`

- Objective: a tab survives a dead link.
- Procedure: find the attach wrapper of the exact session on the client, kill
  only those PIDs and wait for them to exit; check the tab and `den list` on the
  host, then open the same remote directory again.
- Expected: the wrapper reconnects, the same session name is attached, and no
  second host row or logical wrapper appears.
- Pass: reopened name equals the original, exactly one matching host row, and one
  logical attach wrapper.
- Automated: `RMT-06` in `scripts/den_test/cases/test_rmt.py`. The wrapper wait
  and kill are session-specific so another case's process cannot satisfy or be
  killed by the assertion.

#### RMT-07 a lost workspace is not taken back - `auto+remote`

- Objective: a tab of a screen that lost the workspace does not take it back.
- Procedure: with the workspace on the client, run `den open <workspace>` on the
  other machine; require one owner; probe the lost tab through
  `timeout 20 script -qec "den host attach ..."` and read its output and status.
- Expected: the tab prints the `claimed-by-other` reason and a hint to
  `den ssh <host>`, and the bounded probe ends instead of retrying forever.
- Pass: one screen owns the workspace, both hint fragments are present, and the
  probe does not hit timeout exit 124.
- Automated: the wrapper's numeric exit is not asserted as the protocol error code.
  A direct VM probe showed that `zmx attach` can return 0 after its session command
  exits 2, so the outer zmx/PTY status can mask the inner `den attach-session`
  status. The direct `claimed-by-other` to exit-1 mapping remains a Rust protocol
  assertion, not an e2e wrapper-status claim.

#### RMT-08 routed open and tab - `auto+remote`

- Objective: requests from inside a session are drawn where that session is.
- Procedure: in a remote tab (host shell, client screen): `den open <dir>`
  (terminal reuse), `den open --screen <dir>` (a new screen), `den tab <name>
  <dir>`, and `den focus <workspace>`; watch both screens.
- Expected: the terminal open, tab, and focus act on the client's current screen
  without changing its window IDs; the explicit `--screen` open adds exactly one
  client window. Nothing appears on the host's own screen.
- Pass: exact window IDs are preserved for terminal reuse, one window is added
  for `--screen`, and the host window count is unchanged.
- Automated: a shell is the workspace's master session, three routed directories
  are typed into it, and strict niri queries compare exact local window IDs and
  host counts. The explicit `--screen` delta must be exactly +1, not merely positive.
  The Rust regressions in `server/tests/remote_driven.rs` also require the asking
  screen's recorded class on `+new-tab` and refuse an explicit screen whose
  owner class is unknown instead of opening one new window per member.

#### RMT-09 ssh picker - `auto+remote`

- Objective: the workspace picker inside `den ssh` offers a listed host workspace
  and attaches the chosen one through the client terminal.
- Procedure: create a host workspace, find its row and display name in the local
  listing, then run `den ssh <host>` in a pty with
  `FZF_DEFAULT_OPTS=--filter=<display>` and require the host row to name this client.
- Expected: the filtered real listing selects the workspace and the host records
  the client viewer.
- Pass: nonempty listing row/display and the expected `viewed_from` identity.
- Automated: first-try population immediately after `den host add`, tabs-only
  workspaces, and a second bounded pick of the same workspace are not exercised by
  this case. RMT-17 separately proves repeated picker reuse with exact window and
  wrapper IDs.

#### RMT-10 drawn elsewhere without a route - `auto+remote`

- Objective: a viewer whose route is gone is not drawn on the host.
- Procedure: with the workspace on the client, kill the attach-wrapper PIDs of
  the exact session and wait for them to exit; immediately run `den focus
  <workspace>` on the host and compare the `niri windows` count before and after.
- Expected: inside the daemon's ten-second dead-viewer grace period, focus
  returns `unreachable-host`, exit 2, and names `<client>`; nothing is drawn on
  the host.
- Pass: strict host window counts do not change, the exit code is 2, and the
  error text contains the client hostname. The exact wording of two recovery
  options is not asserted.
- Automated: `RMT-10` in `scripts/den_test/cases/test_rmt.py`. It proves the
  viewer existed before the kill and is gone afterward. The focus call stays
  before the post-kill screenshot and OCR assertions so those slow checks cannot
  push the request past the dead-viewer grace period.

#### RMT-11 session host without a compositor - `auto+headless`

- Objective: a host with no compositor runs detached local sessions and refuses
  only the operations that need a screen.
- Preparation: an already running VM or Docker SSH target is passed as
  `--headless USER@HOST`; `den ping --json` there reports `"compositor": false`.
- Procedure: on that target, open a workspace and a tab with explicit commands;
  read `den list -j`; run `den focus`, `den attach` and `den restore`; list again
  and kill the workspace.
- Expected: open and tab succeed and are listed; no row claims `screen_alive`;
  focus, attach and restore exit 2 with the no-screen error; both sessions survive
  the refusals. Visual remote-driven behavior remains covered by the RMT cases
  that use `--remote` and a compositor.
- Pass: all state and exit-code checks hold without a screenshot.
- Automated: `RMT-11` in `scripts/den_test/cases/test_rmt.py`, run with
  `--headless USER@HOST`. It no longer needs manual daemon arrangement.

#### RMT-12 host add on a bare server - `auto+headless`

- Objective: `den host add` is all a server needs. On a machine with no
  compositor, no ghostty and nothing of den, it installs den, dend, zmx, the
  terminfo entry and a dend user unit, turns linger on, starts dend - and
  `den host remove` takes exactly that back.
- Preparation: `den-c` (`scripts/vm-den-test.sh`, the bare base image: a
  terminal, a user, neovim; no compositor, no ghostty, linger off, no den),
  reached as `--headless panda@den-c`. It is registered neither on `den-a` nor on
  `den-b`.
- Procedure: on `den-a`, learn the host key with
  `ssh -o StrictHostKeyChecking=accept-new panda@den-c true`, read its fingerprint
  from `known_hosts` with `ssh-keygen -F den-c`, then
  `den host add panda@den-c --fingerprint <fp>`; check `~/.local/bin/den`,
  `~/.local/bin/dend`, `~/.local/bin/zmx`, `~/.terminfo` and
  `~/.config/systemd/user/den.service`, `loginctl show-user panda
  --property=Linger` and `systemctl --user is-active den.service` on `den-c`,
  then `den --version` and `den ping --json` there; then
  `den host remove panda@den-c` and check the same things again plus
  `~/.config/den/hosts.toml` on `den-a`.
- Expected: before the add, no den, no unit and `Linger=no`; after it, both
  binaries and the unit exist, linger is on, the unit is `active`, `den
  --version` answers and the server's dend answers `den ping --json` with
  `protocol_min` = 2 and `protocol_version` = 2 - no compositor anywhere. After
  the remove, den, dend, zmx, the unit and the terminfo entry are gone, linger is
  off again, the
  unit is `inactive` and the host no longer appears in `hosts.toml`.
- Pass: every state check holds and both commands exit 0. Evidence is the remote
  command output and filesystem state; this headless case takes no screenshot.
- Automated: `RMT-12` in `scripts/den_test/cases/test_rmt.py`, run with
  `--headless panda@den-c`.

#### RMT-13 a registered host without den - `auto+headless`

- Objective: a host that answers ssh but runs no den is a plain shell with a
  reason, not a screen that dies with `env: ...: No such file or directory`.
- Preparation: `den-c` as RMT-12 leaves it, registered on `den-a`, with
  `~/.local/bin/den` deleted by hand.
- Procedure: `den ssh panda@den-c`; then `den ssh panda@den-c --plain`.
- Expected: the first answers with a hint that names `den host add`, runs no
  `den` on the host, and the tab stays open; the second is a plain shell.
- Pass: no `env:` error on either screen, both exit 0, the hint names the way
  back.
- Automated: `RMT-13` in `scripts/den_test/cases/test_rmt.py`, run with
  `--headless panda@den-c`.

#### RMT-14 host status and update - `auto+headless`

- Objective: the third direction of provisioning - what the host has against
  what `den host add` would put there - is readable, and repairing den's own
  files is one command. Optional tools are reported separately.
- Preparation: `den-c` provisioned by `den host add` (RMT-12/RMT-13 leave it
  registered). Record the `den` that remote commands resolve. The deletion probe
  requires that path to be `~/.local/bin/den`, either directly or through the
  probe's fallback when no PATH copy exists.
- Procedure: `den host status panda@den-c`; `rm ~/.local/bin/den` there; `den
  host status` again; `den host update panda@den-c`; `den host status` again.
- Expected: the first lists one row per item (den, dend, zmx, fzf when den is
  present, unit, linger, arch); the second names den as missing, points at `den
  host update`, and exits 1; the update exits 0; the third has den installed
  and no drift outside optional fzf. It exits 0 when fzf is present and 1 when
  only the optional fzf row is missing, and the binary runs there (`test -x`).
- Pass: the status/update sequence behaves as above and every row is present in
  their output. An earlier PATH installation that satisfies the probe instead of
  the managed copy is a gap SKIP, not a passing deletion probe.
- Automated: `RMT-14` in `scripts/den_test/cases/test_rmt.py`, run with
  `--headless panda@den-c`. It records the resolved path and isolates the remote
  PATH before attempting the deletion.

#### RMT-15 session labels carry no user text - `auto+remote`

- Objective: every zmx label den writes stays inside the zmx charset, whatever
  the input carries - an `@`-host mount or a tab name with a space and an `@`.
- Procedure:
  1. `den open --mode mount <user>@<host>:$HOME/<dir>` (the RMT-05 shape)
  2. `den open <scratch dir>` and wait for the workspace to be drawn
  3. `den tab "my tool@x" <scratch dir> -- sh -c "sleep 60"` - a tab whose
     name carries a space and an `@`; without `-- argv` the tab name is the
     command, so the hostile name only stays a label when argv is given
  4. `zmx get <session>` for every session the case created; check every label
     value against the zmx charset
- Expected: the mount opens and lists; the scratch workspace is drawn; the
  hostile tab still opens into it (the #18 class cannot recur); every label
  value of every created session matches `^[A-Za-z0-9._-]+$` - no user text,
  no `@`, no spaces.
- Pass: the drawn-workspace assertions and the value charset hold.
- Automated: `RMT-15` in `scripts/den_test/cases/test_rmt.py`, run with
  `--remote USER@HOST`. For the #85 cutover the runner is visual den-a and the
  target is `panda@den-c-docker` through its SSH ProxyJump; this case keeps its
  screenshots because it asserts a drawn workspace. This Python case does not
  whitelist every key/kind value or probe recreation of a legacy-only session.
  Frozen key/kind emissions have Rust-level proofs in
  `crates/daemon/src/server/tests/open.rs` and `tab.rs`, and PRJ-05 checks the
  detached workspace kind label; legacy-only recreation remains an automation gap.

#### RMT-16 attach finds the tools outside the ssh PATH - `auto+headless`

- Objective: `den host attach` works on a server whose ssh PATH does not contain
  `~/.local/bin`, which is where `den host add` puts den, dend and zmx.
- Preparation: `den-c` as RMT-12 leaves it, reached as `--headless panda@den-c`;
  its ssh PATH does not include `~/.local/bin`.
- Procedure: confirm the server's ssh PATH lacks `~/.local/bin`; register and
  provision the host if needed (`den host add <user>@den-c --fingerprint <fp>`);
  create an ordinary detached workspace there with `den open <dir> -- sh -c
  'sleep 60'`; run `den host attach <user>@den-c <session>` in a pty.
- Expected: the attach reuses that workspace without invoking the optional
  new-workspace picker, the server lists a `viewed_from` viewer, and the attach
  does not fail to exec zmx (no `could not attach`, no `No such file or
  directory`).
- Pass: the attach works despite the sparse ssh PATH and does not require fzf.
- Automated: `RMT-16` in `scripts/den_test/cases/test_rmt.py`, run with
  `--headless USER@HOST`.

#### RMT-17 ssh reuses the current screen - `auto+remote` (direct half needs `--restart`)

- Objective: `den ssh`, picked from inside a workspace screen, reuses that screen
  instead of opening a new one, including a direct attach after a dend restart.
- Procedure: open a local workspace and read its `GHOSTTY_SURFACE_ID`; open a
  remote workspace on the host and find its display name in `den list`; run
  `den ssh <host>` twice in a pty with `GHOSTTY_SURFACE_ID` set to the local screen
  and `FZF_DEFAULT_OPTS=--filter=<display>`. Keep the first attach alive during
  the second pick and record exact niri window IDs and attach-wrapper PIDs. In
  the restart pass, restart the drawing daemon while that attach stays alive,
  then run `den host attach <host> <session>` directly in the same surface.
- Expected: the picker attaches the remote workspace through this terminal (the
  host lists it as `viewed_from` this machine). The second picker and the direct
  post-restart attach exit successfully instead of opening another attach; the
  exact window IDs and sole wrapper PID stay unchanged, and that wrapper carries
  `DEN_REMOTE_HOST` and `DEN_REMOTE_SESSION` for orphan recovery.
- Pass: the remote workspace is drawn on the current screen, with no new window,
  duplicate wrapper, or wedged second picker or direct attach.
- Automated: `RMT-17` in `scripts/den_test/cases/test_rmt.py`, run with
  `--remote USER@HOST` and the direct half with `--restart`. The regressions in
  `server/tests/remote_driven.rs` require the recorded local class in both the
  D-Bus destination and object path, reject the remote-address-derived class,
  recover a surviving parent before a direct registration, mark the ssh
  environment, and allow only the first attach when no surface id exists.

#### RMT-18 port forward to a host service - `auto+remote`

- Objective: a `[port.pg]` declaration lets a local session reach a service on
  the host through den's ssh connection, and killing the session releases the
  forward.
- Procedure: start an http server on the host; declare `[port.pg]` with the
  host and its port in the local den.toml and reload; open a local workspace
  and read `DEN_PORT_PG` from its env; curl the marker file through the
  forwarded endpoint; run the one-off `den port host:port`; kill the session.
- Expected: the env carries `127.0.0.1:<port>` (the port derives from the
  name), the marker answers through the forward, the one-off prints its
  endpoint, and after the kill the forwarded port stops answering.
- Pass: the connection works while the session lives and is released with it.
- Automated: `RMT-18` in `scripts/den_test/cases/test_rmt.py`, run with
  `--remote USER@HOST`.

#### DOCKER-01 docker machine smoke - `docker`

- Objective: the docker container role answers as a test machine without a
  compositor.
- Procedure: on a fresh den-c, install and start Docker with
  `sudo pacman -Syu --noconfirm --needed docker` and
  `sudo systemctl enable --now docker`. Build and start the disposable image
  with `scripts/docker/den-c.sh build` and `scripts/docker/den-c.sh start`, then
  run with `--docker USER@HOST` from the test VM.
- Expected: ssh answers, `den ping --json` reports the container, and a bare
  session opens, lists and kills cleanly.
- Pass: all four checks answer without a screenshot.
- Automated: `DOCKER-01` in `scripts/den_test/cases/test_docker.py`, run with
  `--docker USER@HOST`.

#### DOCKER-02 no systemd or optional tools - `docker`

- Objective: a manually started daemon works in a container with no systemd
  manager, and missing fzf or Neovim produces actionable failures.
- Procedure: check that no systemd manager or user unit supervises dend; ping and
  open a detached workspace; temporarily move fzf and nvim aside in the
  disposable container; run `den pick` and `nvim-open`; restore both tools in a
  finally block and verify them again.
- Expected: ping reports no compositor, open succeeds without systemd, both
  missing-tool commands exit 1 with actionable errors, and both tools are restored.
- Pass: every check holds and the container is left usable; no screenshot is needed.
- Automated: `DOCKER-02` in `scripts/den_test/cases/test_docker.py`. It runs only
  with the explicit disposable `--docker` target, never on a workstation.

### 4.10 CLP

#### CLP-01 text stays with the terminal - `auto`

- Objective: den does not touch the text clipboard.
- Procedure: `wl-copy` a unique string here and require both copy and readback to
  succeed; seed the other machine's clipboard with a different unique sentinel,
  then require its readback to succeed and still equal that sentinel.
- Expected: the text stays where it was copied. den forwards `image/*` only; text
  crosses because the terminal (an ssh tab) carries it, not den.
- Pass: both clipboard queries succeed, the local string matches, and the remote
  sentinel is unchanged. A failed or empty remote read cannot pass as absence.
- Automated: this case needs a Wayland display for wl-clipboard but no screenshot;
  its evidence is command exit codes and exact clipboard content.

#### CLP-02 images both ways - `auto+remote`

- Objective: images cross machines.
- Preparation: the bridge is opt-in since #45; the case writes
  `[remote] clipboard = true` into `~/.config/den/den.toml` on both machines
  and reloads, and restores both files afterwards.
- Procedure: `wl-copy < pixel.png` on the host, then `wl-paste --list-types` on the
  client; then the other way round.
- Expected: `image/png` with the same byte count on the receiving side.
- Pass: type and size match. The automated case compares `wl-paste | wc -c` with
  the source file size in both directions.

#### CLP-03 images after a restart - `auto+remote --restart`

- Objective: the forwards survive a daemon restart.
- Preparation: as CLP-02, the case opts both machines into the bridge first.
- Procedure: copy an image on the host and require it on the client, restart dend
  on the host, copy a second image on the host and check the client again; list
  `$XDG_RUNTIME_DIR/clip-*.sock` on the client.
- Expected: both images arrive and a forward socket is present after the restart.
- Pass: image type arrives before and after restart, and the forward socket exists.
- Automated: failure of the first crossing is a case FAIL, not a gap. Reuse of the
  exact pre-restart tab/wrapper is asserted by RMT-17; CLP-03 does not independently
  prove that identity.

#### CLP-04 the clipboard follows the session - `auto+remote`

- Objective: the bridge targets the session's current viewer across repeated moves.
- Preparation: as CLP-02, the case opts both machines into the bridge first.
- Procedure: open a remote workspace; in each of two rounds copy an image on the
  host and check the client, move the session to the host, then reopen it here and
  require the client view before the next round.
- Expected: each executed round's image arrives on the client and the session moves
  in both directions.
- Pass: every executed round's clipboard and move checks hold.
- Automated: a copy made while the host holds the session, with proof of where that
  image does or does not arrive, remains an automation gap; the current two rounds
  copy only while the client view is present.

### 4.11 REC

#### REC-01 tabs after a restart - `auto --restart`

- Objective: a restarted local daemon does not cut a running workspace off.
- Procedure: open a local workspace with a tab and wait until the tab is listed;
  take the pre-restart session-name set; restart the local daemon; read the set again.
- Expected: the exact workspace and tab names survive.
- Pass: sorted before/after session-name sets are identical.
- Automated: opening a new tab from inside the surviving session after restart is
  not exercised here; routed post-restart behavior is covered separately by REC-06
  and RMT-17 within their stated assertions.

#### REC-02 listings name the screen - `auto+remote --restart`

- Objective: the host knows which client screen draws every session of a remote
  workspace, including across a host daemon restart.
- Procedure: open a remote workspace; select exactly its workspace and tab rows on
  the host; require every row to carry `viewed_from` equal to the client hostname;
  restart dend on the host with `remote_restart`; require the same sorted row names
  and the same client identity afterward.
- Expected: every row of the exact workspace names this client before and after the
  host restart; no unrelated row can satisfy the assertion.
- Pass: nonempty exact membership, all `viewed_from` values match, and the sorted
  names are unchanged. RMT-17 separately covers a client-daemon restart.

#### REC-03 restore and no auto-restore - `auto --restart`

- Objective: restore brings a screen back after a local restart without inventing a
  remote viewer in the local listing.
- Procedure: open and show a local workspace, close its screens, restart the local
  daemon, run `den restore <workspace>`, wait for the screen count to rise, and check
  that no local row claims `viewed_from`.
- Expected: restore exits 0, at least one screen returns, and no local row claims a
  remote viewer.
- Pass: the executed exit-code, screen-count and listing assertions hold.
- Automated: exact restored-line/tab counts, exactly one restored screen, and a
  client-drawn workspace with no spontaneous host screen remain automation gaps;
  this local case does not prove those halves.

#### REC-04 stale client sockets - `auto --restart`

- Objective: no refused-connection confusion after a restart.
- Procedure: list `$XDG_RUNTIME_DIR/den-client-*.sock`, restart dend, list again,
  `den daemon status` for `client_socket_bound`.
- Expected: sockets without a listener are gone, the registered host's socket is
  bound.
- Pass: no orphan socket file.

#### REC-05 a session moves between the screens - `auto+remote`

- Objective: a workspace session moves between the two graphical screens and is
  drawn on exactly one of them at a time.
- Procedure: open a remote workspace on this machine; then for three rounds:
  `den open` the same directory on the host so the session moves there, confirm
  the host draws it and this screen let go; open it again here, confirm this
  screen draws it and the host hands it over (`viewed_from` names this machine).
- Expected: each round the session is drawn on exactly one screen - the newest
  opener owns it and the other lets go.
- Pass: one screen draws the session after every move, in both directions.
- Automated: `REC-05` in `scripts/den_test/cases/test_move.py`, run with
  `--remote USER@HOST`.

#### REC-06 the screen re-binds after a restart - `auto --restart`

- Objective: after a dend restart the SCREEN column of `den list` is bound again
  - the `DEN_LAUNCH` marker re-correlated through the pid bridge - the screen
  title stays a plain human name, and focus still works.
- Procedure:
  1. open a workspace with a tab; confirm the SCREEN column is bound
     (`screen_alive` in `den list -j`, not absent)
  2. restart dend (the harness restart helper, REC-01's pattern)
  3. wait one poll interval plus margin; read `den list -j`,
     `niri msg --json windows` and `den focus <workspace>`
- Expected: the SCREEN column shows `yes` again; every title of the case's screens
  is a plain human name and never starts with `den:`; focus answers exit 0,
  opens no new screen and lands on the re-bound screen.
- Pass: bound within one poll plus margin, plain titles, focus on the re-bound
  screen.
- Automated: `REC-06` in `scripts/den_test/cases/test_rec_pkg.py`, run with
  `--restart`. The Rust-level proof is
  `crates/daemon/src/server/tests/correlate.rs`
  (`a_restart_re_correlates_from_the_marker`,
  `marker_and_pid_bridge_binds_a_plain_title`); the mechanism is documented
  under KI-02 in 5.2.

#### REC-07 a third machine hosts a session alongside the move - `auto --remote --headless`

- Objective: a headless third machine (den-c) hosts an ssh session while a
  workspace moves between the two graphical machines (den-a, den-b); the
  headless session is listed as remote and is unaffected by the move.
- Procedure:
  1. register the headless host if not already registered
  2. create an ordinary detached workspace on the headless host with `den open
     <dir> -- sh -c 'sleep 60'`, then attach to it with `den host attach
     <headless> <session>`; wait for its `viewed_from` viewer and for a remote
     row in `den list -j` with the `host` field set and `screen_alive` absent
  3. open a workspace on the local machine; confirm the headless session is
     still listed
  4. move the workspace to the remote graphical host (REC-05's pattern);
     confirm the headless session is still listed and unchanged
- Expected: the headless session appears as a remote row (host field set,
  screen_alive absent) without requiring the optional new-workspace picker; it
  survives both the local open and the move.
- Pass: all checks green.
- Automated: `REC-07` in `scripts/den_test/cases/test_move.py`, run with
  `--remote USER@HOST --headless USER@HOST`.

### 4.12 ERR

#### ERR-01 local error codes - `auto`

- Objective: one exit code per error code.
- Procedure: `den focus nosuchsession`; `den capture nosuchsession`; `den open
/etc/hostname`; `den focus ws` with two workspaces named `ws`; `den host add
'bad host name'`.
- Expected: `not-found` 1, `not-found` 1, `invalid-argument` 1, `ambiguous` 3 with
  both addresses listed, `invalid-argument` 1.
- Pass: exact exit codes.

#### ERR-02 remote error codes - `auto`, one part gap

- Objective: `unreachable-host` and `claimed-by-other` behave as documented.
- Procedure: stop sshd (or cut the link) on `<client>` and `den focus
<client>/<workspace>` from the host; then produce a `claimed-by-other` (see RMT-07).
- Expected: exit 2 with a message that the host did not answer and nothing changed
  locally; `claimed-by-other` exits 1, never 255, and is not retried.
- Pass: exit codes and no local side effect.
- Automated: `den host add` to a host that never answers (`den-z`: an ssh alias at a
  closed port) is exit 2 `unreachable-host` and writes nothing. The open half also
  requires exit 2 `unreachable-host`. The claim-refusal half remains a documented
  gap because it needs the move of RMT-07 and the viewer of REC-02.

#### ERR-03 host key errors - `auto`

- Objective: unconfirmed and mismatched keys are refused.
- Procedure: `den host add <user@host> --fingerprint SHA256:AAAAnotakey`; and
  `den host add <user@host> </dev/null` without a fingerprint.
- Expected: exit 1 with `not-provisioned` and `unconfirmed` respectively, the
  fingerprints listed for the second; nothing written to `hosts.toml`.
- Pass: both refused, file unchanged.
- Automated: `ERR-03` uses the key-authenticated localhost alias, closed stdin and
  a 15 second bound so an interactive prompt or network wait cannot hang the run.

#### ERR-04 version skew and malformed input - `auto`

- Objective: malformed input is survivable; the kept-aside 0.10.8 CLI can read
  frozen v2 replies but cannot emit retired forms, and protocol tests prove
  v1-only refusal and v2 range overlap.
- Preparation: copy the published 0.10.8 CLI to `target/prev/den` before syncing
  it to the test machines. Verify that `target/prev/den --version` prints
  `den 0.10.8` and record its SHA256; never substitute a working-tree build.
- Procedure: send malformed JSON and retired `tool` and `mount-path` ops through
  `socat`, then check `den daemon status`; open a workspace and run `list` and
  `status` with `target/prev/den`; probe its legacy `list --kind workspace` emit
  and legacy `tab` op, comparing session names before and after. With a workspace
  and tab present, run `target/prev/den kill --project --force <workspace>` and
  record which sessions that retired alias actually ends. Use the independent
  `zmx list` names, not den list's synthetic tab-only workspace row, to decide
  whether the root and tab sessions still exist. The protocol
  and daemon unit tests cover the v1/v2 negotiation ranges, the remaining
  retired fields, kind values, event tags and error names, and ssh-mode opens
  to incompatible or missing den peers.
- Expected: an error reply per junk or retired op and a healthy daemon; the
  previous CLI reads the frozen listing and gets a status reply or documented
  error; its legacy kind and tab emits are refused without changing sessions.
  The retired `kill --project` alias can report success while ending only the
  named session and leaving its tab; that partial mutation is proof that the
  old CLI is not mutation-safe, not a compatibility guarantee. A v1-only remote
  peer is refused for den-routed mode and for ssh-mode open
  before any screen is drawn; plain SSH keeps its upgrade hint. Mixed-version
  remote opening is unsupported in both directions, and no retired wire alias
  is accepted.
- Pass: no hang or panic, previous-CLI reading and legacy-emission refusal are
  observed, the negotiation unit matrix is green, and state remains correct.

#### ERR-05 unasserted error codes - `auto`

- Objective: the error codes no other case asserts behave as documented.
- Procedure: `den mount bogus-target`; `den restore` with no workspace;
  `den tab nonexistent-program <dir>`; `den open --mode ssh` to a reachable but
  unregistered localhost alias and to a closed-port alias.
- Expected: `invalid-argument` exit 1 for the bad mount target, the bare restore
  and the nonexistent program; `not-provisioned` exit 1 for the reachable
  unregistered host; `unreachable-host` exit 2 for the unreachable unregistered
  host. Neither open changes `hosts.toml`.
- Pass: exact exit codes and unchanged registration state.
- Automated: `ERR-05` in `scripts/den_test/cases/test_err.py`. The dead registered
  host variant is independent in ERR-07 and needs `--restart`.

#### ERR-06 host and config error paths - `auto`

- Objective: a broken `hosts.toml` and a bad config reload fail loudly and leave
  the daemon working.
- Procedure: write a broken `hosts.toml`, then `den host remove --keep <host>`;
  `den host remove --keep` an unregistered host; `den config reload` with a valid
  `den.toml`, then an invalid one, then valid again; `den ping` after the bad
  reload.
- Expected: the broken hosts file is an io error, exit 1, naming `hosts.toml`;
  removing an unregistered host warns but exits 0; the valid reload is accepted,
  the invalid one exits 1 and keeps the old config, the daemon still answers, and
  the valid reload is accepted again.
- Pass: each path behaves as stated and the daemon survives.
- Automated: `ERR-06` in `scripts/den_test/cases/test_err.py`.

#### ERR-07 dead registered host after restart - `auto --restart`

- Objective: registration does not hide an unreachable host after a daemon restart.
- Procedure: register the closed-port `den-z` alias, restart dend, and run
  `den ssh panda@den-z` with closed stdin; restore the host file and restart again.
- Expected: `unreachable-host` exit 2, with no interactive wait.
- Automated: `ERR-07` in `scripts/den_test/cases/test_err.py`, run with `--restart`.

### 4.13 EDT

#### EDT-01 editor integration - `auto`

- Objective: `den.nvim` opens tabs inside a session and copies through the screen.
- Procedure: in a workspace's neovim tab use the plugin's tab mapping; `yy` a unique
  line and `wl-paste` on the client; set an explicit `vim.g.clipboard` and start
  nvim again.
- Expected: the tab session and tab appear without an error notification; the line
  arrives on the client; the explicit clipboard is not overridden.
- Automated: `nvim-open` finds the workspace's Neovim through
  `$XDG_RUNTIME_DIR/nvim/<hash>.sock` and edits the file there. The query uses
  `nvim --headless --server`, and the case stops only its own recorded PID before
  checking the no-editor failure. The clipboard half is den.nvim's own test.
- Pass: tab opens, string arrives, user setting wins.

#### EDT-02 editor without nvim - `auto --headless-local`

- Objective: `nvim-open` fails cleanly when Neovim and its socket are absent.
- Procedure: run the integration script with a controlled PATH containing only
  bash and realpath, an empty runtime directory, closed stdin and a valid workspace
  name; inspect the exit code and error.
- Expected: exit 1 with an `nvim-open: no Neovim` error and no raw
  `command not found` failure or desktop notification.
- Automated: `EDT-02` in `scripts/den_test/cases/test_clp_edt.py`; DOCKER-02
  repeats the variant after temporarily removing nvim from a disposable container.

### 4.14 PNL

#### PNL-01 client socket operations - `auto+remote`

- Objective: `open-workspace`, `ensure-tab`, `close` behave as documented.
- Procedure: require a compositor on the host and successful niri window queries
  on both machines. Record the exact client and host window IDs before opening
  a remote workspace with the default launcher, after the initial open, after
  `close`, after `open-workspace` reopens it, and after two `ensure-tab` requests
  carrying the frozen `workspace` field. Wait for the close animation and check
  the IDs again before taking the close screenshot. A failed query on either machine fails
  the case rather than comparing two empty lists.
- Expected: the initial open adds exactly one client window and no host window;
  `close` removes its tabs and restores the original client window IDs;
  reopening adds exactly one client window; repeated `ensure-tab` preserves the
  IDs and focuses the existing tab. Host IDs stay unchanged and sessions survive.
- Pass: every exact window set matches on both machines, the settled close
  screenshot shows only the original client windows, the repeated ensure-tab
  focuses the expected display title, and sessions survive.

#### PNL-02 focus-tab and notify - `auto+remote`

- Objective: the client socket operations `focus-tab` and `notify` behave as
  documented, including their error codes.
- Procedure: require a compositor and successful niri window queries on the
  host. Open a remote shell workspace on the client, create a tab through the
  routed session, then send `focus-tab` for the tab and for an unknown session;
  send `notify` with a body and with an empty body (panel or `socat`).
- Expected: `focus-tab` answers ok and focuses; `focus-tab` for an unknown
  session is `not-found`; `notify` answers ok; `notify` with an empty body is
  `invalid-argument`. The successfully queried host window IDs remain unchanged.
- Pass: each reply carries the documented code, the requested display title is
  focused after `focus-tab`, and only the client draws the workspace and tab.
- Automated: `PNL-02` in `scripts/den_test/cases/test_err_rob.py`, run with
  `--remote USER@HOST` (needs `socat`).

### 4.15 ROB

#### ROB-01 many sessions and churn - `auto`

- Objective: a workspace accepts ten tabs, lists them, and cleans them up without
  a stuck session.
- Procedure: open one workspace, create ten named tabs with explicit argv, wait
  for at least eleven workspace/tab rows, kill the workspace, and wait until none
  of its session names remains.
- Expected: all ten tab commands succeed, the sessions are listed, and cleanup
  removes the workspace membership.
- Pass: the executed create, list and cleanup assertions hold.
- Automated: `den restore`, repeated create-and-kill rounds, RSS comparison and
  runtime-directory growth measurements are not implemented in ROB-01 and remain
  automation gaps; this case is not a memory-leak proof.

#### ROB-02 budgets and viewers - `auto+remote`

- Objective: repeated opens cannot duplicate viewers, and a host cannot flood the
  screen; viewers are bounded.
- Procedure: require a compositor and successful niri window queries on the
  host. Open one remote shell workspace, create eight members through the
  routed session, and send ten identical `open-workspace` requests carrying
  `workspace`. Record client and host window IDs and logical wrapper counts
  after the first request and after the remaining nine. Only an exact `den host
  attach <remote> <session>` process counts as a parent; terminal command lines
  that merely contain those words are excluded. A direct marked SSH attach is
  the fallback when no parent exists, so a parent and its child are never
  counted twice.
- Expected: the first open draws every member once in one client window and no
  host window. Allowed repeats add no window or wrapper. Refusals begin when the
  60 member-screen slots for the minute are spent; at least one of ten requests
  is refused with eight members on a fresh budget. Listings stay consistent and
  the daemon stays healthy.
- Pass: client and host window IDs and logical wrapper counts are unchanged, a
  refusal is observed, and cleanup leaves no viewer. Rust regressions cover concurrent and picker repeats,
  close, wrapper-loss and dead-PID reopens, plus recovery of a raw SSH launch.
  Raw `den open host:path` SSH processes and `den host attach` wrappers are both
  identified from `/proc` with their host, session and surface ID; the marked host
  must also match the SSH argv. `close` prunes dead registrations and recovers
  live ones before signalling them. Spawn reservation and registration are atomic:
  a different live PID gets best-effort presentation without replacing the
  original registration or starting another SSH, while same-PID reconnects and
  the first PID-less picker registration proceed. An unknown existing owner
  fails the duplicate attach rather than silently doing nothing.
  Failed spawns leave no registry entry, spawn marker or journal spawn record and
  can be retried immediately. A late `remote-tab-gone` whose pid or process start
  does not match the live replacement is ignored; pending opens still recover
  that replacement. A spawn already owned by another path is reported as
  existing, not as a new launch.
- Automated: `ROB-02` and strict `PNL-01` in
  `scripts/den_test/cases/test_err_rob.py`, plus the open-workspace and direct-SSH
  regressions in `crates/daemon/src/server/tests/remote_driven.rs` and
  `crates/daemon/src/server/remote_driven_procfs.rs`.

### 4.16 PKG

#### PKG-01 version after install - `auto`

- Objective: the installed binary is the release.
- Procedure: `den --version`; `den ping`; compare with `Cargo.toml`.
- Expected: identical version strings.
- Pass: match.

#### PKG-02 upgrade keeps sessions - `auto --restart`

- Objective: a real pacman upgrade restarts the daemon and sessions survive it.
- Preparation: stage the previous published Arch package and the candidate Arch
  package with the same `pkgname` and the install hook from
  `packaging/den-session.install`. Set `DEN_TEST_OLD_PACKAGE` and
  `DEN_TEST_NEW_PACKAGE` to their absolute paths. The candidate package version
  must match `Cargo.toml`. The disposable guests copy zmx 1.0.2 instead of
  registering it with pacman, so the runner supplies that exact version with
  `--assume-installed`; every other dependency remains checked. Unowned copied
  den/dend files are adopted with path-specific `--overwrite` rules only when
  `pacman -Qo` shows that no package owns them.
- Procedure: install the previous package as the arrangement, stop its daemon
  and spawn `/usr/bin/dend` through niri, then open a workspace and a tab. Record
  the daemon PID and session names. Run
  `sudo -n pacman -U --noconfirm "$DEN_TEST_NEW_PACKAGE"` with the virtual zmx
  package described above. Do not restart the daemon manually after this
  transaction. Wait for the candidate daemon, then read `pacman -Q`,
  `den --version`, `den daemon status`, `/proc/<pid>/exe`, and `den list`.
- Expected: the install hook reports that it restarts the spawned daemon; the
  package, CLI and daemon are the candidate; one new PID executes
  `/usr/bin/dend`; `uptime_secs` is below 60; the workspace and tab names are
  unchanged.
- Pass: every check holds and the complete pacman transactions are preserved in
  `package-transactions/` beside `results.ndjson`. Missing package variables are
  a gap SKIP. Isolated workers and lanes without niri are mode SKIPs because
  they cannot exercise the guest package database and spawned-daemon hook.
  Arrangement or transaction failures restore the candidate before the runner
  cleans up, without turning the original failure into a pass.

#### PKG-03 release artefacts and packaging - `auto`

- Objective: the packaging in the tree agrees with the version and with what the
  release workflow packs.
- Procedure: check that every file the arch-repo path and
  `.github/workflows/release.yml` copy exists (unit, install hook, `howto.md`,
  `protocol.md`, README, LICENSE, `scripts/make-arch-repo.sh`); check the unit
  starts `/usr/bin/dend`; check the install hook restarts dend on upgrade;
  check the release workflow packs the unit, docs, completions, and builds the
  arch repo; check `make-arch-repo.sh` generates a signed PKGBUILD per
  architecture; check `dist/checksums.txt` covers both architecture tarballs.
- Expected: no missing file, unit consistent, arch-repo path complete.
- Pass: all local checks match.
- Out of scope on purpose: whether the _published_ release and its
  `checksums.txt` agree. That needs the network and a token, and it is the
  release job's own step (`sha256sum -c checksums.txt` after downloading what it
  uploaded), so the case records a `mode` skip for it instead of downloading a
  release during a test run.

### 4.17 DOC

#### DOC-01 doctor reads the journal - `auto`

- Objective: `den doctor` reports the journal in a human and a machine form, and
  survives a missing or a corrupt journal without taking the daemon down.
- Procedure:
  1. open a workspace (the daemon journals the launch), then `den doctor` and
     `den doctor --json`
  2. `XDG_STATE_HOME=<empty dir> den doctor` - the override on this command only
  3. write a header, one valid entry and a garbage line into
     `<dir>/den/journal.log`, then `XDG_STATE_HOME=<dir> den doctor`
- Expected: exit 0 in the first two steps; the human output names the journal
  path and the entry count; the JSON parses and carries `journal` (a non-empty
  array), `observations` (an object), `path` and `seq_last`; the missing journal
  answers `no journal yet` with exit 0 (JSON: empty `journal`, `present` false,
  `seq_last` 0); the corrupt journal exits non-zero with the file and the line
  named. The daemon is never stopped - ENV-03 covers daemon-down.
- Pass: all as stated.
- Automated: `DOC-01` in `scripts/den_test/cases/test_doc.py`. The Rust-level
  proof is `crates/cli/tests/doctor.rs` (missing, empty, valid, torn, corrupt
  and unknown-version journals, and the folded observations).

## 5. Notes

### 5.1 Automation status

All 78 cases run from `scripts/den_test/run.py`, which writes the draft report
with PASS/FAIL/SKIP per case and the reason for a skip. No case is manual-only.
Current measurements are in DEN-STR-001. The pass table below is a historical
measurement of the previous 53-case set on the VM pair, retained only to explain
the old report format; it is not a result for the current inventory.

| pass            | command                                  | passed | skipped |
| --------------- | ---------------------------------------- | ------ | ------- |
| local           | `run.py --local`                         | 29     | 24      |
| remote          | `run.py --remote USER@HOST`              | 46     | 7       |
| restart         | `run.py --remote USER@HOST --restart`    | 53     | 0       |

A `mode` skip means the pass cannot run the case by nature: the remote cases need
the other machine, the recovery cases need the restart pass and the headless cases
need the bare server, so the passes together cover all 78 automated cases.
A `gap` skip means the case could have run and a precondition was missing (`socat`,
`nvim`, a second workspace name).

### 5.2 Known deviations

Recorded so a run reports them once instead of as a new defect each time.

| ID    | deviation                                                                                                                                                                                                                                     | case           | status         |
| ----- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------- | -------------- |
| KI-01 | On a host whose output is disabled, focus ends as `focus-unverified` with a message that guesses the cause. The related route-gone local-handling deviation is not reproduced by RMT-10 in 0.10.7 | WIN-05, RMT-10 | WIN-05 open; RMT-10 verified fixed |
| KI-02 | Closed by #23: identity rides on the `DEN_LAUNCH` marker, not a title token; tabs register launches too, so the screen flag stops reading `?` for tabs. See the note below.                                                                    | SES-01         | fixed in 0.9.0 |
| KI-03 | An empty tab name is accepted and yields a session named `<workspace>:` instead of `invalid-argument`                                                                                                                                          | TOOL-01        | fixed in 0.7.7 |
| KI-06 | `den open --mode ssh <host>:<path>` onto a host that does not answer used to attach a tab and exit 1 instead of `unreachable-host` with exit 2 | ERR-02 | verified fixed in 0.10.7 |
| KI-07 | A routed `den tab` for the workspace a routed `den open` just opened was refused although the open drew it on this screen | RMT-08 | fixed in 0.10.7 |
| KI-08 | After a daemon restart the `/run/user/<uid>/den-client-*.sock` files of the previous run used to stay behind with no listener | REC-04 | verified fixed in 0.10.7 |
| KI-09 | In a full pass an image copied on the host formerly reached the host clipboard but not this screen's clipboard | CLP-02 | not reproduced in 0.10.7 |

KI-02 is closed by #23. A screen's identity no longer rides on a title token
that shells overwrite: every launch carries a `DEN_LAUNCH` marker in its
environment, zmx tracks it (`ZMX_TRACK_ENV`), and the daemon reads it back in
a `/proc` scan, walks to the ancestor process whose pid niri reports for the
window, and binds the screen to the session
(`crates/daemon/src/server/correlate.rs`). Tab sessions register launches too,
so the screen flag of `den list` stops reading `?` for tabs. Evidence:
`a_window_title_alone_never_binds` (registry.rs) and the correlate tests
`marker_and_pid_bridge_binds_a_plain_title`,
`a_process_without_the_marker_is_never_bound`,
`a_relaunch_supersedes_the_abandoned_marker` and
`a_restart_re_correlates_from_the_marker` (server/tests/correlate.rs). The
three-machine gate at 0.9.0 re-runs SES-01 against this.

### 5.3 Recording results

`scripts/den_test/run.py` writes `results.ndjson` (one line per step, with its
status and duration) and a draft report next to it; both, reviewed and corrected,
are the Software Test Report for the run. Record: date, machines, versions, per-case
status, and for a failure the command, the observed output and the severity from
DEN-STP-001 section 6.

For visual cases only, every executed step is photographed on the machine that
runs the pass, with `grim`, into `shots/<CASE>/<step>-<status>.png`, and
`tesseract` reads the text back into the `.txt` beside it. `00-before.png` is the
screen the case started from. The `screen` column of the report and the `shot`
field of the case line in `results.ndjson` name the last step's screen.

Headless cases never call `grim` or `tesseract` and have no `shots/` directory.
Their evidence is the assertion output, exit codes, NDJSON, files, socket state
and zmx observations. Running a command headlessly is not, by itself, a reason
to take a screenshot.

For a visual case, the screen is part of the result, not a decoration:

- the text of each screen is compared with the one before it, and a step whose new
  text carries an error (`panic`, `error:`, `command not found`, `No such file or
  directory`, a traceback) fails the case;
- a case that is about failures says so once with `run.expect_errors()`, and a step
  that asserted a non-zero exit code expects its own error line;
- a case whose screen is missing, unreadable or not a PNG fails as well;
- a case that skips before its first executed step retains no `shots/<CASE>/`
  directory and has a null top-level `shot`; its unused baseline is removed at finish;

The top-level `shot` is only the last captured frame, not proof of every assertion.
Negative window-set claims, exact IDs and focus titles rely on strict niri JSON and
NDJSON. `grim` captures only the local machine, so a host-side no-window claim relies
on the host's strict query, not on the local PNG. A reviewer must inspect the relevant
step frames and machine-readable rows together rather than treating one final image
as universal proof.

Keep any visual `shots/` directory with the report; it is the proof a person who was
not in front of the machine can check a case against. It is not part of the product
and never goes into git.

### 5.4 What a run still leaves to a person

No test case is manual-only. RMT-11 arranges its headless target through the
normal `--headless` role and records machine readable evidence like every other
case. Visual cases automate the pickers through `FZF_DEFAULT_OPTS=--filter=` and
read screen titles through `niri msg --json`.

What stays with a person is a prompt that genuinely needs a keyboard (a host key
on a pair that is not registered yet, a `sudo` password) and the judgement call
when a case fails: whether the evidence shows what the step line says it should.

### 5.5 Known automation and evidence limits

This table is part of the pass criteria. A case PASS covers its recorded steps,
not the unexecuted half listed here or in its own Automated note.

| case or scope | limit that must not be inferred from PASS |
| --- | --- |
| WIN-02 | Exact restored-line, screen and tab counts are not asserted. |
| WIN-03 | `keep` allows an empty or prior terminal title; the e2e frame does not establish its origin. The Rust regression proves that no title flag is supplied. Point-in-time frames can lag workspace cleanup. |
| WIN-06 | Polling at 250 ms cannot exclude a token title that appears and disappears between polls. |
| CLP-03 | The exact pre-restart tab and wrapper identity is not asserted in this clipboard scenario. |
| CLP-04 | No image is copied while the host holds the session; that routing half is unexecuted. |
| REC-01 | No new tab is opened from inside the surviving session after restart. |
| REC-03 | Exact restore counts and a client-drawn workspace with no spontaneous host screen are unexecuted. |
| RMT-01 | Host add requires direct `ssh-keyscan` reachability. ProxyJump-only aliases fail before registration even with a working ssh alias and pinned key; fingerprint-verified manual test registration is not host-add coverage. |
| RMT-02 | Creation-time argv is tested; passing new argv to an already existing session is code-verified but not directly asserted end to end. Detached ssh evidence is the argv marker and host JSON; retained frames can be idle desktop only. |
| RMT-05 | The Python case does not independently prove replacement freshness; the focused host journal creation/route sequence is required evidence. |
| RMT-06 | A frame can lag wrapper process state by one capture; strict process and window queries are authoritative. |
| RMT-07 | Outer zmx/PTY status can mask the inner protocol status; only the hint, ownership and bounded no-retry behavior are asserted end to end. |
| RMT-09 | First-try listing immediately after host add, tabs-only workspaces and a second bounded pick are not exercised here. Detached picker evidence is machine-readable; retained frames can be idle desktop only. |
| RMT-10 | The error must name the client, but the exact two-recovery-option wording is not asserted. |
| RMT-14 | Status resolves binaries through the remote PATH like a session. Deleting `~/.local/bin/den` proves drift only when that managed copy is the resolved path or the fallback; an earlier PATH installation can mask the deletion and produces a gap SKIP. |
| RMT-15 | The Python case checks value charset, not a complete key/kind whitelist or legacy-only recreation. |
| CFG-02 | Exact `reloaded <path>` and full backend-note wording are not asserted. Final frames can be blank; tint claims rest on captured OSC output, process counts and host JSON. |
| STA-02 | No separate panel implementation is read; proof is the client status reply and strict window sets. |
| ROB-01 | Restore rounds, RSS and runtime-directory growth are not measured; this is not a memory-leak proof. |
| ERR-02 | The claim-refusal half remains a documented gap SKIP. |
| PKG-03 | Published-release checksum comparison stays a mode SKIP when release assets are unreachable (private repo without GH_TOKEN, or pre-release); structural checks on the arch-repo path always run. |
| remote visual evidence | `grim` is local-only. Host-side claims require host strict JSON/process evidence; local PNGs cannot prove them. Raw host JSON is not retained in the lane bundle; strict checks are code-verified under exit 0 but cannot be independently re-derived from retained artifacts alone. |
| retained machine evidence | Raw strict local/host query and command outputs are not uniformly retained. NDJSON OK rows are code-verified under exit 0 but are not independent raw output; package transaction logs and identity captures are retained only where the lane produces them. |
| visual-pass index | Top-level shot and visual-pass entries name only the last frame, not per-step proof. Final frames can be blank, idle-control-only or chrome-only; relevant intermediate frames and machine rows are required, and no final PNG is universal proof. |
| visual OCR | The OCR gate checks the documented ERROR_MARKS, not every possible error string. Neovim E1568 DSR warnings can appear in captured frames; they are environmental noise, are not suppressed, and are not treated as product failures. |
| focused monitor evidence | One-second sampling cannot exclude sub-second duplicate windows or wrappers. |

The final STR repeats the limits that apply to its candidate and records any
additional residual product or packaging limits. Excluded platforms are not turned
into coverage by this inventory: physical bare metal, a real workstation, non-niri,
non-Ghostty, mixed v1/v2 remote opening and aarch64 runtime are not claimed.
