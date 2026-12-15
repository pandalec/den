# den software test report - 0.7.6

| field              | value                                                                                                                                                                                      |
| ------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| date               | 2026-12-15                                                                                                                                                                                 |
| version under test | 0.7.6 (Cargo.toml, `den --version`, `den daemon status`, installed package `den 0.7.6-1`)                                                                                                  |
| package            | `den 0.7.6-1` from the AUR source package; neither `den-session` nor `den-session-bin` is installed on this machine                                                                        |
| reviewer           | Casi                                                                                                                                                                                       |
| machine under test | desktop (this machine, i7 desktop, niri 26.04, zmx 1.0.2, one active HDMI-A-1 output)                                                                                                      |
| second machine     | notebook (notebook, Linux 7.3.9, den 0.7.6) - ran the two-machine pass as the client with `--remote <user>@<host>`; it runs no sshd, so no case that needs desktop to reach back could run |
| tree               | main at 92b9bc0, modified README.md, untracked docs/howto-test.md, docs/software-test-description.md, docs/software-test-plan.md, scripts/test-release.sh                                  |
| authority          | DEN-STD-001 for case IDs, DEN-STP-001 section 6 for severities                                                                                                                             |

## Build gate

`cargo test --workspace`, `cargo clippy --workspace --all-targets` and
`cargo fmt --all --check` all pass (exit 0, no warnings, no diff).

## Automated run

`scripts/test-release.sh --local` was run three times. The first run was stopped
because the harness hung in ERR-03: the process runner gave it a pty, so
`den host add nobody@127.0.0.1` waited on a prompt instead of refusing. With stdin
detached (`</dev/null`) the step refuses correctly with exit 1 ("not a terminal").
Runs two and three, on an unpolluted session table, produced an identical failure
set.

| cases                                 | passed | failed | skipped |
| ------------------------------------- | ------ | ------ | ------- |
| 50, desktop `--local`                 | 12     | 12     | 26      |
| 50, notebook `--remote <user>@<host>` | 15     | 12     | 23      |

Severity gate: S1 or S2 failures block the release (DEN-STP-001 section 6).

The two runs agree on eleven of the twelve failures (SES-01, SES-02, SES-03,
SES-04, PRJ-01, TOOL-01, WIN-01, WIN-02, STA-01, ROB-01, PKG-03). On the notebook
SES-04 found no session at all (`kinds came out as ''`) and TOOL-01 also failed its
third step, while ERR-01 passed there; on desktop ERR-01 failed and SES-04 still saw the
project. That is the same defect with different timing, see D1. The twelfth failure,
RMT-02, is a harness bug: see the two-machine section.

## Results

| case             | status                                |
| ---------------- | ------------------------------------- |
| ENV-01           | PASS                                  |
| ENV-02           | PASS                                  |
| ENV-03           | SKIP                                  |
| SES-01           | FAIL                                  |
| SES-02           | FAIL                                  |
| SES-03           | FAIL                                  |
| SES-04           | FAIL                                  |
| PRJ-01           | FAIL                                  |
| PRJ-02           | PASS                                  |
| PRJ-03           | PASS                                  |
| TOOL-01          | FAIL                                  |
| TOOL-02          | PASS                                  |
| WIN-01           | FAIL                                  |
| WIN-02           | FAIL                                  |
| WIN-03           | PASS                                  |
| WIN-04           | SKIP                                  |
| WIN-05           | SKIP                                  |
| STA-01           | FAIL                                  |
| STA-02           | SKIP                                  |
| EVT-01           | PASS                                  |
| CFG-01           | PASS                                  |
| CFG-02           | PASS                                  |
| RMT-01 .. RMT-10 | SKIP                                  |
| CLP-01 .. CLP-03 | SKIP                                  |
| REC-01           | PASS (by hand)                        |
| REC-02           | PASS (by hand)                        |
| REC-03           | SKIP                                  |
| REC-04           | PASS (by hand, harness step is wrong) |
| ERR-01           | FAIL                                  |
| ERR-02           | SKIP                                  |
| ERR-03           | PASS                                  |
| ERR-04           | SKIP                                  |
| EDT-01           | SKIP                                  |
| PNL-01           | SKIP                                  |
| ROB-01           | FAIL                                  |
| ROB-02           | PASS                                  |
| PKG-01           | PASS                                  |
| PKG-02           | SKIP                                  |
| PKG-03           | FAIL                                  |

## Defects

### D1 - a session, a tool and a kill are listed only a second after the CLI reports success (S2)

Cases: SES-01, SES-02, SES-03, SES-04, TOOL-01, ERR-01, ROB-01, and PRJ-01 step 1
on one of three runs.

