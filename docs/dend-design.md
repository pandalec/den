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
  crates/protocol/    # op/event types, serde, error taxonomy - no logic
  crates/daemon/      # bin: dend
  crates/cli/         # bin: den (see den-cli-design.md)
```

- `protocol` is dependency-only and logic-free: both binaries and future
  third-party clients (noctalia speaks it via the socket anyway) agree on
  shapes without linking daemon internals.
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
| `term` | Ghostty backend: `+new-window`/`+new-tab`, `present-surface` refinement | argv-only spawns; titles sanitized |
| `registry` | session <-> window map, pending-token correlation, persistence | single-writer (one task owns mutations); reconcile by token, never trust WM ids; pending launches expire after the grace window (default 5 s) and are swept - a token seen after expiry re-correlates via the snapshot sweep, which also scans live titles for expired-but-matching tokens |
| `sessions` | zmx integration: poll `zmx list`, launch with gate, send/capture pass-throughs | labels set at creation only; slug whitelist on names |
| `remote` | host registry, `host add` provisioning, per-host ssh polls, `tools = "local"` mounts | one hardened quoting fn for every remote command (§14.1.1); bounded ControlPersist |
| `api` | unix socket server: request/reply + event subscribe | socket `0600` explicit; typed errors |
| `events` | event bus, NDJSON fan-out | metadata only - never session content (§14.1.6) |
| `status` | OSC 7501 tailing for `kind=tool` sessions (M4) | tails die with sessions; restarted on reattach |
| `config` | TOML load/validate, hot-reload via op | unknown keys are errors, not warnings; parsing lives in the shared protocol crate so the CLI's `config check` works with the daemon down |

Each trait (`Coupler`, `Term`) gets a fake implementation for tests - the
correlation and focus state machines are exercised against a scripted window
environment, no compositor needed.

## 4. Startup, shutdown, crash recovery

Startup order (each step fails loudly to stderr/log and aborts if broken):

1. load config; validate
2. create `den.sock` (explicit `0600`; refuse if one already answers -
   a second dend never silently takes over)
3. detect coupler backend; connect; `snapshot()`; load registry.json;
   reconcile (token match against snapshot titles; drop orphans)
4. start zmx poll + remote host polls (jittered)
5. open for clients; emit `daemon-started`

Shutdown (SIGTERM): persist registry, tear down `status` tails, close socket,
leave zmx sessions running - dend's death must never cost sessions.

Crash recovery is startup: registry.json was persisted on every mutation,
so a restarted dend reconciles and continues. Sessions and windows survive
regardless (zmx owns the PTYs; niri owns the windows); only the token<->id
mapping is rebuilt.

## 5. Protocol (server side)

- Transport: newline-delimited JSON over the unix socket. One connection per
  client; clients subscribe to events on a dedicated connection.
- Requests map 1:1 to the op set (`list`, `focus`, `open`, `tool`, `ssh`,
  `attach`, `restore`, `kill`, `status`, `host-add`, `dirs`, `send`,
  `capture`, `events`, `config-reload`, `daemon-status`) - 16 ops, the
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
  includes match list), `not-found`, `unreachable-host`, `spawn-failed`,
  `no-session`, `not-provisioned`, `unsupported` (capability-gated).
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
  registry actor.
- Remote polls are independent tasks with jittered intervals; a hung ssh
  (shouldn't happen with BatchMode + ConnectTimeout) never blocks others.

## 7. Degradation modes

| Failure | Behavior |
| --- | --- |
| zmx down | sessions list empty + `no-session` errors; launches fail with `spawn-failed`; registry preserved |
| niri gone (crash mid-session) | coupler reconnect loop; ops return `unsupported`-style error until back; registry reconciled on return |
| Ghostty gone | launches fail; focus of registry hits still works once Ghostty returns; attach deferred |
| remote host down | host marked `unreachable` in session table; its group shows the error (as today's panel); local sessions unaffected |
| fzf missing | CLI-side concern; daemon never calls fzf |
| socket busy (second dend) | abort with clear error - never silent takeover |

Degradation is visible, never silent - the Ghostty `present-surface` lesson
applied at every layer: every op either works, or returns a typed error.

## 8. Observability

- `tracing` structured logs to `~/.local/state/den/logs/` (rotate at 5 MB).
- Never logged: session output, env values, key material (§14.1.6).
- `den daemon status` (client op `daemon-status`): uptime, backend, host
  health, registry size, last reconcile - the first debugging step.
- Every spawn (ghostty, ssh, zmx) logged with argv - argv is the debug
  interface for the coupler and remote modules.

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
