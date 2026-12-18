# den software test report 0.9.0

Date: 2026-12-18
Guests: den-a (ssh 127.0.0.1:2222), den-b (ssh 127.0.0.1:2223), den-c (ssh 127.0.0.1:2224,
the bare server: no compositor, no ghostty, no den until a case installs it).
Image: fresh clones of the pair and the bare machine (`scripts/vm-den-test.sh stop all`,
`clones`, `start all`); no snapshot restore. Pairing was re-established by the start.
Build under test: commit `bfbe01d`, working tree binaries `target/release/den`
(sha256 c482d524cde9ae6e1a7f3cd0121054ca455203df5766ca880d9f54981e71397d) and
`target/release/dend` (sha256 3e71468044c855ab44d6d0a2b83d1e6c554f0ce7561c582bd665e462a530ff80),
version 0.9.0, installed as `/usr/bin/den` and `/usr/bin/dend` on den-a and den-b with
the daemon restarted after the install. No package was used. The commits after it
(`475918a`, the report you are reading, and the two release-workflow fixes `8786c98`
and `b532e8d` that the tag `v0.9.0` points at) change the harness, docs and CI only;
the sha256 of both release binaries is identical to the build under test.
Harness: `scripts/den_test/run.py` (Python), run inside den-a's niri session through
`scripts/vm-den-test.sh exec a`.
Reviewer: run driven by Mistral Vibe at the maintainer's request.

## Why this run exists

0.9.0 carries the journal work of this cycle: #22 (one local journal as the source of
truth for sessions, routes and hosts, six slices), #23 (session identity out of zmx
labels and window titles, three slices), #28 (the vocabulary freeze), #37 (four new
DEN-STD-001 cases for the #22/#23 scenarios, plus RMT-15 and WIN-06 in the #38
follow-up), #38 (the remote-open race safety nets d01921c had removed, restored with
the journal architecture kept), #50 (the host status probe), the #45 security items
(host-supplied values kept out of local argv, socket budgets, notify-send hardening,
checksum pinning, the clipboard bridge opt-in), the typed-journal refactor slices and
the daemon file splits of the #48 scope, and the RMT-05 screen-owner race fix. The run
is the gate for the release.

## Passes

| pass | command | cases | passed | failed | skipped | run id |
| --- | --- | --- | --- | --- | --- | --- |
| local | `run.py --local` | 60 | 31 | 0 | 29 | 20261218T202353 |
| remote | `run.py --remote panda@den-b --headless panda@den-c` | 60 | 52 | 0 | 8 | 20261218T200047 |
| restart | `run.py --remote panda@den-b --headless panda@den-c --restart` | 60 | 60 | 0 | 0 | 20261218T201214 |

The three passes together run every case at least once, which is what DEN-STD-001 5.2
expects of a green release. The 29 skips of the local pass are mode skips (the cases
that need `--remote`, `--restart`, `--headless` or a second machine plus `wl-clipboard`,
`socat`; PKG-03 skips its published-artefact step by design, the release job compares
the tarball checksums). The 8 skips of the remote pass are the `--restart` cases, the
`socat` ones and that same PKG-03 step. The restart pass skips no case; its
check-level gaps are the documented KI-01, KI-06 and KI-07.

Before the gate, RMT-05 was run eight times in a row on this pair (all PASS) to prove
the two fixes below hold, not just once.

## Findings

The passes before this gate run found the defects below; all are fixed in the build
under test or in the harness, and the cases that caught them are green in all three
passes above.

### RMT-05: the reopen raced the dying screen owner

`den open --reopen` killed the project sessions, the owner ghostty process exited
asynchronously, and the relaunch probed the D-Bus name while the dying owner still
held it, so no fresh owner was started and the handoff failed with ServiceUnknown
(the name was not provided by any .service file). Introduced by the per-workspace
ghostty classes of 2453dca; RMT-05 had never been remote-lane-tested after it.
Status: fixed in `bfbe01d` (launch_owned_screen waits for the name to free, bounded,
and retries the launch once); RMT-05 is green in the remote and restart passes and in
eight consecutive isolated runs.

### RMT-05 failed intermittently on a leftover session

About one run in four left the machine dirty: the reopen answers before its host leg
has created the session on the host (measured: command back after 0.26 s, the session
listed on the host 1-2 s later, created by the window's ssh leg running `den open .`
there). The case slept a fixed 2 s and then killed blind; the kills raced the
in-flight leg and missed the fresh session (name-based kills against tables that lag
one poll interval). Status: the case now waits, bounded, for the mode rows to clear
and the host row to come back, and repeats the teardown kills until both listings are
clean (`475918a`); eight consecutive isolated runs and both full lanes green. The
product behavior itself (open answers before the host session exists, so a kill
issued right after can miss it) is unchanged and filed as #53.

### CLP cases assumed the clipboard bridge was on

#45 made the bridge opt-in (`remote.clipboard`, default false) but never updated the
cases, so CLP-02/03/04 failed against the new default. Status: fixed in `466f1f5`
(the cases opt in through a context manager that writes the config on both machines
and restores it afterwards); CLP is green in all three passes.

### #38: the remote-open race safety nets were missing

Fixed before this gate in `2b5a61d` (settle_local waits for the local listing to
agree, attach_session re-fetches on a Project-target miss) with the follow-ups
`31c7736` and `f3bd61d` (window_alive binding, RMT-15, WIN-06, the host status probe
of #50). This gate is the verification: the remote and restart passes run the routed
open cases end to end and are green.

### The first v0.9.0 release runs failed in the workflow, not in the build

The first tag run failed after the assets were published: the attestation step added
in `ab5d304` cannot work on a user-owned private repository (GitHub refuses
attestations there), and it skipped the arch job behind it. The second run got past
that (the step is now gated on the repository being public, `8786c98`) and failed in
the arch job: `ab5d304` had also moved the arch repo token from the clone URL into an
`Authorization: Bearer` extraheader, and github.com's git over HTTPS does not accept
bearer tokens, so the clone got a 401 (reproduced locally: bearer fails with "could
not read Username", basic with x-access-token succeeds). Status: fixed in `b532e8d`
(basic auth extraheader, token still out of the clone URL); the third run is green on
every job, checks, both builds, the GitHub release and the arch packages, and
pandalec/arch-repo carries the `den v0.9.0` packages.

## Known deviations

KI-01, KI-06 and KI-07 of DEN-STD-001 5.2 behaved as documented; the check-level skips
that record them appear in the passes above. No new deviation was found.

## Still open

- #53: open/reopen answer before the host leg created the session; a kill issued
  right after the open can miss the fresh session. Filed with the measured evidence.
- #39: WIN-03 is green in all three passes; the open question it carries (should
  `den open` say "opened" for an instantly-dying session) is a maintainer judgment.
- #40: the harness reliability list; the settle window now covers the host poll
  interval plus jitter and this gate ran green three lanes, but the anchor and
  ensure_anchor items are not individually re-verified here.
- ROB-02 can leave viewer windows behind on den-a; no session was left on either
  machine after the restart pass.

## Manual residue

Checked by hand after the three passes: den-a and den-b list no session, den-b has no
zmx session, den-a's `hosts.toml` lists only `panda@den-b`, and no case failed its
cleanliness check. den-c was cloned bare before this run and is left as the RMT cases
leave it (den installed by the provisioning cases).
