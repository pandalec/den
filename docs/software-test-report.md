# Software Test Report - den

Document ID: DEN-STR-001
Version: 4.0
Date: 2026-12-23
Applies to: den 0.10.9 on `fix/35-vocabulary-cutover`, base `eda05793fa464f6af5b5bd4a0fd1f8efeefc7de8c01d0689cf7e6c850fe8c9a5` plus the reviewed working-tree diff
Companions: DEN-STP-001 version 2.0 and DEN-STD-001 version 3.0

## 1. Test item identification

The candidate contains the #35 protocol/CLI/config/vocabulary cutover and the
bundled enabling work for open-detached, restart recovery and the expanded
STD/STP test runner. The `den list` design rework is not part of this candidate.
The base commit alone does not identify the tested bytes; the binary hashes and
the final source archive are the candidate identity.

| artifact | SHA-256 |
| --- | --- |
| `den` | `9c6b28f5addc21825fb1030808cb3b4e8b358bb7de8f56eef561e4fb67c58453` |
| `dend` | `6b40593ff29f9fe8723f38091c0b7e56bdf1ee4684dd4da350d6f6b7b9043f8b` |
| previous 0.10.8 `den` | `b76025191e344f0f9a56be28ad65227aad807026a8c0a67b0814fb4b02a69e54` |
| final local 0.10.9 Arch package | `b9a3d3e61d7636fd043ce01a285b52bdf28120c34a917fdc246a1361ae7c6b30` |
| published 0.10.8 Arch package used for comparison | `dc971faa0302d10622e965b02f8bd15550028eb5cf463c0837c10e20ad8447b6` |

The deterministic gate runs inside den-c with `cargo fmt --all -- --check`,
`cargo clippy --workspace --all-targets --locked -- -D warnings`,
`cargo test --workspace --locked`, the policy and syntax checks, and
`cargo build --release --workspace --locked`. The final gate result is 814
passed, 0 failed and 3 ignored across 21 test-result suites, 37 policy tests,
22 Python AST files and 7 shell files. `final-gate/rust-gate.log` preserves the
final command output and candidate hashes. The final post-report source archive
and its hash are recorded in `final-distribution/`; earlier archives are
historical and are not mixed into the final identity.

All reported build and test lanes ran inside the VMs or the container. The
workstation was used for source editing and evidence collection, not for the
reported build or test lanes.

Test systems:

- den-a, qemu/niri/ghostty, ssh `127.0.0.1:2222`: local visual, local headless,
  remote client, restart, parallel and package-upgrade lanes.
- den-b, qemu/niri/ghostty, ssh `127.0.0.1:2223`: remote and restart peer.
- den-c, qemu server with systemd --user and no compositor, ssh
  `127.0.0.1:2224`: provisioning, drift, sparse-PATH, third-machine and
  headless restart cases. This is a VM server role, not physical bare-metal
  coverage.
- den-c-docker, disposable Arch container `c8f4bf29922e` inside den-c: manual
  dend, no systemd manager, no compositor, and controlled optional-tool
  presence. Container administration used den-c SSH 2224 with
  `sudo docker exec/cp`, never the workstation Docker daemon. The visual RMT-15
  client connection used the test SSH alias through den-c; its registration
  limitation is explicit in sections 4 and 6.

Visual lanes ran serially on the right niri `HDMI-A-1` output. Only isolated
headless lanes overlapped read-only evidence review. Headless cases use exit
codes, JSON, zmx, sockets, files and process observations; they do not take
screenshots.

Raw final evidence is under
`/home/panda/.cache/den-prefix/evidence/0.10.9/final-rmt05-fix/`. Older roots and
the preserved attempt directories are history and are not included in final
counts.

## 2. Scope and test inventory

DEN-STD-001 version 3.0 defines 78 workflow cases and `run.py` invokes all 78;
no case is manual-only. The inventory covers local and remote sessions, tabs,
workspaces, windows, clipboard, configuration, hosts, mounts, ssh modes,
routing, pickers, restart and recovery, error paths, robustness, packaging,
doctor and Docker roles.

