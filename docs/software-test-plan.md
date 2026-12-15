# Software Test Plan - den

Document ID: DEN-STP-001
Version: 1.0
Date: 2026-12-15
Applies to: den 0.7.6 (CLI `den`, daemon `dend`, protocol crate, den.nvim, packages)

Prepared according to the MIL-STD-498 data item "Software Test Plan" (DI-NDTI-80566
structure: Scope, Referenced documents, Test environment, Test identification and
preparation, Test approach, Pass/fail criteria, Schedule, Traceability, Notes).
Section titles and their content follow the DID; paragraph numbering is ours where
the DID leaves it to the project.

## 1. Scope

### 1.1 Identification

This plan covers the acceptance and regression testing of den, a niri-native
session manager that runs long-lived shell sessions (via `zmx`) on one or two
machines and draws their windows and tabs with `ghostty`. It applies to the 0.7.6
release and to every later release until superseded.

### 1.2 System overview

den is four parts:

| part                         | what it is                                                                      | how it is tested here                            |
| ---------------------------- | ------------------------------------------------------------------------------- | ------------------------------------------------ |
| `den` (crates/cli)           | the command line every user and every script talks to                           | command level, against a live daemon             |
| `dend` (crates/daemon)       | one user daemon per machine: sessions, windows, tabs, hosts, clipboard, routing | command level through the CLI, plus `cargo test` |
| `den-protocol`               | request/reply/event types shared by CLI and daemon                              | unit tests, plus version-skew tests              |
| den.nvim, panel integrations | editor and panel clients of the socket                                          | two-machine manual tests                         |

The feature set under test: sessions (`project`, `tool`, `ssh`, `other`), windows
and tabs in niri, remote-driven mode (a host draws its windows on a client
screen over `den ssh`), mount mode (remote directory mounted locally), the
clipboard bridge (text and images, both directions), tool status reports, the
event stream, config handling, and the packaging and upgrade path.

### 1.3 Document overview

Section 2 lists the documents that define the expected behaviour. Section 3
defines the test environment. Section 4 identifies every test item and assigns
feature IDs. Section 5 defines the test approach and levels. Section 6 defines
pass/fail criteria and how defects are recorded. Section 7 gives the run order.
Section 8 maps every feature to its test cases. Section 9 holds the glossary.

The individual procedures are in DEN-STD-001 (Software Test Description). Most of
them are executed by `scripts/test-release.sh`, which also writes a draft Software
Test Report; `docs/howto-test.md` is the short routine for a normal release.

## 2. Referenced documents

| document                                                                                                                         | why                                                                                                                                        |
| -------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------ |
| MIL-STD-498, Software Test Plan (DI-NDTI-80566), Software Test Description (DI-NDTI-80567), Software Test Report (DI-NDTI-80568) | document structure                                                                                                                         |
| `README.md`                                                                                                                      | feature set and one-line examples                                                                                                          |
| `docs/howto.md`                                                                                                                  | user-visible behaviour: `den.toml` keys, remote hosts, mount mode, clipboard, status, upgrading, troubleshooting                           |
| `docs/protocol.md`                                                                                                               | transport, requests, replies, error codes and their exit codes, events, remote-driven mode, client socket, copied images, tool environment |
| `packaging/aur/PKGBUILD`, `packaging/aur-bin/PKGBUILD`, `packaging/den.service`, `packaging/den-session.install`                 | install and upgrade behaviour                                                                                                              |
| `scripts/set-version.sh`, `.github/workflows/`                                                                                   | release and package build                                                                                                                  |

Where this plan and `docs/howto.md` disagree, the disagreement is a defect in one
of them and both are corrected in the same change.

## 3. Test environment

### 3.1 Test items

| item               | configuration                                                                |
| ------------------ | ---------------------------------------------------------------------------- |
| architecture       | x86_64                                                                       |
| package            | `den-session` (source/AUR) or `den-session-bin` (prebuilt); record which one |
| version under test | `den --version` = `den 0.7.6`                                                |
| daemon             | one `dend` per machine, started by `den.service` (user unit) or `den daemon` |
| protocol version   | reported by `den ping`; both machines must match                             |

