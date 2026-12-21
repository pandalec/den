# Software Test Plan - den

Document ID: DEN-STP-001
Version: 1.0
Date: 2026-12-15
Applies to: den 0.7.6 (CLI `den`, daemon `dend`, protocol crate, den.nvim, packages)

Prepared according to the MIL-STD-498 data item "Software Test Plan" (DI-NDTI-80566
structure: Scope, Referenced documents, Test environment, Test identification and
preparation, Test approach, Pass/fail criteria, Schedule, Traceability, Notes).
Section titles and their content follow the DID; paragraph numbering is ours where
the DID leaves it open.

## 1. Scope

### 1.1 Identification

This plan covers the acceptance and regression testing of den, a niri-native
session manager that runs long-lived shell sessions (via `zmx`) on one or two
machines and draws their screens and tabs with `ghostty`. It applies to the 0.7.6
release and to every later release until superseded.

### 1.2 System overview

den is four parts:

| part                         | what it is                                                                      | how it is tested here                            |
| ---------------------------- | ------------------------------------------------------------------------------- | ------------------------------------------------ |
| `den` (crates/cli)           | the command line every user and every script talks to                           | command level, against a live daemon             |
| `dend` (crates/daemon)       | one user daemon per machine: sessions, screens, tabs, hosts, clipboard, routing | command level through the CLI, plus `cargo test` |
| `den-protocol`               | request/reply/event types shared by CLI and daemon                              | unit tests, plus version-skew tests              |
| den.nvim, panel integrations | editor and panel clients of the socket                                          | two-machine manual tests                         |

The feature set under test: sessions (kinds workspace, tab, ssh, other - the wire
kind values keep their older spellings, pinned, see protocol.md), screens
and tabs in niri, remote-driven mode (a host draws its screens on a client
screen over `den ssh`), mount mode (remote directory mounted locally), the
clipboard bridge (text and images, both directions), tab status reports, the
event stream, config handling, and the packaging and upgrade path.

### 1.3 Document overview

Section 2 lists the documents that define the expected behaviour. Section 3
defines the test environment. Section 4 identifies every test item and assigns
feature IDs. Section 5 defines the test approach and levels. Section 6 defines
pass/fail criteria and how defects are recorded. Section 7 gives the run order.
Section 8 maps every feature to its test cases. Section 9 holds the glossary.

The individual procedures are in DEN-STD-001 (Software Test Description). All of
them are executed by `scripts/den_test/run.py`, which also writes a draft Software
Test Report; sections 5 and 7 of this plan are the routine for a normal release.

## 2. Referenced documents

| document                                                                                                                         | why                                                                                                                                        |
| -------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------ |
| MIL-STD-498, Software Test Plan (DI-NDTI-80566), Software Test Description (DI-NDTI-80567), Software Test Report (DI-NDTI-80568) | document structure                                                                                                                         |
| `README.md`                                                                                                                      | feature set and one-line examples                                                                                                          |
| `docs/howto.md`                                                                                                                  | user-visible behaviour: `den.toml` keys, remote hosts, mount mode, clipboard, status, upgrading, troubleshooting                           |
| `docs/protocol.md`                                                                                                               | transport, requests, replies, error codes and their exit codes, events, remote-driven mode, client socket, copied images, tab environment |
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
| version under test | `den --version` = the `version` in `Cargo.toml`                              |
| daemon             | one `dend` per machine, started by the compositor session (`den daemon`)     |
| protocol version   | reported by `den ping`; both machines must match                             |

The `den.service` user unit is not used where niri starts the daemon: a second
instance refuses (another dend is running) and then retries
every two seconds. Preparation and the checks that catch this are in DEN-STD-001 3.1.

Not tested in this plan: the aarch64 build (built by CI, not run), any compositor
other than niri, any terminal other than ghostty, and any shell other than the
one the tester uses (fish on both machines today).

