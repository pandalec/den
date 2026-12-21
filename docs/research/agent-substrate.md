# den as a substrate for coding agents - research note

Status: research, no build decision. Written 2026-12-21. Tracked in issue #31.

The question: could den be the substrate for coding agents - the thing that
keeps an agent's sessions alive, observable and takeable?

## Why

A coding agent needs what a human needs from den, minus the drawing: sessions
that survive a dropped link, attach, an event stream, and one trust model
instead of a new one. Issue #31 sketches `den agent run <spec>`: a supervised
zmx session with a job spec, dedicated credentials, an audit trail from `den events`,
and takeover - attaching hands the terminal to the human, the agent waits.

## What den has today

- Sessions and attach. Every launch becomes a tracked zmx session; "no op runs
  anything outside the session model" (docs/protocol.md). `den attach <session>`
  forces a new screen or tab; `open` with `"attach": true` hands the client an
  argv to run `zmx attach` itself (crates/daemon/src/sessions.rs).
- An event stream. `den events` is one-way NDJSON (crates/cli/src/client.rs,
  `events_stream`; `Event` enum in crates/protocol/src/lib.rs): `session-updated`,
  `session-ended`, `status-changed`, `notification`, `gap`, with `seq`/`since`
  for reconnect and a 1024-event ring buffer (docs/protocol.md).
- ssh-only transport. Remote channels are plain `ssh`/`scp`; dend serves a unix
  socket, peer-uid checked, and opens no ports (docs/protocol.md Transport;
  README, "Security and trust"). `den host add` pins a confirmed host key
  (crates/daemon/src/ssh.rs).
- A journal. `~/.local/state/den/journal.log`, append-only, mode 0600, replayed
  at startup (crates/journal/src/lib.rs, crates/daemon/src/journal.rs). It records
  lifecycle, not commands: `session_opened`, `session_ended`, `screen_bound`,
  `claim_placed`, `workspace_opened`, `host_registered` (crates/daemon/src/journal_entry.rs).
- Environment and driving. dend exports `DEN_SESSION`, `DEN_WORKSPACE`, `DEN_KIND`
  into tab sessions - routing hints, not authority (crates/daemon/src/env.rs).
  From outside, `den send` types into a session and `den capture` reads
  scrollback; howto.md, "Scripts and agents", already shows an agent working
  the socket.
- Takeover, in one place. In remote-driven mode a host takes a workspace back
  from a client screen: it ends the client's attach processes and the client
  gets `taken-over` until it reopens the workspace (`claim`). A pending attach
  already expires: `next_attach_recorded` carries `expires_at`, a 60 s TTL
  (crates/daemon/src/server/route_book.rs).

## What is missing for `den agent run <spec>`

- Job specs. No spec format, supervisor or restart policy exists; a spec would
  be new config next to `[[workspace.autostart]]` in den.toml.
- Dedicated credentials and token expiry. The sketch's own ssh key, git identity
  and expiring tokens have no home in den. README: "den adds no credentials and
  opens no ports"; "No telemetry, no second credential store". Launch tokens
  (crates/daemon/src/token.rs) bind a launch to its screen; the type has no expiry
  or scope.
- Takeover arbitration on one machine. `taken-over` and `claim` arbitrate
  host-versus-client in remote-driven mode only; nothing makes an agent yield
  a terminal when a human attaches to the same session.
- A command-level audit trail. `den events` carries metadata only - no session
  output, no environment values (docs/protocol.md, Events) - and the journal
  records lifecycle, not what was typed. "Every command, every host touched"
  does not exist today; the closest is `den send`, whose text is visible in
  the process list (README).

Blocking issues, as named in #31:

- #29, workspace identity. Workspace names hash the machine id and the directory
  (crates/daemon/src/naming.rs, `dir_key_in`, `machine_key`), so the same
  directory is a different workspace name on each host; README: "Each machine
  names its own workspaces". A spec cannot name a workspace portably until #29 lands.
- #22, the journal. This one appears landed: the journal exists and is replayed
  at startup (crates/daemon/src/journal.rs, `Journal::start`). It is a state
  journal, not an audit log.

## Recommendation

No - not as a feature now.

- An agent can already be a client of the socket (howto.md says so); `den agent
  run` would supervise what any script starts with `den open <workspace> -- <cmd>`.
- The sketch's dedicated credentials would make den a credential store, against
  the trust model the README states and phone-access.md protects.
- The prerequisites are not met: #29 is open, and the audit trail the issue
  wants is not what the journal or `den events` record. Takeover exists only
  across machines, not between a human and an agent on one machine.

Revisit when #29 lands. Until then den keeps the invariants below, so a future
proposal starts from a substrate that already answers the fear about agents on
remote machines: ssh is the only transport, the user's ssh config the only trust root.

## Rules an agent substrate must keep

Derived from how den works today; any `den agent` proposal takes these as
acceptance criteria:

- ssh-only transport, no new listeners. The daemon socket stays a unix socket
  with a peer-uid check; remote channels stay plain ssh with `BatchMode=yes`,
  and den never weakens host key checking (README).
- No new credentials. An agent runs with the user's own ssh keys and git
  identity; den stores no second credential, mints no authorizing token.
- Every launch is a tracked session, no side channel: an agent's program runs
  in zmx, visible in `den list`, killable with `den kill`. Scripts and agents
  get no confirmation question (README), so the journal and events answer for
  what an agent did.
- Metadata only in events: no session output, no environment values; any audit
  beyond that is a separate decision.
- Human takeover wins. Attaching hands the terminal to the human, the way
  `claim` takes a workspace back from a client screen; the agent waits, and
  `DEN_*` stays routing hints, not authority.
- `den send` text stays out of secrets: it passes as a process argument,
  visible in the process list (README, docs/howto.md).

## Open questions

- Whether an audit of "every command" can exist without recording session
  output, which the event stream refuses to carry today.
- Whether a job spec belongs in den.toml or outside den, in the agent's own
  tooling.
- What takeover means mid-command: wait, or interrupt.

## Non-goals

den runs no agent runtime, no supervisor, no credential store and no token
service for this. If an agent needs those today, it brings them itself and
stays a client of the same socket, like the panel and the editor plugins.
