# Software Test Report - den

Document ID: DEN-STR-001
Version: 3.0
Date: 2026-12-22
Applies to: den 0.10.8 candidate on `fix/85-remote-attach-recovery` at `2a63f46`
Companions: DEN-STP-001 version 2.0 and DEN-STD-001 version 3.0

## 1. Test item identification

The product candidate is commit `2a63f46` (`test: model den argv0 in wrapper
fixtures (#85)`), including the #85 recovery changes, the 0.10.8 version bump,
and the expanded STD/STP harness. The only uncommitted file during the final
lanes was this report; it is documentation, not product code. The short
candidate label below is the dend SHA-256 prefix, not a commit ID.

| artifact | SHA-256 |
| --- | --- |
| `den` | `b76025191e344f0f9a56be28ad65227aad807026a8c0a67b0814fb4b02a69e54` |
| `dend` | `a26b9ae43abc4f22239192640297af5ab4ddadc19cc373ca57a420c818cd12b9` |
| `zmx` | `00d12fdda6eff5874687f25c349c5d424f21138002ceaf5bf7018371b50840db` |

The deterministic gate ran inside den-a, with an independent build inside
den-c. The exact chain is preserved in `gate-command.txt`:

`cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked && cargo build --release --locked --workspace && target/release/den --version && sha256sum target/release/den target/release/dend /usr/bin/zmx`

Both gate processes exited 0: den-a
`process-48cc719219e1-465d905ae43c128c1de92326` and den-c
`process-48cc719219e1-8a9d7b57abe4d0ad04fc9a14`. The final result was 21
test-result suites, 794 passed, 0 failed, and 3 ignored. `gate.log`,
`gate-summary.txt`, `build-den-c.log`, and `artifacts.txt` preserve the output
and hashes. Den-b received the verified den-a artifacts rather than running a
second build.

The first gate attempt is retained, not hidden. `gate-attempt-1/` records exit
101 with 665 passed, 4 failed, and 3 ignored in the daemon suite. The four
failures were caused by the FakeWrapper argv0 fixture not modeling the production
executable check. Commit `2a63f46` corrected that fixture; the independent
den-c build still produced the expected dend hash, and attempt 2 above is the
final green gate.

Test systems:

- den-a, qemu/niri/ghostty, ssh `127.0.0.1:2222`: local visual, local headless,
  focused #85, and parallel lanes.
- den-b, qemu/niri/ghostty, ssh `127.0.0.1:2223`: remote and restart peer.
- den-c, qemu server with systemd --user and no compositor, ssh
  `127.0.0.1:2224`: bare-server provisioning, drift, sparse-PATH, and
  third-machine cases. This is a VM server role, not a claim of physical
  bare-metal coverage.
- den-c-docker, disposable Arch container inside den-c: manual dend, no
  systemd manager, no compositor, and controlled fzf/Neovim absence. Container
  diagnostics and installation went through den-c on port 2224 with
  `sudo docker exec/cp`; the workstation did not access the container's Docker
  daemon or connect directly to port 2225. The runner's `den-c-docker` SSH alias
  uses its ProxyJump configuration for the remote test role.

The container ID throughout installation and the final container lanes was
`502e7a9df9a7504396acb355a8dedaeeaf8da9596decf44b8d7c7a22acfdac9d`.
`install-container.log` records the manual daemon transition to container PID
79011 (host PID 270122), the unchanged ID, and the candidate hashes. Builds and
tests ran only inside the VMs or this container, never in the workstation
workspace.

On the workstation, `qemu-placement.txt` records den-a and den-b on niri
workspace 3 on the right `HDMI-A-1` output; den-c is headless. This is a
placement check, not an additional test case.

The harness is `scripts/den_test/run.py` with the final `policy.py`, case
modules, and 18 policy regression tests. Raw final evidence is under
`/home/panda/.cache/den-prefix/evidence/0.10.8/final-a26b9ae4/`. Older
evidence roots are historical and are not mixed into these counts.

`identity-gate-2/` contains the 201-tracked-file manifest and zero-byte diffs
for host, den-a, den-b, den-c, and the container immediately before the green
gate. After this report is synced to every target, `identity-final/` records the
same final 201-file comparison for the exact report bytes; that integrity check
does not add a test result.

## 2. Scope and test inventory

DEN-STD-001 version 3.0 defines 78 workflow cases, and `run.py` invokes all 78;
no case is manual-only. The inventory covers local and remote sessions, tabs,
workspaces, windows, clipboard, configuration, hosts, mounts, ssh modes,
routing, pickers, restart and recovery, error paths, robustness, packaging,
doctor, and Docker roles. New or strengthened cases include:

- PRJ-04 and PRJ-05 for picker behavior without fzf and detached headless
  workspaces.
