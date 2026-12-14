# dend - the daemon

Server half of den. Companion docs: `den-design.md` (system overview,
including security §14) and `den-cli-design.md` (the human client). This doc
does not repeat the overview; it specializes the server side.

## 1. Role and boundary

dend is a **single-user, single-process daemon** that owns all live state:

| State | Owner |
| --- | --- |
| session <-> window registry | dend (persisted `~/.local/state/den/registry.json`) |
| session table (local + remote) | dend (derived from zmx poll + remote polls) |
| host registry, provisioning state | dend |
| sshfs mount lifecycle | dend |
| event bus | dend |
| niri / Ghostty / ssh access | **only dend** - no client touches them directly |

Clients (den CLI, noctalia service, nvim plugin, agents) are thin, stateless,
and interchangeable; they speak JSON ops + NDJSON events over
`$XDG_RUNTIME_DIR/den.sock` and hold nothing between calls.

Consequences of the boundary:

- dend never runs as root or a system-wide service (§14.1.7) - it manages
  one user's sessions on one seat.
- dend never prompts: every outward connection is `BatchMode`; unauthenticated
  or unreachable targets degrade, never block.
- dend is the security boundary for side effects (§14.1.5): the fixed op set
  is the attack surface, not any client's capabilities.

## 2. Workspace layout

One repo, one package, three crates, two installed binaries:

```
den/
  crates/protocol/    # op/event types, serde, error taxonomy, shared
                      # config parsing, socket location, zmx IPC framing
  crates/daemon/      # bin: dend
  crates/cli/         # bin: den (see den-cli-design.md)
```