Command: `den open <dir>`, then immediately `den list -j`.

Observed: `den open` prints `opened <name>` and returns, but the new project is not
in `den list -j` yet. Measured five times in a row: 0 of 5 opens were listed
immediately; the row appeared after 744 ms, 905 ms, 1000 ms, 1859 ms and 700 to
1900 ms in the repeated runs. The same holds in the other direction: after
`den kill --force` the session is still listed for 200 to 400 ms, and after
`kill --project --force` the whole project lingers. Ten `den tool` calls in a row
gave `only 8 sessions listed` immediately and 11 of 11 three seconds later, and one
open plus one tool gave kinds `project` at once and `project,tool` after three
seconds.

Consequences seen by the cases:

- SES-03 step 1: `den send <just-opened-project> echo DENMARK-...` answers
  `den: no session matches <name>`; the same send succeeds once the row exists.
- TOOL-01 step 2: `den tool` right after `den open` answers
  `project session <name> has no window - den open first` in 2 of 5 tries
  (`create_tab` retries the window lookup ten times, 200 ms apart, and gives up).
- Seen by hand on the notebook during WIN-03: `den tool lazygit` immediately after
  `den kill --force lazygit` answered `8175b195-den:lazygit already open`, and the next
  `den kill --force lazygit` answered `no session matches lazygit`. Same race, on the
  create side after a kill; a two second sleep removed it.
- SES-02 step 2: a kill declined with `n` prints `den: aborted` and the session does
  live on (verified by hand: still listed two seconds later, killed by the later
  `--force`), yet the harness reads `is_listed` before the row exists.
- ERR-01 step 4: `den focus proj` exited 0 and focused one project because only one
  of the two `proj` projects was registered at that moment; with both registered it
  exits 3 with `ambiguous session: matches ...`, as documented.