The environment matrix includes niri visual sessions, local and remote
systemd and niri-spawned session-scope daemons, a headless systemd VM, a
no-systemd container, fzf and Neovim present and absent, a sparse ssh PATH,
daemon restart, killed ssh/wrappers/sessions, dead hosts, malformed requests,
version skew and request-budget refusal. Physical bare metal, a real
workstation, mixed-v1/v2 remote opening, non-niri compositors, non-Ghostty
terminals, GPU-specific behavior and aarch64 execution are outside this run.

The parallel strategy is deliberately narrower than the full visual matrix.
`policy.py` marks only 29 explicitly parallel-safe headless cases. Each worker
receives a private HOME, runtime directory, config, state, zmx directory, work
directory, daemon and ssh configuration. Unknown cases default to visual and
serial. The 37 policy tests cover worker ownership, fresh results, exit
propagation, short socket paths, explicit ssh config, visual serial fallback,
restart behavior, host-entry parsing and budget deadlines.

CFG-03 and CLP-01 are machine-evidence cases with zero PNGs. CLP-01 proves
exact clipboard reads with a remote sentinel. A case that skips before its
first executed step retains no `shots/<CASE>/` directory and has a null
top-level `shot`; unused baseline shots are removed.

## 3. Final results

All final lanes below have zero FAIL results. Mode skips select the lane that
can execute a case; they are not failures. Gap skips remain unexecuted behavior
and are listed in section 6. Wall time is the driver or runner marker. Step-0
sum is the sum of case-level `seconds` values in `results.ndjson`; it is not a
second wall-clock measurement.

| lane | cases | PASS | FAIL | SKIP | wall | step-0 sum | evidence |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| Rust workspace gate | 814 tests in 21 suites | 814 | 0 | 3 ignored | see log | n/a | `final-gate/` |
| den-a policy regressions | 37 | 37 | 0 | 0 | 0.011 s | n/a | `dena-parallel-release/parallel-release.log` |
| container policy regressions | 37 | 37 | 0 | 0 | 0.030 s | n/a | `container-release/container-lanes-release.log` |
| focused local visual audit | 6 | 6 | 0 | 0 | 40 s | 39.3 s | `visual-audit-focused/local/` |
| focused RMT-02/RMT-07 | 2 | 2 | 0 | 0 | 26 s | 25.8 s | `visual-audit-focused/remote-attempt-2/` |
| focused RMT-17/REC-02 | 2 | 2 | 0 | 0 | 44 s | 42.8 s | `visual-audit-focused/restart/` |
| full local | 78 | 34 | 0 | 44 | 283 s | 282.9 s | `full-local-release/` |
| full remote den-a -> den-b | 78 | 54 | 0 | 24 | 704 s | 702.7 s | `full-remote-release/` |
| focused real-package restart | 7 | 7 | 0 | 0 | 81 s | 79.7 s | `restart-focused-release/` |
| full remote with `--restart` | 78 | 63 | 0 | 15 | 763 s | 762.9 s | `full-restart-release/` |
| den-a parallel, jobs 4 | 29 | 28 | 0 | 1 | 20 s | 70.2 s | `dena-parallel-release/` |
| container parallel, jobs 4 | 29 | 28 | 0 | 1 | 21 s | 70.7 s | `container-release/parallel/` |
| container isolated, jobs 1 | 29 | 28 | 0 | 1 | 71 s | 70.8 s | `container-release/isolated/` |
| container roles | 5 | 5 | 0 | 0 | 19 s | 18.7 s | `container-release/roles/` |
| den-c selected headless/third-machine | 6 | 6 | 0 | 0 | 65 s | 64.1 s | `denc-release/` |
| den-c ENV-03 systemd restart | 1 | 1 | 0 | 0 | 2 s | 2.4 s | `denc-systemd-restart/` |
| visual container RMT-15 | 1 | 1 | 0 | 0 | 17 s | 16.9 s | `container-rmt15-release/` |

The SKIP composition is recorded in each lane's `skip-inventory.txt` where
applicable:

- full local: 42 mode-selected cases plus ERR-02 and PKG-03 gap cases = 44.
- full remote: 22 mode-selected cases plus ERR-02 and PKG-03 = 24.
- full restart: 13 mode-selected cases plus ERR-02 and PKG-03 = 15.
- each 29-case parallel selection: the single SKIP is ERR-02; PKG-03 is not in
  that selection.