### 3.2 Hardware and OS environment

The two-machine tests run on a pair of qemu guests that
`scripts/vm-den-test.sh` builds from one provisioned Arch image, so they depend on
nothing but a Linux host with KVM: no root, no libvirt.

| role   | machine                            | notes                                              |
| ------ | ---------------------------------- | -------------------------------------------------- |
| host   | `den-a`, 10.10.10.10               | holds the sessions, draws, runs the passes         |
| client | `den-b`, 10.10.10.11               | runs `den ssh <user>@den-a`                        |
| server | `den-c`, 10.10.10.12               | a bare server: terminal, user, neovim; no compositor, no ghostty, no den, linger off |
| shared | niri 26.04 + ghostty + zmx on a/b  | `den-a`/`den-b` are clones of one image, same den version, sshd on all three |

Each guest is Arch with 2 vCPU and 3 GiB and is reached from the host over
`127.0.0.1:2222` (`den-a`), `127.0.0.1:2223` (`den-b`) and `127.0.0.1:2224`
(`den-c`, headless: qemu runs it without a display). A qemu socket LAN with a
multicast group (`230.10.10.1:10101`) puts both names into one `/etc/hosts`, and
both carry the same ssh key, so `ssh den-b` inside `den-a` works without a prompt -
what `den host add` and `--remote` need. Single-machine tests run on `den-a`; one
machine is enough for everything that does not say "two-machine".

Each guest's screen is one qemu display on the tester's desktop, titled
`QEMU (den-a)` and `QEMU (den-b)`; `Mod+Return` inside it opens a ghostty in the
guest. A pass that opens screens runs there, one screen per machine.

All state lives in `images/vm/`, which is gitignored:

```
base.qcow2      provisioned image, backing file of both clones
den-a.qcow2     overlay of den-a, a few hundred KiB until it writes (den-b likewise)
den-a-seed.img  cloud-init NoCloud seed: hostname, user, ssh key
id_den_test     key the script uses to ssh into the guests
```

Provisioning installs niri, ghostty, neovim, wl-clipboard, sshfs, fzf, jq and
cloud-guest-utils, then den, dend and the zmx binary of the host, and sets autologin
to niri on tty1 with `den daemon` and `ghostty` as `spawn-at-startup`. It clears the
cloud-init state afterwards, so each clone boots as its own instance with its own
host keys and machine id - which is why a clone cannot inherit the trust of the
image and registers its peer at boot instead (DEN-STD-001 3.2).

What this environment does not cover:

- PKG-02 wants a real package upgrade; the guests get binaries copied in. Install
  `den-session` from a repository inside a guest to make that case mean something.
- two screens on one monitor: the guest screens sit side by side on the tester's
  desktop, so "watch the other machine" means two displays side by side. The screen
  cases still correlate and focus normally.
- GPU specific behaviour: the guests run virgl on the host GPU, or llvmpipe with
  `GL=none scripts/vm-den-test.sh start all`. No case depends on the renderer, but a
  rendering defect on real hardware may not reproduce here.
- the clipboard across the boundary: qemu bridges no Wayland selection, so a guest
  pastes what was copied inside it. Text moves by hand with
  `scripts/vm-den-test.sh clip get a` and
  `wl-paste | scripts/vm-den-test.sh clip put b`.

### 3.3 Software environment

Required on each machine: `niri`, `ghostty`, `zmx`, `ssh` (client and server),
`fish` (or the configured shell), `wl-clipboard` (`wl-paste`, `wl-copy`) for the
clipboard tests, `fzf` for `den pick`, `nvim` for the editor tests, `curl`, and
`cargo` for the unit levels. `den.nn` tests additionally need `nvim` with the
`den.nvim` plugin installed.

### 3.4 Test instruments

