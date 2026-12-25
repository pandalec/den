# Software Test Plan - den

Document ID: DEN-STP-001
Version: 2.1
Date: 2026-12-25
Applies to: den 0.10.12 (CLI `den`, daemon `dend`, protocol crate, den.nvim, packages)

Prepared according to the MIL-STD-498 data item "Software Test Plan" (DI-NDTI-80566
structure: Scope, Referenced documents, Test environment, Test identification and
preparation, Test approach, Pass/fail criteria, Schedule, Traceability, Notes).
Section titles and their content follow the DID; paragraph numbering is ours where
the DID leaves it open.

## 1. Scope

### 1.1 Identification

This plan covers the acceptance and regression testing of den, a niri-native
session manager that runs long-lived shell sessions (via `zmx`) on one or two
machines and draws their screens and tabs with `ghostty`. It applies to the 0.10.12
release and to every later release until superseded. Headless local opens and tabs
create detached sessions; focus, attach and restore still require a screen.

### 1.2 System overview

den is four parts:

| part                         | what it is                                                                      | how it is tested here                            |
| ---------------------------- | ------------------------------------------------------------------------------- | ------------------------------------------------ |
| `den` (crates/cli)           | the command line every user and every script talks to                           | command level, against a live daemon             |
| `dend` (crates/daemon)       | one user daemon per machine: sessions, screens, tabs, hosts, clipboard, routing | command level through the CLI, plus `cargo test` |
| `den-protocol`               | request/reply/event types shared by CLI and daemon                              | unit tests, plus version-skew tests              |
| den.nvim, panel integrations | editor and panel clients of the socket                                          | two-machine manual tests                         |

The feature set under test: sessions (kinds workspace, tab, ssh, other - protocol
v2 emits and accepts only these frozen external kind values; legacy wire kinds
are rejected, see protocol.md), screens and tabs in niri, remote-driven mode (a
host draws its screens on a client screen over `den ssh`), mount mode (remote
directory mounted locally), the clipboard bridge (text and images, both
directions), tab status reports, the event stream, config handling, and the
packaging and upgrade path.

Protocol v2 advertises `protocol_min` = 2 and `protocol_version` = 2; a v1-only
peer is refused for den-routed mode during negotiation. Legacy CLI, config, environment, wire and
zmx label forms are removed and are rejected or ignored as the v2 contract
specifies, never accepted as compatibility aliases. The `MountReply` literal
wire key `path` remains unchanged.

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
| package            | `den` (Arch repository, PKG-02), `den-session` (source/AUR), or `den-session-bin` (prebuilt); record which one |
| version under test | `den --version` = the `version` in `Cargo.toml`                              |
| daemon             | one `dend` per machine or disposable worker: compositor, manual headless, or container entrypoint |
| protocol version   | `den ping --json` reports `protocol_min` = 2 and `protocol_version` = 2; v1-only peers are refused |

The `den.service` user unit is not used where niri starts the daemon: a second
instance refuses (another dend is running) and then retries every two seconds.
Isolated workers instead start a private daemon with private runtime, config and
state directories. The Docker entrypoint starts dend directly because the
container has no systemd manager. Preparation and the checks that catch duplicate
daemons are in DEN-STD-001 3.1.

Not tested in this plan: the aarch64 build (built by CI, not run), any compositor
other than niri, any terminal other than ghostty, and interactive shells beyond
the bash and fish variants covered by the environment matrix.

### 3.2 Hardware and OS environment

The two-machine tests run on a pair of qemu guests that
`scripts/vm-den-test.sh` builds from one provisioned Arch image, so they depend on
nothing but a Linux host with KVM: no root, no libvirt.

| role   | machine                            | notes                                              |
| ------ | ---------------------------------- | -------------------------------------------------- |
| host   | `den-a`, 10.10.10.10               | holds the sessions, draws, runs the passes         |
| client | `den-b`, 10.10.10.11               | runs `den ssh <user>@den-a`                        |
| server | `den-c`, 10.10.10.12               | a bare VM server: terminal, user, neovim, systemd; no compositor or ghostty |
| docker | `den-c-docker`, container in den-c | disposable Arch container, ssh port 2225, manual dend, no systemd manager; fzf/nvim variants |
| android (headless) | `den-d`, 10.10.10.13 | dedicated SDK and host-build guest; emulator acceptance pending memory approval |
| shared | niri 26.04 + ghostty + zmx on a/b  | `den-a`/`den-b` are clones of one image, same den version, sshd on all three |

Each guest is Arch with 2 vCPU and 3 GiB and is reached from the host over
`127.0.0.1:2222` (`den-a`), `127.0.0.1:2223` (`den-b`) and `127.0.0.1:2224`
(`den-c`, headless: qemu runs it without a display). The Docker role is built and
run inside the den-c VM, not through the workstation's Docker daemon. The bare
base does not include Docker or the sshfs runner prerequisite for RMT-04; after
a fresh clone, install them there with
`sudo pacman -Syu --noconfirm --needed docker sshfs` and start Docker with
`sudo systemctl enable --now docker`. Bare-metal
variants are simulated by these VM and container roles; destructive cases never
run directly on the workstation. A qemu socket LAN with a
multicast group (`230.10.10.1:10101`) puts both names into one `/etc/hosts`, and
both carry the same ssh key, so `ssh den-b` inside `den-a` works without a prompt -
what `den host add` and `--remote` need. Single-machine tests run on `den-a`; one
machine is enough for everything that does not say "two-machine".