The selected lanes execute the mode-skipped behavior rather than merely
reporting it. Full restart covers the restart cases; den-c covers RMT-11,
RMT-12, RMT-13, RMT-14, RMT-16 and REC-07; container roles cover RMT-01, RMT-04,
RMT-11, DOCKER-01 and DOCKER-02; the parallel lanes cover the controlled-PATH
and detached headless cases. ERR-02 and PKG-03 remain gaps.

### Package identity and real upgrades

`packages/inspect.log` verifies the packaged den/dend bytes, current README,
license, service, protocol/howto source documents and bash/fish completion
syntax. The candidate package path set exactly matches the downloaded published
0.10.8 package. Both contain only empty `usr/src`, `usr/src/debug` and
`usr/src/debug/den` directories, with zero regular files under `usr/src`.

PKG-02 passed in both restart lanes with the real old and new packages. The
case installs 0.10.8, starts the previous spawned daemon, opens a workspace and
tab, upgrades with pacman to 0.10.9, verifies the package hook replaces the
daemon with a new `/usr/bin/dend`, and verifies candidate identity and session
survival. `package-transactions/previous-install.txt` and
`candidate-upgrade.txt` retain the actual pacman output and hook lines. No
screenshot is used for this machine-evidence case. Workspace/tab creation and
survival are NDJSON-attested; the raw pacman transactions are retained.

### Restart identity and parallel timing

Focused restart recorded den-a dend `246729 -> 282393` and den-b
`132109 -> 144547`. Full restart recorded den-a `282393 -> 297780` and den-b
`144547 -> 153608`. Hashes and client sockets remained consistent, with one
niri session-scope daemon per VM. `systemctl --user` being inactive on den-a
and den-b is expected for those niri-spawned daemons, not a failed restart.

The den-c ENV-03 lane recorded systemd MainPID `128517 -> 164086`. Another PID
visible in `pgrep` was the container's manual daemon in the Docker cgroup, not
a second den-c host daemon; `process-cgroups.txt` proves that only the systemd
PID owned the host socket.

The parallel measurements show the intended effect and the isolation control:
29 cases took 20 s wall on den-a and 21 s in the container with jobs 4, while
their step-0 sums were 70.2 s and 70.7 s. The isolated container run took 71 s
wall with a 70.8 s step-0 sum. All three produced 28 PASS, 0 FAIL and the same
ERR-02 gap SKIP, with zero PNGs.

## 4. Findings and resolutions

1. **#35 is a hard v2/min2 flag-day cutover.** Workspace/tab/screen/host
   vocabulary and `DEN_KIND` workspace/tab are frozen. Retired required forms
   error; retired optional fields may be ignored but are never honored.
   `MountReply` keeps the wire key `path`. `[wm]` is rejected. This deliberately
   supersedes the issue's older alias-first deployment plan and the older comment
   saying to keep `wm`. There is no local CLI/daemon version gate; matching
   CLI/dend is required and mixed-version remote opening is unsupported.

2. **#85/open-detached duplicate prevention and the RMT-05 stale-cache race are
   fixed.** Detached open refreshes the local zmx listing under
   `tab_launcher.slot` before reuse and returns a fresh existing flag. Live
   members reuse; stale cached members are recreated. Rust old/new A/B tests,
   focused host journal evidence and the full lanes pass. Residual refresh,
   slot, creator and claim-back limits remain in section 6.

3. **The visual audit found harness and STD evidence gaps, not a product binary
   defect.** Strict niri IDs/focus/titles, exact path sets, clipboard
   sentinels and byte counts, creation-time argv markers, real host restart
   membership and meaningful launcher frames were added. Initial failed
   reviews and incorrect RMT-02/RMT-07 expectations are preserved as history,
   not hidden or counted as final product failures.

4. **RMT-02 durable ssh argv is creation-only.** An existing session returns
   `already open`, does not run a second command and provides no one-off stdout;
   plain ssh is the one-off interface. The existing-session-plus-new-argv
   negative half is code-verified but not directly asserted end to end.

5. **RMT-07 must not claim wrapper exit 1.** The preserved probe shows outer
   `script/zmx attach` returning 0 while the inner command exited 2. The case
   asserts the `den ssh` hint, one owner and bounded no-retry behavior.