| instrument                                                            | use                                                                 |
| ------------------------------------------------------------------- | ------------------------------------------------------------------- |
| `cargo test --workspace`                                            | unit and integration levels (levels 1-2)                            |
| `cargo clippy --workspace --all-targets`, `cargo fmt --all --check` | static checks                                                       |
| `zmx list`, `niri msg --json windows`, `ss -xp`                     | independent observation of sessions, screens and socket connections |
| `journalctl --user -u den`, `den daemon status`, `den events`       | daemon observation                                                  |
| `den list -j`, `den status -j`, `den dirs -j`, `den capture`        | machine readable state for assertions                               |
| `script -qec` with a pty                                            | interactive cases (confirmation prompts) without a human            |
| `gh run list`, `gh release view`                                    | release artefacts                                                   |
| `makepkg --printsrcinfo`, `namcap`                                  | packaging                                                           |

Every assertion is made on observable output (stdout, stderr, exit code, socket
state, screen list), never on internal state of the daemon.

The VM pair is driven by `scripts/vm-den-test.sh`:

| command                                | what it does                                                                    |
| -------------------------------------- | ------------------------------------------------------------------------------- |
| `base`                                 | provision `images/vm/base.qcow2` once; needs the cloud image and internet        |
| `clones`                               | recreate both guests as thin overlays, machines stopped                          |
| `start all` / `stop all`               | qemu, one screen per guest; `start all` registers the trust as well              |
| `pair`                                 | each guest registers the other with the scanned fingerprint                      |
| `status`                               | pid, ssh port, hostname, niri/zmx/den version per guest                          |
| `sync [a\|b\|all]`                     | copy `scripts`, `docs`, `packaging`, `Cargo.toml` and the binaries into `~/den`  |
| `ssh <a\|b> [cmd]`                     | ssh into a guest                                                                |
| `exec <a\|b> cmd`                      | run a command with the wayland session environment exported                      |
| `snapshot [tag]` / `restore [tag]`      | disk snapshot of both stopped guests, default tag `clean`                        |
| `snapshots`                            | list them                                                                       |
| `clip get\|put <a\|b>`                | the guest clipboard across the boundary                                         |
| `destroy --yes`                        | remove `images/vm/` entirely                                                    |

`GL=none` starts a guest without virgl (`MEM`, `SMP`, `DISK_GB`, `MCAST`, `PORT_A`,
`PORT_B` are the other knobs).

### 3.5 Test data

Each test names the data it creates. The standard fixtures:

| fixture                | how created                                                    | used for               |
| ---------------------- | -------------------------------------------------------------- | ---------------------- |
| scratch workspace      | `mkdir -p /tmp/dentest/ws-a`                                   | workspace and tab tests |
| second scratch workspace | `/tmp/dentest/ws-b`                                          | kill/ambiguity tests   |
| test config            | `~/.config/den/den.toml` edited per test, restored after       | config tests           |
| test host list         | `~/.config/den/hosts.toml` (backed up before the remote tests) | host tests             |
| test image             | `wl-copy < /tmp/dentest/pixel.png` (any small PNG)             | clipboard tests        |

All test data lives under `/tmp/dentest` and is removed at the end of a run.

Between runs on the pair, two levels, both with the machines stopped:

| want                                                       | do                                     |
| ---------------------------------------------------------- | -------------------------------------- |
| the pair as it is after `sync`, no sessions, no hosts      | `stop all`, `restore ready`, `start all` |
| a fresh filesystem, packages included                      | `stop all`, `clones`, `sync all`, `start all` |

`snapshot TAG` stores the whole guest filesystem in both overlays, so `~/den`,
`den.toml` and whatever a run leaves behind come back with it; take one when the
pair is in a state worth returning to. A guest's `~` is not shared with the host, so
a host-side edit reaches the pair only through `sync`.
Pre-existing user sessions must not be used as fixtures; tests create their own
and kill them.

## 4. Test items and feature identification

Every feature carries an ID used by the traceability matrix (section 8) and by
the test cases in DEN-STD-001.

