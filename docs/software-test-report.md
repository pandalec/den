# den software test report 0.10.6

Date: 2026-12-21
Guests: den-a (ssh 127.0.0.1:2222), den-b (ssh 127.0.0.1:2223), den-c bare
(ssh 127.0.0.1:2224), plus the docker container role (den-c-docker, port 2225).
Build under test: commit `1a6c19a` (release bump to 0.10.6) with harness fix
`0a6a89f`, working tree binaries `target/release/den` and
`target/release/dend`, version 0.10.6. Install: `~/.local/bin/den` and `dend`
on all three guests (the systemd unit runs `%h/.local/bin/dend`) and
`/usr/bin/den` and `dend` on den-a and den-b (the harness ssh PATH resolves
there); den-c keeps only `~/.local/bin` so the drift cases see what they
remove. Running-daemon version verified through `den daemon status` on each
guest, not from the binary on disk.
Harness: `scripts/den_test/run.py` (Python), run inside den-a through ssh.
Reviewer: run driven by Mistral Vibe at the maintainer's request.
Raw logs: `/home/panda/.cache/den-prefix/evidence/0.10.6/` (host side).

## Why this run exists

0.10.6 lands four issue slices on top of the 0.10.5 shared-screen fix:

- `#73` frozen-vocabulary sweep: daemon identifiers (locals, params, fns, the
  `server::windows` module, now `server::screens`) renamed from
  project/tool/window/surface to workspace/tab/screen where the frozen word
  applies (`9f99d55`).
- `#35` decided spellings: serde read-aliases for the frozen wire spellings
  (emits unchanged), `den list` header SCREEN, `[screen]` config section with
  `[wm]` alias, DEN_KIND emits workspace/tab, DEN_PROJECT no longer set,
  `den remote-attach` removed with the attach argv flipped to
  `den host attach`, MountReply field `mount_path` (`9f99d55`, `ea73fc1`).
- `#33` port forwards: `[port.<name>]` declarations give every session
  `DEN_PORT_<NAME>=127.0.0.1:<port>` and ride the shared ssh ControlMaster;
  `den port host:port` is the one-off form (`4fb41e5`).
- `#78` docker machine role wired as a separate `--docker` target with the
  DOCKER-01 proof case (`11155d8`); `#31` research note
  (`docs/research/agent-substrate.md`, `8ff3117`).

Deterministic gate at the release commit: `cargo test --workspace` 740 passed /
0 failed, `cargo clippy --workspace --all-targets -- -D warnings` clean,
`cargo fmt --all --check` clean.

## Passes

| pass | command | cases | passed | failed | skipped |
| --- | --- | --- | --- | --- | --- |
| local | `run.py --local` | 70 | 33 | 0 | 37 |
| remote | `run.py --remote panda@den-b` | 70 | 53 | 0 | 17 |
| restart | `run.py --remote panda@den-b --restart` | 70 | 61 | 0 | 9 |
| headless | `run.py --remote panda@den-b --headless panda@den-c` | 70 | 58 | 0 | 12 |
| docker | `run.py --docker panda@den-c-docker --only DOCKER-01` | 1 | 1 | 0 | 0 |

Every lane is green. RMT-18 (port forward) passes in the remote and headless
lanes with all eight checks; DOCKER-01 passes in the docker lane; ROB-02
passes in the headless lane this cycle (it flaked there in 0.10.5, see
finding 4). Every headless-gated case (RMT-12, RMT-13, RMT-14, RMT-16,
REC-07) passes.

## Findings

1. **RMT-18 first failure - case, fixed (`0a6a89f`).** The case read
   `DEN_PORT_PG` through `den env`, which only answers zmx-tracked variables;
   DEN_PORT_* is deliberately not tracked (same as DEN_WORKSPACE). The case now
   opens the workspace with an explicit command that records its own
   environment and stays alive, and reads that file back. All eight checks
   pass live. No product code changed.
2. **RMT-14 first headless attempt - install artifact, environment.** The
   first headless run failed RMT-14 at "host status shows the drift": the
   case removes `~/.local/bin/den` on den-c to create drift, but an extra
   `/usr/bin/den` copy from the release install still answered the probe, so
   status reported "no drift". Removed the `/usr/bin` copies from den-c; the
   re-run passes RMT-14 (drift detected, update re-applies, second status
   clean). Install rule recorded: the daemon runs from `~/.local/bin`
   (unit `ExecStart=%h/.local/bin/dend`) while the harness CLI resolves
   through the ssh PATH (`/usr/bin`); always verify the RUNNING daemon via
   `den daemon status`, never from the binary on disk. den-a and den-b keep
   both locations (the harness needs the PATH one); den-c keeps only
   `~/.local/bin` because the drift cases remove exactly that path.
3. **First headless attempt used the wrong flags - invocation.** `--headless`
   alone skips every remote-gated case (36 passed / 1 failed / 33 skipped);
   the lane is `--remote panda@den-b --headless panda@den-c`, which gives
   58 / 0 / 12. The single failure in the wrong-flag run was finding 2.
4. **ROB-02 did not recur.** It flaked only in the 0.10.5 full headless lane
   and passed everywhere else; this cycle it passes in the headless lane too
   (all six checks). No product code changed for it in either release.
5. **`#78` premise correction (recorded, issue commented).** The issue's
   phase-1 case list (RMT-01/03/04/15) does not match the code: those cases
   never consume the headless role. The five real headless consumers
   (RMT-12/13/14/16, REC-07) need loginctl/systemd --user and stay on the
   den-c VM; the docker role is wired as a separate `--docker` target with
   its own proof case instead. Phase 1 is otherwise done and verified live.
6. **`#33` known limitation.** Sessions launched on a remote host get their
   environment from that host's daemon; the `remote_driven` attach-reply env
   paths do not inject DEN_PORT_* in this release. Local launches on every
   machine (including a host servicing a client open) are covered.

## New cases

- `RMT-18` port forward to a host service (`auto+remote`): `[port.pg]` on the
  runner, http service on the host, session env carries the deterministic
  endpoint, curl through the forward answers, `den port` one-off prints and
  answers, killing the session releases the forward. Eight checks, passes in
  the remote and headless lanes.
- `DOCKER-01` docker machine smoke (`docker`): ssh answers, `den ping --json`
  reports the container, a bare session opens, lists and kills cleanly.
  Verified live inside den-a against `panda@den-c-docker`.