Not tested in this plan: the aarch64 build (built by CI, not run), any compositor
other than niri, any terminal other than ghostty, and any shell other than the
one the tester uses (fish on both machines today).

### 3.2 Hardware and OS environment

The two-machine tests need the tester's actual pair. Fill the names in below when
the run starts; nothing in DEN-STD-001 or in the harness depends on them.

| role                          | machine                                       | notes                                                    |
| ----------------------------- | --------------------------------------------- | -------------------------------------------------------- |
| host                          | `<host>`, `<host-ip>`                         | desktop; draws or is drawn, holds the sessions           |
| client                        | `<client>`                                    | notebook; runs `den ssh <user>@<host-ip>`                |
| shared                        | niri + ghostty on both                        | both must run niri; ghostty is the terminal den spawns   |
| remote host for non-den tests | any plain ssh host (`root@jdownloader` today) | used for the "not registered" and plain-ssh-attach cases |

Single-machine tests run on the host. A single machine is sufficient for
everything that does not say "two-machine".

### 3.3 Software environment

Required on each machine: `niri`, `ghostty`, `zmx`, `ssh` (client and server),
`fish` (or the configured shell), `wl-clipboard` (`wl-paste`, `wl-copy`) for the
clipboard tests, `fzf` for `den pick`, `nvim` for the editor tests, `curl`, and
`cargo` for the unit levels. `den.nn` tests additionally need `nvim` with the
`den.nvim` plugin installed.

### 3.4 Test tooling and instrumentation

| tool                                                                | use                                                                 |
| ------------------------------------------------------------------- | ------------------------------------------------------------------- |
| `cargo test --workspace`                                            | unit and integration levels (levels 1-2)                            |
| `cargo clippy --workspace --all-targets`, `cargo fmt --all --check` | static checks                                                       |
| `zmx list`, `niri msg --json windows`, `ss -xp`                     | independent observation of sessions, windows and socket connections |
| `journalctl --user -u den`, `den daemon status`, `den events`       | daemon observation                                                  |
| `den list -j`, `den status -j`, `den dirs -j`, `den capture`        | machine readable state for assertions                               |
| `script -qec` with a pty                                            | interactive cases (confirmation prompts) without a human            |
| `gh run list`, `gh release view`                                    | release artefacts                                                   |
| `makepkg --printsrcinfo`, `namcap`                                  | packaging                                                           |

Every assertion is made on observable output (stdout, stderr, exit code, socket
state, window list), never on internal state of the daemon.

### 3.5 Test data

Each test names the data it creates. The standard fixtures:

| fixture                | how created                                                    | used for               |
| ---------------------- | -------------------------------------------------------------- | ---------------------- |
| scratch project        | `mkdir -p /tmp/dentest/proj-a`                                 | project and tool tests |
| second scratch project | `/tmp/dentest/proj-b`                                          | kill/ambiguity tests   |
| test config            | `~/.config/den/den.toml` edited per test, restored after       | config tests           |
| test host list         | `~/.config/den/hosts.toml` (backed up before the remote tests) | host tests             |
| test image             | `wl-copy < /tmp/dentest/pixel.png` (any small PNG)             | clipboard tests        |

All test data lives under `/tmp/dentest` and is removed at the end of a run.
Pre-existing user sessions must not be used as fixtures; tests create their own
and kill them.

## 4. Test items and feature identification

Every feature carries an ID used by the traceability matrix (section 8) and by
the test cases in DEN-STD-001.

### 4.1 Commands