### 4.1 Commands

| command                                          | feature ID | short description                                                |
| ------------------------------------------------ | ---------- | ---------------------------------------------------------------- |
| `den open [DIR] [-- CMD]`                        | F-01       | open or focus a workspace session in a directory                   |
| `den open --screen`                              | F-02       | force a new screen even from a terminal                          |
| `den open --mode auto\|ssh\|mount`, `--reopen`   | F-03       | how a remote directory is reached; end and reopen                |
| `den tab NAME [DIR] [-- ARGV]`, `--env`         | F-04       | open a tab session as a tab on the workspace screen               |
| `den restore [WORKSPACE]`                        | F-05       | reattach a workspace screen and all its tabs                      |
| `den list`, `--kind`, `--host`, `-j`             | F-06       | list sessions, incl. workspaces that have tabs only               |
| `den kill`, `--workspace`, `--force`, `host/name` | F-07       | kill sessions, whole workspaces, remote ones                       |
| `den focus SESSION`                              | F-08       | focus a live screen, else reopen                                 |
| `den attach SESSION`                             | F-09       | reattach in a new screen                                         |
| `den env SESSION KEY`                            | F-10       | read a tracked environment variable of a session                 |
| `den send SESSION TEXT...`                       | F-11       | type into a session (argv or stdin)                              |
| `den capture SESSION [--visible] [--html]`       | F-12       | dump what is visible or scrollback, plain or HTML                 |
| `den dirs [-j]`                                  | F-13       | workspace directories for pickers                                 |
| `den status [-j] [SESSION]`                      | F-14       | tab status from OSC 7501, OSC 9;4 and notifications              |
| `den events [--since]`                           | F-15       | stream daemon events as NDJSON                                   |
| `den pick`                                       | F-16       | fzf picker that focuses the chosen session                       |
| `den ping [--json]`                              | F-17       | protocol version and capabilities                                |
| `den ssh HOST [-- ARGS]`                         | F-18       | ssh inside a session that survives the screen                    |
| `den host add USER@HOST [--fingerprint] [--zmx]` | F-19       | install den, dend, zmx, terminfo, linger and the unit there, register the host |
| `den host remove USER@HOST [--keep]`             | F-47       | take back what `add` installed, forget the host                  |
| `den mount TARGET`                               | F-20       | mount a remote directory and print the path                      |
| `den claim [WORKSPACE]`                          | F-21       | close this machine's screen when another screen claimed the workspace |
| `den gate [-- CMD]`                              | F-22       | hold until the session has a client, then exec                   |
| `den attach-session SESSION`                     | F-23       | create or attach by name (what a remote tab runs)                |
| `den host attach HOST SESSION`                   | F-24       | keep one tab attached, reconnect after a drop (old spelling `den remote-attach`, deprecated) |
| `den config check [PATH]`, `den config reload`   | F-25       | validate and reload `den.toml`                                   |
| `den daemon`, `den daemon status`                | F-26       | start the daemon or query its health                             |
| `den completions bash\|fish`                     | F-27       | shell completions                                                |
| `den --version`, `den --help`, `<cmd> --help`    | F-28       | version and usage                                                |
| `den doctor [--json]`                            | F-48       | read the journal: path, entry count, observations, corrupt-line reporting |

### 4.2 Behavioural features

