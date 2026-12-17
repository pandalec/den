# den software test report 0.7.11 (release candidate for 0.8.0)

Date: 2026-12-17
Guests: den-a (10.10.10.10, ssh 127.0.0.1:2222), den-b (10.10.10.11, ssh 127.0.0.1:2223)
Image: the pair used for the 0.7.7 run, stopped and started again with
`scripts/vm-den-test.sh stop all` and `start all`; no re-clone and no snapshot restore,
so the guests carry their history from that run. The pair registered itself on boot
(`den-a: den-b registered`, `den-b: den-a registered`).
Build under test: working tree binaries `target/release/den` and `target/release/dend`,
version 0.7.11, installed as `/usr/bin/den` and `/usr/bin/dend` on both guests with the
daemon restarted through niri after the install. No package was used.
Harness: `scripts/den_test/run.py` (Python), run inside den-a's niri session through
`scripts/vm-den-test.sh exec a`.
Reviewer: run driven by Mistral Vibe at the maintainer's request.

## Why this run exists

0.8.0 is the first release with the issue work of this cycle (#6 to #14): the daemon
sweeps, the relay rework, the async concurrency changes, the picker for `den ssh`, and
the new headless host. The cases were expected to be green as they stood; the run is
the gate for the release.

## Passes

| pass | command | cases | passed | failed | skipped | sum of case times |
| --- | --- | --- | --- | --- | --- | --- |
| local | `run.py --local` | 53 | 29 | 0 | 24 | 169 s |
| remote | `run.py --remote panda@den-b` | 53 | 46 | 0 | 7 | 420 s |
| restart | `run.py --remote panda@den-b --restart` | 53 | 53 | 0 | 0 | 380 s |

Those are the counts DEN-STD-001 5.2 expects of a green release; the three passes
together run every case at least once. Run ids `20261217T103940`, `20261217T105239`
and `20261217T105945`.

The 24 skips of the local pass are 22 mode skips (18 need `--remote`, 4 need
`--restart`, and CLP-03, PNL-01 and ROB-02 need both the second machine and
`--restart` or `socat`) and 2 gap skips: ERR-01 could not create two projects named
`proj` on this harness, and ERR-02 records KI-06. PKG-03 skips its published-artefact
step by design; the release job compares the tarball checksums. The 7 skips of the
remote pass are the `--restart` cases and the `socat` ones.

## Findings

### S2 EVT-01: `den events -j` printed the text form

Command: `run.py --local`, case EVT-01; by hand in den-a, `den events -j`.
Observed: `     1  daemon-started` (the human readable line), so no line parsed as
JSON and the case failed with `events emits NDJSON with seq/type`.
Expected: `{"type":"daemon-started","seq":1}`.
Cause: a regression of this cycle, in `74f2ec7 refactor(cli): one dispatch owns the den
command surface`. Before it, `Command::Events { since, json }` handed its own `json`
field to `run_events`; afterwards the dispatch reads one `wants_json()` and that list
named List, Ping, Dirs and Status but not Events. The unit test beside it asserted the
same four commands, so the omission was written down as the invariant.
Status: fixed in `9a5a1e1 fix(cli): let den events -j reach the json output`, which adds
Events to the list and asserts it both ways; the test is now
`only_the_listing_commands_answer_json`. EVT-01 is green in all three passes after that
build, and by hand `den events -j` prints `{"type":"daemon-started","seq":1}`.

### The 0.7.10 version bump broke a golden CLI surface test, in the test

`crates/cli/tests/surface.rs` normalises the real version to the word `VERSION` before
comparing text, and its fake `ping` reply hard-coded `"version":"0.7.9"`. After the bump
the substitution missed and the case went red on a product that behaved correctly.
Status: fixed in `8934dc0`, the fake reply now builds its version from
`env!("CARGO_PKG_VERSION")`; the golden text is unchanged.

### KI-09 did not reproduce: CLP-02 and CLP-04 are green in a full pass

The 0.7.7 report recorded an image copied on the host never reaching this screen's
clipboard inside a full pass, although the case was green alone. In this run CLP-02 and
CLP-04 pass inside the restart pass, which runs all 53 cases in one go. No case was
re-run in isolation to make them pass.
Status: no code change was made for it in this run. A candidate is
`985aad4 fix(daemon): remember a clipboard echo for a moment, not forever`. The KI row
of DEN-STD-001 keeps the entry and records that it did not reproduce.

## RMT-11 recorded by hand

RMT-11 (a session host without a compositor) is the one case the runner does not
arrange, so it is recorded here instead of in the table. Preparation as DEN-STD-001 3.2
point 7: `pkill -x dend` on den-b, then
`env -u NIRI_SOCKET -u WAYLAND_DISPLAY XDG_RUNTIME_DIR=/run/user/1000 setsid dend`,
while den-a keeps its compositor session.

| check | command | observed |
| --- | --- | --- |
| the host has no compositor | on den-b, `den ping --json` | `"backend": "none"`, `"compositor": false`, `"version": "0.7.11"` |
| the host reports no screen | on den-b, `den daemon status` | `{"backend":"none", ... ,"sessions":1, ...}` |
| the host draws nothing itself | on den-b, `den open $HOME` | `den: the screen that shows this session did not answer; nothing was changed`, exit 2 |
| the same for a tool | on den-b, `den tool shell $HOME` | same message, exit 2 |
| the host's listing | on den-b, `den list` | `project  attached  ?    panda   36c93700-panda`, `?` in the window column |
| no window claim in JSON | on den-b, `den list -j` | the row carries no `window_alive` key at all, not `false` |
| the host is a valid relay target | on den-a, `den open --mode ssh panda@den-b:$HOME` | `opened panda@den-b/36c93700-panda`, exit 0, and the window is drawn on den-a |
| the session lives on the host | on den-b, `den list -j` | the same session, attached, `?` |

What stays unexercised by hand in this run: choosing the host's project from the
`den ssh` picker, typing `den tool` inside one of those tabs, and the routed tool with
den-a's daemon stopped (`pkill -STOP -x dend`). The first two need a keyboard in the
guest, and the third is reached from inside a host tab; the plain
`den tool shell panda@den-a:$HOME` on den-b is refused earlier, with
`directory must be an absolute path`, so it does not reach the route. After the case,
den-b went back to its compositor session (`pkill -x dend`, `niri msg action spawn -- den
daemon`) and both machines listed no session.

## Known deviations

KI-01 to KI-09 of DEN-STD-001 5.2 behaved as documented except KI-09, recorded above.
No new deviation was found.

## Still open in the harness

- ROB-02 leaves viewer windows behind on den-a. This run left no session behind on
  either machine after the restart pass, but the windows of an earlier pass are not
  swept by the case.
- WIN-03 failed once in the 0.7.7 run because the anchor ghostty did not come back;
  it was green in all three passes here.

## Manual residue

RMT-11, as recorded above. Everything else of the 53 cases ran from
`scripts/den_test/run.py`; what stays with a person is a keyboard prompt on an
unregistered pair and the judgement call when a case fails (DEN-STP-001 5.5).

## Verdict

All three passes are green with the counts DEN-STD-001 5.2 expects, the one failure of
the first pass was a product defect found and fixed inside this run, and the new
capability of the release was exercised by hand. 0.8.0 is good to ship.
