# den software test report 0.10.2

Date: 2026-12-20
Guests: den-a (ssh 127.0.0.1:2222), den-b (ssh 127.0.0.1:2223).
Build under test: commit `4554e93` (packaging pkgver bump on top of `2e348e7`
orphaned window adoption), working tree binaries `target/release/den`
and `target/release/dend`, version 0.10.2, installed as `/usr/bin/den` and
`/usr/bin/dend` on den-a and den-b.
Harness: `scripts/den_test/run.py` (Python), run inside den-a's niri session through
`scripts/vm-den-test.sh exec a`.
Reviewer: run driven by Mistral Vibe at the maintainer's request.

## Why this run exists

0.10.2 fixes #62: when dend restarts (package update, crash), ghostty owner
processes that hold the D-Bus names for each workspace's class are orphaned
or killed. Existing den windows become invisible to the new daemon, which
spawns duplicate windows instead of adopting the existing ones. On startup,
den now scans for `den.s*` windows, matches them to live zmx sessions by
app_id, and ensures each matching class has a running owner process.

## Passes

| pass | command | cases | passed | failed | skipped |
| --- | --- | --- | --- | --- | --- |
| local | `run.py --local` | 63 | 31 | 0 | 32 |
| remote | `run.py --remote panda@den-b` | 63 | 50 | 0 | 13 |
| restart | `run.py --remote panda@den-b --restart` | 63 | 58 | 0 | 5 |