Each guest's screen is one qemu display on the tester's desktop, titled
`QEMU (den-a)` and `QEMU (den-b)`; `Mod+Return` inside it opens a ghostty in the
guest. A pass that opens screens runs there, one screen per machine. The niri
`open-on-output "HDMI-A-1"` rule for titles matching `^QEMU \(den-` keeps these
test windows on the right-hand output during visual lanes.

State for `den-a`, `den-b` and `den-c` lives in `images/vm/`, which is gitignored:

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

Visual machines need `niri`, `ghostty`, `zmx`, `ssh`, `wl-clipboard`, `grim` and
`tesseract`. Every lane needs Python, bash, zmx and ssh; `cargo` is needed for the
unit levels. `fzf`, `nvim`, `socat`, `sshfs`, `jq`, `curl` and `fish` are explicit
per-case preconditions, not reasons to skip an entire lane. PRJ-04, EDT-02 and
DOCKER-02 cover their absence with a controlled PATH or a disposable container.
The with-tools halves run in the VM and Docker images that provide them.

### 3.4 Test instruments

| instrument                                                            | use                                                                 |
| ------------------------------------------------------------------- | ------------------------------------------------------------------- |
| `cargo test --workspace`                                            | unit and integration levels (levels 1-2)                            |
| `cargo clippy --workspace --all-targets`, `cargo fmt --all --check` | static checks                                                       |
| `zmx list`, `niri msg --json windows`, `ss -xp`                     | independent observation of sessions, screens and socket connections |
| `journalctl --user -u den`, `den daemon status`, `den events`       | daemon observation                                                  |
| `den list -j`, `den status -j`, `den dirs -j`, `den capture`        | machine readable state for assertions                               |
| `script -qec` with a pty                                            | interactive cases (confirmation prompts) without a human            |
| `run.py --headless-local --isolated`, `run.py --jobs N`             | disposable single-worker and parallel headless logic                |
| `scripts/docker/den-c.sh build`, `start`, `run`                     | disposable no-systemd container build and test lanes                |
| `grim`, `tesseract`                                                 | screenshots and OCR for visual cases only                           |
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

The Android client guest `den-d` has an independent lifecycle in
`scripts/vm-android-test.sh` and state in `images/vm-android/`; the destructive
`all` and `destroy` commands for the original guests do not include it. `prepare`
copies the base, then creates a thin overlay, CIDATA-label NoCloud seed and dedicated
SSH key without overwriting existing state. The default guest is 4 vCPU, 6 GiB and
40 GiB. `boot` refuses to start unless MemAvailable covers the guest plus a 1 GiB host
reserve and port 2226 is free. `console` attaches to the private serial Unix socket,
which also keeps an append-only log. `trust` pins the scanned ED25519 key only when
its fingerprint matches that console, or an `EXPECTED_FINGERPRINT` independently
read from it. `ssh` always uses strict host-key checking and the dedicated known_hosts
file. `stop` preserves guest state; `recreate --yes` requires a stopped guest and
preserves only the dedicated base and SSH key while replacing the overlay, seed,
console and trust state.

`sync` mirrors the sibling den-android source over the same strict SSH transport,
records base and worktree hashes, and verifies the mirror with a checksum dry-run.
`scripts/vm-android-provision.sh` runs only inside `den-d`, requires Java 21, verifies
Google's published cmdline-tools SHA-1 and Gradle's official SHA-256, and idempotently
installs platform android-37.1, build-tools 36.0.0 and 37.0.0, platform-tools and
Gradle 9.9.3. It deliberately excludes emulator system images.
`scripts/vm-android-build.sh` also runs only inside `den-d`; its constrained defaults
are phase-specific because the guest is fixed at 2 GiB: tests and lint use a 512 MiB
Gradle heap with a 192 MiB Kotlin daemon, and the assemble-only invocations use a
768 MiB Gradle heap after the Kotlin daemons stop, all with one worker. A 1024 MiB/256 MiB
attempt was kernel-OOM-killed in the fixed 2 GiB guest, a 768 MiB test-phase heap was
also kernel-OOM-killed, and a 512 MiB assemble heap OOM-failed in `mergeExtDexDebug`,
which is why the phases are split. Hermetic tests use `--rerun-tasks`; test, lint,
`assembleDebug` and `assembleDebugAndroidTest` run in separate daemon lifetimes, and
only Kotlin daemons belonging to the build's dedicated GRADLE_USER_HOME are stopped
between phases after measured OOM failures. The script checks exact JUnit totals and
records a unique evidence directory with the XML, both sideloadable APKs, both hashes,
the APK content listing (which must contain `lib/x86_64/libjni_cb_term.so`), and
`aapt2` package, launcher-label and Internet-permission proof. Evidence `run.c9ofTY`
passed 278 hermetic tests with zero failures, errors or skips across 22 XML files,
followed by lint and both APK assemblies. The app APK is 33,679,380 bytes with
SHA-256 `7678a14f202fdd65b601d2d0acc2668b938aa671d32d29bce9acc98ef4f00d41`; the
androidTest APK is 1,167,576 bytes with SHA-256
`5ca71af2970b5aced8b8fee609b09cacc210461fc750a8e0aef6e97d32578640`.

