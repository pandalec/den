# den software test report

## 1. Identification

- Report: DEN-STR-001 for den and dend 0.10.12.
- Code under test: `9fc81dd61a50057f6b69211e5967c138a8a7809e0bfda613d8e180784df36c2e` on `feat/android-attach-existing`. This report is a docs-only final commit; it does not change the code identity.
- Specification: DEN-STD-001 version 3.0, with 78 automated workflow cases.
- Final evidence: `/home/panda/.cache/den-prefix/evidence/0.10.12/final-9fc81dd/`.
- Older attempts are history and are not included in the final counts. The preserved ROB-02 origin and triage are under `/home/panda/.cache/den-prefix/evidence/0.10.12/final/`.

Test systems:

- den-a, qemu/niri/Ghostty, SSH `127.0.0.1:2222`: local visual, remote client, restart, parallel, and real package-upgrade lanes.
- den-b, qemu/niri/Ghostty, SSH `127.0.0.1:2223`: remote and restart peer.
- den-c, qemu server with systemd --user and no compositor, SSH `127.0.0.1:2224`: provisioning, drift, sparse-PATH, third-machine, and headless restart cases. This is VM server coverage, not physical bare-metal coverage.
- den-c-docker, disposable Arch container `ea1e53cd422dc89d50746f70aae4a95c53a5c55b42f5b7de4b1db1873a8fa886` inside den-c: manual dend, no systemd manager, no compositor, and controlled optional-tool presence. Administration used den-c SSH with `sudo docker exec/cp`, never the workstation Docker daemon.
- The separate Android fixture on den-c, PID `106322`, was not a test target. Its start time, executable, and SHA256 remained unchanged throughout installation, restart, and restore checks.

Visual lanes ran serially. Headless cases use exit codes, JSON, zmx, sockets, files, and process observations; they do not take screenshots. Wall time is the driver marker. Step-0 sum is the sum of case-level `seconds` values in `results.ndjson`, not a second wall-clock measurement.

## 2. Scope and test inventory

The inventory covers local and remote sessions, tabs, workspaces, windows, clipboard, configuration, hosts, mounts, ssh modes, routing, pickers, restart and recovery, error paths, robustness, packaging, doctor, and Docker roles. Every one of the 78 cases is invoked by `run.py`; mode skips select the lane that can execute the case.

The environment matrix includes niri visual sessions, local and remote niri-spawned daemons, a headless systemd VM, a no-systemd container, fzf and Neovim present and absent, a sparse ssh PATH, daemon restart, killed ssh/wrappers/sessions, dead hosts, malformed requests, version skew, request-budget refusal, and a real Arch package upgrade.

Physical bare metal, a real workstation, mixed-v1/v2 remote opening, non-niri compositors, non-Ghostty terminals, GPU-specific behavior, and aarch64 execution are outside this run.

The parallel strategy is deliberately narrower than the full visual matrix. `policy.py` marks 29 explicitly parallel-safe headless cases. Each worker receives private HOME, runtime, config, state, zmx, work, daemon, and ssh state. Unknown cases default to visual and serial. The 37 policy tests cover worker ownership, fresh results, exit propagation, short socket paths, explicit ssh config, visual serial fallback, restart behavior, host-entry parsing, socket-owner identity, and budget deadlines.

## 3. Final results

All final lanes below have zero FAIL results. Mode skips are not failures. Gap skips remain unexecuted behavior and are listed in section 6.

| lane | cases | PASS | FAIL | SKIP | wall | step-0 sum | evidence |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| Rust workspace gate | 880 tests in 23 suites | 880 | 0 | 3 ignored | see log | n/a | `final-gate/` |
| Source policy regressions | 37 | 37 | 0 | 0 | see log | n/a | `final-gate/` |
| Python AST and shell syntax | 22 files and 13 scripts | 35 | 0 | 0 | see log | n/a | `final-gate/` |
| den-a policy regressions | 37 | 37 | 0 | 0 | 0.029 s | n/a | `dena-parallel/policy.log` |
| container policy regressions | 37 | 37 | 0 | 0 | 0.030 s | n/a | `container/policy.log` |
| focused real ROB-02 | 1 | 1 | 0 | 0 | 78 s | 77.4 s | `rob02-focused/` |
| focused PRJ-03 triage | 1 | 1 | 0 | 0 | 3 s | 3.1 s | `prj03-focused/` |
| full local | 78 | 34 | 0 | 44 | 267 s | 265.9 s | `full-local/` |
| full remote den-a -> den-b | 78 | 54 | 0 | 24 | 648 s | 646.1 s | `full-remote/` |
| full remote with `--restart` | 78 | 63 | 0 | 15 | 704 s | 703.4 s | `full-restart/` |
| den-a parallel, jobs 4 | 29 | 28 | 0 | 1 | 21 s | 70.8 s | `dena-parallel/` |
| container parallel, jobs 4 | 29 | 28 | 0 | 1 | 20 s | 71.1 s | `container/parallel/` |
| container isolated, jobs 1 | 29 | 28 | 0 | 1 | 71 s | 70.8 s | `container/isolated/` |
| container roles | 5 | 5 | 0 | 0 | 21 s | 20.5 s | `container/roles/` |
| den-c selected headless/third-machine | 6 | 6 | 0 | 0 | 59 s | 58.6 s | `denc-selected/` |
| den-c ENV-03 systemd restart | 1 | 1 | 0 | 0 | 3 s | 2.4 s | `denc-systemd-restart/` |
| visual container RMT-15 | 1 | 1 | 0 | 0 | 13 s | 12.2 s | `container-rmt15/` |

