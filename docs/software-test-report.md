# den software test report 0.9.1

Date: 2026-12-18
Guests: den-a (ssh 127.0.0.1:2222), den-b (ssh 127.0.0.1:2223), den-c (ssh 127.0.0.1:2224,
the bare server: no compositor, no ghostty, no den until a case installs it). Same VM
pair as the 0.9.0 gate; no re-clone. The release binaries were redeployed over the
0.9.0 ones and both daemons restarted; the systemd units on all three guests were
patched by hand with exactly the content of commit `b7ddd45` (KillMode=process, see
the findings) because the VM image bakes the old unit.
Build under test: commit `3509066`, working tree binaries `target/release/den`
(sha256 f8402d7d71ad02fc5ebc8a0a2bbf5c1ea76de61d208b6ec3fec8c71afba064ce) and
`target/release/dend` (sha256 e268330f0e95073e563039cd3cc84ce9855f6f11e430b1b30f642da8c82b2663),
version 0.9.1, installed as `/usr/bin/den` and `/usr/bin/dend` on den-a and den-b
(sha256 verified on both guests after the install) and as `~/.local/bin/den` on den-c
by the provisioning cases. The commits after the binary build (`b7ddd45` unit files,
`3509066` harness) change no Rust source, so the shipped binaries are byte-identical
to the build under test.
Harness: `scripts/den_test/run.py` (Python), run inside den-a's niri session through
`scripts/vm-den-test.sh exec a`.
Reviewer: run driven by Mistral Vibe at the maintainer's request.

## Why this run exists

0.9.1 is the bug/stability release of this cycle: #43 (run.py exits non-zero when a
case failed), #41 (AUR sha256sums refreshed from the real v0.9.0 release, plus
scripts/check-aur-sums.sh and a CI job that compares them against the published
release), #53 (open/reopen answer only once the workspace has a listed session,
bounded), #54 (attach resolved zmx with no ~/.local/bin fallback - a live user report
on a fresh root@jdownloader add), #55 (the shipped systemd units lacked
KillMode=process, so `systemctl restart den` killed every window den drew - found via
this gate), and the harness reliability fixes: RMT-09 de-vacuuming, the new RMT-16
(attach finds the tools outside the ssh PATH) and RMT-17 (ssh reuses the current
window), and STA-02 checking the tab command's exit code. The run is the gate for the
release.

## Passes

| pass | command | cases | passed | failed | skipped | run id |
| --- | --- | --- | --- | --- | --- | --- |
| local | `run.py --local` | 62 | 31 | 0 | 31 | 20261218T225820 |
| remote | `run.py --remote panda@den-b --headless panda@den-c` | 62 | 54 | 0 | 8 | 20261218T230316 |
| restart | `run.py --remote panda@den-b --headless panda@den-c --restart` | 62 | 62 | 0 | 0 | 20261218T231426 |

The three passes together run every case at least once, which is what DEN-STD-001 5.2
expects of a green release. The skips are the same mode skips as in 0.9.0 (local:
cases needing a second machine, `--restart`, `--headless` or extra tools; remote: the
`--restart` cases, the `socat` ones and PKG-03's published-artefact step; restart:
none). The restart pass ran all 62 cases green, including REC-02, the case that
failed the previous restart lane.

Earlier lanes of this same gate found the defects below; each was fixed at its root
and the final three passes above are green. Before the final gate, RMT-16 and RMT-17
were also run isolated (RMT-16 with the pre-fix binary planted on den-c as a negative
control: it fails with the exact user-reported error).

## Findings

### #54: attach failed with ENOENT on hosts whose tools live only in ~/.local/bin