- TOOL-03 and TOOL-04 for detached tabs and derived tool presence.
- RMT-08, RMT-10, RMT-11, RMT-17, and RMT-18 for exact routed-window reuse,
  lost routes, no-compositor hosts, restart-safe attach reuse, and port
  forwarding.
- REC-01 through REC-07 for restart, restore, stale sockets, moves, re-binding,
  and a third headless machine.
- ERR-07 and EDT-02 for a dead registered host and editor behavior without
  Neovim.
- DOCKER-01 and DOCKER-02 for the container smoke role and no-systemd or
  missing-optional-tool behavior.

The environment matrix includes niri visual sessions, local and remote systemd
roles, a headless systemd VM, a no-systemd container, tools present and absent,
a sparse ssh PATH, daemon restart, killed ssh/wrappers/sessions, dead hosts,
malformed requests, version skew, and request-budget exhaustion. Physical bare
metal, non-niri compositors, non-Ghostty terminals, and aarch64 execution are
explicitly outside this run.

The parallel strategy is deliberately narrower than the full visual matrix.
`policy.py` marks only 29 explicitly parallel-safe headless cases. Each worker
receives a private HOME, runtime directory, config, state, zmx directory, work
directory, daemon, and ssh configuration. Unknown cases default to visual and
serial. The 18 policy tests cover worker ownership, fresh results, exit
propagation, short socket paths, explicit ssh config, visual serial fallback,
restart behavior, host-entry parsing, and budget deadlines. Headless cases use
exit codes, JSON, zmx, sockets, files, and process observations; they do not
take screenshots.

## 3. Final results

All final lanes below have zero FAIL results. Mode skips select the lane that
can execute a case; they are not failures. The two remaining gap skips are
described in section 6. Wall time is the runner or driver marker in
`lane-process-summary.txt` and the lane `process-result.txt` files. Step-0 sum
is the sum of the per-case `seconds` values in `results.ndjson`; it is not a
second wall-clock measurement.

| lane | cases | PASS | FAIL | SKIP | wall | step-0 sum | evidence |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| Rust workspace gate | 794 tests in 21 suites | 794 | 0 | 3 ignored | see `gate.log` | n/a | `gate-summary.txt` |
| den-a policy regressions | 18 | 18 | 0 | 0 | 0.010 s | n/a | `dena-parallel/den-a26-policy-den-a.log` |
| container policy regressions | 18 | 18 | 0 | 0 | 0.009 s | n/a | `container-lanes/den-a26-policy.log` |
| focused RMT-17 restart | 1 | 1 | 0 | 0 | 25 s | 24.4 s | `focused-rmt17/` |
| focused CFG-02/RMT-08/PNL-01/ROB-02 | 4 | 4 | 0 | 0 | 158 s | 157.3 s | `focused/` |
| full local | 78 | 34 | 0 | 44 | 260 s | 260.0 s | `full-local/` |
| full remote den-a -> den-b | 78 | 54 | 0 | 24 | 679 s | 678.0 s | `full-remote/` |
| full remote with `--restart` | 78 | 63 | 0 | 15 | 716 s | 715.1 s | `full-restart/` |
| den-a parallel, jobs 4 | 29 | 28 | 0 | 1 | 20 s | 69.8 s | `dena-parallel/` |
| container parallel, jobs 4 | 29 | 28 | 0 | 1 | 20 s | 69.2 s | `container-lanes/den-a26-parallel/` |
| container isolated, jobs 1 | 29 | 28 | 0 | 1 | 69 s | 68.6 s | `container-lanes/den-a26-isolated/` |
| container roles | 5 | 5 | 0 | 0 | 22 s | 21.2 s | `container-lanes/den-a26-container-roles/` |
| den-c headless/systemd and REC-07 | 6 | 6 | 0 | 0 | 58 s | 57.8 s | `denc/` |
| visual container RMT-15 | 1 | 1 | 0 | 0 | 18 s | 16.9 s | `container-rmt15/` |

The focused restart lane passed all nine RMT-17 checks, including exact window
and wrapper reuse before and after a real daemon restart. The four-case focused
lane passed CFG-02 (23.6 s), RMT-08 (34.3 s), PNL-01 (23.3 s), and ROB-02
(76.1 s). ROB-02 recorded budget refusals, no additional window or attach
wrapper on repeated opens, and a healthy daemon after the burst.

The #85 container cutover is covered in several complementary lanes:

- RMT-01, RMT-04, RMT-11, DOCKER-01, and DOCKER-02 pass in the five-case
  container role lane.
- RMT-03 passes in both 29-case container lanes, parallel and isolated.
- RMT-15 passes in the visual den-a -> den-c-docker lane with all ten label and
  charset assertions.