The clean gate also passed formatting, clippy, the locked release build, and release-layout packaging. Its summary is `final-gate/test-summary.json`; the full log is `final-gate/rust-gate.log`.

Skip composition:

- full local: 42 mode-selected cases plus ERR-02 and PKG-03 gap cases = 44.
- full remote: 22 mode-selected cases plus ERR-02 and PKG-03 = 24.
- full restart: 13 mode-selected cases plus ERR-02 and PKG-03 = 15.
- each 29-case parallel selection: the single SKIP is ERR-02; PKG-03 is not in that selection.

The selected lanes execute the mode-skipped behavior rather than merely reporting it. Full restart covers the restart cases; den-c covers RMT-11, RMT-12, RMT-13, RMT-14, RMT-16, and REC-07; container roles cover RMT-01, RMT-04, RMT-11, DOCKER-01, and DOCKER-02; the parallel lanes cover controlled-PATH and detached headless cases. ERR-02 and PKG-03 remain gaps.

Screenshot evidence contains 80 PNGs in full local, 225 in full remote, 262 in full restart, 9 in den-c selected, 11 in visual container RMT-15, and 12 in focused ROB-02. Every parallel, isolated, roles, and den-c ENV-03 lane has an explicit zero-PNG count.

## 4. Candidate and package identity

Clean release identities:

| artifact | SHA256 |
| --- | --- |
| source candidate archive | `11794149a72d190e9d622604fa08a2d859e58bafa53cd968d9fb7bd6bbd3bd26` |
| den | `43a580cf7ef5d818713d3cb020e70a3c2e6635ffc25bc629c204714caa5dc6f7` |
| dend | `5e0e32292ebf4f03d09844fe6c5f08a3a1808bae0098096237734da2134d1123` |
| release-layout tarball | `ff15ac3e857998a78615bf1a089f418ec6e18b86eaa8eb85e12d749dcbeeeed0` |
| previous CLI fixture | `773c547dfa6c4e12423a441855b097d468c2b9ea2807d36c3b34de4b7ddcaf68` |
| zmx fixture | `00d12fdda6eff5874687f25c349c5d424f21138002ceaf5bf7018371b50840db` |
| previous 0.10.11 Arch package | `1dcc2a14096c7d662add865fceaf901763d485ca5105d5c415841cf9072e0714` |
| candidate 0.10.12 Arch package | `b00ff52c495f31ba4a93d79035b914ae04da898bfe129c5613714108a624518a` |

`packages/candidate-verification.log` proves that the packaged den/dend bytes match the clean binaries, the install hook matches `packaging/den-session.install`, the path set exactly matches the published 0.10.11 package, and there are zero regular files under `usr/src`. The empty `usr/src`, `usr/src/debug`, and `usr/src/debug/den` directories are retained, matching 0.10.11.

The first package attempt allowed makepkg stripping. It added debug links, changed both binary hashes, and split the debug directories, so it was rejected and preserved under `packages/attempt-1-stripped/`. The final package uses `options=(!strip)` and the pinned offline `archlinux:base-devel` image `77c25013573c376b92eb96021aa0e2920d7430c0cb81c44dcfe98838d4b05b4a`.

PKG-02 passed in the full restart lane with the real old and new packages. `full-restart/raw/package-transactions/previous-install.txt` records the 0.10.11 installation. `candidate-upgrade.txt` records pacman upgrading to 0.10.12 and the hook message `den: restarting dend of panda (spawned) onto the new version`. The case verified the old daemon, workspace and tab creation, candidate version, new PID and `/usr/bin/dend` executable, and workspace/tab survival without a manual restart.

## 5. Findings and resolutions

1. **ROB-02 dropped remote-tab launches are fixed and covered.** The original full remote attempt failed ROB-02. Direct Ghostty testing showed exit-0 `+new-tab` requests whose commands never started. Commits `debde51` and `9fc81dd` add bounded wrapper-start confirmation, one retry, exact `DEN_LAUNCH` token matching, and late/wrong-token rejection. Four focused daemon tests cover retry, double failure, targeted `+new-tab`, and late-wrong-token rejection. The final focused real ROB-02 passed all 11 checks, and ROB-02 also passed in both full remote matrices.