6. **REC-02 and RMT-17 prove different restart paths.** REC-02 performs a real
   host `remote_restart()` and requires identical workspace membership and
   client `viewed_from` before and after. RMT-17 separately proves client-daemon
   restart exact window and wrapper reuse.

7. **ERR-04 proves the preserved 0.10.8 CLI is not mutation-safe.** Its legacy
   project alias can end only the named zmx session and leave other state.
   Read-only frozen-v2 interoperability is not mutation safety; use the
   matching 0.10.9 CLI for mutations.

8. **RMT-14 exposed a multi-install test assumption and now has an explicit
   guard.** The original preserved lane failed because it deleted
   `~/.local/bin/den` while the intentional runtime probe resolved
   `/usr/local/bin/den` through the remote PATH. Status correctly reported the
   runtime-resolved binary as installed. The harness now records the resolved
   path and gap-SKIPS when it is not the managed path or fallback. The separate
   unisolated probe produced the documented gap; the final isolated den-c lane
   executed managed deletion, missing drift, host update repair and
   optional-fzf-only status, then restored every system copy with identical
   hashes. See `denc-release-attempt-1-rmt14-fail/triage.md` and
   `denc-release/rmt14-triage.md`.

9. **ProxyJump-only host add remains an unresolved product limitation.**
   `den host add panda@den-c-docker` exited 2 because direct `ssh-keyscan`
   cannot traverse the required ProxyJump, even though ssh worked and the
   pinned ED25519 fingerprint matched exactly. For visual RMT-15 only,
   registration was manually arranged after that fingerprint match and loaded
   with the documented niri-spawn daemon workflow (`297780 -> 302787`). This is
   not host-add coverage. Direct container RMT-01 on den-c remains the
   registration evidence. See `container-registration/triage.md`.

10. **Packaging inspection found a makepkg ordering limitation.** The release
    PKGBUILD removes `$pkgdir/usr/src` in `package()`, but makepkg's later debug
    source step recreates empty debug directories. Published 0.10.8 has the same
    three empty directories. The final package matches its path set and contains
    no regular files there; absence is not claimed.

11. **Parallel execution is isolated and measured.** Private worker state
    prevents cross-test daemon, config, zmx and result reuse; visual cases stay
    serial. Parallel and isolated container results agree, and every headless
    lane has an explicit zero-PNG count.

12. **Independent visual review distinguished intentional multi-window cases
    from regressions.** RMT-05's intermediate mount/ssh windows, STA-02's
    explicit attach, REC-07's third-machine window and RMT-15's mount plus
    scratch pair match their strict machine assertions. No final independent
    review found an unexpected duplicate window, duplicate tab or product error
    dialog.

## 5. Screenshot and headless evidence

Screenshots were produced only for visual behavior. Counts below use the
shots-only convention: contact sheets are additional PNGs and are not included
in shot PNG or distinct-shot-hash counts. Top-level `shot` and visual-pass
entries are last-frame indices only, not per-step proof. Local `grim` cannot
prove host-side claims. Raw strict local/host outputs are not uniformly
retained; NDJSON OK rows are code-verified under exit 0 but are not independent
raw output. Point-in-time frames can lag process or workspace state by one
capture.

| evidence set | shot PNGs | distinct shot hashes | contact sheets | independent inspection |
| --- | ---: | ---: | ---: | --- |
| focused local | 35 | 20 | 2 | `visual-audit-focused/independent-visual-review.md` |
| focused RMT-02/RMT-07 | 11 | 3 | 1 | same focused review and lane analysis |
| focused RMT-17/REC-02 | 15 | 7 | 1 | same focused review and lane analysis |
| full local | 80 | 31 | 3 | `full-local-release/independent-visual-review.md` |
| full remote | 225 | 90 | 8 | review and `review-triage.md` PASS |
| focused real-package restart | 27 | 8 | 1 | review and `review-triage.md` PASS |
| full restart | 262 | 100 | 9 | review and `review-triage.md` PASS |
| den-c selected | 8 | 4 | 1 | review, erratum and `review-triage.md` PASS |
| container RMT-15 | 11 | 6 | 1 | review and `review-triage.md` PASS |
| den-a parallel | 0 | 0 | 0 | explicit zero-PNG marker |
| container parallel/isolated/roles | 0 | 0 | 0 | `container-release/headless-pngs.txt` |
| den-c ENV-03 restart | 0 | 0 | 0 | explicit zero-PNG count |