| command                                          | feature ID | short description                                                |
| ------------------------------------------------ | ---------- | ---------------------------------------------------------------- |
| `den open [DIR] [-- CMD]`                        | F-01       | open or focus a project session in a directory                   |
| `den open --window`                              | F-02       | force a new window even from a terminal                          |
| `den open --mode auto\|ssh\|mount`, `--reopen`   | F-03       | how a remote directory is reached; end and reopen                |
| `den tool NAME [DIR] [-- ARGV]`, `--env`         | F-04       | open a tool session as a tab in the project window               |
| `den restore [PROJECT]`                          | F-05       | reattach a project window and all its tool tabs                  |
| `den list`, `--kind`, `--host`, `-j`             | F-06       | list sessions, incl. projects that have tool tabs only           |
| `den kill`, `--project`, `--force`, `host/name`  | F-07       | kill sessions, whole projects, remote ones                       |
| `den focus SESSION`                              | F-08       | focus a live window, else reopen                                 |
| `den attach SESSION`                             | F-09       | reattach in a new window                                         |
| `den env SESSION KEY`                            | F-10       | read a tracked environment variable of a session                 |
| `den send SESSION TEXT...`                       | F-11       | type into a session (argv or stdin)                              |
| `den capture SESSION [--screen] [--html]`        | F-12       | dump screen or scrollback, plain or HTML                         |
| `den dirs [-j]`                                  | F-13       | project directories for pickers                                  |
| `den status [-j] [SESSION]`                      | F-14       | tool status from OSC 7501, OSC 9;4 and notifications             |
| `den events [--since]`                           | F-15       | stream daemon events as NDJSON                                   |
| `den pick`                                       | F-16       | fzf picker that focuses the chosen session                       |
| `den ping [--json]`                              | F-17       | protocol version and capabilities                                |
| `den ssh HOST [-- ARGS]`                         | F-18       | ssh inside a session that survives the window                    |
| `den host add USER@HOST [--fingerprint] [--zmx]` | F-19       | register and provision a remote host                             |
| `den path TARGET`                                | F-20       | mount a remote directory and print the path                      |
| `den claim PROJECT`                              | F-21       | close this machine's window when another screen took the project |
| `den gate [-- CMD]`                              | F-22       | hold until the session has a client, then exec                   |
| `den attach-session SESSION`                     | F-23       | create or attach by name (what a remote tab runs)                |
| `den remote-attach HOST SESSION`                 | F-24       | keep one tab attached, reconnect after a drop                    |
| `den config check [PATH]`, `den config reload`   | F-25       | validate and reload `den.toml`                                   |
| `den daemon`, `den daemon status`                | F-26       | start the daemon or query its health                             |
| `den completions bash\|fish`                     | F-27       | shell completions                                                |
| `den --version`, `den --help`, `<cmd> --help`    | F-28       | version and usage                                                |

### 4.2 Behavioural features

| feature                       | feature ID | short description                                                                |
| ----------------------------- | ---------- | -------------------------------------------------------------------------------- |
| Session kinds                 | F-30       | `project`, `tool`, `ssh`, `other` are classified and labelled                    |
| Window and tab handling       | F-31       | one window per project, tools as tabs, titles and icons per config               |
| Restore and takeover          | F-32       | a session only one place draws; the newest opener owns it                        |
| Remote-driven mode            | F-33       | host decisions, client's windows, routed `open`/`tool`/`focus`                   |
| Mount mode                    | F-34       | remote directory mounted locally, tools run locally                              |
| Clipboard text                | F-35       | copy and paste between client and host over the session                          |
| Clipboard images              | F-36       | images carried both ways, including after a restart on either side               |
| Tool status                   | F-37       | status reported by tools, relayed to the screen that shows them                  |
| Autostart                     | F-38       | tools started with a project that has no live sessions                           |
| Editor integration (den.nvim) | F-39       | `den tool` from nvim, OSC 52 copy inside a session                               |
| Panel integration             | F-40       | client socket ops `open-project`, `ensure-tab`, `focus-tab`, `close`             |
| Restart recovery              | F-41       | after a dend restart: tabs keep working, listings name the screen, routes return |
| Protocol compatibility        | F-42       | old CLI against new dend and the reverse, unknown codes and events               |
| Config file                   | F-43       | `den.toml` keys, defaults, unknown-key rejection, reload notes                   |
| Error handling and exit codes | F-44       | one exit code per error code, actionable messages                                |
| Packaging and upgrade         | F-45       | install, unit restart, checksums, `--version` after upgrade                      |
| Socket privacy                | F-46       | the daemon socket answers only its owner, whatever the request                    |

## 5. Test approach

### 5.1 Levels