2. **The first full local PRJ-03 cleanliness failure was isolated, not hidden.** It recorded `left the machine dirty: screens: 138`, where 138 is a window ID. The attempt is preserved in `full-local-attempt-1-prj03-fail/`. Focused PRJ-03 then passed with a monitor showing its transient window closing, and the clean full local rerun passed 34/0/44. No product code changed for this triage.

3. **RMT-14 now executes under recorded PATH isolation.** The final den-c driver temporarily held the `/usr/bin` and `/usr/local/bin` den/dend copies aside, proved that remote resolution used the managed `~/.local/bin` tools, and restored every copy with identical hashes. The first driver used an unprivileged `test -f` inside root-only hold directories, so its restore check failed after all six cases had passed. Recovery restored the exact held bytes. The corrected driver used `sudo test -f`; the repeated final lane passed 6/6 with test exit 0 and restore exit 0. The attempt and recovery are preserved in `denc-selected-attempt-1-restore-permission/`; only the corrected final lane is counted.

4. **ProxyJump-only host add remains a product limitation.** On den-a, `den host add panda@den-c-docker --fingerprint SHA256:u0U8HqRwiWr6JuapIoPSTuTYRHE32UmYeQQom/W9AYk` exited 2 with `den: cannot scan host keys of 127.0.0.1:2225`; `hosts-pre-host-add.toml` and `hosts-post-host-add.toml` are identical. SSH worked through `ProxyJump panda@den-c`, but direct `ssh-keyscan` did not follow it. For visual RMT-15 only, registration was manually arranged after authenticated fingerprint matches. This is test setup, not host-add evidence. Direct container RMT-01 on den-c remains the registration coverage. See `container-registration/`.

5. **The container registration restart preserved identity.** Den-a moved from PID `28983` to `67867` using the niri-spawned `/usr/bin/dend` workflow; the container moved from PID `10529` to `19688`. Candidate hashes stayed unchanged. Container-to-den-a status reports the expected inactive user unit because den-a uses a niri-spawned daemon, not because registration failed. The separate den-c Android fixture stayed unchanged.

6. **Restart identity and parallel timing are recorded.** Den-c ENV-03 changed systemd MainPID `188854 -> 190120`; the socket moved to the new owner while the container daemon and Android fixture kept their PIDs and cgroups. Full restart started with den-a/den-b PIDs `67867/15687` and ended with `83738/37437`, with final candidate hashes and den-a package `den 0.10.12-1`. The 29-case parallel selections took 21 s on den-a and 20 s in the container with jobs 4, while their step-0 sums were 70.8 s and 71.1 s. The isolated container run took 71 s with a 70.8 s step-0 sum. All three produced 28 PASS, 0 FAIL, and the same ERR-02 gap SKIP.

7. **The previous CLI is not mutation-safe.** ERR-04 proves read-only frozen-v2 interoperability, but the previous CLI's legacy project alias can end only the named zmx session and leave other state. Use the matching 0.10.12 CLI for mutations.

8. **Parallel execution is isolated and measured.** Private worker state prevents cross-test daemon, config, zmx, and result reuse; visual cases stay serial. Parallel and isolated container results agree, and every headless lane has an explicit zero-PNG count.

## 6. Remaining limitations

- ERR-02 still has a gap SKIP for the claim-refusal half, which depends on the move of RMT-07 and the viewer of REC-02. The reachable-host and unreachable-host halves pass.
- PKG-03 remains a gap SKIP because the committed `packaging/aur` and `packaging/aur-bin` metadata stays at pkgver 0.10.2 rather than 0.10.12. Their checksums match the published 0.10.2 assets. Uncommitted local packaging edits were excluded from the candidate and from this report commit.
- ProxyJump-only `den host add` remains unresolved, as detailed above. Manual fingerprint-verified registration for RMT-15 is not represented as a passing host-add test.
- RMT-15 checks label value charset, not a complete key/kind whitelist or legacy-only recreation. Local pixels cannot prove container-side state.
- Physical bare metal, a real workstation, mixed-v1/v2 remote opening, non-niri compositors, non-Ghostty terminals, GPU-specific behavior, and aarch64 execution were not exercised.
- Zero FAIL does not turn these limitations into passes. Each gap is retained in the lane's `skip-inventory.txt` or registration evidence.

## 7. Evidence index

- Clean gate and identities: `final-gate/`, `source-checks/`, `identities/`.
- Full matrices: `full-local/`, `full-remote/`, `full-restart/`.
- Parallel and isolated lanes: `dena-parallel/`, `container/parallel/`, `container/isolated/`.
- Headless and container roles: `denc-selected/`, `denc-systemd-restart/`, `container/roles/`, `container-rmt15/`.
- Package build and inspection: `packages/`.
- ProxyJump and manual test arrangement: `container-registration/`.
- Preserved triage: `full-local-attempt-1-prj03-fail/`, `prj03-focused/`, `denc-selected-attempt-1-restore-permission/`, `packages/attempt-1-stripped/`, and the older `../final/` ROB-02 directories.

After this docs-only report commit, publication evidence must recheck the final source archive and committed AUR metadata before the annotated v0.10.12 tag is created.