`scripts/vm-android-ssh-test.sh` runs the separate `:app:sshIntegrationTest` task
inside den-d. The normal unit-test task excludes `*IntegrationTest`, so GitHub stays
hermetic. The SSH suite requires the endpoint, username, private and wrong-key paths,
pinned host-key type and bytes, plus `DEN_SSH_TEST_RUNTIME` and `DEN_SSH_TEST_BIN` for
an isolated candidate den/dend and unchanged zmx fixture on den-c. It never uses the
system daemon or user sessions. Unique `ssh-run.*` evidence directories contain the
command log and JUnit XML. Evidence `ssh-run.u24BJm` passed 18 real two-VM tests with
zero failures, errors or skips across 3 XML files: 12 cbssh transport tests, 2 real
DenClientSession tests, and 4 real DenWorkspaceIntegration tests, run against the
exact `run.c9ofTY` source. They cover strict
host-key and authentication rejection, large exec drains and the wired 16 MiB cap,
exec timeout and transport reuse, PTY input/resize, normal local close and exceptional
remote EOF, simultaneous real route requests, existing workspace and real-tab listing,
whole-workspace takeover, tab selection, explicit detach, both ClaimBack/reconnect
variants, and exact legacy-route cleanup. The workspace tests use DenClientSession and
the real den route-helper rather than a Python route server. The Close integration
test proves reply DATA and app CLOSE are flushed before the detach callback while the
remote identities remain alive. The earlier attach-ready candidate evidence
`attach-ready-review4-workspace.log` records 828 passed, zero failed and 3 ignored
across 21 suites, followed by a successful workspace build.

The subsequent den route-helper candidate adds the generic UNIX-to-exec framed
multiplexer. Focused evidence `route-helper-8-test.log` records 25 passed and zero
failed, including fragmented and simultaneous connections, ordered pending DATA
before CLOSE, connection-local overflow, 25 abrupt transport-loss iterations,
security checks and shutdown races. The real CLI test
`route_bridge_flushes_frames_through_piped_stdio` proves that magic, OPEN and CLOSE
are flushed through piped stdio. Final candidate evidence
`route-helper-workspace-test-final-2.log` records 855 passed, zero failed and 3
ignored across 23 suites; `route-helper-clippy-4.log` and
`route-helper-build-final-2.log` pass with the locked dependency graph. These are
host and host-JVM results, not Android runtime proof.

The current den-android candidate adds the concurrent ClientRequest endpoint, typed
request handling, verified EnsureTab refresh, route-exit status propagation, the
DenClientSession owner, the visible Compose Connect/list/takeover/tab/detach/reconnect
workflow, and termlib 0.4.0 terminal rendering through a per-leg emulator registry.
Named input writes stay on their target leg during host
focus changes, and host-driven tab mutations update the Android tab strip. Evidence
`run.c9ofTY` and `ssh-run.u24BJm` record the 278 hermetic and 18 real host-JVM results
above. Independent endpoint re-review found no remaining blocking, high, or medium
findings. Den-e evidence `emu-run.WzgWRnmr` separately records `OK (10 tests)` on the
API 37 x86_64 Android runtime against den-c using the exact `run.c9ofTY` APKs: the
five acceptance tests cover listing, takeover, tab switching, detach, reconnect,
visible wrong-host-key error, host-close auto-detach, and a live remote bash session
where typed keys, pasted text, and a resize reached the remote PTY (remote
`stty size` reported `33 101` after `emulator.resize(33, 101)`), and the five focused
termlib tests prove ANSI/VT parsing, byte-exact special keys, bracketed paste
wrapping, resize callback ordering, and the 1000-line scrollback cap. All five
visual screenshots were inspected and logcat records the x86_64 JNI load with no
fatal exceptions. Rotation, network-drop, process-death, and dend-restart acceptance
remain pending.

The approved headless den-d bring-up uses `MEM=2048 SMP=2 GL=none` and
`HOST_RESERVE_MB=1024`. The separate den-e emulator bring-up at 4 vCPUs, 8 GiB RAM,
40 GiB virtual disk, and `GL=gl` was approved after a live check showed sufficient RAM.
Its QEMU title matches the existing niri rule and opens on `HDMI-A-1`, the right-hand
output. Den-e is booted with static LAN `10.10.10.14/24`, nested KVM, Java 21, the
Android SDK, and AVD `den-e-api37` using exact image
`system-images;android-37.0;google_apis;x86_64`. Android-to-den-c TCP/SSH routing and
the ten Android runtime instrumentation tests are proven; den-c and den-d are not
reconfigured. `scripts/vm-android-emulator-test.sh` manages only the den-e lifecycle
and strict SSH trust. `scripts/vm-android-emulator-provision.sh` runs inside den-e and
idempotently configures its static LAN, Java, SDK, exact system image, and AVD.