Counting examples that must not be confused: focused restart has 28 total PNGs
including its sheet and 9 distinct hashes overall versus 27/8 shots only. Full
restart has 271 total PNGs including 9 sheets versus 262/100 shots only. Den-c
has 9 total PNGs including its sheet; container RMT-15 has 12.

The full-restart final-frame census was 18 content-bearing, 6 chrome-only, 6
idle-control-only and 1 fully blank frame. Blank, idle and chrome-only finals
are not universal proof; relevant intermediate frames and machine rows are
required. Full-remote residuals include raw host JSON absence, CFG-02 blank
finals, RMT-02/RMT-09 idle-only frames, RMT-06 one-frame lag, WIN-03 keep-title
origin, last-frame indices and gap/mode SKIPs. Focused-review residuals include
1.3 s wall/step-0 overhead, non-zero steps recording 0.0 s, noisy OCR and
ERR-07 dead-host identity not independently recoverable.

The OCR gate checks documented `ERROR_MARKS`, not every possible error string.
Neovim E1568 DSR warnings appeared in 27 full-remote frames, all four focused
REC-02 frames, 36 full-restart OCR sidecars and den-c REC-07 frames 04/05.
They are environmental terminal capability-query noise, are not suppressed and
are not treated as product failures. OCR sidecars are noisy secondary evidence;
independent direct frame inspection is primary.

Headless evidence is intentionally different: command exit codes, JSON replies,
zmx listings and labels, socket listeners, files, process IDs and daemon
identity are the assertions. Zero-PNG files are explicit counts, not an
assumption based on missing images.

## 6. Remaining gaps and limitations

The following table repeats the STD 5.5 limits that apply to this candidate.
A PASS covers only the recorded assertions, not these unexecuted or
unretained halves.

| case or scope | limit that must not be inferred from PASS |
| --- | --- |
| WIN-02 | Exact restored-line, screen and tab counts are not asserted. |
| WIN-03 | `keep` allows an empty or prior terminal title; the frame does not establish its origin. The Rust regression proves no title flag is supplied. Frames can lag workspace cleanup. |
| WIN-06 | Polling at 250 ms cannot exclude a token title that appears and disappears between polls. |
| CLP-03 | The exact pre-restart tab and wrapper identity is not asserted in this clipboard scenario. |
| CLP-04 | No image is copied while the host holds the session; that routing half is unexecuted. |
| REC-01 | No new tab is opened from inside the surviving session after restart. |
| REC-03 | Exact restore counts and a client-drawn workspace with no spontaneous host screen are unexecuted. |
| RMT-01 | Host add requires direct `ssh-keyscan` reachability. ProxyJump-only aliases fail even with working ssh and a pinned key; manual fingerprint-verified test registration is not host-add coverage. |
| RMT-02 | Creation-time argv is tested; new argv on an existing session is code-verified but not directly asserted end to end. Detached frames can be idle only. |
| RMT-05 | The Python case needs the focused host journal for replacement freshness. Refresh failure or over 500 ms falls back to cache and can suppress creation or produce false success; slot latency remains; non-detached creators do not share the slot; claim-back is untested. |
| RMT-06 | A frame can lag wrapper state by one capture. Focused monitor evidence is monitor-only and cannot prove every host-side transition. |
| RMT-07 | Outer zmx/PTY status can mask inner protocol status; only hint, ownership and bounded no-retry are asserted end to end. |
| RMT-09 | First-try listing immediately after host add, tabs-only workspaces and a second bounded pick are not exercised. Detached frames can be idle only. |
| RMT-10 | The error must name the client, but exact two-recovery-option wording is not asserted. |
| RMT-14 | Status resolves binaries through remote PATH. Managed deletion proves drift only when that copy is resolved or the fallback; an earlier PATH installation masks it and produces a gap SKIP. The final pass is under recorded PATH isolation. |
| RMT-15 | Value charset only; raw label bytes are not retained, and no complete key/kind whitelist or legacy-only recreation is claimed. Local pixels cannot prove container-side state. |
| CFG-02 | Exact `reloaded <path>` and full backend-note wording are not asserted. Final frames can be blank; tint claims rest on OSC output, process counts and host JSON. |
| STA-02 | No separate panel implementation is read; proof is client status reply and strict window sets. |
| ROB-01 | Restore rounds, RSS and runtime-directory growth are not measured; this is not a memory-leak proof. |
| ERR-02 | Dead-host add/open checks pass, but the claim-refusal/taken-over half remains a gap SKIP because it needs the RMT-07 move and REC-02 viewer. |
| PKG-03 | Both AUR metadata sets still declared pkgver 0.10.2 during the pre-publication lanes. Other recorded checks pass, but the two AUR version checks are gap SKIPs. Local metadata refresh after release assets exist is a separate post-release check; no AUR push is claimed. |
| remote visual evidence | `grim` is local-only. Host claims require strict host JSON/process evidence; local PNGs cannot prove them. Raw host JSON is not retained, so those checks cannot be independently re-derived from the bundle alone. |
| retained machine evidence | Raw strict local/host query and command outputs are not uniformly retained. NDJSON OK rows are not independent raw output. Package transaction logs and identity captures exist only where the lane produces them. |
| visual-pass index | Top-level shot and visual-pass entries name only the last frame. Finals can be blank, idle-control-only or chrome-only; no final PNG is universal proof. |
| visual OCR | Only documented `ERROR_MARKS` are gated, not every error string. E1568 DSR warnings are environmental noise and are not suppressed. OCR sidecars are secondary evidence. |
| focused monitor evidence | One-second sampling cannot exclude sub-second duplicate windows or wrappers. |