| feature                       | feature ID | short description                                                                |
| ----------------------------- | ---------- | -------------------------------------------------------------------------------- |
| Session kinds                 | F-30       | workspace, tab, ssh and other are classified and labelled (wire kind values pinned, see protocol.md) |
| Screen and tab handling       | F-31       | one screen per workspace, tabs as tabs, titles and icons per config              |
| Restore and claim             | F-32       | a session is drawn in one place only; the newest opener owns it                  |
| Remote-driven mode            | F-33       | host decisions, client's screens, routed `den open`/`den tab`/`den focus`        |
| Mount mode                    | F-34       | remote directory mounted locally, tabs run locally                               |
| Clipboard text                | F-35       | copy and paste between client and host over the session                          |
| Clipboard images              | F-36       | images carried both ways, including after a restart on either side               |
| Tab status                    | F-37       | status reported by tabs, relayed to the screen that shows them                   |
| Autostart                     | F-38       | tabs started with a workspace that has no live sessions                          |
| Editor integration (den.nvim) | F-39       | `den tab` from nvim, OSC 52 copy inside a session                                |
| Panel integration             | F-40       | client socket ops `open-project`, `ensure-tab`, `focus-tab`, `close`             |
| Restart recovery              | F-41       | after a dend restart: tabs keep working, listings name the screen, routes return |
| Protocol compatibility        | F-42       | old CLI against new dend and the reverse, unknown codes and events               |
| Config file                   | F-43       | `den.toml` keys, defaults, unknown-key rejection, reload notes                   |
| Error handling and exit codes | F-44       | one exit code per error code, actionable messages                                |
| Packaging and upgrade         | F-45       | install, unit restart, checksums, `--version` after upgrade                      |
| Socket privacy                | F-46       | the daemon socket answers only its owner, whatever the request                   |
| Hand-kill cascade             | F-49       | a session end is noticed within one poll: listing, journal, routes, and screen cleanup only after its last user |
| Label charset                 | F-50       | zmx labels carry machine-generated values only, whatever the input               |
| Marker re-correlation         | F-51       | after a restart the `DEN_LAUNCH` marker re-binds the screen through the pid bridge |

## 5. Test approach

### 5.1 Levels

| level | what                                               | how                                                           | where             |
| ----- | -------------------------------------------------- | ------------------------------------------------------------- | ----------------- |
| L1    | unit and crate integration                         | `cargo test --workspace`, `cargo clippy`, `cargo fmt --check` | build machine     |
| L2    | CLI against a live daemon, one machine             | the command level procedures of DEN-STD-001                   | host              |
| L3    | end-to-end with screens and terminals, one machine | same procedures, observing niri and ghostty                   | host              |
| L4    | two-machine remote-driven                          | procedures marked "two-machine"                               | host + client     |
| L5    | restart, upgrade and failure injection             | daemon restart, killed ssh, killed terminal, version skew     | host, then client |
| L6    | static/packaging                                   | `--version`, package metadata, completions, shipped docs      | host              |

Levels L1 and L6 run on every commit; L2, L3, L4 and L5 run before a release and
after any change to `crates/daemon/src/server/`, the clipboard bridge, the
registry or the packaging.

### 5.2 Order of execution

1. L1, the gate. Green before a machine is touched: `cargo test --workspace`,
   `cargo clippy --workspace --all-targets`, `cargo fmt --all --check`.
2. L2 and L3 on the machine you sit at, which is where the screens are:
   `scripts/den_test/run.py --local`.
3. L4 with both machines on the same version: `--remote USER@HOST`, which needs the
   pair registered in both directions first (RMT-01 asserts it).
4. L5: `--restart` last, because it stops the daemon the earlier cases rely on; the
   restart, upgrade and failure-injection cases of L5 and L6 run in that pass.
5. L6 on the machine that received the package, in the same restart pass.

A normal release is four commands, each under twenty minutes:

```bash
scripts/den_test/run.py --local
scripts/den_test/run.py --remote <user>@<client-host>
scripts/den_test/run.py --remote <user>@<client-host> --restart
scripts/den_test/run.py --remote <user>@<client-host> --headless <user>@<server-host>
```

The `--headless` pass runs the bare-server cases (RMT-12, RMT-13, RMT-14, RMT-16,
REC-07) against a third machine with no compositor.

### 5.3 The runner and its output