### 3.5 Test data

Each test names the data it creates. The standard fixtures:

| fixture                | how created                                                    | used for               |
| ---------------------- | -------------------------------------------------------------- | ---------------------- |
| scratch workspace      | `mkdir -p /tmp/dentest/ws-a`                                   | workspace and tab tests |
| second scratch workspace | `/tmp/dentest/ws-b`                                          | kill/ambiguity tests   |
| test config            | `~/.config/den/den.toml` edited per test, restored after       | config tests           |
| test host list         | `~/.config/den/hosts.toml` (backed up before the remote tests) | host tests             |
| test image             | `wl-copy < /tmp/dentest/pixel.png` (any small PNG)             | clipboard tests        |

Non-isolated fixtures use a unique `/tmp/dentest-<stamp>` directory. Isolated and
parallel workers place everything under their own disposable worker root, including
HOME, XDG runtime/config/state, zmx, TMPDIR and case data. Roots are kept short for
Unix socket paths, and a worker-local `ssh -F` wrapper keeps SSH config isolated.
Successful workers are removed; failed workers are retained with their logs as
evidence. No case shares a fixed `/tmp/den-*` fixture directory with another worker.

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
| `den tools [-j]`                                 | F-54       | sorted configured tool names from `den.toml`                      |
| `den status [-j] [SESSION]`                      | F-14       | tab status from OSC 7501, OSC 9;4 and notifications              |
| `den events [--since]`                           | F-15       | stream daemon events as NDJSON                                   |
| `den pick`                                       | F-16       | fzf picker that focuses the chosen session                       |
| `den ping [--json]`                              | F-17       | protocol v2 range and capabilities                               |
| `den ssh HOST [-- ARGS]`                         | F-18       | ssh inside a session that survives the screen                    |
| `den host add USER@HOST [--fingerprint] [--zmx]` | F-19       | install den, dend, zmx, terminfo, linger and the unit there, register the host |
| `den host remove USER@HOST [--keep]`             | F-47       | take back what `add` installed, forget the host                  |
| `den mount TARGET`                               | F-20       | mount a remote directory and print the path                      |
| `den claim [WORKSPACE]`                          | F-21       | close this machine's screen when another screen claimed the workspace |
| `den gate [-- CMD]`                              | F-22       | hold until the session has a client, then exec                   |
| `den attach-session SESSION`                     | F-23       | create or attach by name (what a remote tab runs)                |
| `den host attach HOST SESSION`                   | F-24       | keep one tab attached, reconnect after a drop |
| `den config check [PATH]`, `den config reload`   | F-25       | validate and reload `den.toml`                                   |
| `den daemon`, `den daemon status`                | F-26       | start the daemon or query its health                             |
| `den completions bash\|fish`                     | F-27       | shell completions                                                |
| `den --version`, `den --help`, `<cmd> --help`    | F-28       | version and usage                                                |
| `den doctor [--json]`                            | F-48       | read the journal: path, entry count, observations, corrupt-line reporting |

### 4.2 Behavioural features

| feature                       | feature ID | short description                                                                |
| ----------------------------- | ---------- | -------------------------------------------------------------------------------- |
| Session kinds                 | F-30       | workspace, tab, ssh and other are classified and labelled (frozen wire kinds only; legacy kinds rejected, see protocol.md) |
| Screen and tab handling       | F-31       | one screen per workspace, tabs as tabs, titles and icons per config              |
| Restore and claim             | F-32       | a session is drawn in one place only; the newest opener owns it                  |
| Remote-driven mode            | F-33       | host decisions, client's screens, routed `den open`/`den tab`/`den focus`        |
| Mount mode                    | F-34       | remote directory mounted locally, tabs run locally                               |
| Clipboard text                | F-35       | copy and paste between client and host over the session                          |
| Clipboard images              | F-36       | images carried both ways, including after a restart on either side               |
| Tab status                    | F-37       | status reported by tabs, relayed to the screen that shows them                   |
| Autostart                     | F-38       | tabs started with a workspace that has no live sessions                          |
| Configured tools              | F-54       | `[[tools]]` names list and launch configured commands by tab name                |
| Editor integration (den.nvim) | F-39       | `den tab` from nvim, OSC 52 copy inside a session                                |
| Panel integration             | F-40       | client socket ops `open-workspace`, `ensure-tab`, `focus-tab`, `close`           |
| Restart recovery              | F-41       | after a dend restart: tabs keep working, listings name the screen, routes return, direct attach does not duplicate |
| Protocol compatibility        | F-42       | v2 negotiation and v1-only refusal, unknown codes and events                     |
| Config file                   | F-43       | `den.toml` keys, defaults, unknown-key rejection, reload notes                   |
| Error handling and exit codes | F-44       | one exit code per error code, actionable messages                                |
| Packaging and upgrade         | F-45       | install, unit restart, checksums, `--version` after upgrade                      |
| Socket privacy                | F-46       | the daemon socket answers only its owner, whatever the request                   |
| Hand-kill cascade             | F-49       | a session end is noticed within one poll: listing, journal, routes, and screen cleanup only after its last user |
| Label charset                 | F-50       | frozen zmx labels carry machine-generated values only; legacy labels are not emitted or read |
| Marker re-correlation         | F-51       | after a restart the `DEN_LAUNCH` marker re-binds the screen through the pid bridge |
| Headless detached sessions    | F-52       | local open/tab create detached sessions without a compositor; screen actions refuse without changes |
| Disposable environment matrix | F-53       | isolated parallel workers and VM/container variants with and without systemd, fzf, Neovim and other tools |

