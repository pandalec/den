# den software test report 0.10.0

Date: 2026-12-19
Guests: den-a (ssh 127.0.0.1:2222), den-b (ssh 127.0.0.1:2223), den-c (ssh 127.0.0.1:2224,
the bare server: no compositor, no ghostty, no den until a case installs it). Fresh
overlays re-cloned from the provisioned base images (`vm-den-test.sh clones all`)
because the previous overlays had accumulated state from many gate runs that caused
version-drift false positives in RMT-14. The base images date from 2026-12-17 and
ship den 0.8.0; the release binaries were installed over them before the gate.
Build under test: commit `bc92a24` (version bump to 0.10.0 on top of `93baddc`),
working tree binaries `target/release/den`
(sha256 f3627cf36b059cb6232af986a56988ba3da7f96130c259153e11aac71bdb7004) and
`target/release/dend` (sha256 d217676e3336fc33ec9ad785fc3b0a5e0c417d62ff87217e3607316aea21522f),
version 0.10.0, installed as `/usr/bin/den`, `/usr/bin/dend` and `~/.local/bin/den`,
`~/.local/bin/dend` on den-a and den-b (sha256 verified on den-a after install).
den-c is provisioned by the harness cases.
Harness: `scripts/den_test/run.py` (Python), run inside den-a's niri session through
`scripts/vm-den-test.sh exec a`.
Reviewer: run driven by Mistral Vibe at the maintainer's request.

## Why this run exists

0.10.0 is the vocabulary-freeze and architecture release of this cycle. The 40
commits since 0.9.1 cover: the #35 mass identifier rename (16 slices, project/tool
to workspace/tab), the #47 performance findings (reconciler lock scoping, zmx IPC
frame copy elimination, journal backpressure), the #48 architecture items (Daemon
field extraction in 4 steps plus Restoring guard Arc refactor, den-protocol split
into 5 crates, 24 typed Reply variants, cfg!(test) timeouts replaced by a Timeouts
struct), the #49 docs and test fixes (README trust section, protocol.md drift, VM
guard, property tests), the #56 REC-07 three-machine harness case, the #40 draw
path investigation, the ssh-newproject to ssh-newworkspace session prefix rename,
and the HOST_DEN_UNIT PATH fix. The run is the gate for the release.

## Passes

| pass | command | cases | passed | failed | skipped | run id |
| --- | --- | --- | --- | --- | --- | --- |
| local | `run.py --local` | 63 | 31 | 0 | 32 | 20261219T211115 |
| remote | `run.py --remote panda@den-b --headless panda@den-c` | 63 | 55 | 0 | 8 | 20261219T211622 |
| restart | `run.py --remote panda@den-b --headless panda@den-c --restart` | 63 | 63 | 0 | 0 | 20261219T212752 |

The three passes together run every case at least once, which is what DEN-STD-001 5.2
expects of a green release. The skips are mode skips (local: cases needing a second
machine, `--restart`, `--headless` or extra tools; remote: the `--restart` cases,
the `socat` ones and PKG-03's published-artefact step; restart: none). The restart
pass ran all 63 cases green.

The case count grew from 62 to 63 with the addition of REC-07 (three-machine session
hosting alongside a move, #56).

## Findings

### VM state management for the release gate

The previous overlays had accumulated journal and host state from many gate runs.
After the version bump to 0.10.0, RMT-14 (host status and update) failed because
the running daemon on den-a was still 0.9.1 (the systemd unit runs
`~/.local/bin/dend`, which had not been updated) while the repo binaries were
0.10.0. The host status drift check compares the remote host's version against the
local daemon's version, so the stale daemon caused a false drift report.

The fix was procedural, not a code change: re-clone fresh overlays from the
provisioned base images, install the release binaries to both `/usr/bin/` and
`~/.local/bin/`, set up the systemd user unit from `packaging/den.service`, pair the
machines (`vm-den-test.sh pair`), and run the gate. All three passes are green on
the fresh overlays.

A secondary finding: the systemd unit runs `~/.local/bin/dend`, not
`/usr/bin/dend`. Installing only to `/usr/bin/` leaves the running daemon stale.
The release process must install to both locations.

## Known deviations

None. All 63 cases pass in at least one lane.

## Still open

- #35 wire emit flip and DEN_KIND flip: blocked until every peer (all three test
  VMs and any real host) runs a build that reads the new spellings via the serde
  aliases. 0.10.0 reads both old and new spellings and emits the old ones; the
  flip is planned for 0.11.0.
- #40 draw path D-Bus activation follow-up: the investigation is posted on the
  issue; the fix approach needs a maintainer judgment call.
- #49 CI harness integration: deferred by the maintainer.

## Manual residue

The fresh overlays were set up by hand before the gate: repo sync, binary install
to `/usr/bin/` and `~/.local/bin/`, systemd user unit install from
`packaging/den.service`, `vm-den-test.sh pair` for mutual host trust, and
`/etc/hosts` entries for den-a/den-b/den-c. None of these steps are automated in
the harness; a future `vm-den-test.sh provision` command would remove the manual
work.