- `protocol` holds what both binaries must agree on: shapes, plus the few
  pure functions that must never diverge (config parsing for `den config
  check`, the socket path and its ownership checks, directory
  normalization, zmx's socket location and framing). No I/O beyond reading
  files and checking ownership, no daemon internals.
- One `cargo install` yields both binaries; `den daemon` re-execs `dend`
  (convenience, not a second code path).

**Why one repository, not two:** den and dend change together or they are
broken together - every protocol change touches protocol types, daemon
handlers, and CLI commands in one commit, so client/daemon version skew
cannot ship (the docker/dockerd split-repo failure mode). The split
arguments don't apply: no separate release cadence, no independent
consumers (third parties speak the socket protocol, not a library), and
heavy dependencies already isolate in the daemon crate. **Split trigger
for later:** a stabilized protocol published as a crates.io artifact, or a
second daemon/client family - extract `crates/protocol` then, not now.

## 3. Modules

| Module | Responsibility | Key rules |
| --- | --- | --- |
| `coupler` | WM abstraction (`Coupler` trait per overview §4.1); niri backend v1 | auto-reconnect; snapshot reconcile on any stream death |
| `terminal` | `Terminal` trait; Ghostty implementation: `+new-window`/`+new-tab`, `present-surface` refinement, surface-id env var, terminfo name | argv-only builders; surface ids validated before they reach a command line; titles sanitized |
| `registry` | session <-> window map, pending-token correlation, persistence | single-writer (one task owns mutations); reconcile by token, never trust WM ids; pending launches expire after the grace window (default 5 s) and are swept - a token seen after expiry re-correlates via the snapshot sweep, which also scans live titles for expired-but-matching tokens |
| `sessions` | zmx integration: poll `zmx list`, launch with gate, send/capture pass-throughs | labels set at creation only; slug whitelist on names |
| `remote` | host registry, `host add` provisioning, per-host ssh polls | one hardened quoting fn for every remote command (§14.1.1); bounded ControlPersist |
| `api` | unix socket server: request/reply + event subscribe | socket `0600` in a private directory; peer uid checked per connection; typed errors |
| `events` | event bus, NDJSON fan-out | metadata only - never session content (§14.1.6) |
| `status` | OSC status tailing for `kind=tool` sessions (M4): `7501;<state>` verbatim, OSC 9;4 progress (0 idle, 1/3 working, 2 error, 4 paused), OSC 9 / 777 notifications -> `blocked` | tails die with sessions; restarted on reattach; den's own tail is not counted as an attached client |
| `config` | TOML load/validate, hot-reload via op | unknown keys are errors, not warnings; parsing lives in the shared protocol crate so the CLI's `config check` works with the daemon down |

The `Coupler` trait has a fake implementation for tests - the correlation
and focus state machines are exercised against a scripted window environment,
no compositor needed. `Terminal` only builds argv, so its tests assert the
argv shapes and the fake session runner records what would have been
launched.

## 4. Startup, shutdown, crash recovery

Startup order (each step fails loudly to stderr/log and aborts if broken):

1. load config; validate
2. create `den.sock` in `$XDG_RUNTIME_DIR` (else a private
   `<tmp>/den-<uid>`, created 0700 and refused if not owned by the user or
   open to others); explicit `0600`; refuse if one already answers - a
   second dend never silently takes over
3. pick the coupler from `[wm] backend` (`auto` = detect); connect;
   `snapshot()`; load registry.json (an unreadable file is moved aside to
   `registry.json.corrupt-<time>`, never overwritten); reconcile (token
   match against snapshot titles; drop orphans)
4. start zmx poll + remote host polls (jittered)
5. open for clients; emit `daemon-started`

Shutdown (SIGTERM): tear down `status` tails, flush pending registry
writes, close socket, leave zmx sessions running - dend's death must never
cost sessions.

Crash recovery is startup: registry.json is written (atomically, off the
async runtime) whenever the session <-> window mapping changes, coalesced
to at most one write per 250 ms; focus and title changes are not persisted
state. A restarted dend reconciles and continues. Sessions and windows survive
regardless (zmx owns the PTYs; niri owns the windows); only the token<->id
mapping is rebuilt.

## 5. Protocol (server side)

- Transport: newline-delimited JSON over the unix socket. One connection per
  client; clients subscribe to events on a dedicated connection.
- Requests map 1:1 to the op set (`list`, `focus`, `open`, `tool`, `ssh`,
  `attach`, `restore`, `kill`, `status`, `host-add`, `dirs`, `send`,
  `capture`, `events`, `config-reload`, `daemon-status`, `env`) - 17 ops, the
  canonical list; the CLI table in den-cli-design.md §2 is its projection.
  **No op executes anything outside the session model - no `exec`-style
  escape hatch, ever (§14.1.5).** (`config check` is deliberately not an
  op: it is a CLI-side parse of the shared config module, usable exactly
  when the daemon is down or refusing to start.)
- Op semantics branch on target locality: `focus` on a **local** session
  focuses its window via the coupler, verified by the focus event; `focus`
  on a **remote** session cannot focus a window on another machine - it
  **reattaches here** (a new Ghostty window running the ssh attach). No op
  ever pretends to control another machine's windows.
- Replies: `ok` + payload, or `err` with a typed code: `ambiguous` (exit 3,
  includes match list), `not-found`, `unreachable-host` (exit 2),
  `spawn-failed`, `no-session`, `not-provisioned`, `unsupported`
  (capability-gated), `focus-unverified`, `invalid-argument` (relative
  directory, option-shaped host name, broken config on reload),
  `unconfirmed` (host-add scanned host keys nobody confirmed yet; `matches`
  lists the fingerprints), `io`.
- Directories: `open`/`tool` take absolute directories only and normalize
  them lexically (`.`/`..`, trailing slashes) before hashing the project
  name; the CLI resolves relative paths against its own cwd first. The hash
  input is the path relative to `$HOME` (`~/Git/den`), or the absolute path
  outside the home.
- Events: monotonic sequence numbers; a client may resubscribe with its last
  seen seq and receive everything it missed since daemon start (bounded
  ring buffer, e.g. 1024). At-least-once delivery, ordered per session.
  **Gap detection:** on ring overflow or a lagging client the daemon emits
  a `gap` event (the last contiguous seq delivered); a correct client
  responds by resyncing via `list` - the noctalia poll fallback is this
  resync path, not an ad-hoc workaround. Missed events are therefore never
  silent.

## 6. Concurrency model

- One tokio runtime; async only at the edges (child processes, sockets,
  timers).
- Registry mutations serialized through a single owning task (actor-style
  `mpsc`); everything else reads snapshots. This kills the correlation race
  class by construction.
- Coupler event loop is the only consumer of WM events; it feeds the
  registry actor. Every (re)connected niri stream starts with the full
  window list, which the actor reconciles in order with what follows;
  reconnects back off from 200 ms to 10 s; unknown event types are skipped.
- Table refreshes (`zmx list` + swap) are serialized; automatic tab
  restores run on one background worker, never in the poll loop.
- Every child process (zmx, ghostty, gdbus, ssh, scp) runs with a deadline
  and is killed on timeout; niri requests time out after 5 s.
- Remote polls are independent tasks with jittered intervals; a hung ssh
  (shouldn't happen with BatchMode + ConnectTimeout) never blocks others.

## 7. Degradation modes

| Failure | Behavior |
| --- | --- |
| zmx down | sessions list empty + `no-session` errors; launches fail with `spawn-failed`; registry preserved |
| niri gone (crash mid-session) | coupler reconnect loop with backoff; ops return an error until back; registry reconciled from the new stream's window list |
| Ghostty gone | launches fail; focus of registry hits still works once Ghostty returns; attach deferred |
| remote host down | the host keeps its last known session list; `den daemon status` reports it unreachable with the last error and last successful poll; local sessions unaffected |
| fzf missing | CLI-side concern; daemon never calls fzf |
| socket busy (second dend) | abort with clear error - never silent takeover |

Degradation is visible, never silent - the Ghostty `present-surface` lesson
applied at every layer: every op either works, or returns a typed error.

## 8. Observability

- `tracing` logs to stdout/stderr: the journal when dend runs under niri or
  systemd. `RUST_LOG` filters (default `info`). No log files.
- Never logged: session output, env values, key material (§14.1.6).
- `den daemon status` (client op `daemon-status`): uptime, backend, host
  health (reachable, last successful poll, last error), registry size, last
  reconcile - the first debugging step.
- Failed spawns report the command, exit status and stderr (e.g. "`zmx
  kill` failed (exit status: 1): ..."), in replies and logs.

## 9. Testing strategy

- `protocol`: round-trip and backward-compat tests (JSON fixtures checked in
  - they are the compatibility contract with noctalia/nvim).
- `coupler`/`term` fakes: scripted window environments driving registry
  state-machine tests: open/close/title-race/snapshot-reconcile, plus the
  two pending-token GC cases - window never appears (eviction within the
  grace window) and window appears after grace expiry (late correlation
  via the snapshot sweep).
- quoting fn: property tests with hostile strings (§14.1.1).
- hardening test: no ssh invocation without BatchMode/known-hosts flags
  (§14.1.8).
- one smoke suite run against the real stack (niri + zmx + ghostty) executed
  manually per milestone; the M1 acceptance checklist from the overview.