## 5. Test approach

### 5.1 Levels

| level | what                                               | how                                                           | where             |
| ----- | -------------------------------------------------- | ------------------------------------------------------------- | ----------------- |
| L1    | unit and crate integration                         | `cargo test --workspace`, `cargo clippy`, `cargo fmt --check` | build VM          |
| L2    | CLI against a live daemon, one machine             | the command level procedures of DEN-STD-001                   | VM                |
| L2H   | headless CLI against a private daemon              | isolated local procedures, serial or explicitly parallel      | VM or container   |
| L3    | end-to-end with screens and terminals, one machine | visual procedures, observing niri, ghostty and OCR            | VM                |
| L3D   | disposable target variants                         | no systemd, no compositor, optional tools present or absent   | container in VM   |
| L4    | two-machine remote-driven                          | procedures marked "two-machine"                               | VM + client       |
| L5    | restart, upgrade and failure injection             | daemon restart, killed ssh, killed terminal, version skew     | VM, then client   |
| L6    | static/packaging                                   | `--version`, package metadata, completions, shipped docs      | VM                |

Levels L1, L2H and L6 run on every commit; L2, L3, L3D, L4 and L5 run before a
release and after any change to `crates/daemon/src/server/`, the clipboard bridge,
the registry or the packaging. All levels execute inside the test VMs or their
containers.

### 5.2 Order of execution

1. L1, the gate, inside the build VM: `cargo test --workspace`,
   `cargo clippy --workspace --all-targets`, `cargo fmt --all --check`.
2. L2H in a disposable VM or container: run the explicitly parallel-safe local
   cases with `--headless-local --jobs N --only "$CASES"`. Use `--isolated`
   instead of `--jobs` for one private worker.
3. L3D in den-c: build and start the disposable container, run the same local
   logic through `scripts/docker/den-c.sh run`, then run DOCKER-01 and DOCKER-02
   from den-c with `--docker <container-ssh-alias>`.
4. Complete the #85 phase-1 cutover with the container in the role each case
   actually consumes. RMT-03 runs inside the container in the L3D lane. RMT-01
   and RMT-04 run from den-c with `--remote panda@den-c-docker`. RMT-15 keeps its
   visual half on den-a and uses that same `--remote` target through an SSH
   ProxyJump. These four cases no longer need the den-c VM in their target role.
   RMT-12, RMT-13, RMT-14, RMT-16 and REC-07 stay on the den-c VM because they
   exercise loginctl and systemd --user, which the disposable container does not
   provide. The original issue called all four cutover cases `--headless`
   consumers; the code and this plan use `--remote` where the case requires a
   second machine and a local container worker for RMT-03.
5. L2 and L3 in the visual VM: `scripts/den_test/run.py --local`. Only visual
   cases produce screenshots.
6. L4 with both VMs on the same version: `--remote USER@HOST`, with the pair
   registered in both directions first (RMT-01 asserts it).
7. L5 and L6 last: `--restart`, because it stops the daemon the earlier cases rely
   on. The `--headless USER@HOST` pass covers RMT-11, RMT-12, RMT-13, RMT-14,
   RMT-16 and the other explicit bare-server cases against a third machine with
   no compositor. RMT-15 stays in the visual container lane above. REC-07 needs
   both targets in one pass: `--remote USER@HOST --headless USER@HOST`.

PKG-02 runs in the non-isolated niri restart lane with two real Arch packages.
Set `DEN_TEST_OLD_PACKAGE` to the previous published package and
`DEN_TEST_NEW_PACKAGE` to the candidate package built inside the disposable VM
or container from the candidate release-layout tarball. Use the package shape
in `scripts/make-arch-repo.sh` and the install hook in
`packaging/den-session.install`; both packages must have the same `pkgname`.
The case installs the previous package only as arrangement, opens a workspace
and tab, and then performs the candidate `pacman -U` without a manual restart.
It checks the hook message, package and daemon versions, PID, executable,
uptime, and session preservation. Full transaction logs stay in
`package-transactions/`. The copied zmx is supplied as an exact-version virtual
package with `--assume-installed`; unowned copied den/dend files alone get
path-specific `--overwrite` adoption rules. A run without both variables records
a gap SKIP rather than calling a plain daemon restart a package upgrade.