A live report: `den host add root@jdownloader` succeeded ("zmx present 1.0.2", den
copied), but `den ssh root@jdownloader` -> picker -> new workspace ended with
`den: open: could not attach to ssh-newproject-1986272: No such file or directory
(os error 2)`. Root cause: a host-add copy installs den, dend and zmx into
~/.local/bin, which the non-interactive ssh PATH does not contain (verified on the
reporter's server and on den-c). The ssh command resolves den with a
`$HOME/.local/bin` fallback (REMOTE_DEN), so attach-session ran; the CLI's run_attach
then exec'd a bare `zmx` with no fallback and died with ENOENT. The landed session
command (`den gate -- <argv>`) had the same exposure through the session PATH.
Status: fixed in `9089ebe` (resolve_zmx mirrors REMOTE_ZMX and prepends the resolved
directory to the session PATH; four unit tests). New case RMT-16 pins the layout on
the bare server and walks remote-attach into the landed picker; with the pre-fix
binary planted it fails with the exact reported error, with the fix it passes in
about 6 s and the landed session's own "fzf not installed" output proves the whole
resolution chain. Green in the remote and restart passes.

### #55: `systemctl restart den` killed every window den drew

Found via the restart lane: REC-02 failed with "the naming survives a restart: 0
named" while passing 3/3 isolated. Root cause: the ghostty owner instances are
spawned with command.spawn() directly from the dend (sessions.rs launch_detached), so
they sit in the dend's cgroup, and the shipped units had no KillMode - systemd's
default control-group kill took every den window down on stop/restart while the zmx
sessions survived. Reproduced on den-a: open a workspace under the service-run dend
(owner PPID = dend pid), `systemctl --user restart den`, owner gone. In the lane the
restart killed the remote wrapper window, the attach on the host died, and
viewed_from went to 0 (den-b's journal shows the viewer route dropped exactly at the
10 s viewer grace after the restart). Status: fixed in `b7ddd45` (KillMode=process in
packaging/den.service, dist/den.service and the HOST_DEN_UNIT template); verified on
the VM that the same restart now leaves the owner alive with its window and session.
REC-02 is green in the final restart pass (12.2 s; the failing run took 39.3 s
burning its wait).

### RMT-09 was vacuous: the ssh picker flow had never been exercised

The picker runs fzf with `--with-nth 2..`, so field 1 (the full session name) is
excluded from matching - only the display name is searchable. RMT-09 filtered by the
full name, so the filter never matched, `den ssh` exited 0 silently (picker
cancelled), and the case's assertion passed spuriously on the row relayed into this
machine's listing from the host's own window. Status: fixed in `3509066` - RMT-09 now
waits until this machine's listing offers the workspace, filters by the display name,
and asserts the attach through viewed_from on the host; new case RMT-17 covers the
current-window reuse the maintainer asked about (den ssh with GHOSTTY_SURFACE_ID set
attaches through the current terminal and spawns no new window). Both green in the
remote and restart passes (RMT-09 12.0 s, RMT-17 18.6 s - real attaches, not the
silent instant exit of the vacuous version).

### STA-02 flake: the case ignored the tab command's exit code

One remote lane failed STA-02 with "the tab session is listed here" after a 20 s
wait; den-b's journal proved the tab session was never created. The case ran
`den tab relay` on the host and ignored its exit code, so a failed tab surfaced only
as a listing timeout. Status: fixed in `3509066` (the case checks the exit code);
STA-02 green in the final remote and restart passes.

### #53: open/reopen answered before the host leg created the session

Carried over from the 0.9.0 report. Status: fixed before this gate in `4ee6aee` and
`5f029fb` (bounded settle: open/reopen wait until the workspace has a listed session,
10 s production bound, zero in tests; the host leg always re-fetches the host
listing and applies it only on a match). Verified on the pair before the gate
(ssh open 1503 ms with the host listing present at return, immediate kill clean;
reopen, local open and mount open likewise) and green in all three final passes.

### Earlier lane flakes of this gate, resolved

RMT-07 failed one remote lane (viewed_from not visible within the case's 10 s wait)
and passed 3/3 isolated plus every later lane; STA-02 failed one remote lane (see
above); REC-02 failed the first restart lane (see #55). No wait was widened: each
failure was traced to its root cause (host-side attach failure, ignored exit code,
cgroup kill) instead of papering over it with longer sleeps.

## Known deviations

KI-01, KI-06 and KI-07 of DEN-STD-001 5.2 behaved as documented; the check-level skips
that record them appear in the passes above. No new deviation was found.

## Still open

- #40: harness reliability. The anchor/ensure_anchor items and the RMT-07-style
  propagation waits are not individually re-verified here; item 8 (draw path:
  ghostty +new-window D-Bus activation vs direct niri spawn) is deferred to the end
  per the maintainer.
- #56: no 3-machine move case - the harness knows only two remote roles and den-c is
  headless, so a third drawing machine needs a harness extension or a fourth VM.
- #58: the `den list` output rework (reporter design, recorded on #35) - not started.
- #35: the five naming decisions are recorded on the ticket (remote-attach becomes
  `den host attach`; MountReply keeps "path"; den list is reworked per #58; wm stays,
  ScreenInfo.workspace gets renamed; DEN_KIND flips next release) - execution is
  v0.10.0 work.
- #47, #48, #49: the performance, architecture and docs/test review leftovers -
  v0.10.0 scope.
- ROB-02 can leave viewer windows behind on den-a; no session was left on either
  machine after the restart pass.

## Manual residue

Checked by hand after the three passes: den-a and den-b list no session, den-b has no
zmx session, and no case failed its cleanliness check. den-a's `hosts.toml` lists
`panda@den-b` and `panda@den-c` (the latter added by hand during the #54
investigation; the harness restores it after every case by design). den-c is left as
the RMT cases leave it (den installed by the provisioning cases, unit patched with
the `b7ddd45` content). The manual probe workspaces on den-a/den-b were removed.
