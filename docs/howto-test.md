# How to test a release

Short routine for a normal release. The long version is DEN-STP-001 (plan) and
DEN-STD-001 (a procedure per case). This page is what you actually do.

## The short path

```bash
# 1. build gate, one minute
cargo test --workspace && cargo clippy --workspace --all-targets && cargo fmt --all --check

# 2. install, then the automated cases of the machine you sit at
scripts/test-release.sh --local

# 3. on the same machine, the manual residue below (about 30 minutes)

# 4. both machines up, same version: the two-machine cases
scripts/test-release.sh --remote <user>@<client-host>

# 5. restart and upgrade cases, last, because they disturb the machine
scripts/test-release.sh --remote <user>@<client-host> --restart

# 6. file the report the script wrote
ls target/test-reports/*/software-test-report.md
```

Under an hour with both machines on the desk. Steps 4 and 5 are the only ones that
need both screens.

## What the script does

It runs the `auto` cases of DEN-STD-001 - 26 on one machine, more with `--remote` -
and writes:

```
target/test-reports/<stamp>/software-test-report.md   draft STR, read this
target/test-reports/<stamp>/results.ndjson            one line per step
```

It is deliberately conservative:

- it creates its own project in a temp dir and only kills sessions it created;
- it clears `DEN_SESSION`, `DEN_PROJECT`, `DEN_ROUTE` and friends for its own calls,
  so it cannot be routed into your running session;
- it backs up `den.toml` and `hosts.toml` and restores them on exit, including on
  Ctrl-C;
- modes that disturb something are opt-in: `--restart` stops and starts the daemon,
  `--remote` needs the other PC.

Flags: `--local` (default), `--remote USER@HOST`, `--restart`, `--all`,
`--only ENV,CFG` for a subset, `--out DIR`, `--list`, `--dry-run`.

Exit code is 1 when a case failed, so it can be a CI step on one machine.

### Reading the result

| in the report | meaning |
| --- | --- |
| PASS | every step of the case held |
| FAIL | a step did not; the step line names the command and the first lines of output |
| SKIP | not run here, with the reason; `manual residue` lists them together |

A case whose whole point is drawing a window is skipped when the machine has no
active output (`niri` reports no active workspace). That is honest: a local focus
cannot be verified there, see KI-01 below.

## The manual residue

Do these by hand, in this order. Each names its case in DEN-STD-001.

1. `WIN-03` - set `[tab_title] mode` to `keep`, `tool`, `icon`, reload each time, open
   a tool, look at the tab title. Same for `[launcher] command` as a string and as an
   array with two arguments.
2. `PRJ-02` - `den pick`, choose a project, see it focus.
3. `SES-04` - a session whose command is `den gate -- <cmd>`: the command must not run
   until you attach.
4. `STA-02` - with a remote project open, send an OSC 7501 on the host, see the status
   in the client's panel.
5. `EDT-01` - in a remote neovim tab: plugin tool mapping, `yy`, `wl-paste` on the
   client.
6. `CLP-01` - clipboard text both ways (`wl-paste`, `wl-copy`).
7. `RMT-05` - `den open --mode mount` and `--mode ssh` for the same remote directory,
   then `--reopen` to switch; `den list -j` on both machines.
8. `RMT-07` / `RMT-08` - takeover refusal and routing: from a remote tab run
   `den open`, `den tool`, `den focus` and watch which screen draws.
9. `RMT-09` - `den ssh <host>` picker, on the first try after `den host add`.
10. `RMT-10` / `WIN-05` - the two KI-01 shapes: viewer without a route, and focus with
    the output off.
11. `ERR-02` - `unreachable-host` (sshd stopped on the client) and `taken-over`.
12. `PNL-01` - panel `open-project`, `ensure-tab` twice, `close`.
13. `ROB-02` - 70 `open-project` requests in a minute on the client socket, and five
    viewers on one session.

Note what you saw for each in one line; that goes into the report.

## Filing the report

```bash
cp target/test-reports/<stamp>/software-test-report.md \
   docs/software-test-report-<version>.md
```

Then, in that file: fill the date, both machine names, the package
(`den-session` or `den-session-bin`), replace the draft note with the reviewer's
name, and add one paragraph per failure with command, observed, expected and the
severity from DEN-STP-001 section 6 (S1 stops the run, S2 blocks the release, S3 and
S4 are recorded). Leave the manual residue table in place and mark each line.

Known deviations KI-01, KI-02 and KI-03 are listed in DEN-STD-001 section 5.2. A run
records them as their case's documented result; only a change in their behaviour is a
finding.

## Letting an agent run it

Paste this after upgrading both machines:

```
Run the release test for den <version> and produce the report.

1. cargo test --workspace, cargo clippy --workspace --all-targets, cargo fmt --all --check.
   Stop and show me the failure if any of them fails.
2. scripts/test-release.sh --local --out /tmp/den-test. Read the draft report.
   For every FAIL: quote the step, run the failing command yourself, and tell me
   whether it is a code defect, an environment problem, or a wrong expectation in
   the docs. Do not change code yet.
3. scripts/test-release.sh --remote <client-user@client-host> and then with --restart.
4. Take the manual residue list from docs/howto-test.md, and for each item either run
   it (if you can do it without a human at a screen) or write the exact keystrokes I
   should do, one item at a time.
5. Write docs/software-test-report-<version>.md from the draft: summary table, every
   failure with command/observed/expected/severity, the manual results I gave you,
   and the known deviations per DEN-STD-001 5.2. Do not commit anything.

Ask me before anything that would kill a session you did not create, restart the
daemon, or write outside /tmp.
```

What an agent can do on its own: L1, the script runs, reading `den list -j`,
`niri msg --json`, `ss`, `wl-paste`, comparing versions and checksums, writing the
report. What it cannot: look at a tab title, choose in `fzf`, answer a host-key
prompt, or judge a colour - those stay with you.

## When to run more than the short path

| change touches | add |
| --- | --- |
| `crates/daemon/src/server/`, routing, viewers, clipboard | `--remote` before the release |
| registry, window correlation, restore | `--restart`, plus WIN-01 and WIN-02 by hand |
| packaging, `den.service`, the install script | PKG-02 with a real package upgrade |
| protocol types | ERR-04 with the previous binary kept aside |
| `den.nvim` | EDT-01 |