A recreated container starts without SSH aliases or `hosts.toml`, so recreate
mutual trust before RMT-01 and RMT-04. On den-c, register `panda@den-c-docker`;
inside the container, add an SSH alias for den-c and register that alias. RMT-15
also needs den-a and the container registered in both directions. Learn each
fingerprint from an authenticated `StrictHostKeyChecking=accept-new` connection
and its `known_hosts` entry, then pass it to `den host add --fingerprint`. Use
`force_copy_provisioning` for these working-tree installs. The den-a container
alias uses ProxyJump, but `den host add` still scans with `ssh-keyscan`, which
does not follow ProxyJump: use a temporary loopback forward to den-c's port 2225
for that scan and remove the forward afterward.

Working-tree lanes install the exact `target/release/den` and `target/release/dend`
on every target and compare their SHA256 hashes, because the version string alone
cannot distinguish a working-tree build from a published build with the same
version. `den host add` and `den host update` try the published release first.
Around those commands, `force_copy_provisioning` temporarily makes curl fail on
both machines and removes only the runner's regenerable den/zmx checksum-pin
files. Checksum-pin discovery and the target fetch both fail, so the documented
no-pin fallback copies the local binaries instead; the curl fixtures are removed
immediately afterward. The published-fetch path remains covered
by the provisioning unit tests.

The parallel case list is generated from the policy, so a new case is not silently
made concurrent:

```bash
CASES=$(python3 -c 'import sys; sys.path.insert(0, "scripts/den_test"); import policy; print(",".join(sorted(policy.PARALLEL_CASES)))')
scripts/den_test/run.py --headless-local --jobs 4 --only "$CASES" --out /tmp/den-parallel
```

The Docker build and target lanes run inside den-c. The container SSH alias on
den-c points to `127.0.0.1:2225`; the alias on visual den-a reaches the same port
through `ProxyJump panda@den-c`. Both use the VM test key. The container is
disposable and is recreated after every image build. The build removes its staging
directories with `command rm`, because the script's `rm` subcommand function would
otherwise shadow the system command, and compares the staged harness with the
source before Docker can reuse a stale layer.

### 5.3 The runner and its output