The 68 automated cases of DEN-STD-001 live in `scripts/den_test/cases`, one module per area,
and the runner decides from its flags which of them it can do here. The pass table
below is a historical measurement of the previous 53-case set on the VM pair
(before RMT-11, REC-05, RMT-16, RMT-17, ERR-05, ERR-06, PNL-02 and CFG-03 were
added); re-measure it on the next full pass:

| pass    | command                                 | cases | passed | failed | skipped |
| ------- | --------------------------------------- | ----- | ------ | ------ | ------- |
| local   | `run.py --local`                        | 53    | 29     | 0      | 24      |
| remote  | `run.py --remote panda@den-b`           | 53    | 46     | 0      | 7       |
| restart | `run.py --remote panda@den-b --restart` | 53    | 53     | 0      | 0       |

A `mode` skip means the pass cannot run the case by nature: the remote cases need
the other machine, the recovery cases need the pass that stops the daemon and the
headless cases need the bare server, so without the flags they record a `mode` skip
that names what was missing. A `gap` skip is the other
kind: the case could have run and one of its preconditions was not there (`socat`,
`nvim`, a second workspace name).

It writes, with `--out DIR` to change the place:

```
target/test-reports/pytest/software-test-report.md   draft STR, read this
target/test-reports/pytest/results.ndjson            one line per case
target/test-reports/pytest/shots/<CASE>/<step>.png   the screen of each step
```

It is deliberately conservative:

- it creates its own workspace in a temp dir and only kills sessions it created;
- it clears `DEN_SESSION`, `DEN_WORKSPACE`, `DEN_PROJECT`, `DEN_ROUTE` and friends
  for its own calls, so it cannot be routed into a running session;
- it backs up `den.toml` and `hosts.toml` and restores them on exit, including on
  Ctrl-C;
- it resets the machine between cases, and a case that leaves sessions, screens,
  attach wrappers, orphan clipboard watchers or deaf client sockets behind fails
  instead of being noted;
- a case stops at its first wrong answer, so a broken machine fails in seconds
  instead of after a timeout;
- every step is photographed with `grim`, and `tesseract` reads the screen back; a
  step whose new screen text carries an error fails the case, unless the case said
  `run.expect_errors()` or the step asserted a non-zero exit code: a pass has to be
  provable from the run alone, not from the memory of whoever watched it;
- modes that disturb something are opt-in: `--restart` stops and starts the daemon,
  `--remote` needs the other machine.

Flags: `--local` (default), `--remote USER@HOST`, `--restart`, `--only ENV,SES-03`
for a subset, `--out DIR`, `--list` for the plan.

Exit code is 2 when a pass cannot start at all: no `den` on `PATH`, ghostty asking
before it closes a screen, or no case matching `--only`. `grim` and `tesseract` are not in that
list: the pass starts without them and every case fails with
`no screenshot: grim is not installed`, because a case that cannot be photographed
and read back cannot be green. A pass that ran and had
failures still exits 0, so the summary line and `results.ndjson` carry the verdict.

### 5.4 Reading a result

| in the report | meaning                                                                                      |
| ------------- | -------------------------------------------------------------------------------------------- |
| PASS          | every step held, no screen showed an error, and `shots/<CASE>/` shows the screens of the steps  |
| FAIL          | a step did not; the step line names the command and the first lines of output                 |
| SKIP          | not run here; the note says whether the pass (`mode`) or a precondition (`gap`) was missing    |

A case whose whole point is drawing a screen is skipped when the machine has no
active output (`niri` reports none). That is honest: a local focus
cannot be verified there, see KI-01 in DEN-STD-001 5.2.

### 5.5 What is left for a person

All 68 automated cases are in the runner, so there is no list to work through by
hand. RMT-11 (a session host without a compositor) is the one case recorded by hand,
because the runner keeps both machines inside their compositor session (DEN-STD-001
5.4).
Everything that used to be manual - the tab title modes, the pickers, the panel
operations, the claim shapes, the clipboard pictures - is asserted from what den
writes and from what `niri msg --json` reports.