- The container has no systemd manager or compositor; DOCKER-02 proves manual
  daemon operation, detached workspaces, actionable missing-fzf and
  missing-Neovim errors, and restoration of both tools.

The dedicated den-c lane passed RMT-11, RMT-12, RMT-13, RMT-14, RMT-16, and
REC-07. Thus the full-lane mode skips for bare-server add/remove, missing den,
drift/update, sparse-PATH attach, no-compositor behavior, and the third-machine
move are executed rather than merely reported as skipped.

The restart lane proved real daemon transitions, not just a CLI restart.
`full-restart/identity-before.txt` and `identity-after.txt` record den-a MainPID
`552713 -> 591586` and den-b MainPID `234438 -> 254231`, with one daemon per VM
before and after. Running `/proc/<pid>/exe` and installed den/dend hashes match
the candidate. The identity readback timestamp is not used as a timing
measurement; the 716 s runner wall marker is authoritative for lane duration.

The parallel measurements show the intended effect and the isolation control:
29 cases took 20 s wall with jobs 4 while their step-0 sum was about 69 s on
both den-a and the container. The isolated container run took 69 s wall with a
68.6 s step-0 sum. All three parallel/isolated selections produced the same
28 PASS, 0 FAIL, 1 SKIP result; the SKIP is the documented ERR-02 gap, not a
parallel worker failure.

## 4. Findings and resolutions

1. **#85 duplicate remote windows and tabs - fixed and regressed.** The
   candidate records the owning local screen and terminal class, reserves a
   spawn before launch, presents an existing registration instead of fanning
   out, and refuses unknown or ambiguous duplicate owners. Stale
   `remote-tab-gone` notices must match the live PID/process-start registration.
   Exact-ID RMT-08, RMT-17, PNL-01, PNL-02, and ROB-02 checks pass in the
   focused, full-remote, and full-restart lanes. The inspected frames show one
   reused remote window where reuse is required, not a second window per tab.

2. **Restart, orphan, no-screen, and scanner behavior - fixed and covered.**
   The recovery protocol carries `DEN_REMOTE_HOST` and `DEN_REMOTE_SESSION` so
   a surviving marked ssh can be found after its parent CLI exits. Recovery
   accepts the actual attach executable and marked ssh processes, excludes the
   calling PID, and does not adopt a command parent merely because its argv
   ends with the same command. Wrapper scans are session-specific, and
   headless focus/attach/restore refuses without changing detached sessions.
   RMT-10, RMT-11, RMT-17, REC-04, and the container DOCKER-02 checks pass;
   REC-04 verifies listeners before and after restart.

3. **Command-parent recovery and CFG-02 - fixed and strengthened.** Commit
   `922df5f` narrows wrapper recovery so a `timeout` or other parent is not
   mistaken for the attach wrapper. CFG-02 now closes the initial screen without
   killing the host session, runs bounded PTY attach probes, checks the OSC 11
   tint and its removal, and waits for wrapper drainage after both probes. The
   preflight lanes and the final focused/full lanes pass all nine CFG-02 checks.
   Its final empty-desktop frames are expected after the intentional screen
   close; the tint, timeout exit 124, host survival, and wrapper cleanup are
   NDJSON assertions, not claims inferred from blank pixels.

4. **The first green-looking gate was not accepted without triage.** The
   preserved attempt-1 exit 101 and four FakeWrapper argv0 failures led to the
   fixture correction in `2a63f46`, followed by the independent build and the
   794-pass attempt-2 gate. The failed attempt remains in `gate-attempt-1/` as
   history and is not counted as a final product failure.

5. **Headless and container lifecycle differences are explicit.** Detached
   open/tab creates sessions without claiming a live window; focus, attach, and
   restore refuse with the no-screen error while preserving those sessions;
   kill cleans them up. RMT-11 passes on both den-c and the container. RMT-12,
   RMT-13, RMT-14, and RMT-16 pass on the bare VM, and DOCKER-01/DOCKER-02 pass
   without systemd or optional tools. This covers the reported environment
   classes instead of assuming that a visual VM result proves them.

6. **Parallel execution is isolated and measured.** The 18 policy tests pass on
   den-a and in the container. Private worker state prevents cross-test daemon,
   config, zmx, and result reuse; visual cases remain serial. The parallel and
   isolated container results agree, and the explicit PNG counts are zero for
   every headless lane. No visual screenshot was used as evidence for a
   headless command.

7. **Visual review distinguished intended multi-window cases from regressions.**
   RMT-05 intentionally has separate mount-mode and ssh-mode intermediate
   windows with the same marker; NDJSON verifies final single-mode cleanup.
   RMT-15 intentionally has a remote mount workspace and a local scratch
   workspace, with the hostile tab in the latter. REC-07 intentionally shows
   the anchor plus one third-machine workspace during the move. None of these
   is counted as the reported three-copies-of-one-tab defect.