Note: the first remote lane run had one flake (STA-02, "workspace session has
no screen" under lane load - a known timing-sensitive case). STA-02 passed in
isolation and the full remote lane passed on re-run.

Run: 20261220T143113

Version under test: den 0.10.2

Modus: restart=1 remote=panda@den-b only=all

Every step is photographed in `shots/<CASE>/`, and tesseract reads the screen back: a step whose new text carries an error fails its case, unless the case expects failures. The screen below is the last step of the case.

| case | result | screen |
| --- | --- | --- |
| ENV-01 daemon health and socket privacy | PASS | ENV-01/08-ok.png |
| ENV-02 CLI commands, version and help | PASS | ENV-02/11-ok.png |
| ENV-03 daemon down | PASS | ENV-03/04-ok.png |
| SES-01 listings | PASS | SES-01/09-ok.png |
| SES-02 kill semantics | PASS | SES-02/08-ok.png |
| SES-03 session input and capture | PASS | SES-03/04-ok.png |
| SES-04 session kinds and gate | PASS | SES-04/03-ok.png |
| SES-05 a hand-killed session cascades | PASS | SES-05/09-ok.png |
| PRJ-01 open and focus a workspace | PASS | PRJ-01/06-ok.png |
| PRJ-02 dirs and picker | PASS | PRJ-02/05-ok.png |
| PRJ-03 autostart | PASS | PRJ-03/03-ok.png |
| TOOL-01 tab basics | PASS | TOOL-01/08-ok.png |
| TOOL-02 tab environment | PASS | TOOL-02/03-ok.png |
| WIN-01 focus a live screen | PASS | WIN-01/03-ok.png |
| WIN-02 attach and restore | PASS | WIN-02/04-ok.png |
| WIN-03 titles and launcher | PASS | WIN-03/10-ok.png |
| WIN-04 claim and hand-back | PASS | WIN-04/02-ok.png |
| WIN-05 focus with no active output | PASS | WIN-05/03-ok.png |
| WIN-06 a reopened screen shows the plain title | PASS | WIN-06/12-ok.png |
| STA-01 status recording | PASS | STA-01/04-ok.png |
| STA-02 status relay | PASS | STA-02/04-ok.png |
| EVT-01 event stream | PASS | EVT-01/02-ok.png |
| CFG-01 config validation | PASS | CFG-01/05-ok.png |
| CFG-02 config reload and colours | PASS | CFG-02/06-ok.png |
| RMT-01 host registration | PASS | RMT-01/02-ok.png |
| RMT-02 ssh sessions | PASS | RMT-02/03-ok.png |
| RMT-03 attach-session | PASS | RMT-03/03-ok.png |
| RMT-04 mount a remote directory | PASS | RMT-04/03-ok.png |
| RMT-05 open modes | PASS | RMT-05/05-ok.png |
| RMT-06 reconnect after a drop | PASS | RMT-06/01-ok.png |
| RMT-07 a lost workspace is not taken back | PASS | RMT-07/05-ok.png |
| RMT-08 routed open and tab | PASS | RMT-08/04-ok.png |
| RMT-09 ssh picker | PASS | RMT-09/02-ok.png |
| RMT-10 no route on the host | PASS | RMT-10/02-ok.png |
| RMT-12 host add on a bare server | SKIP | RMT-12/00-before.png |
| RMT-13 a host without den | SKIP | RMT-13/00-before.png |
| RMT-14 host status and update | SKIP | RMT-14/00-before.png |
| RMT-15 session labels carry no user text | PASS | RMT-15/10-ok.png |
| RMT-16 attach finds the tools outside the ssh PATH | SKIP | RMT-16/00-before.png |
| RMT-17 ssh reuses the current window | PASS | RMT-17/05-ok.png |
| CLP-01 text stays with the terminal | PASS | CLP-01/02-ok.png |
| CLP-02 images both ways | PASS | CLP-02/03-ok.png |
| CLP-03 images after a restart | PASS | CLP-03/04-ok.png |
| CLP-04 the clipboard follows the session | PASS | CLP-04/09-ok.png |
| EDT-01 editor integration | PASS | EDT-01/04-ok.png |
| REC-01 tabs after a restart | PASS | REC-01/05-ok.png |
| REC-02 listings name the screen | PASS | REC-02/03-ok.png |
| REC-03 restore and no auto-restore | PASS | REC-03/03-ok.png |
| REC-04 stale client sockets | PASS | REC-04/01-ok.png |
| REC-05 a session moves between the screens | PASS | REC-05/10-ok.png |
| REC-06 the screen re-binds after a restart | PASS | REC-06/11-ok.png |
| REC-07 a third machine hosts a session alongside the move | SKIP | REC-07/00-before.png |
| ERR-01 local error codes | PASS | ERR-01/05-ok.png |
| ERR-02 remote error codes | PASS | ERR-02/03-ok.png |
| ERR-03 host key errors | PASS | ERR-03/03-ok.png |
| ERR-04 version skew and malformed input | PASS | ERR-04/04-ok.png |
| ROB-01 many sessions and churn | PASS | ROB-01/04-ok.png |
| PNL-01 client socket operations | PASS | PNL-01/07-ok.png |
| ROB-02 budgets and viewers | PASS | ROB-02/04-ok.png |
| PKG-01 version after install | PASS | PKG-01/02-ok.png |
| PKG-02 upgrade keeps sessions | PASS | PKG-02/01-ok.png |
| PKG-03 release artefacts and packaging | PASS | PKG-03/06-ok.png |
| DOC-01 doctor reads the journal | PASS | DOC-01/14-ok.png |

cases: 63  passed: 58  failed: 0  skipped: 5

screens: /tmp/den-test-restart/shots

## SES-06 shared-screen regression - 2026-12-21

Build under test: working tree based on `0239ad7`. The deterministic daemon
tests were run on the development host. The live case ran in the disposable
den-a VM (`scripts/vm-den-test.sh`), first with pre-fix 0.10.4 binaries built
from `0239ad7`, then with the patched working-tree binaries (the `a session
drop` marker present in `dend`, md5-verified after install).

The original reproduction command was:

`cargo test -p den-daemon server::tests::journal_cascade::a_tab_end_does_not_close_a_screen_shared_with_a_live_tab -- --exact --nocapture`

| stage | result | evidence |
| --- | --- | --- |
| before fix | FAIL | 0 passed, 1 failed: `ending one tab must not close the screen used by its live sibling` |
| before fix, extended tests | FAIL | Detached `0239ad7` with only test changes and a fresh target: 18 passed, 3 failed. Natural exit, `den kill`, and simultaneous exit failed; simultaneous exit issued `[ScreenId(5), ScreenId(5)]` instead of one close. |
| before fix, replay compatibility | FAIL | `server::reconcile::tests::a_shared_screen_close_waits_for_the_last_open_session`: an older shared-screen marker incorrectly pended a close. |
| after fix, original command | PASS | 1 passed, 0 failed. |
| after fix, cascade suite | PASS | `cargo test -p den-daemon server::tests::journal_cascade -- --nocapture`: 21 passed, 0 failed. |
| after fix, replay compatibility | PASS | `server::reconcile::tests::a_shared_screen_close_waits_for_the_last_open_session`: 1 passed, 0 failed. |
| after fix, daemon suite | PASS | `cargo test -p den-daemon`: 604 passed, 0 failed, 3 ignored. |
| live SES-06, pre-fix 0.10.4 in den-a | FAIL | `run.py --local --only SES-06`: the second tab closes itself, then `the first tab keeps its screen` fails with `window_alive=false`; the shared window was closed under the live tab. |
| live SES-06, patched tree in den-a | PASS | `run.py --local --only SES-06`: 11 checks pass, exit 0; the window stays open with the remaining tab. |

`python3 -m py_compile scripts/den_test/cases/test_ses.py scripts/den_test/run.py`
passed, and `python3 scripts/den_test/run.py --list` lists SES-05 and SES-06.

The first live version of the case also killed both tabs and expected the
window to close after the last one. The journal showed the workspace session
holds a registry binding to the same niri screen as its tabs (one
`screen_bound` screen id for the project and both tabs), so that expectation
was wrong: the window stays open while any user remains. The case now has the
second tab close itself (its command exits normally when the run signals a
flag file, the scripted equivalent of quitting an app with ctrl-q) and asserts
the window stays open with the remaining tab.
