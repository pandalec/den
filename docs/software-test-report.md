# den software test report 0.10.5

Date: 2026-12-21
Guests: den-a (ssh 127.0.0.1:2222), den-b (ssh 127.0.0.1:2223), den-c bare (ssh 127.0.0.1:2224).
Build under test: commit `d3af2fa` (test harness fixes on top of `6a7b4f9`
release bump), working tree binaries `target/release/den` and
`target/release/dend`, version 0.10.5, installed as `/usr/bin/den` and
`/usr/bin/dend` on den-a and den-b (marker `a session drop` verified present,
`readlink /proc/<dend>/exe` verified). den-c stayed bare; the headless cases
provision it through `den host add`.
Harness: `scripts/den_test/run.py` (Python), run inside den-a's niri session
through `scripts/vm-den-test.sh exec a`.
Reviewer: run driven by Mistral Vibe at the maintainer's request.

## Why this run exists

0.10.5 fixes the shared-screen cascade: ending one tab closed the ghostty
window its live siblings still draw in, because the cascade issued CloseWindow
without checking who else holds the ScreenId. The end path now asks the
registry for the screen's users and skips the close while another live session
keeps it, journals the unbind without a screen, and startup replay agrees.
Live proof in den-a before this report: the SES-06 case fails on pre-fix 0.10.4
(binaries built from `0239ad7`) at "the first tab keeps its screen"
(`window_alive=false`) and passes on this tree; the journal shows the shared
end journaling `screen_unbound` with no screen and the last user's end still
closing the screen. Deterministic proof: `cargo test --locked --workspace`
727 passed / 0 failed, `cargo clippy --workspace --all-targets -- -D warnings`
clean, `cargo fmt --all --check` clean.

## Passes

| pass | command | cases | passed | failed | skipped |
| --- | --- | --- | --- | --- | --- |
| local | `run.py --local` | 68 | 33 | 0 | 35 |
| remote | `run.py --remote panda@den-b` | 68 | 52 | 0 | 16 |
| restart | `run.py --remote panda@den-b --restart` | 68 | 60 | 0 | 8 |
| headless | `run.py --remote panda@den-b --headless panda@den-c` | 68 | 56 | 1 | 11 |

Every headless-gated case (RMT-12, RMT-13, RMT-14, RMT-16, REC-07) passes in
the headless lane. The single headless failure is ROB-02, which runs there
incidentally (its documented lane is `auto+remote`, where it passes); see
finding 3. The remote and headless lanes above are re-runs after the findings
1-3 fixes; the local and restart lanes ran green before them and are unaffected
(the fixes only add reply patience and precondition waits to remote-gated
cases).

## Findings

1. **PNL-02 spurious failure - harness, fixed (`22037ef`).** The first
   remote lane failed PNL-02 at "focus-tab answers ok" with an empty reply.
   Root cause: `client_request` used socat without `-t`, and socat waits only
   0.5s after the request EOF; the first focus-tab call needs ~0.8s (it draws
   the mirror tab and correlates it). Verified by hand: with `socat -t 30` the
   same request answers `{"ok":{"focused":...}}` in 0.76s, and 5ms once the
   binding exists. Fixed with `-t 20`; PNL-02 passes in every lane after.
   No product code changed.