Expected (PRJ-01: "the first open reports a session and it is listed", ROB-01: "all
sessions are listed", SES-02: "the session is gone after --force"): a command that
reports success has left the state it reports visible to the next command.

Severity: S2, "a documented behaviour missing or wrong - wrong listing"
(DEN-STP-001 section 6). Workaround for a user: repeat the command.

Nothing in docs/howto.md, docs/protocol.md or README.md documents an eventual
consistency window, so this is not a documentation mismatch.

### D2 - a path-shaped session key is reported as an unregistered empty host (S3)

Command: `den focus /tmp/rt3/proj/a` (a directory, after the project is registered
and focusable by name).

Observed: `den: no session matches /tmp/rt3/proj/a ( is not registered, so it has no
sessions of its own; a mount session would be listed as /tmp/rt3/proj/a)`. The
address is split into host and session at the first `/`, so the leading slash leaves
an empty host name and the message reads "( is not registered". `den focus <name>`
on the same project answers `focused <name>`.

Expected: a plain `no session matches <key>` message. A path is not a documented
focus key (README documents `den focus <session>` and `den focus host/<session>`), so
the refusal itself is correct; the message is not.

Severity: S3, "cosmetic or message-level defect, workaround exists".

## Two-machine pass (notebook as client, <user>@<host> as host)

Run from the notebook with `--remote <user>@<host>`. Ten of the twelve RMT cases could
not judge the product here, for one reason: the cases that need the host to reach the
client (`den ssh`, `den ssh` reuse, mount mode, the picker, takeover and the screen
naming) all ssh from desktop to notebook, and notebook runs no sshd.

- RMT-02 FAIL "no ssh session on this host": harness bug, verified. Line 753 builds the
  command with `$(hostname)`, and neither machine has a `hostname` binary
  (`scripts/test-release.sh: line 753: hostname: command not found`), so it ran
  `den ssh <user>@` on desktop and created nothing. By hand with a real name,
  `den ssh <user>@<client>` answered `opened <user>@<client>/ssh-<user>_<client>`, and
  `den list --kind ssh` on the notebook then showed
  `ssh      attached  ?    <user>_<client>   ssh-<user>_<client>`. The step's expected
  output holds; the harness must use `uname -n` instead of `hostname`.
- RMT-01 SKIP: same cause in line 739 - the host pattern is built with
  `$(hostname)`, which expands to nothing on desktop. With the host registered here
  (`hosts = ["root@jdownloader", "<user>@<client>"]`) the corrected check exits 0. The
  case reported SKIP, not the product failing.
- RMT-04 SKIP: `den path` needs a working sshfs mount for `<user>@<host>`; none is set
  up on either machine.
- RMT-06 PASS: the remote project survived a dropped ssh, reconnect worked.
- RMT-03, RMT-05, RMT-07, RMT-08, RMT-09, RMT-10, CLP-01: interactive or two-screen
  steps, listed in the manual residue below.
- CLP-02 SKIP "no image arrived (needs an open remote tab and wl-clipboard on both)":
  recorded as skipped rather than failed, but nothing verified the clipboard path in
  either direction.
- WIN-04 PASS on the notebook (takeover and claim), which the one-machine run could
  only skip.
- REC-02, CLP-03: still need `--restart` together with `--remote`.

## Restart cases

No `den.service` user unit exists on either machine: the daemon comes from niri's
`spawn-at-startup "den" "daemon"`. Every `systemctl --user restart den` in the
harness is therefore a no-op, which is why the `--restart` run reported four cases and
verified nothing (REC-01 and REC-03 skipped for lack of an active output, REC-04 a
false failure). The restart was repeated by hand: `dend` (pid 1105) killed with
`kill`, then started again with `setsid den daemon`, uptime 2 s afterwards.

- REC-01 PASS by hand. The project and its tools survived the restart:
  `5796310a-den`, `5796310a-den:shell` and `5796310a-den:vibe` were all still listed
  and all three zmx sessions were still alive. Expected "the project and its tool
  survived the restart" holds.
- REC-02 PASS by hand, with the notebook attached. After the restart the host still
  knows which screen draws its sessions: `viewed_from=notebook` on the project and both
  tabs. This is the property the 0.7.6 commit "a host that restarts knows which screen
  draws its sessions" adds, and it held across a real daemon restart.
- REC-04 PASS by hand. Three `den-client-*.sock` files exist and all three are
  listening (`ss -xl`): they are the routes of the notebook's attached tabs, each
  held by a `den attach-session` process with matching `DEN_ROUTE`. The harness step
  greps `ss -x`, which lists connected sockets only and never a listener, so it can
  only ever find "stale" sockets. Use `ss -xa` or `ss -xl`.
- REC-03 SKIP: needs an active output, and this desktop draws nothing right now.
- ENV-03 was not run. Its restart path stops the daemon with
  `systemctl --user stop den || den kill --force dend` but starts it only with
  `systemctl --user start den`, so on a machine without the unit it would leave the
  user with no daemon at all.
- PKG-02 SKIP: needs a real package upgrade.

### D3 - a failed write to stdout panics instead of exiting (S3)

Command: `den list > /dev/full`, and by hand `den pick` when the picker's stdout closed.

Observed: exit code 101 and a panic trace on stderr:

```
thread 'main' panicked at library/std/src/io/stdio.rs:1209:9:
failed printing to stdout: No space left on device (os error 28)
```

`den dirs > /dev/full` does the same. The operator hit the broken-pipe form during
PRJ-02 (`failed printing to stdout: Broken pipe (os error 32)`) after the picker exited.
The picker itself writes to fzf with `let _ = writeln!`
(crates/cli/src/main.rs:1473), so its own list is handled; the unhandled write is the
`print!`/`println!` family that prints replies.

Expected: a closed pipe or a full disk ends the command quietly, as CLI tools
conventionally do for EPIPE. `den list | head -1` is an ordinary idiom and should not
print a panic trace or return 101.

Severity: S3. No state is lost and every command still works when its output is
consumed; the defect is the crash and the exit code. It affects the manual PRJ-02 pass
and any script that reads only the first lines of `den list`, `den dirs` or
`den capture`.

### D4 - the picker hides which project a row belongs to (S3)

Command: `den pick`.

Observed: every row is `<display>  <state>` (fzf is started with `--with-nth 2..`,
crates/cli/src/main.rs:1452-1455), so a tool row reads `neovim  attached` and the
project is not shown at all. With more than one project open, several rows are
literally identical and the operator cannot choose on purpose; the row that was
double-clicked did focus its window, so the pick works, but not the choice.

Expected: a row that identifies the session, for example the project name next to the
tool name, since `den list` shows both.

Severity: S3. Workaround: `den list --kind tool` first and `den focus <name>`.

## Test harness and document bugs (not product defects)

- All restart cases: `systemctl --user restart den` is a no-op where dend is started
  from niri, and `--only` matches group prefixes (`REC`, `ENV`), not case IDs, so
  `--only REC,ENV-03,PKG-02` silently ran the four REC cases and nothing else.
  `ENV-03` additionally cannot restore the daemon on such a machine.
- REC-04: `ss -x` misses listeners; `ss -xa` is what the step needs.
- RMT-01 and RMT-02: both build a host name with `$(hostname)`, and neither machine
  ships the `hostname` binary, so the registration grep and the `den ssh` command
  expanded to nonsense. Use `uname -n`. Verified by hand: the host registration check
  exits 0 and `den ssh <user>@<client>` opens `ssh-<user>_<client>`, which the notebook then
  lists with `den list --kind ssh`.

- PRJ-01 step 5: `den open <dir/b> -- <cmd>` does not run `<cmd>` because SES-03 has
  already left project `b` with a live session, and docs/howto.md:87 says `-- cmd`
  runs only "on a project with no live sessions". Verified: a fresh directory does
  run the command, an already open one answers `already open` and runs nothing. The
  case needs its own directory or an explicit close.
- WIN-01 step 2 and WIN-02 steps 3 and 4: both use a directory path as the focus key
  (`den focus "$PROJ_DIR/a"`, `den restore` on the same path). That is not a
  documented form; with the session name `den focus` and `den restore` both work.
  The cases should use the session name printed by `den open`.
- PKG-03 step 3: the harness reads the PKGBUILD with
  `sed -n "s/^sha256sums=('\\(.*\\)')/\\1/p"`, which keeps the trailing comment of
  that line, so the comparison can never match. Verified by hand: the source tarball
  of tag v0.7.6 hashes to
  `d5558cd419c8d46bdc958064cb97f963d1ea793866414c025906ec15033512ed` and
  packaging/aur/PKGBUILD carries exactly that value. No packaging defect.
- STA-01 step 1: the tool is started as `den tool stat <dir> -- sh -c 'sleep 120'`,
  so its command is wrapped in `den gate`, which holds it until a client attaches
  (the intended behaviour, docs/howto-test.md manual item 3). Nothing emits the OSC,
  so no status can appear. The recording path itself works: `den status -j` reports
  `state=working:app=vibe:msg=...` for this session, and the OSC bytes sent by `den
send` do reach the screen (`den capture --screen` shows them). The case needs an
  attached client, so it belongs to the manual residue here.

## Skipped, with the reason

- Two-machine cases on desktop (`--local`): RMT-01 .. RMT-10, REC-02, CLP-02, CLP-03,
  ERR-02, WIN-04 all need the other machine. The notebook pass covered what it can
  reach; the rest is in the two-machine section above.
- Restart cases (ENV-03, REC-01, REC-03, REC-04, PKG-02, REC-02, CLP-03): need
  `--restart`, which was not authorised during these runs.
- ENV-01 step 6 (foreign uid on the socket): needs socat and passwordless sudo.
- ERR-04: needs socat and the previous CLI kept aside.
- EDT-01, PNL-01, ROB-02 steps 2, STA-02, RMT-03, RMT-09, CFG-02 step 3, SES-04
  step 2, TOOL-01 step 6 (KI-03), WIN-05, RMT-10: interactive or two-screen steps.

## Manual residue

From docs/howto-test.md, one line per item. Items marked "not run" were not observed:
the two machines were wired for the remote pass and then taken apart again, and neither
carries a second screen in front of a person.

| item                                                                    | case           | result                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| ----------------------------------------------------------------------- | -------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| tab title modes `keep`, `tool`, `icon`, launcher as string and as array | WIN-03         | PASS on the notebook: `keep` showed the terminal's own title (`env`), `tool` showed `lazygit`, `icon` showed `lazygit` because no `[tab_title.icons]` entry existed, and `lg  lazygit` once `lazygit = "lg"` was mapped - docs/howto.md:144-146 documents both forms. Array launcher ran and the hostile title stayed inert in the automated part                                                                                                      |
| `den pick`, choose a project, see it focus                              | PRJ-02         | PASS on the focus half: the selected row opened and focused its window. The picker itself is not usable deliberately, see D4                                                                                                                                                                                                                                                                                                                           |
| `den gate -- <cmd>` runs only after you attach                          | SES-04         | PASS, both shapes seen. On desktop, with nothing drawn there, a tool opened as `den tool ... -- sh -c 'printf OSC...'` was still held two minutes later (empty screen, no status recorded). On the notebook, where the same tool lands in a drawn window, the command ran at once, because that tab already is a client. Both match the stated purpose, "hold until this zmx session has a client"; the hold is only observable where no client exists |
| OSC 7501 on the host, status in the client panel                        | STA-02         | not run: needs the client panel in view on both screens                                                                                                                                                                                                                                                                                                                                                                                                |
| remote neovim tab: plugin mapping, `yy`, `wl-paste` on the client       | EDT-01         | not run: needs den.nvim in a remote tab and both screens                                                                                                                                                                                                                                                                                                                                                                                               |
| clipboard text both ways                                                | CLP-01         | not run: needs OSC 52 in a remote tab with both screens in view                                                                                                                                                                                                                                                                                                                                                                                        |
| `--mode mount` and `--mode ssh`, then `--reopen`                        | RMT-05         | not run: mount mode needs sshfs on the client, none is set up                                                                                                                                                                                                                                                                                                                                                                                          |
| takeover refusal and routing from a remote tab                          | RMT-07, RMT-08 | not run: needs a remote tab and both screens                                                                                                                                                                                                                                                                                                                                                                                                           |
| `den ssh <host>` picker on the first try                                | RMT-09         | not run: interactive picker, needs a human at both ends                                                                                                                                                                                                                                                                                                                                                                                                |
| the two KI-01 shapes                                                    | RMT-10, WIN-05 | not run: needs both screens, and WIN-05 an output that can be turned off                                                                                                                                                                                                                                                                                                                                                                               |
| `unreachable-host` and `taken-over`                                     | ERR-02         | not run: needs a stopped sshd on the client and a route taken over                                                                                                                                                                                                                                                                                                                                                                                     |
| panel `open-project`, `ensure-tab` twice, `close`                       | PNL-01         | not run: needs a panel or a hand-written ClientRequest                                                                                                                                                                                                                                                                                                                                                                                                 |
| 70 `open-project` requests in a minute, five viewers on one session     | ROB-02         | not run: needs a panel and five ptys; resident memory was recorded by the automated step                                                                                                                                                                                                                                                                                                                                                               |

## Environment events during the run

- At 22:44 the desktop session died and was restarted (a ghostty crash, reported by
  the operator). The journal holds no den error, no panic and no coredump for it, and
  the moment is a full session restart, not a single window. After the restart
  `/run/user/1000/den.sock`, both zmx sockets and dend itself were new (uptime 33 s)
  and the `5796310a-den:vibe` session had survived with its status intact. That
  survival is the property REC-01 and PKG-02 test; it was observed here by accident,
  not under the case procedure. The restart also cleared `/tmp`, so the raw
  `results.ndjson` of the automated runs no longer exists; the counts above come from
  the two reports written before it.
- The window churn cases (ROB-01 and the repeated `den tool` probes) each put ten or
  more ghostty windows on one project; the crash came shortly after that churn. No
  evidence links the two, but a rerun of ROB-01 on a fresh session is worth doing
  before the next release test.
- One notebook neovim tab was seen drawing its own buffer as text: line 1 held literal
  escape sequences (`ESC[0m`, `ESC[I`, `ESC[<0;19;17M`) followed by doubled characters
  (`tthh`, `wwhhoo`), and the rest of the buffer was normal. `docs/protocol.md` is
  byte-identical to git on both machines (same blob hash) and the notebook's working
  tree shows only the expected `README.md` change, so nothing reached disk.
  `den capture --screen` of the four neovim sessions there carries neither the doubled
  text nor those mouse-report bytes, and no coredump exists. A rendering artifact of
  that one tab; not reproduced, therefore not filed as a defect.
- The notebook's sshd answered on port 22 but dropped connections with
  `No route to host` at intervals of seconds during the two-machine pass; retrying the
  same command one or two times always succeeded. Every two-machine step that has to
  reach the other side therefore needs a retry before it is called a failure, and the
  first RMT-02 attempt in this run failed for this reason as well as for `hostname`.

## Known deviations

KI-01, KI-02 and KI-03 (DEN-STD-001 section 5.2) are unchanged by this run. KI-03 was
recorded by TOOL-01 step 6. KI-01 was not exercised because the two-screen and
output-off cases could not run here. KI-02 concerns the window column of `den list`;
SES-01 failed earlier, at the listing of the opened project, so the window column was
not judged in this run.

## Verdict

Not ready to ship: D1 is S2 and blocks the release under DEN-STP-001 section 6. It is
the only product defect of that severity, and it is reproducible on both machines
(`den open`, `den tool` and `den kill` report success before the change is visible to
`den list`, `den send` and name resolution).

D2 is S3 and is recorded without blocking. The remote half of the plan is covered as
far as the hardware allows: RMT-06, WIN-04, REC-01, REC-02 and REC-04 hold, RMT-01 and
RMT-02 are harness bugs, and the remaining remote cases are two-screen or need sshfs.

The harness needs six fixes before the next run reports the product instead of itself:
PRJ-01 step 5 (shared directory), WIN-01/WIN-02 (directory used as focus key), PKG-03
(sed keeps the trailing comment), RMT-01/RMT-02 (`hostname` binary), the restart cases
(`systemctl` unit, `--only` prefixes, `ENV-03` daemon restart), and REC-04 (`ss -x`
misses listeners).