| level | what                                               | how                                                           | where             |
| ----- | -------------------------------------------------- | ------------------------------------------------------------- | ----------------- |
| L1    | unit and crate integration                         | `cargo test --workspace`, `cargo clippy`, `cargo fmt --check` | build machine     |
| L2    | CLI against a live daemon, one machine             | the command level procedures of DEN-STD-001                   | host              |
| L3    | end-to-end with windows and terminals, one machine | same procedures, observing niri and ghostty                   | host              |
| L4    | two-machine remote-driven                          | procedures marked "two-machine"                               | host + client     |
| L5    | restart, upgrade and failure injection             | daemon restart, killed ssh, killed terminal, version skew     | host, then client |
| L6    | static/packaging                                   | `--version`, package metadata, completions, shipped docs      | host              |

Levels L1 and L6 run on every commit; L2, L3, L4 and L5 run before a release and
after any change to `crates/daemon/src/server/`, the clipboard bridge, the
registry or the packaging.

### 5.2 Order of execution

1. L1 (gate: must be green before touching a machine).
2. `scripts/test-release.sh --local` on the machine you sit at, then read its draft
   report; that covers the `auto` cases of L2 and L3 at once.
3. The manual cases of L2 and L3 on the host, in the order of DEN-STD-001.
4. L4 with both machines on the same version: `--remote USER@HOST`, beginning with
   the host registration on the client.
5. L5: restart and upgrade cases last, because they disturb the environment the
   earlier cases rely on. WIN-05 turns the host's output off, so it runs at the
   very end of L3, after every case that needs to see that window.
6. L6 on the machine that received the package.

### 5.3 Independence of observation

No test may verify a behaviour only by asking den about itself if an independent
witness exists. Use `zmx list` for sessions, `niri msg --json windows` for
windows, `ss -xp` for socket connections, `wl-paste --list-types` for the
clipboard, `ps` for processes. A test that has no independent witness says so.

### 5.4 Failure injection

| injected failure                      | how                                                                    | expected                                                                                                   |
| ------------------------------------- | ---------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| daemon restart                        | `systemctl --user restart den` or `den kill` of dend then `den daemon` | sessions survive, tabs keep working (F-41)                                                                 |
| client link drop                      | unplug network or `pkill -f 'den remote-attach'`                       | wrapper reconnects, tab returns (F-24)                                                                     |
| terminal window closed                | close the ghostty window                                               | session stays alive, `den restore` brings it back (F-05)                                                   |
| plain ssh host that is not registered | `den ssh root@jdownloader`                                             | either an attach in the caller's terminal or a refusal with the `den host add` hint, never a silent window |
| version skew                          | run the previous CLI against the new daemon                            | requests still work or fail with a clear message (F-42)                                                    |

## 6. Pass/fail criteria and defect handling

A test passes when every expected result in its procedure is observed. A run
passes when all mandatory test cases pass and no open defect is above the
severity threshold below.

Known deviations (DEN-STD-001 section 5.2, IDs KI-01, KI-02 and KI-03) are recorded
as their test case's documented result, not as a new defect on every run. They do
not block a release; a change in their behaviour is what a run must report.

| severity | definition                                                                                                                                     | effect on the run                                          |
| -------- | ---------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------- |
| S1       | data loss, a session killed without being asked, a secret or clipboard image sent to the wrong machine                                         | stop, fix, rerun everything                                |
| S2       | a documented behaviour missing or wrong (wrong exit code, wrong listing, a second window where focus was asked, a route that does not recover) | block the release                                          |
| S3       | cosmetic or message-level defect, workaround exists                                                                                            | release allowed, recorded                                  |
| S4       | documentation mismatch                                                                                                                         | release allowed only with the doc fixed in the same change |

Defects are recorded in the Software Test Report (DEN-STR-001, not produced yet)
with: test case ID, environment, command, observed, expected, severity. Until
that document exists, they go to the issue tracker with the test case ID in the
title.

## 7. Schedule and responsibilities

| phase                  | when                                                                       | owner                            |
| ---------------------- | -------------------------------------------------------------------------- | -------------------------------- |
| L1 gate                | every change                                                               | the person making the change     |
| L2, L3 on the host     | before each release                                                        | release owner                    |
| L4 two-machine         | before each release that touches remote-driven mode, clipboard or recovery | release owner with both machines |
| L5 restart and upgrade | after installing the release candidate                                     | release owner                    |
| L6 packaging           | with the release artefacts                                                 | release owner                    |