## 5. Screenshot and headless evidence

Screenshots were produced only for visual behavior. Every final visual lane has
an inspection record beside its PNGs, OCR text, NDJSON, and draft report. The
full-restart audit read all six contact sheets covering 66 distinct hashes and
the full-size final frame of each of its 34 visual PASS cases. The focused,
local, remote, REC-07, and container RMT-15 inspections are separately
preserved.

| evidence set | PNGs | distinct SHA-256 | inspection |
| --- | ---: | ---: | --- |
| focused RMT-17 | 10 | 2 | `focused-rmt17/visual-inspection.md` |
| focused four cases | 37 | 13 | `focused/visual-inspection.md` |
| full local | 101 | 29 | `full-local/visual-inspection.md` |
| full remote | 218 | 62 | `full-remote/visual-inspection.md` |
| full restart | 252 | 66 | `full-restart/visual-inspection.md` |
| den-c lane | 8 | 3 | `denc/visual-inspection.md` |
| container RMT-15 | 11 | 7 | `container-rmt15/visual-inspection.md` |
| den-a parallel | 0 | 0 | `dena-parallel/headless-pngs.txt` |
| container parallel/isolated/roles | 0 | 0 | `container-lanes/headless-pngs.txt` |

REC-07's eight frames show only the anchor during headless setup, exactly one
additional third-machine Neovim window during the move, and the anchor again
after cleanup. Container RMT-15's 11 frames show the intended remote mount and
local scratch workspaces and the two intended scratch tabs; all seven distinct
images were inspected. No final visual audit found an unexpected duplicate
window, duplicate tab, or error screen.

Headless evidence is intentionally different: command exit codes, JSON replies,
zmx listings and labels, socket listeners, files, process IDs, and daemon
identity are the assertions. The zero-PNG files are explicit counts, not an
assumption based on missing images.

## 6. Remaining gaps and limitations

- **ERR-02 is partially executed.** The dead-host add/open checks pass with the
  documented exit 2 and no hosts.toml write, but the claim-refusal/taken-over
  half remains a gap SKIP because it needs the move of RMT-07 and the viewer of
  REC-02. This is the one SKIP in each 29-case parallel selection and is not
  claimed as a pass.
- **PKG-03 is a case-level gap SKIP.** Both `packaging/aur/PKGBUILD` and
  `packaging/aur-bin/PKGBUILD` still declare pkgver 0.10.2 while the candidate
  is 0.10.8. The six other recorded checks pass: copied files, the unit, the
  release workflow, both architecture checksum fields, and the stored v0.10.2
  asset checksum comparisons. The two AUR version checks do not pass. This does
  not verify v0.10.8 published assets. No AUR metadata or publishing mutation
  was performed during the test lanes.
- **PKG-02 is a daemon-restart proof, not a package-manager upgrade.** The VMs
  receive copied verified binaries. ERR-04's previous-CLI half passes in the VM
  lanes but is a mode SKIP in the container, which keeps no previous CLI aside.
  A real AUR/package upgrade and v0.10.8 published-checksum verification are
  not claimed here.
- **Pre-0.10.8 orphan recovery remains limited.** Attaches created before
  0.10.8 lack the remote environment markers. If their parent CLI crashes and
  leaves ssh behind, a restarted daemon cannot find that orphan. Attaches
  created by 0.10.8 and later carry the markers; this report does not claim
  recovery for the older form.
- **KI-01 remains a documented wording/behavior deviation.** WIN-05 passes its
  assertions: no-active-output focus exits 1 with `focus-unverified`, and focus
  succeeds when the output returns. The standard still records the cause-guessing
  message as KI-01; the pass is not a claim that this wording issue is solved.
- **Platform limits are explicit.** No physical bare-metal host, non-niri
  compositor, non-Ghostty terminal, aarch64 runtime, GPU-specific behavior, or
  destructive workstation test is claimed. The bare-server role is a qemu VM,
  and the no-systemd role is a container inside that VM.

## 7. Conclusion

The final candidate passes the requested #85 duplicate-window/tab and recovery
regressions in local, remote, restart, headless VM, and container roles. The
expanded 78-case STD/STP inventory, isolated parallel strategy, policy tests,
visual inspections, and headless evidence are preserved under
`final-a26b9ae4/`, with zero FAIL in every final lane. The remaining ERR-02,
PKG-03, pre-0.10.8 orphan, KI-01, packaging, and platform limits above are
explicit; the zero-failure totals do not turn unexecuted halves or excluded
platforms into tested behavior.

This report records the pre-publication candidate evidence. GitHub release
assets, checksums, and Arch repository publication are separate post-tag release
checks and are not inferred from these local lanes.
