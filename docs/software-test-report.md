# den software test report 0.7.7 (fresh VM pair, reworked harness)

Date: 2026-12-16
Guests: den-a (10.10.10.10, ssh 127.0.0.1:2222), den-b (10.10.10.11, ssh 127.0.0.1:2223)
Image: base provisioned from `images/Arch-Linux-x86_64-cloudimg.qcow2` in this run, then
`clones`; both guests booted fresh, so cloud-init wrote the ghostty config on first boot.
Build under test: working tree binaries `target/release/den` and `target/release/dend`,
version 0.7.7, installed as /usr/bin/den and /usr/bin/dend. No package was used.
Harness: `scripts/den_test/run.py` (Python). The bash harness is retired; it survives
only in the history before this commit.
Reviewer: run driven by Mistral Vibe at the maintainer's request.

## Why this run exists

The cases were reworked so that a failure stops the case at once instead of being
waited out, and so that no command carries a timeout. This run is the first on a
freshly provisioned pair after that change.

Three properties were required and are visible in the numbers below:

- A case ends at its first failing check. `common.CaseFailed` is raised by every
  failing check, `run.py` catches it per case and continues with the next one.
- `Machine.run` has no timeout parameter, `subprocess.run` has none either, and no
  command string carries `timeout N` or a socat `-T`. A wedged command hangs the
  pass instead of being cut off silently.
- Waiting is done on observable state. `Machine.wait(predicate, timeout=...)` stays,
  but its deadline is a deadline for a state to appear, and when it expires the case
  fails at once. Fixed sleeps remain only where nothing observable exists: negative
  assertions ("this must not happen") and compositor settling.

## Passes

| pass | command | cases | passed | failed | skipped | sum of case times |
| --- | --- | --- | --- | --- | --- | --- |
| local | `run.py --local` | 53 | 29 | 0 | 24 | 145 s |
| remote | `run.py --remote panda@den-b` | 53 | 40 | 6 | 7 | 373 s |
| restart | `run.py --remote panda@den-b --restart` | 53 | 48 | 5 | 0 | 452 s |

After the fixes below, on the same VM pair:

On fresh clones of a rebuilt base image, all three passes:

| pass | command | cases | passed | failed | skipped |
| --- | --- | --- | --- | --- | --- |
| local | `run.py --local` | 53 | 29 | 0 | 24 |
| remote | `run.py --remote panda@den-b` | 53 | 46 | 0 | 7 |
| restart | `run.py --remote panda@den-b --restart` | 53 | 53 | 0 | 0 |

The pair was thrown away and rebuilt (`clones`, `start all`, binaries installed into
`/usr/bin`), and the trust between the machines was wiped on purpose before the run
(`~/.ssh/known_hosts`, `~/.config/den/hosts.toml`, and both ssh host keys), so nothing
carried over from the earlier passes.

Earlier in the same session, on the older pair, the remote pass ran twice: the first
time WIN-03 failed with `local: ghostty is not running and did not start` (the anchor
window was gone and re-spawning ghostty through niri did not come back in 20 s);
`--only WIN-02,WIN-03` passes in 7.6 s and the second pass was green. That is an
environment flake, not a case defect.

The remaining 24 skips of the local pass are 22 mode skips (the case needs the second
machine or the restart pass) and 2 gap skips (ERR-01 could not create two projects
named `proj`, KI-06/ROB-01 needs the RMT-07 takeover).

## Findings

### S2 CLP-02 and CLP-04: an image copied on den-b does not reach den-a (KI-09, still open)

Command: both cases call `run.remote_clip_put(image)` and then poll
`wl-paste --list-types` on den-a.
Observed: after 3 copies this clipboard offers `text/plain` only, never `image/png`;
CLP-04 additionally fails one handover leg.
Expected: `image/png` on this screen's clipboard.
Cause, found by hand on the VM pair: two defects in the bridge.

| defect | effect | fix |
| --- | --- | --- |
| the fingerprint of the last image was remembered without expiry | copying the very same picture again was dropped silently, so the other clip stayed empty until dend restarted | commit `remember a clipboard echo for a moment, not forever`: the record now only covers the moment a local watcher needs to read its own write back |
| a route was in memory only | after the host's dend restarted, a client that kept its tab open had no route any more, and every image went nowhere | commit `keep the routes of tabs still attached across a restart`: routes are written next to the socket and read back at start, keeping only those whose socket answers |