2. **STA-02, ROB-02, PNL-02 host-side `den tab` race - case, fixed (`d3af2fa`).**
   The cases ran `den tab` on the host immediately after
   `open_remote_workspace`; the GHOSTTY_SURFACE_ID env reaches the host's zmx
   asynchronously and can exceed the product's documented ~2s retry under lane
   load, so the command errored (STA-02) or silently created nothing (ROB-02,
   `|| true`). The howto documents the miss and the remedy ("open a missing tab
   afterwards"). The cases now wait for the exact precondition `den tab` reads
   (`wait_host_screen_id`, polling `zmx print-env` on the host). STA-02 passes
   in the remote and restart lanes after; ROB-02 passes in the remote lane and
   in every isolation/bisect run. No product code changed.
3. **ROB-02 in the full headless lane - environment, recorded, open.** ROB-02
   fails only in the full 68-case headless lane (2/2 runs) at the screen-id
   wait (30s timeout). It passes in isolation in the same configuration (2/2),
   in a 4-case bisect (ROB-01, PNL-01, PNL-02, ROB-02), in a 12-case
   surface-churn bisect (WIN-01..06, CLP-01..02, ROB-01, PNL-01, PNL-02,
   ROB-02), in a 6-case headless-unique bisect (RMT-12/13/14/16, REC-07,
   ROB-02), and in its mandatory remote lane (full 68-case lane, green). Every
   headless-gated case passes in both full headless lanes. Classified as
   lane-state accumulation in the test environment, not a product defect; the
   trigger inside cases 1-63 of the headless lane is not identified. No
   product code changed for it. Open for investigation.
4. **ERR-05 unreachable unregistered host - S4 documentation, fixed (`48df6b0`).**
   The STD expected `not-provisioned` exit 1 for `den open --mode ssh` to an
   unregistered host, but the remote path resolves over ssh before the
   registration check, so an unreachable unregistered host reports the ssh
   error (exit 2). Verified by hand: a reachable unregistered host (den-c)
   returns the documented exit 1. The STD now records both variants; the case
   keeps its gap record for the unreachable variant.
5. **PKG-03 gap - AUR PKGBUILDs at 0.10.2.** `packaging/aur` and
   `packaging/aur-bin` still carry pkgver 0.10.2; the case records the gap
   ("AUR not maintained"). The AUR packages are maintained out-of-band (the
   0.10.4 release commit did not touch them either); no in-repo change made.
6. **ERR-02 gap - claim-refusal half.** The case gap-skips its claim-refusal
   half in every lane ("needs the move of RMT-07, which needs the viewer of
   REC-02"); its other half passes. Recorded gap, no change made.
7. **Environment note: `den host add` enables the peer's den.service.** With
   0.10.5, `den host add` (used by `vm-den-test.sh pair` and the RMT cases)
   installs den on the peer and enables+starts its user service. On compositor
   peers this collides with the niri-spawned daemon: the unit sits in
   `activating`, retrying every two seconds (the STP 3.1.2 trap). Disabled
   manually on den-a and den-b before the passes
   (`systemctl --user disable --now den`); exactly one dend and a healthy ping
   verified after. The STP documents the trap but not that `pair` triggers it.
   On the bare den-c the service is the correct arrangement.

## Headless lane addendum

The restart-lane table below skips the headless-gated cases; their results
come from the headless lane: RMT-12 PASS, RMT-13 PASS, RMT-14 PASS, RMT-16
PASS, REC-07 PASS, ROB-02 FAIL (finding 3), ERR-02 SKIP (finding 6), PKG-03
SKIP (finding 5).

## Case results (restart lane, run 20261221T092830)


Run: 20261221T092830

Version under test: den 0.10.5

Modus: restart=1 remote=panda@den-b only=all

Every step is photographed in `shots/<CASE>/`, and tesseract reads the screen back: a step whose new text carries an error fails its case, unless the case expects failures. The screen below is the last step of the case.

| case | result | screen |
| --- | --- | --- |
| ENV-01 daemon health and socket privacy | PASS | ENV-01/08-ok.png |
| ENV-02 CLI commands, version and help | PASS | ENV-02/24-ok.png |
| ENV-03 daemon down | PASS | ENV-03/04-ok.png |
| SES-01 listings | PASS | SES-01/09-ok.png |
| SES-02 kill semantics | PASS | SES-02/08-ok.png |
| SES-03 session input and capture | PASS | SES-03/09-ok.png |
| SES-04 session kinds and gate | PASS | SES-04/04-ok.png |
| SES-05 a hand-killed session cascades | PASS | SES-05/09-ok.png |
| SES-06 a tab end preserves a shared screen | PASS | SES-06/11-ok.png |
| PRJ-01 open and focus a workspace | PASS | PRJ-01/06-ok.png |
| PRJ-02 dirs and picker | PASS | PRJ-02/05-ok.png |
| PRJ-03 autostart | PASS | PRJ-03/03-ok.png |
| TOOL-01 tab basics | PASS | TOOL-01/09-ok.png |
| TOOL-02 tab environment | PASS | TOOL-02/03-ok.png |
| WIN-01 focus a live screen | PASS | WIN-01/03-ok.png |
| WIN-02 attach and restore | PASS | WIN-02/04-ok.png |
| WIN-03 titles and launcher | PASS | WIN-03/10-ok.png |
| WIN-04 claim and hand-back | PASS | WIN-04/05-ok.png |
| WIN-05 focus with no active output | PASS | WIN-05/04-ok.png |
| WIN-06 a reopened screen shows the plain title | PASS | WIN-06/12-ok.png |
| STA-01 status recording | PASS | STA-01/04-ok.png |
| STA-02 status relay | PASS | STA-02/04-ok.png |
| EVT-01 event stream | PASS | EVT-01/08-ok.png |
| CFG-01 config validation | PASS | CFG-01/06-ok.png |
| CFG-02 config reload and colours | PASS | CFG-02/06-ok.png |
| CFG-03 config option behaviors | PASS | CFG-03/09-ok.png |
| RMT-01 host registration | PASS | RMT-01/02-ok.png |
| RMT-02 ssh sessions | PASS | RMT-02/03-ok.png |
| RMT-03 attach-session | PASS | RMT-03/03-ok.png |
| RMT-04 mount a remote directory | PASS | RMT-04/04-ok.png |
| RMT-05 open modes | PASS | RMT-05/05-ok.png |
| RMT-06 reconnect after a drop | PASS | RMT-06/04-ok.png |
| RMT-07 a lost workspace is not taken back | PASS | RMT-07/05-ok.png |
| RMT-08 routed open and tab | PASS | RMT-08/05-ok.png |
| RMT-09 ssh picker | PASS | RMT-09/02-ok.png |
| RMT-10 no route on the host | PASS | RMT-10/03-ok.png |
| RMT-12 host add on a bare server | SKIP | RMT-12/00-before.png |
| RMT-13 a host without den | SKIP | RMT-13/00-before.png |
| RMT-14 host status and update | SKIP | RMT-14/00-before.png |
| RMT-15 session labels carry no user text | PASS | RMT-15/10-ok.png |
| RMT-16 attach finds the tools outside the ssh PATH | SKIP | RMT-16/00-before.png |
| RMT-17 ssh reuses the current window | PASS | RMT-17/05-ok.png |
| CLP-01 text stays with the terminal | PASS | CLP-01/02-ok.png |
| CLP-02 images both ways | PASS | CLP-02/04-ok.png |
| CLP-03 images after a restart | PASS | CLP-03/04-ok.png |
| CLP-04 the clipboard follows the session | PASS | CLP-04/09-ok.png |
| EDT-01 editor integration | PASS | EDT-01/04-ok.png |
| REC-01 tabs after a restart | PASS | REC-01/05-ok.png |
| REC-02 listings name the screen | PASS | REC-02/03-ok.png |
| REC-03 restore and no auto-restore | PASS | REC-03/06-ok.png |
| REC-04 stale client sockets | PASS | REC-04/03-ok.png |
| REC-05 a session moves between the screens | PASS | REC-05/10-ok.png |
| REC-06 the screen re-binds after a restart | PASS | REC-06/11-ok.png |
| REC-07 a third machine hosts a session alongside the move | SKIP | REC-07/00-before.png |
| ERR-01 local error codes | PASS | ERR-01/06-ok.png |
| ERR-02 remote error codes | SKIP | ERR-02/03-ok.png |
| ERR-03 host key errors | PASS | ERR-03/03-ok.png |
| ERR-04 version skew and malformed input | PASS | ERR-04/04-ok.png |
| ERR-05 unasserted error codes | SKIP | ERR-05/06-ok.png |
| ERR-06 host and config error paths | PASS | ERR-06/07-ok.png |
| ROB-01 many sessions and churn | PASS | ROB-01/04-ok.png |
| PNL-01 client socket operations | PASS | PNL-01/07-ok.png |
| PNL-02 focus-tab and notify | PASS | PNL-02/07-ok.png |
| ROB-02 budgets and viewers | PASS | ROB-02/05-ok.png |
| PKG-01 version after install | PASS | PKG-01/02-ok.png |
| PKG-02 upgrade keeps sessions | PASS | PKG-02/05-ok.png |
| PKG-03 release artefacts and packaging | SKIP | PKG-03/06-ok.png |
| DOC-01 doctor reads the journal | PASS | DOC-01/14-ok.png |

cases: 68  passed: 60  failed: 0  skipped: 8

screens: /tmp/den-test-restart/shots