The 78 automated cases of DEN-STD-001 live in `scripts/den_test/cases`, one module
per area, and the runner decides from its flags which of them it can do here.
Current measurements are in DEN-STR-001. The pass table below is a historical
measurement of the previous 53-case set on the VM pair, not a current result:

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
target/test-reports/pytest/results.ndjson            one line per assertion and case result
target/test-reports/pytest/shots/<CASE>/<step>.png   visual-case screens only
target/test-reports/pytest/workers/<worker>/         per-worker logs and raw results for parallel lanes
```

It is deliberately conservative:

- it creates its own workspace in a temp dir and only kills sessions it created;
- it clears `DEN_SESSION`, `DEN_WORKSPACE`, `DEN_PROJECT`, `DEN_ROUTE` and friends
  for its own calls, so it cannot be routed into a running session; `DEN_PROJECT`
  is cleared only for isolation and is never used as a fallback;
- it backs up `den.toml` and `hosts.toml` and restores them between cases and after
  a case failure; isolated workers dispose of the whole environment instead;
- it resets the machine between cases, and a case that leaves sessions, screens,
  attach wrappers, orphan clipboard watchers or deaf client sockets behind fails
  instead of being noted. Parallel process inspection is restricted to the owning
  worker;
- every worker output directory is removed before execution, so a failed worker
  cannot reuse stale results. Exit 1 preserves fresh per-case PASS, FAIL and SKIP
  results; exit 2 or a missing final result fails the affected cases closed;
- restart identifies the daemon by the PID listening on `den.sock`, records
  its systemd or niri launch mode and executable in the lane configuration, and
  reaps only that PID. A systemd-owned daemon is restarted through that unit; a
  niri-owned daemon is spawned again through niri with its recorded executable.
  If the daemon is already down, the recorded mode is reused; if no mode was
  recorded and the identity cannot be established, the restart fails closed.
  The helper never guesses or switches ownership mid-lane, so stopping a unit
  cannot kill ghostty children that belong to a niri-owned daemon, and another
  `dend` in a container namespace is not killed. Start succeeds only when a new
  answering socket owner has the expected launch mode and executable. A failed
  unit start is returned as a failure instead of switching to niri or creating
  a second daemon;
- a case stops at its first wrong answer, so a broken machine fails instead of
  hanging indefinitely;
- repeated remote picker checks keep the first attach alive, run a second pick
  under a timeout, and compare exact window IDs and attach-wrapper PIDs. Rust
  regressions separately cover same-PID reconnects, concurrent live registration,
  wrong-host SSH argv, late-gone recovery, reserve-skip replies and spawn-failure
  cleanup;
- every executed step of a visual case is photographed with `grim`, and `tesseract`
  reads the screen back; a step whose new screen text carries an error fails the
  case, unless the case said `run.expect_errors()` or the step asserted a non-zero
  exit code. Window-close checks wait for the compositor animation and recheck the
  exact IDs before capture, so a closing frame is not recorded as the settled state.
  Headless cases take no screenshots and use machine readable evidence;
- modes that disturb something are opt-in: `--restart` stops and starts the daemon,
  `--remote` and `--headless` need another machine, and `--docker` is accepted only
  for an explicitly disposable target.

Flags: `--local`, `--remote USER@HOST`, `--headless USER@HOST`,
`--docker USER@HOST`, `--headless-local`, `--isolated`, `--jobs N`, `--restart`,
`--only ENV,SES-03`, `--out DIR`, and `--list`. Unknown cases default to visual and
serial. `--jobs` requires `--headless-local`, rejects remote targets, and runs only
cases explicitly listed in `PARALLEL_CASES` concurrently; restrictive cases run in
the serial worker afterward and reports are merged in plan order.

Exit code is 2 when a pass cannot start at all: no `den` on `PATH`, ghostty asking
before it closes a screen, an unsafe host/target combination, or no case matching
`--only`. A missing `grim` or `tesseract` fails only a visual case that needs it;
headless lanes do not require either program. Exit code is 1 when any case fails,
and 0 when no case failed, including a pass with documented skips. The summary and
`results.ndjson` carry the per-case verdict.

### 5.4 Reading a result

| in the report | meaning                                                                                      |
| ------------- | -------------------------------------------------------------------------------------------- |
| PASS          | every step held; visual cases also have no screen error and keep `shots/<CASE>/`, while headless cases keep machine readable evidence |
| FAIL          | a step did not; the step line names the command and the first lines of output                 |
| SKIP          | not run here; the note says whether the pass (`mode`) or a precondition (`gap`) was missing    |

PASS means every recorded assertion held. It does not cover an intended procedure
half that DEN-STD-001 section 5.5 or the case's Automated note identifies as a gap.
The top-level screenshot is only the last captured frame; exact window, focus and
host-side claims also require their strict JSON/process evidence.

A case whose whole point is drawing a screen is skipped when the machine has no
active output (`niri` reports none). That is honest: a local focus
cannot be verified there, see KI-01 in DEN-STD-001 5.2.

### 5.5 What is left for a person

All 78 cases have automated entries in the runner, so there is no separate manual
case list. RMT-11 uses the normal `--headless` target role and is automated
(DEN-STD-001 5.4). The tab title modes, pickers, panel operations, claim shapes and
clipboard pictures are exercised through command output, files, process state and
`niri msg --json`; any intended substep not present in those assertions is listed
as a gap in DEN-STD-001 section 5.5 rather than implied by a top-level PASS.

What no pass can judge stays with a person: a prompt that needs a keyboard (a host
key on a pair that is not registered yet, a `sudo` password), and the judgement call
when a case fails - whether the screen showed what the step line says it should.

### 5.6 Independence of observation

No test may verify a behaviour only by asking den about itself if an independent
witness exists. Use `zmx list` for sessions, `niri msg --json windows` for
screens, `ss -xp` for socket connections, `wl-paste --list-types` for the
clipboard, `ps` for processes. A window comparison requires a successful query:
a failed niri query is a failure, never an empty baseline. Logical attach
counts use exact process executable and argv fields, not a substring that a
terminal's own command line can also contain. A test that has no independent
witness says so.

### 5.7 Failure injection

| injected failure                      | how                                                                    | expected                                                                                                   |
| ------------------------------------- | ---------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| daemon restart                        | `systemctl --user restart den` or `den kill` of dend then `den daemon` | sessions survive, tabs keep working (F-41)                                                                 |
| client link drop                      | unplug network or `pkill -f 'den host attach'`                         | wrapper reconnects, tab returns (F-24)                                                                     |
| terminal screen closed                | close the ghostty screen                                               | session stays alive, `den restore` brings it back (F-05)                                                   |
| plain ssh host that is not registered | `den ssh root@jdownloader`                                             | either an attach in the caller's terminal or a refusal with the `den host add` hint, never a silent screen |
| version skew                          | run the kept-aside 0.10.8 CLI against the new daemon                  | frozen v2 listings remain readable; legacy kind and tab emits are refused without session changes; retired `kill --project` can end only the named session and leave its tab, proving the old CLI is not mutation-safe (F-42) |
| remote protocol skew                  | negotiate with v1-only and v2 peers in the protocol/daemon unit tests | v1-only routing and ssh-mode open are refused before a screen is drawn; v2 ranges overlap; plain SSH keeps its upgrade hint. Mixed-version remote opening is unsupported in both directions (F-42) |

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

Defects are recorded in the Software Test Report (DEN-STR-001) with: test case ID,
environment, command, observed, expected, severity. They also go to the issue
tracker with the test case ID in the title when a product change is needed.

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
| L2H parallel headless  | every change                                                               | the person making the change     |
| L2, L3 in the VM       | before each release                                                        | release owner                    |
| L3D disposable Docker  | before each release and after harness or launch changes                    | release owner                    |
| L4 two-machine         | before each release that touches remote-driven mode, clipboard or recovery | release owner with both VMs      |
| L5 restart and upgrade | after installing the release candidate                                     | release owner                    |
| L6 packaging           | with the release artefacts                                                 | release owner                    |

Record actual wall time and summed case time for each lane in DEN-STR-001. For a
parallel lane, compare the wall time with the sum of its case durations; do not
use an estimated schedule as evidence of speedup.

### 7.1 Scope of a run

| change touches                                                  | add                                       |
| --------------------------------------------------------------- | ----------------------------------------- |
| `crates/daemon/src/server/`, routing, viewers, clipboard        | `--remote` before the release             |
| registry, screen correlation, restore                           | `--restart`                               |
| packaging, `den.service`, the install script                    | PKG-02 with a real package upgrade        |
| protocol types                                                  | ERR-04 with the published 0.10.8 CLI kept aside  |
| headless open, tab, focus, attach or restore                    | L2H plus PRJ-05, TOOL-03 and RMT-11       |
| harness policy, worker cleanup or Docker image                  | L2H and L3D                               |
| `den.nvim`                                                      | EDT-01, EDT-02 and DOCKER-02              |

### 7.2 Letting an agent run it

Paste this after upgrading the VMs:

```
Run the release test for den <version> and produce the report.