Estimated effort with the automation in place: L1 about 5 minutes,
`--local` about 10 minutes (26 cases, plus reading the report), the manual residue
about 30 minutes, `--remote` about 15 minutes plus the 5 manual remote cases, L5
about 20 minutes. A normal release is therefore under an hour with both machines
present, and the two-machine sitting is the only part that needs both screens.
These are order-of-magnitude, not commitments.

## 8. Requirements traceability

| feature | test cases (DEN-STD-001) |
| ------- | -------------------------------------- |
| F-01    | PRJ-01                                 |
| F-02    | PRJ-01                                 |
| F-03    | RMT-05                                 |
| F-04    | TOOL-01                                |
| F-05    | WIN-02, REC-03                         |
| F-06    | SES-01                                 |
| F-07    | SES-02                                 |
| F-08    | WIN-01, WIN-05                         |
| F-09    | WIN-02                                 |
| F-10    | SES-03                                 |
| F-11    | SES-03                                 |
| F-12    | SES-03                                 |
| F-13    | PRJ-02                                 |
| F-14    | STA-01, STA-02                         |
| F-15    | EVT-01                                 |
| F-16    | PRJ-02                                 |
| F-17    | ENV-01                                 |
| F-18    | RMT-02, RMT-06                         |
| F-19    | RMT-01                                 |
| F-20    | RMT-04                                 |
| F-21    | WIN-04                                 |
| F-22    | SES-04                                 |
| F-23    | RMT-03                                 |
| F-24    | RMT-06, REC-01                         |
| F-25    | CFG-01, CFG-02                         |
| F-26    | ENV-01, ENV-03                         |
| F-27    | ENV-02, PKG-03                         |
| F-28    | ENV-02, PKG-01                         |
| F-30    | SES-01, SES-04                         |
| F-31    | WIN-01, WIN-03                         |
| F-32    | WIN-04, WIN-05, RMT-07                 |
| F-33    | RMT-08, REC-02, ERR-02                 |
| F-34    | RMT-04, RMT-05                         |
| F-35    | CLP-01                                 |
| F-36    | CLP-02, CLP-03                         |
| F-37    | STA-02                                 |
| F-38    | PRJ-03                                 |
| F-39    | EDT-01                                 |
| F-40    | PNL-01                                 |
| F-41    | REC-01, REC-02, REC-03, REC-04, RMT-10 |
| F-42    | ERR-04, EVT-01                         |
| F-43    | CFG-01, CFG-02                         |
| F-44    | ERR-01, ERR-02, ERR-03                 |
| F-45    | PKG-01, PKG-02, PKG-03                 |
| F-46    | ENV-01                                 |

Cases not tied to a single feature: ENV-01 (socket privacy, also F-46) and
ROB-01 to ROB-02 (load, churn and limits), which apply to every feature above.

## 9. Notes

| term                        | meaning                                                                            |
| --------------------------- | ---------------------------------------------------------------------------------- |
| session                     | a process tree held by `zmx`, addressable by name; survives windows and the daemon |
| project session             | the session named `<8 hex>-<dirname>`; its tools are `<same>:<tool>`               |
| tool session                | a session that belongs to a project, labelled `kind=tool`                          |
| window                      | a ghostty window den opened or adopted for one project                             |
| tab                         | a ghostty tab inside that window, one per session                                  |
| host                        | the machine that runs the sessions, reached with `den ssh` from the client         |
| client screen               | the machine in front of the user, which draws the host's windows                   |
| route                       | the unix socket `ssh -R` forwards from the client screen to the host               |
| viewer                      | the `zmx attach` process of a client screen, which makes a session `on <client>`   |
| registry                    | `~/.local/state/den/registry.json`: session to window mapping                      |
| OSC 52 / OSC 7501 / OSC 9;4 | terminal escapes for clipboard, den status and progress                            |

Abbreviations: DID (data item description), STD (software test description),
STP (software test plan), STR (software test report).