Additional product and evidence limits:

- There is no local CLI/daemon version gate. Matching versions are required;
  mixed-v1/v2 remote opening is unsupported and is not covered.
- Pre-0.10.8 attaches lack remote environment markers. A parent CLI crash that
  leaves an orphaned ssh from that older form is not recoverable by the new
  marker-based path.
- Pre-rename `ssh-newproject` picker behavior, wrapper argv and registry
  window-key limits remain historical compatibility limits, not tested current
  behavior.
- KI-01 remains a wording/behavior deviation. WIN-05 proves exit 1 with
  `focus-unverified` and later focus success, not that the older cause-guessing
  wording issue is solved.
- RMT-15's baseline window can leave the visible niri viewport. Pixels do not
  prove whether it remains off-screen or closed; no continuity claim is made.
- Wall markers have integer-second granularity and include setup/teardown
  overhead. Some non-zero steps record 0.0 s, so per-step timing analysis is
  limited; step-0 sums are not independent wall measurements.
- The packaging `usr/src` observation in section 4 remains. No regular files
  were found there, but the release script's removal does not prevent empty
  debug directories with the current makepkg defaults.
- No physical bare-metal host, real workstation, mixed-v1/v2 remote opening,
  non-niri compositor, non-Ghostty terminal, GPU-specific behavior or aarch64
  runtime coverage is claimed. The bare-server role is a qemu VM and the
  no-systemd role is a container inside that VM.

## 7. Conclusion

The final candidate passes the requested #35 vocabulary cutover and the bundled
open-detached/restart regressions in local, remote, restart, headless VM,
container and real package-upgrade roles. The 78-case inventory, isolated
parallel strategy, 37 policy tests and independent visual reviews are preserved
under `final-rmt05-fix/`, with zero FAIL in every final lane. The preserved
RMT-14 attempt and ProxyJump host-add failure are disclosed above rather than
hidden in the totals.

Zero FAIL does not turn ERR-02, PKG-03, the unisolated RMT-14 gap probe,
unexecuted halves or excluded platforms into tested behavior. ProxyJump-only
host add and the other residual product limits remain explicit.

This report records pre-publication candidate evidence. GitHub release assets,
checksums, signatures, attestations, binary identity and Arch repository
publication are separate post-tag checks and are not inferred from these local
lanes. Local AUR metadata refresh after assets exist is also separate; no AUR
push was performed for this report.
