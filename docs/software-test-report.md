# den software test report 0.8.1

Date: 2026-12-17
Guests: den-a (ssh 127.0.0.1:2222), den-b (ssh 127.0.0.1:2223), den-c (ssh 127.0.0.1:2224,
the bare server: no compositor, no ghostty, no den until a case installs it).
Image: the pair and the bare machine of the 0.8.0 run, stopped and started again with
`scripts/vm-den-test.sh stop all` and `start all`; no re-clone and no snapshot restore.
Build under test: commit `54e8daa`, working tree binaries `target/release/den` and
`target/release/dend`, version 0.8.1, installed as `/usr/bin/den` and `/usr/bin/dend` on
den-a and den-b with the daemon restarted after the install. No package was used. The
two commits after it (`9b7a4a8` and the report you are reading) change tests and docs
only; the sha256 of both release binaries is identical to the build under test.
Harness: `scripts/den_test/run.py` (Python), run inside den-a's niri session through
`scripts/vm-den-test.sh exec a`.
Reviewer: run driven by Mistral Vibe at the maintainer's request.

## Why this run exists

0.8.1 carries the remote-error work of this cycle: #18 (a mount label zmx refused),
#19 (ssh to a host without den), #20 (a tab that could not start), the #24 rule (report
remote failures as daemon replies, not as tab text), #26 (the handshake carries a
capability bitfield, an architecture and a protocol range), #25 (`den host status` and
`den host update`) and #27 (host binaries from pinned release artifacts). The run is the
gate for the release; the cases RMT-12, RMT-13 and RMT-14 were added or extended for it.

## Passes

| pass | command | cases | passed | failed | skipped | run id |
| --- | --- | --- | --- | --- | --- | --- |
| local | `run.py --local` | 56 | 29 | 0 | 27 | 20261217T232441 |
| remote | `run.py --remote panda@den-b --headless panda@den-c` | 56 | 49 | 0 | 7 | 20261217T232843 |
| restart | `run.py --remote panda@den-b --headless panda@den-c --restart` | 56 | 56 | 0 | 0 | 20261217T233743 |

The three passes together run every case at least once, which is what DEN-STD-001 5.2
expects of a green release. The 27 skips of the local pass are mode skips (13 need
`--remote`, 4 need `--restart`, 3 need `--headless`, the rest need a second machine plus
`wl-clipboard`, `socat` or `--restart`; PKG-03 skips its published-artefact step by
design, the release job compares the tarball checksums). The 7 skips of the remote pass
are the `--restart` cases, the `socat` ones and that same PKG-03 step. The restart pass
skips no case; its check-level gaps are the documented KI-01, KI-06 and KI-07.

## Findings

The passes before this gate run found eight defects; all are fixed in the build under
test and the cases that caught them are green in all three passes above. The first
release attempt also failed in CI, recorded at the end.

### RMT-05: `--reopen` left the mode it was leaving

`den open --reopen --mode ssh host:dir` on a project that was open as a mount answered
"already open" (or failed) and left the mount project's row in the listing, so two
modes stayed in effect. Cause: the reuse branch ran before the reopen handling, and the
host's table can still list the session that was just ended. Status: fixed in `df5a1e0`
(retire the mirror of the mode left behind), `ce58760` (end the project first) and
`8ec333c` (under `--reopen` never answer "already open"); RMT-05 is green in the remote
and restart passes.

### RMT-13 left the machine dirty

The case killed the ssh session it had opened under the wrong name (`ssh-den-c` instead
of `ssh-panda_den-c`), so the next case failed its cleanliness check. Status: fixed in
`9f1be68`; the case now kills the session by the name den gives it and closes its tabs.

### RMT-12: a bare server reported `capabilities 8`

The new RMT-12 checks read the server's `ping`: it claimed a user session but no zmx and
no tool tabs, although `host add` had installed zmx there. Cause: the capability probe
only looked on `PATH`, and a user unit's PATH does not carry `~/.local/bin`, which is
where den installs zmx. Status: fixed in `7a9649a`; the server now reports zmx and tools.

### RMT-14: `den host update` did not repair half an install

With `~/.local/bin/den` deleted by hand, `host status` showed the drift correctly but
`host update` left it missing, because the provisioning kept any host that had *either*
binary. Status: fixed in `7a9649a` (half an install is put back whole, and the replaced
binary is named in the warnings); RMT-14 is green in the remote and restart passes.

### PNL-01 failed as collateral

The routed tool case failed with `env: '/home/panda/.local/bin/den': No such file or
directory` on the screen, because the two cases above had left den-c without its den.
No code change of its own; it is green once RMT-13 and RMT-14 leave the server whole.

### `den host status` read the wrong binaries

Found by hand against den-b, before the gate run: the probe asked `~/.local/bin` directly
(a host whose den is on PATH reported the wrong version), asked `dend --version` (which
started a second daemon instead of answering), and took a shell's error prose for a
version. Status: fixed in `0d2e590` (`dend --version` exists now, the probe resolves
den, dend and zmx the way a session does, prose is not a version, and a compositor host
keeps its unit stopped on purpose without that counting as drift).

### RMT-05 failed intermittently inside a full pass

`--reopen` answered with an error and drew no window in some full passes (two of four)
while passing in isolation. The screen at the failure showed no project window at all,
so both modes had been ended and the new one never drawn. Cause: ending the project
killed a session the table still listed but that had already ended, and the refused kill
aborted the reopen. Status: fixed in `54e8daa` - a failed kill is checked against a
fresh listing, nothing left means success and something left is an error naming what
remained - with unit tests for both branches; RMT-05 is green in the remote and restart
passes above, and the case now records the reopen's own output when it fails.

### The release job failed on aarch64, and the fetch URL named the wrong repository

The first `v0.8.1` tag failed in CI: `host_status_reports_the_binary_someone_deleted_by_hand`
hard-coded `x86_64` in its canned facts, so on the aarch64 runner the arch row drifted
and the drift count was 2 instead of 1. Two provisioning tests had the same habit for
the host's `uname`. Status: fixed in `3774637` and `9b7a4a8`, the canned facts now name
the machine the test runs on. The same commit fixed the fetch URL of #27, which named
`pandale/den` while the repository is `pandalec/den`; a test now pins the URL and the
asset names against what the release job uploads (verified by downloading the v0.8.0
assets). The repository is private, so a host without credentials cannot download and
the copy fallback is what runs here; howto says so.

## Known deviations

KI-01, KI-06 and KI-07 of DEN-STD-001 5.2 behaved as documented; the check-level skips
that record them appear in the passes above. No new deviation was found.

## Still open in the harness

- ROB-02 can leave viewer windows behind on den-a; no session was left on either machine
  after the restart pass.
- The routed tool with the client's daemon stopped is still reached only from inside a
  host tab, so it stays a manual step.

## Manual residue

Checked by hand after the restart pass: den-a lists no session and `hosts.toml` lists
only `panda@den-b`, and no case failed its cleanliness check. den-c was reset to a bare
server before this run and is left as the RMT cases leave it.