Status: fixed. `--only CLP-02,CLP-04` passes twice in a row on the same daemons (the
case that used to fail), `--only CLP-02,CLP-03,CLP-04 --restart` passes 4 of 4, and the
same bytes put on den-b arrive on den-a after a text copy cleared that clip.

### S2 REC-05: the session does not come back to this screen

Command: `--only REC-05 --remote panda@den-b`, round 1, reproduced by hand.
Observed, `den list -j` on both guests, project `26a84197-moveprobe`:

| step | den-a | den-b |
| --- | --- | --- |
| `den open panda@den-b:<dir>` here | window_alive=True, viewed_from=None | window_alive=True, viewed_from=den-a |
| the host runs `den open .` | window_alive=False | window_alive=True, viewed_from=None |
| `den open panda@den-b:<dir>` here again, +3 s | window_alive=True | window_alive=True, viewed_from=None |
| the same at +9 s | window_alive=True | window_alive=True, viewed_from=None |

Expected: exactly one screen draws the session, and the host's row names the screen
that took it over (`viewed_from=den-a`). Instead the host keeps its window and never
reports the handover, so two screens draw the same session after the return.
Cause: `den open <host>:<path>` returned early when the host still had the session, so
the host kept its window and never set `viewed_from`. The open path and the
panel-driven path now claim the session before focusing it.
Status: fixed in `hand the project back when the host already draws it`; `--only REC-05 --remote` passes 3 of 3 rounds twice.

### WIN-06 is green after the case was corrected, not a den defect

First run: `the reopened window shows a plain title` failed with
`den:e81459de311490628f64fd274983d698 N  a`.
A hand reproduction of the same steps reads `N  editor` from the first 0.5 s on, so the
token exists only during the visibility lag: the case waited for the title to *change*
and then read it once, which caught the surface before `den gate` printed the clean
title. The case now waits for the plain title and asserts it; `--only WIN-06 --remote`
passes in 4.3 s. No defect in den.

### S3 RMT-02: a client socket stays behind without a listener

Command: `--only RMT-02 --remote panda@den-b`.
Observed: `/run/user/1000/den-client-<id>.sock` remains on den-a after the ssh session
ended, and nothing listens on it.
Expected: the socket is removed when its session goes away (`deaf_sockets` is empty).
Cause: only `client-*.sock` was swept, never `den-client-*.sock` (host side) or
`clip-*.sock` (client side), and a viewer's route file stayed when its socket answered
nothing. 213 such files had piled up on one test machine.
Status: fixed in `sweep the sockets a tab's ssh left behind`, both machines go from 40 stale sockets to 0 on a restart.

## Harness defects found and fixed during this run

These were the reason the earlier pass produced walls of identical failures; each one
is fixed in `scripts/den_test/`:

| defect | effect | fix |
| --- | --- | --- |
| ghostty quits with its last window | every `den open` after the first cases failed, since cleanup closed all windows | the pass keeps one anchor window; its id joins the baseline so cleanup leaves it alone (`ensure_anchor`) |
| `SES-04` ran `zmx run -d '<cmd>'` | zmx 1.0.2 reads `-d` as the session name: a session called `-d` was left behind and the check passed for the wrong reason | `zmx run <name> den gate -- <cmd>`, wait for the marker in `zmx history`, then kill the session |
| `CLP-01` captured `wl-copy`'s stdout | wl-copy forks a selection owner that keeps the pipe open, so the case hung forever without a timeout | `wl-copy <text> >/dev/null 2>&1` |
| `EVT-01` piped `den events` into `head` | the producer keeps streaming after the reader is gone, so the case hung (see the note below) | `stream_head` waits for the expected lines and stops the producer by pid |
| `RMT-09` ran an interactive `den remote-attach` in the foreground | the attach never returns by design, so the case hung | `spawn_detached` plus a wait for the listing, then `stop_detached` |
| no cleanup of the other PC | RMT-01 and RMT-07 were reported dirty for sessions they created on den-b | `kill_started()` and a host baseline in `clean()` |
| a failed case reported its residue twice | one defect produced a second `left the machine dirty` line | residue is only reported when the case otherwise passed |

