# den software test report (draft)

Run: 20261227T201743-23645

Version under test: den 0.11.0

Mode: restart=1 remote=panda@den-b headless=none docker=none headless_local=0 isolated=0 jobs=1 worker=none only=all

Visual cases store grim screenshots in `shots/<CASE>/` and tesseract checks new screen text for errors. Headless cases use exit codes, JSON, zmx, sockets and files as evidence and do not take screenshots.

| case | result | screenshot |
| --- | --- | --- |
| ENV-01 daemon health and socket privacy | PASS | - |
| ENV-02 CLI commands, version and help | PASS | - |
| ENV-03 daemon down | PASS | - |
| SES-01 listings | PASS | - |
| SES-02 kill semantics | PASS | - |
| SES-03 session input and capture | PASS | - |
| SES-04 session kinds and gate | PASS | - |
| SES-05 a hand-killed session cascades | PASS | SES-05/09-ok.png |
| SES-06 a tab end preserves a shared screen | PASS | SES-06/11-ok.png |
| PRJ-01 open and focus a workspace | PASS | - |
| PRJ-02 dirs and picker | PASS | PRJ-02/05-ok.png |
| PRJ-03 autostart | PASS | - |
| PRJ-04 picker without fzf | SKIP | - |
| PRJ-05 headless detached workspace | SKIP | - |
| TOOL-01 tab basics | PASS | - |
| TOOL-02 tab environment | PASS | - |
| TOOL-03 headless detached tabs | SKIP | - |
| TOOL-04 derived and configured tab presence | SKIP | - |
| WIN-01 focus a live screen | PASS | WIN-01/03-ok.png |
| WIN-02 attach and restore | PASS | WIN-02/04-ok.png |
| WIN-03 titles and launcher | PASS | WIN-03/19-ok.png |
| WIN-04 claim and hand-back | PASS | WIN-04/05-ok.png |
| WIN-05 focus with no active output | PASS | WIN-05/04-ok.png |
| WIN-06 a reopened screen shows the plain title | PASS | WIN-06/12-ok.png |
| STA-01 status recording | PASS | - |
| STA-02 status relay | PASS | STA-02/07-ok.png |
| EVT-01 event stream | PASS | - |
| CFG-01 config validation | PASS | - |
| CFG-02 config reload and colours | PASS | CFG-02/09-ok.png |
| CFG-03 config option behaviors | PASS | - |
| RMT-01 host registration | PASS | - |
| RMT-02 ssh sessions | PASS | RMT-02/04-ok.png |
| RMT-03 attach-session | PASS | - |
| RMT-04 mount a remote directory | PASS | - |
| RMT-05 open modes | PASS | RMT-05/05-ok.png |
| RMT-06 reconnect after a drop | PASS | RMT-06/05-ok.png |
| RMT-07 a lost workspace is not taken back | PASS | RMT-07/05-ok.png |
| RMT-08 routed open and tab | PASS | RMT-08/08-ok.png |
| RMT-09 ssh picker | PASS | RMT-09/02-ok.png |
| RMT-10 no route on the host | PASS | RMT-10/08-ok.png |
| RMT-11 session host without a compositor | SKIP | - |
| RMT-12 host add on a bare server | SKIP | - |
| RMT-13 a host without den | SKIP | - |
| RMT-14 host status and update | SKIP | - |
| RMT-15 session labels carry no user text | PASS | RMT-15/10-ok.png |
| RMT-16 attach finds the tools outside the ssh PATH | SKIP | - |
| RMT-17 ssh reuses the current screen | PASS | RMT-17/09-ok.png |
| CLP-01 text stays with the terminal | PASS | - |
| CLP-02 images both ways | PASS | CLP-02/06-ok.png |
| CLP-03 images after a restart | PASS | CLP-03/04-ok.png |
| CLP-04 the clipboard follows the session | PASS | CLP-04/09-ok.png |
| EDT-01 editor integration | PASS | - |
| EDT-02 editor without nvim | SKIP | - |
| REC-01 tabs after a restart | PASS | REC-01/05-ok.png |
| REC-02 listings name the screen | PASS | REC-02/04-ok.png |
| REC-03 restore and no auto-restore | PASS | REC-03/06-ok.png |
| REC-04 stale client sockets | PASS | - |
| REC-05 a session moves between the screens | PASS | REC-05/10-ok.png |
| REC-06 the screen re-binds after a restart | PASS | REC-06/11-ok.png |
| REC-07 a third machine hosts a session alongside the move | SKIP | - |
| ERR-01 local error codes | PASS | - |
| ERR-02 remote error codes | SKIP | - |
| ERR-03 host key errors | PASS | - |
| ERR-04 version skew and malformed input | PASS | - |
| ERR-05 unasserted error codes | PASS | - |
| ERR-06 host and config error paths | PASS | - |
| ERR-07 dead registered host after restart | PASS | - |
| ROB-01 many sessions and churn | PASS | - |
| PNL-01 client socket operations | PASS | PNL-01/11-ok.png |
| PNL-02 focus-tab and notify | PASS | PNL-02/10-ok.png |
| ROB-02 budgets and viewers | PASS | ROB-02/11-ok.png |
| PKG-01 version after install | PASS | - |
| PKG-02 upgrade keeps sessions | SKIP | - |
| PKG-03 release artefacts and packaging | PASS | - |
| DOC-01 doctor reads the journal | PASS | - |
| RMT-18 port forward to a host service | PASS | - |
| DOCKER-01 docker machine smoke | SKIP | - |
| DOCKER-02 no systemd or optional tools | SKIP | - |

cases: 78  passed: 63  failed: 0  skipped: 15

screens: /tmp/den-test-restart/shots