Work only inside den-a, den-b, den-c and their disposable containers. Do not run
builds or tests on the bare-metal workstation.

1. In the build VM, run cargo test --workspace, cargo clippy --workspace
   --all-targets, and cargo fmt --all --check. Stop and show any failure.
2. In a disposable VM or container, run the L2H parallel lane from section 5.2.
   Read each worker log and the merged report.
3. In den-a, run the visual --local lane, then --remote <client>, then the same
   remote lane with --restart, and the --headless <server> lane.
4. In den-c, build and recreate the Docker image. Run its local L2H lane through
   scripts/docker/den-c.sh run, then DOCKER-01 and DOCKER-02 with --docker.
5. For every FAIL, quote the step and evidence and classify it as a code defect,
   an environment problem, or a wrong expectation. Do not change code yet.
6. For every SKIP with a `gap` note, name the missing precondition.
7. Write docs/software-test-report.md with the actual VM commands, counts, wall
   times, failures and known deviations. Do not commit anything.

Ask before killing a session you did not create, restarting a non-disposable
daemon, writing outside the test VMs or /tmp, or publishing anything.
```

What an agent can do on its own: L1, every VM lane, reading `den list -j`,
`niri msg --json`, `ss`, `wl-paste`, comparing versions and checksums, and writing
the report. What it cannot: answer a prompt that needs a person at a keyboard, or
judge whether a screen showed what a step line claims.

## 8. Requirements traceability

| feature | test cases (DEN-STD-001)               |
| ------- | -------------------------------------- |
| F-01    | PRJ-01, PRJ-05, RMT-11                 |
| F-02    | PRJ-01                                 |
| F-03    | RMT-05                                 |
| F-04    | TOOL-01, TOOL-02, TOOL-03, TOOL-04, RMT-11 |
| F-05    | WIN-02, REC-03, PRJ-05, TOOL-03, RMT-11 |
| F-06    | SES-01                                 |
| F-07    | SES-02                                 |
| F-08    | WIN-01, WIN-05, PRJ-05, TOOL-03, RMT-11 |
| F-09    | WIN-02, PRJ-05, TOOL-03, RMT-11        |
| F-10    | SES-03                                 |
| F-11    | SES-03                                 |
| F-12    | SES-03                                 |
| F-13    | PRJ-02                                 |
| F-14    | STA-01, STA-02                         |
| F-15    | EVT-01                                 |
| F-16    | PRJ-02, PRJ-04, DOCKER-02              |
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
| F-37    | STA-01, STA-02                         |
| F-38    | PRJ-03                                 |
| F-39    | EDT-01, EDT-02, DOCKER-02              |
| F-40    | PNL-01, PNL-02                         |
| F-41    | REC-01, REC-02, REC-03, REC-04, REC-06, RMT-10, RMT-17 |
| F-42    | ERR-04, EVT-01                         |
| F-43    | CFG-01, CFG-02, CFG-03                 |
| F-44    | ERR-01, ERR-02, ERR-03, ERR-04, ERR-05, ERR-06, ERR-07 |
| F-45    | PKG-01, PKG-02, PKG-03                 |
| F-46    | ENV-01                                 |
| F-47    | RMT-12                                 |
| F-48    | DOC-01                                 |
| F-49    | SES-05, SES-06                           |
| F-50    | RMT-15                                 |
| F-51    | REC-06                                 |
| F-52    | PRJ-05, TOOL-03, RMT-11                |
| F-53    | L2H parallel lane, DOCKER-01, DOCKER-02, EDT-02, PRJ-04 |
| F-54    | TOOL-04                                 |

Cases not tied to a single feature: ENV-01 (socket privacy, also F-46) and
ROB-01 to ROB-02 (load, churn and limits), which apply to every feature above.

## 9. Notes

| term                        | meaning                                                                            |
| --------------------------- | ---------------------------------------------------------------------------------- |
| session                     | a process tree held by `zmx`, addressable by name; survives screens and the daemon |
| workspace session           | the session named `<8 hex>-<dirname>`; its tabs are `<same>:<tab>`                 |
| tab session                 | a session that belongs to a workspace, labelled `kind=tab`; legacy `kind=tool`/`kind=project` labels are not emitted or read; legacy-only sessions must be recreated |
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