### S3 note: `den events` keeps streaming after its reader is gone

`den events` is a live stream: a closed reader is noticed only by the next write, which
the existing check turns into a quiet exit. When the reader closes exactly at the end of
the buffer no further write happens, so the process waits for the next event. Noticing
it while idle needs `poll` on stdout, and the workspace forbids `unsafe`
(`unsafe_code = "forbid"`), so a fix would mean a new dependency in a CLI that has four.
Left as is: the harness reads a bounded number of lines and stops the producer, and a
pipeline can be bounded with `timeout`.

## Environment defects found and fixed

`scripts/vm-den-test.sh` created `/home/panda` and `/home/panda/.config` as root while
provisioning (`install -d ... /home/panda/.config/niri` creates missing parents as
root). `sync` then failed with `mkdir: cannot create directory '/home/panda/den':
Permission denied`. Fixed in `provision_script` and in the cloud-init `runcmd`, so the
next base image and every clone carries the right ownership.

### A fresh pair had no trust, and nothing said so

Every `--remote` case failed on a fresh clone with `no project`, `no name`, `the other
PC has this host registered: no hosts.toml`, and `kex_exchange_identification: read:
Connection reset by peer`. Measured: a clone regenerates its ssh host key at first
boot, so the base image cannot carry `known_hosts` or `hosts.toml`, and the run
started with neither. Fixed with the boot pairing in the harness change:
`/usr/local/bin/den-vm-pair` runs from niri
right after `den daemon`, waits for the peer, drops the entry of an older key and runs
`den host add` with the scanned fingerprint; `scripts/vm-den-test.sh pair` does the
same for a running pair. Verified by wiping both host keys and all trust, rebooting,
and finding both machines paired and `ssh` working in both directions with no manual
step.

### A burst of surfaces wedges ghostty, not the compositor

ROB-02 opens up to sixty viewer windows. Afterwards `niri msg action close-window
--id N` answered with success and nothing closed, and `den open` failed with
`ghostty timed out after 20s`. `pkill -x ghostty` plus a fresh spawn cleared it, so
the compositor and den were fine. The harness now notices that its closes did not
take effect and restarts ghostty (`restart_terminal` in `common.py`), which is what
made ROB-02 and the cases after it green.

### The clipboard watcher sweep is hardening, not a fix for a leak

`crates/daemon/src/clipboard.rs` no longer treats only a pid-1 parent as an orphan.
Measured on the pair: with dend started by niri the watcher is re-parented to pid 1,
which the old check already swept; with dend started by `den.service` systemd kills
the whole cgroup when the unit stops, so no watcher is left at all. No reproducible
leak in either shipped configuration, so the change is defensive. It now reads a
given `/proc` root, and five tests (`clipboard::tests`) pin the decision: kept for a
live daemon, swept for the user manager, for init, and for an unreadable parent.
Committed as `sweep the watchers a dead daemon left behind`; drop it if defensive code is not
wanted.

## Still open in the harness

- ROB-02 leaves its viewer windows behind (one run left about sixty). Not yet cleaned up,
  and those windows then appear in later cases' evidence as "tabs that never drew".
- RMT-07 was re-run after the `kill_started()` fix and passes in 11.2 s
  (`run.py --remote panda@den-b --only RMT-07`). ROB-02 still needs the same treatment.
- the dirty check settled after 5 s, but a session killed on the other PC leaves this
  listing only when its host table is polled again (5 s plus up to 1.5 s of jitter), so a
  clean case could be reported as dirty. Fixed in the runner.
- WIN-03 failed once in a full pass because the anchor ghostty was gone and did not come
  back; the case passes on its own. Left as an environment flake to watch.

## Manual residue

None. All 53 cases of DEN-STD-001 run from `scripts/den_test/run.py`; what stays with
a person is a keyboard prompt on an unregistered pair and the judgement call when a
case fails, both listed in DEN-STP-001 5.5.