What no pass can judge stays with a person: a prompt that needs a keyboard (a host
key on a pair that is not registered yet, a `sudo` password), and the judgement call
when a case fails - whether the screen showed what the step line says it should.

### 5.6 Independence of observation

No test may verify a behaviour only by asking den about itself if an independent
witness exists. Use `zmx list` for sessions, `niri msg --json windows` for
screens, `ss -xp` for socket connections, `wl-paste --list-types` for the
clipboard, `ps` for processes. A test that has no independent witness says so.

### 5.7 Failure injection

| injected failure                      | how                                                                    | expected                                                                                                   |
| ------------------------------------- | ---------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| daemon restart                        | `systemctl --user restart den` or `den kill` of dend then `den daemon` | sessions survive, tabs keep working (F-41)                                                                 |
| client link drop                      | unplug network or `pkill -f 'den host attach'`                         | wrapper reconnects, tab returns (F-24)                                                                     |
| terminal screen closed                | close the ghostty screen                                               | session stays alive, `den restore` brings it back (F-05)                                                   |
| plain ssh host that is not registered | `den ssh root@jdownloader`                                             | either an attach in the caller's terminal or a refusal with the `den host add` hint, never a silent screen |
| version skew                          | run the previous CLI against the new daemon                            | requests still work or fail with a clear message (F-42)                                                    |

## 6. Pass/fail criteria and defect handling

A test passes when every expected result in its procedure is observed. A run
passes when all mandatory test cases pass and no open defect is above the
severity threshold below.

Known deviations (DEN-STD-001 section 5.2, IDs KI-01 to KI-09) are recorded
as their test case's documented result, not as a new defect on every run. They do
not block a release; a change in their behaviour is what a run must report.

| severity | definition                                                                                                                                     | effect on the run                                          |
| -------- | ---------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------- |
| S1       | data loss, a session killed without being asked, a secret or clipboard image sent to the wrong machine                                         | stop, fix, rerun everything                                |
| S2       | a documented behaviour missing or wrong (wrong exit code, wrong listing, a second screen where focus was asked, a route that does not recover) | block the release                                          |
| S3       | cosmetic or message-level defect, workaround exists                                                                                            | release allowed, recorded                                  |
| S4       | documentation mismatch                                                                                                                         | release allowed only with the doc fixed in the same change |

Defects are recorded in the Software Test Report (DEN-STR-001, not produced yet)
with: test case ID, environment, command, observed, expected, severity. Until
that document exists, they go to the issue tracker with the test case ID in the
title.

### 6.1 Filing the report

```bash
cp target/test-reports/pytest/software-test-report.md docs/software-test-report.md
```

Then, in that file: fill the date, both machine names, the package (`den-session` or
`den-session-bin`), replace the draft note with the reviewer's name, and add one
paragraph per failure with command, observed, expected and the severity from section
6. Git keeps the older reports, so overwrite this one file per run instead of adding
a copy.

## 7. Schedule and responsibilities

| phase                  | when                                                                       | owner                            |
| ---------------------- | -------------------------------------------------------------------------- | -------------------------------- |
| L1 gate                | every change                                                               | the person making the change     |
| L2, L3 on the host     | before each release                                                        | release owner                    |
| L4 two-machine         | before each release that touches remote-driven mode, clipboard or recovery | release owner with both machines |
| L5 restart and upgrade | after installing the release candidate                                     | release owner                    |
| L6 packaging           | with the release artefacts                                                 | release owner                    |

Estimated effort with the automation in place: L1 about 5 minutes, `--local` about
10 minutes plus reading the report, `--remote` about 15 minutes, the restart pass
about 20 minutes and the headless pass a few minutes more. A normal release is therefore
under an hour with both machines present, and the two-machine passes are the only
part that needs both of them. These are order-of-magnitude, not commitments.

### 7.1 Scope of a run

| change touches                                                  | add                                       |
| --------------------------------------------------------------- | ----------------------------------------- |
| `crates/daemon/src/server/`, routing, viewers, clipboard        | `--remote` before the release             |
| registry, screen correlation, restore                           | `--restart`                               |
| packaging, `den.service`, the install script                    | PKG-02 with a real package upgrade        |
| protocol types                                                  | ERR-04 with the previous binary kept aside |
| `den.nvim`                                                      | EDT-01                                    |

### 7.2 Letting an agent run it

Paste this after upgrading both machines:

```
Run the release test for den <version> and produce the report.

1. cargo test --workspace, cargo clippy --workspace --all-targets, cargo fmt --all --check.
   Stop and show me the failure if any of them fails.
2. scripts/den_test/run.py --local --out /tmp/den-test. Read the draft report.
   For every FAIL: quote the step, run the failing command yourself, and tell me
   whether it is a code defect, an environment problem, or a wrong expectation in
   the docs. Do not change code yet.
3. scripts/den_test/run.py --remote <client-user@client-host>, then with --restart,
   and then with --headless <server-user@server-host>.
4. For every SKIP with a `gap` note, tell me the precondition it wanted and what you
   would need to supply it.
5. Write docs/software-test-report.md from the draft: summary table, every
   failure with command/observed/expected/severity, and the known deviations per
   DEN-STD-001 5.2. Do not commit anything.

Ask me before anything that would kill a session you did not create, restart the
daemon, or write outside /tmp.
```

What an agent can do on its own: L1, all four passes, reading `den list -j`,
`niri msg --json`, `ss`, `wl-paste`, comparing versions and checksums, writing the
report. What it cannot: answer a prompt that needs a person at a keyboard, or judge
whether the screen showed what a step line claims.

## 8. Requirements traceability

| feature | test cases (DEN-STD-001)               |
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
| F-19    | RMT-01, RMT-12                         |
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
| F-41    | REC-01, REC-02, REC-03, REC-04, REC-06, RMT-10 |
| F-42    | ERR-04, EVT-01                         |
| F-43    | CFG-01, CFG-02                         |
| F-44    | ERR-01, ERR-02, ERR-03                 |
| F-45    | PKG-01, PKG-02, PKG-03                 |
| F-46    | ENV-01                                 |
| F-47    | RMT-12                                 |
| F-48    | DOC-01                                 |
| F-49    | SES-05, SES-06                           |
| F-50    | RMT-15                                 |
| F-51    | REC-06                                 |

Cases not tied to a single feature: ENV-01 (socket privacy, also F-46) and
ROB-01 to ROB-02 (load, churn and limits), which apply to every feature above.

## 9. Notes

| term                        | meaning                                                                            |
| --------------------------- | ---------------------------------------------------------------------------------- |
| session                     | a process tree held by `zmx`, addressable by name; survives screens and the daemon |
| workspace session           | the session named `<8 hex>-<dirname>`; its tabs are `<same>:<tab>`                 |
| tab session                 | a session that belongs to a workspace, labelled `kind=tab` (the older `kind=tool` label is still written too this release) |
| screen                      | a ghostty screen den opened or adopted for one workspace                           |
| tab                         | a ghostty tab inside that screen, one per session                                  |
| host                        | the machine that runs the sessions, reached with `den ssh` from the client         |
| client screen               | the machine in front of the user, which draws the host's screens                   |
| route                       | the unix socket `ssh -R` forwards from the client screen to the host               |
| viewer                      | the `zmx attach` process of a client screen, which makes a session `on <client>`   |
| registry                    | `~/.local/state/den/registry.json`: session to screen mapping                      |
| OSC 52 / OSC 7501 / OSC 9;4 | terminal escapes for clipboard, den status and progress                            |

Abbreviations: DID (data item description), STD (software test description),
STP (software test plan), STR (software test report).
