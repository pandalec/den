# den socket protocol

dend speaks newline-delimited JSON over a unix socket. The `den` CLI is one
client. A panel, an editor plugin or a script can be another client. This
document is the reference for writing a client. The types are in
[`crates/protocol/src/lib.rs`](../crates/protocol/src/lib.rs). If this text
and the code disagree, the code is right - please open an issue.

Wire names use the frozen v2 vocabulary: op tags, field names, kind values,
error codes and event tags use `workspace`, `tab`, `screen` and `host` (for
example the `tab` op, the `workspace` field, the kind values
`workspace`/`tab`, and the error code `claimed-by-other`). The user-facing
words are the frozen five - workspace, session, tab, screen, host - see
[vocabulary.md](vocabulary.md). The prose in this document uses the frozen
words; the literal names in backticks in the tables are the v2 wire names.
Legacy v1 wire, CLI, config, environment and zmx label forms are removed.
Retired ops and required fields are rejected; retired optional fields are
ignored and never honored as aliases.

## Transport

- Socket: `$XDG_RUNTIME_DIR/den.sock`. Without `XDG_RUNTIME_DIR`, dend uses a
  private `<tmp>/den-<uid>/den.sock` (mode 0700, owner-checked).
- Only the owning user can connect. dend checks the peer uid of every
  connection and drops all others. There is no other authentication.
- dend serves 128 connections at once. Beyond that, new connections are
  refused.
- One JSON object per line, UTF-8, `\n` terminated, in both directions.
- A request line is at most 24 MiB. A line over the cap gets no reply:
  dend closes the connection.
- A connection is request and reply. Send one request line, then read one
  reply line, and repeat. A malformed request gets an `io` error reply. The
  connection stays open.
- The `events` op is the exception. It turns the connection into a one-way
  event stream (see Events). Use a separate connection for it.

## Requests

Every request is an object with an `op` tag. You can omit the fields that are
marked optional.

| op              | fields                                                                    | does                                                                  |
| --------------- | ------------------------------------------------------------------------- | --------------------------------------------------------------------- |
| `list`          | `kind`?, `host`?                                                          | merged local + remote session table                                   |
| `focus`         | `session`                                                                 | focus the session's screen, or reattach it                            |
| `open`          | `dir`?, `cmd`? (array), `attach`? (bool), `mode`? (`auto`, `ssh` or `mount`), `reopen`? (bool) | workspace session for `dir` (absolute, or `host:path`): focus or create |
| `open-detached` | `dir`?, `cmd`? (array)                                               | create or reuse the workspace sessions without focusing or spawning a screen; used by the remote launcher before `attach-session` |
| `mount`         | `target` (`host:path`)                                                    | mount a remote host directory locally via sshfs                       |
| `port`          | `target` (`host:port`)                                                    | forward a host port to 127.0.0.1 here through the shared ssh connection and print the local endpoint |
| `tab`          | `name`, `dir`, `workspace`?, `argv`? (array), `env`? (array of `KEY=VALUE`) | tab session as a tab of the workspace screen                           |
| `ssh`           | `host`, `args`? (array), `plain`? (bool), `attach`? (bool)                | durable ssh session in zmx; `args` is the initial remote command only when creating a plain session, not a one-off stdout API; an existing session is reused without running new argv; on a den host: workspace picker (`den ssh --plain`: the plain session); `attach`: take the caller's terminal instead of a screen |
| `attach`        | `session`                                                                 | force a new screen or tab for the session                             |
| `restore`       | `workspace`?                                                                | reattach all sessions of a workspace                                    |
| `kill`          | `sessions` (array), `workspace`? (bool), `force`? (bool)                    | end sessions                                                          |
| `status`        | `session`?                                                                | idle / working / blocked state of tab sessions                       |
| `host-add`      | `user_at_host`, `fingerprint`?, `zmx`? (path to a zmx binary to copy)     | register and provision a remote host                                  |
| `host-status`   | `user_at_host`                                                            | what a host has against what `host-add` would put there: one row per item, one ssh round trip |
| `host-remove`   | `user_at_host`, `keep`? (bool)                                            | unregister a host and remove what `host-add` provisioned; `keep`: only unregister |
| `dirs`          | -                                                                         | folder scan for pickers                                               |
| `tools`         | -                                                                         | sorted configured `[[tools]]` names as a JSON array                   |
| `send`          | `session`, `text`?                                                        | type text into a session                                              |
| `capture`       | `session`, `visible`? (bool), `format`? (`vt` or `html`)                                  | scrollback or what is currently visible                               |
| `events`        | `since`? (seq)                                                            | switch the connection to the event stream                             |
| `config-reload` | -                                                                         | re-read `den.toml`                                                    |
| `daemon-status` | -                                                                         | health, version, host reachability                                    |
| `env`           | `session`, `key`                                                          | read one environment variable of a tracked local session              |
| `ping`          | -                                                                         | the protocol range, den version, backend, architecture and what the host can do as a capability bitfield (what `den ssh` asks a host) |
| `attach-session`| `session`, `route`?, `client`?                                            | create or attach a session by name on this machine (see Remote-driven mode) |
| `attach-existing` | `session`, `created`, `pid`, `route`?, `client`?                         | attach only an exact live session identity; missing or replaced identities return `no-session` without viewer or route changes |
| `detach-viewer` | `session`, `route`                                                          | idempotently forget only the exact viewer/route nonce; never kills the session or a newer route |
| `remote-argv`   | `host`, `session`, `screen`?, `pid`?                                     | ssh argv of one tab of a remote workspace; registers the tab's screen or identifies its existing live wrapper |
| `remote-tab-gone` | `host`, `session`, `pid`?, `start`?                                      | a remote tab ended; pid and start prevent a late notice from forgetting a replacement |
| `open-remote-workspace` | `host`, `workspace`, `screen`?                                       | open a workspace of a den host: the caller is the first tab             |
| `routed`        | `from`, `request`                                                         | `request`, made inside session `from` (draws on the screen it was attached from) |
| `claim`         | `workspace`                                                                 | close this machine's own screen of a workspace                          |
| `clipboard`     | `mime`, `data` (base64)                                                   | write an image onto this machine's clipboard (see Copied images)      |
| `open-url`      | `url`                                                                     | open a link on every client that views a session (see Client socket); `url` must use the `http`, `https` or `mailto` scheme (any letter case), be at most 2048 characters and carry no control characters, or the reply is `invalid-argument` |

Directories must be absolute. dend normalizes them lexically (`.`, `..`,
duplicate and trailing slashes) before it hashes the workspace name. No op runs
anything outside the session model. Every launch becomes a tracked session.

A session address is the full name, `host/name` for a remote session, or a
unique suffix. If an address matches several sessions, the reply is an
`ambiguous` error. The error lists the candidates.

## Replies

A reply is an object with exactly one of two keys:

```json
{"ok": {"session": "abcd1234-den"}}
{"err": {"code": "ambiguous", "message": "...", "matches": ["a", "b"]}}
```

A host that cannot be used is an `err`, not a screen: `unreachable-host` when
ssh does not answer. For `ssh`, a host that answers but runs no den or an
incompatible protocol gets an `ok` with a `hint`, and the shell that opens
instead is a plain ssh; the hint names `den host add` or the required upgrade.
For ssh-mode `open`, those cases are `not-provisioned` or `unsupported` errors
before any screen is drawn. A v1-only den is refused for den-routed mode but
keeps the plain-shell fallback; no retired wire alias is accepted. The daemon
states the cause before anything is drawn; text in a tab is the fallback, never
the only report.

The payload of `ok` depends on the op:

| op                    | `ok` payload                                                                                                                       |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| `list`                | array of session objects (below)                                                                                                   |
| `focus`, `attach`     | `{"session", "host"}`                                                                                                              |
| `open`, `tab`, `ssh` | `{"session", "existing"}`; remote targets add `"host"`; `open` with `"attach": true` may return an `attach` object instead (below) |
| `mount`               | `{"path", "host", "mode"}`; `path` is the local mount point, `mode` is `"mount"`                                                   |
| `port`                | `{"local"}`; `local` is the 127.0.0.1 endpoint of the forward                                                                 |
| `restore`             | `{"restored": [...], "errors": [...]}`                                                                                             |
| `kill`                | `{"killed": [...]}`                                                                                                                |
| `status`              | without `session`: `{"<session>": "<status>"}`; with: `{"session", "status"}`                                                      |
| `host-add`            | `{"host", "registered", "linger", "zmx_pushed", "den_pushed", "den_version", "den_note", "terminfo_pushed", "warnings"}`; `den_note` says how the binaries got there (`fetched 0.10.1 for arm64`, `copied ...`, `kept`) |
| `host-status`         | `{"host", "registered", "arch"?, "items": [{"item", "wanted", "present", "version"?, "drift"?}], "drift"}`; `drift` counts the items with a `drift`, and a caller gates on it being 0 |
| `host-remove`         | `{"host", "unregistered", "removed": [...], "kept": [...], "warnings": [...]}`; `kept` lists what was there before den             |
| `dirs`                | `{"dirs": [...]}`                                                                                                                  |
| `send`                | `{"sent": true}`                                                                                                                   |
| `capture`             | `{"capture": "<text>"}`                                                                                                            |
| `config-reload`       | `{"path", "notes": [...]}`                                                                                                         |
| `daemon-status`       | `{"protocol_version", "version", "uptime_secs", "backend", "registry_size", "sessions", "last_reconcile_unix", "hosts": [...]}`; each host carries `host`, `reachable`, `last_ok_unix`, `error`, `client_socket` and `client_socket_bound` (a listener answers there) |
| `env`                 | `{"value"}`                                                                                                                        |
| `clipboard`           | `{"bytes"}`                                                                                                                        |
| `open-url`            | `{"opened": <n>}`; `n` counts the viewing clients the link was delivered to (0 when nobody views, which is not an error)           |
| `ping`                | `{"protocol_version", "protocol_min", "version", "backend", "compositor", "runtime_dir"?, "capabilities"?, "arch"?}`; `protocol_min` and `protocol_version` are the oldest and newest version the peer speaks, so skew is a range overlap and not an equality. `capabilities` is the bitfield below, `arch` the machine it runs on. `compositor` and `backend` are left for display only: a host with `"compositor": false` is driven like any other |
| `attach-session`      | `{"session", "existing", "attach"}` (the `attach` object, below, plus `env`)                                                       |
| `attach-existing`     | the same existing-session shape as `attach-session`, with `existing: true`                                                       |
| `detach-viewer`       | `{"detached": bool}`; false means the exact viewer/route was already absent                                                |
| `remote-argv`         | `{"argv": [...], "existing": bool}`; `existing: true` carries an empty argv and means a different live wrapper already owns the screen |
| `open-remote-workspace` | `{"session", "attach": {"argv"}, "tabs": [...], "errors": [...]}`                                                                 |
| `ssh` on a den host   | `{"mode": "den", "host", "workspaces": [{"name", "display", "attached", "sessions"}], "shell"}` - the client picks, then `open-remote-workspace` |

The `attach` object: `open` with `"attach": true` means "the client is a
terminal and hosts the session itself". When the workspace has no live
screen, dend does not start one. It returns
`{"session", "existing", "attach": {"session", "dir", "labels", "argv", "title"}}`
and the client runs `zmx attach [--labels <labels>] <session> den gate -- <argv>`
in `dir`, in its own terminal (the CLI does exactly that). Workspace and tab
labels use the frozen zmx forms `kind=workspace` and `kind=tab`, with
`workspace=<value>` and `tab=<value>` identity labels. Legacy label keys and
values are not emitted or honored. Standard workspace and tab names still
classify by name shape; sessions identified only by legacy labels must be
recreated. The `title` field is
deprecated and unpopulated this release (older releases carried a correlation
token in it); a client must not rely on it, and clients older than this
release already treat an absent `title` as none. A client that wants
dend to open a screen sends `"attach": false`. `attach` may also carry `env`
(an array of `KEY=VALUE` the client sets for `zmx attach`, so the session
learns `DEN_SESSION` and friends); `attach-session` always sends it.

Session object (`list`): `name`, `kind` (`workspace`, `tab`, `ssh`, `other`),
`attached`, `created` (unix seconds), `display`, and optionally `cwd`, `host`,
`remote`, `workspace`, `screen_alive`, `labels`, `viewed_from`, `pid`. `pid` is
the positive zmx daemon pid used with `created` to distinguish a replacement
session. The `labels` map uses the frozen zmx workspace/tab keys and kind values
just described. `viewed_from` is the name of the client machine that shows the
session over `den ssh`, set on the host while the session has clients and that
connection lives (a workspace shows it when one of its tabs does). A session
with `viewed_from` is attached, but not on this machine's screen; `den list`
prints `on <client>`.

`remote` is a boolean, absent or `false` by default, that tells a remote table
row apart from a local row that merely carries a host identity. `host` is
identity metadata: a local plain-SSH launch or a mount-backed workspace can have
`host` set while `remote` stays `false`, because the session is listed from the
local table. A row from a remote host table has both `host` set and
`remote: true`. Clients should use `remote`, not the presence of `host`, to
decide whether `host/<name>` is the activation address; a local row with a host
identity resolves by its bare name. Protocol v2 clients that do not know
`remote` can ignore it.

An entry of wire kind `workspace` does not need a session named after it: a
workspace that has only tab sessions is reported under that kind too, with
`created` of its oldest member and, on a host, with `host` set. Synthetic entries
have no `pid` and are not attach-existing candidates. `host/<name>` addresses it
like any other workspace, so `kill` with the `workspace` flag ends it and its tabs.

Payloads can get new fields. Ignore the keys you do not know. Retired v1 op
tags and required fields are rejected; retired optional fields are ignored and
never honored as their former meanings. This makes mixed-version mutation
unsafe: a v1 kill request can name its workspace flag with a retired key, and v2
then kills only the named session. Use the matching CLI version for every
mutation.

### Error codes

A client must accept codes it does not know and handle them like `io`
(`den-protocol` decodes them as `unknown`; event types that are not known
also decode as `unknown`). This applies to new v2 additions and to retired v1
codes and event tags, which never decode as their former variants.

| code               | meaning                                                                                              | CLI exit |
| ------------------ | ---------------------------------------------------------------------------------------------------- | -------- |
| `ambiguous`        | address matched several sessions (`matches` lists them)                                              | 3        |
| `not-found`        | no such session                                                                                      | 1        |
| `no-session`       | requested session does not exist and its target type cannot be created by name, such as a plain workspace attach | 1        |
| `unreachable-host` | remote host did not answer                                                                           | 2        |
| `spawn-failed`     | the terminal or program could not be started                                                         | 1        |
| `not-provisioned`  | `host-add` scanned a host key that does not match the confirmed fingerprint (the name is historical) | 1        |
| `unsupported`      | the op does not apply (for example a remote `env` read)                                              | 1        |
| `focus-unverified` | the compositor accepted the focus but no focus event followed                                        | 1        |
| `invalid-argument` | bad directory, host name or config                                                                   | 1        |
| `claimed-by-other`       | `attach-session` with a route for a workspace that was opened on this host since (see Remote-driven mode) | 1        |
| `unconfirmed`      | `host-add` scanned host keys nobody confirmed (`matches` = fingerprints)                             | 1        |
| `io`               | everything else, including malformed requests                                                        | 1        |

## Events

Send `{"op":"events"}` (or `{"op":"events","since":<seq>}`). The daemon then
answers with one JSON event per line until one side closes the connection.

| `type`            | fields                                       |
| ----------------- | -------------------------------------------- |
| `daemon-started`  | `seq`                                        |
| `session-updated` | `seq`, `session`                             |
| `session-ended`   | `seq`, `session`                             |
| `screen-opened`   | `seq`, `session`                             |
| `screen-closed`   | `seq`, `session`                             |
| `focus-changed`   | `seq`, `session`? (absent = nothing focused) |
| `status-changed`  | `seq`, `session`, `status`                   |
| `notification`    | `seq`, `session`, `body`                     |
| `gap`             | `seq`, `last_contiguous`                     |

- `seq` grows with every event during one daemon run. A client that
  reconnects with `since` receives all events it missed, if they are still in
  the ring buffer (1024 events).
- If the buffer overflowed or a client was too slow, the daemon sends a `gap`
  event. The client must then resync with `list`. A missed event is always
  reported.
- Events carry metadata only. They carry no session output and no environment
  values.
- `focus-changed` describes the machine that dend runs on. Remote sessions
  never report focus.
- `status-changed` of a session on another machine carries its address
  (`host/name`), the same form `den status` and `den focus` take.
- `notification` is the text of an OSC 9 or OSC 777 a tab in `session`
  printed, cleaned and cut to 256 characters. It is what `den events` shows as
  `notification`; the screen that draws the session gets the same text over its
  route, as the client request `notify`.

## Compatibility rules

A client can rely on these v2 rules:

1. Existing v2 ops, fields, event types and error codes keep their meaning.
2. New fields and new event types only add to the protocol. They can appear in
   any release. A client must ignore object keys and skip events with a `type`
   it does not know. Retired required ops and fields are rejected; retired
   optional fields are ignored and never honored as their former meanings.
   Retired error codes and event tags decode as `unknown`, never as their former
   variants.
3. New ops and error codes can be added. If you need to know what you talk
   to, check `protocol_version` from `daemon-status` and the range from `ping`.
   It changes only on a breaking change.
4. `den` and `dend` come from one package. But a dend that runs for a long
   time can be older than a newly installed `den`. After an upgrade, restart
   dend. The local CLI does not negotiate or verify the local daemon's
   protocol version before sending v2 requests; matching CLI and daemon
   binaries and restarting dend are required. Mixed v1-only and v2 den-routed
   peers are not supported. A preserved
   v1 CLI is read-only against a v2 daemon, not mutation-safe. In particular,
   its retired optional `project` flag on `kill` is ignored rather than honored
   as the v2 `workspace` cascade, so it can end only the named session.

`PROTOCOL_VERSION=2` and `PROTOCOL_MIN=2` are the newest and oldest versions
this build speaks. A peer announces both, and a caller takes them as a range:
`protocol_negotiates(peer_min, peer_max)` is true only when the ranges overlap.
Since this build accepts only v2, a v1-only peer is refused for den-routed mode.
Legacy wire, CLI, config, environment and zmx label forms are not accepted as
aliases. The separate plain-SSH fallback remains and carries an upgrade hint.
An equality check would call a peer that merely added fields incompatible.
Rollback to the v1 contract requires reinstalling 0.10.8 on all peers.

### Capabilities

`ping` carries what the host can do as bits, so no caller has to infer it from
a backend name or ask a second question:

| bit | name           | set when                                                    |
|-----|----------------|-------------------------------------------------------------|
| 1   | `draw`         | the host has a compositor it can draw on                     |
| 2   | `zmx`          | `zmx` is installed on the host                               |
| 4   | `tabs`         | the host can run a tab (zmx, so a session survives)          |
| 8   | `user-session` | the host has a logged-in user session (`XDG_RUNTIME_DIR`)     |
| 16  | `attach-existing` | the daemon supports identity-checked attach and exact-route detach |
| 32  | `attach-ready` | the CLI supports the opt-in attach readiness and error handshake |

Bit 32 is advertised by dend but implemented by the separate `den` CLI, so the
host must install matching daemon and CLI versions. A client treats a handshake
timeout, a structured error, or EOF after the ready marker as attach failure.
Read-only listing requires only bit 16; takeover and reconnect require bit 32
before mutation.

When `capabilities` is absent, a caller knows only what `compositor` said, and
`den ssh` reads that as "unknown" rather than as "no": it will not claim a host
cannot run tabs just because the host did not say so. The bits are the only way
a caller decides; `backend` is never compared.

## Examples

Tests in `crates/protocol/tests/fixtures/` pin these payloads, so they always
match the code:

```json
{"op":"focus","session":"abcd1234-den"}
{"op":"open","dir":"/home/panda/Git/github.com/den","cmd":["nvim"],"attach":false}
{"op":"host-add","user_at_host":"panda@pandale.de","fingerprint":"SHA256:abcdefghijklmnopqrstuvwxyz0123456789abcdefghij"}
```

```json
{"ok":{"session":"abcd1234-den"}}
{"err":{"code":"ambiguous","message":"ambiguous session: matches [aaaa1111-lazygit, bbbb2222-lazygit]","matches":["aaaa1111-lazygit","bbbb2222-lazygit"]}}
{"type":"gap","seq":42,"last_contiguous":41}
```

A shell session with `socat`:

```
$ echo '{"op":"daemon-status"}' | socat - UNIX-CONNECT:$XDG_RUNTIME_DIR/den.sock
$ socat - UNIX-CONNECT:$XDG_RUNTIME_DIR/den.sock <<< '{"op":"events"}'
```

## Remote-driven mode

A registered host that runs den can be used from this machine; its screens
and tabs are drawn here. The host dend decides, this dend draws. The user
view of this mode is in [howto.md](howto.md#use-a-den-host-from-here).

- `den ssh <host>` asks the host `ping`. A den whose v2 protocol range overlaps
  this one answers; a v1-only peer is refused for den-routed mode and gets a
  plain shell with an upgrade hint. For an overlapping peer, `ssh` returns `"mode": "den"` and the
  client picks a workspace (or, with none, goes on with `shell`) and sends
  `open-remote-workspace`. `ping` also says whether the host has a compositor
  (`"compositor"`, and `"backend": "none"` when it has none): that is what
  the host can do with its own screens, not a condition for driving it. A
  session host without a compositor is driven exactly like a desktop, and it
  is the only party of the two that must never draw: `open`, `tab` and
  `focus` addressed to it, and any routed request whose screen does not
  answer, fail with `unreachable-host` and change nothing. A host that says it
  has no `zmx` capability is given a plain shell with the reason, because a tab
  there would die with its screen.
- The CLI then runs `den host attach <host> <session>` in the terminal: it
  asks `remote-argv` for the env-wrapped ssh argv on every (re)connect, registers
  its own screen (`GHOSTTY_SURFACE_ID`) and pid, and reconnects after a dropped
  link (ssh exit 255; never for a link that did not connect once). Registration is
  compare-and-swap: the same pid reconnects normally, a pid-less first picker
  registration can be claimed, and a different live pid gets `existing: true`
  with an empty argv. Before registering a direct attach, the daemon recovers
  other surviving wrappers for that session but excludes the calling pid, so a
  restart cannot make the new attach adopt itself or spawn a second ssh for a
  live screen. Recovery accepts the actual `den host attach` executable and
  marked ssh processes, not a parent such as `timeout` whose argv merely ends
  with the same command. Recovery also needs the `DEN_REMOTE_HOST` and
  `DEN_REMOTE_SESSION` markers; attaches from before 0.10.8 lack them and
  cannot be recovered as orphans. If an existing attach cannot be presented to the
  request, including a second request with no screen id, the daemon refuses it
  instead of starting a duplicate. The first attach without a screen id remains
  allowed. The daemon tries to present that existing screen and the CLI exits
  without ssh or `remote-tab-gone`, so it cannot forget the live registration.
  Presentation is best-effort after an owner is known: a focus failure does not
  start a duplicate attach. If the existing owner is unknown or cannot present,
  the duplicate attach fails instead of silently exiting or starting ssh.
  Registration also records the screen's terminal owner class, discovered from
  the screen's own process tree, with a D-Bus-owner-checked local-session
  fallback. A reused screen keeps that class for later tabs and presentation;
  den never derives a borrowed screen's class from the new remote address. An
  explicit screen with an unknown or ambiguous owner is refused rather than
  fanning out into new screens; a tab-open request with no screen still opens one
  owned new screen. Borrowed classes never enter den's owner spawn or quit cleanup.
  `remote-tab-gone` carries the wrapper pid and process start when available;
  a notice that does not match the live registration is ignored.
- Before an ssh-mode open draws anything, the client probes the registered
  host. An unreachable host, a host without den or zmx, and a protocol range
  that does not include version 2 are typed errors, not a window that later
  fails. Mixed-version remote opening is not supported in either direction:
  this preflight protects a new client from an older host, but an older client
  can still emit the legacy open verb to a new host. Upgrade both sides before
  using remote workspaces.
- A new workspace's ssh first runs the hidden `den open-detached` command on
  the host through the same resolved den path as the attach leg. The host
  creates or reuses the sessions without drawing there, even when its own
  daemon has a compositor. Creation must succeed before the attach leg runs;
  a peer without `open-detached` refuses the unknown operation instead of
  opening a second host window. The reuse decision refreshes the zmx listing
  before reading cached members. If that refresh fails or takes more than
  500 ms, the last table is still used: a stale member can suppress creation,
  and the settle loops can still answer success after their deadline. The
  launcher slot is held during the refresh and any cascade it triggers, so a
  slow listing, journal flush or screen close also serializes other detached
  opens and tab launches. Non-detached open and restore creators do not share
  that slot and can still race a detached create for the same name. The hidden
  op does not run the local open claim-back step; its interaction with an
  already viewed or claimed workspace remains untested.
- The tab's ssh then runs `den attach-session <name>` on the host. Only the name
  crosses: the host's own dend builds the command from its own config. The local
  argv starts with `env` and sets `DEN_REMOTE_HOST` and `DEN_REMOTE_SESSION`, so
  recovery still identifies an ssh whose parent CLI has exited.
  `ssh -R` forwards a fresh socket `<host runtime dir>/den-client-<nonce>.sock`
  to this machine's per-host client socket
  (`$XDG_RUNTIME_DIR/client-<hash of host>.sock`) and sets `DEN_ROUTE` for
  `attach-session`, which binds it to the session. `DEN_CLIENT` (the
  client's hostname) names the screen in listings (`client`).
- The internal `den attach-existing <session> <created> <pid>` CLI sends the exact
  identity, route, and client to the daemon. On success it execs plain
  `zmx attach <session>` and removes `DEN_ROUTE` and `DEN_ATTACH_READY` from the
  attach environment. With `DEN_ATTACH_READY=1`, it first writes and flushes
  `DEN_ATTACH_READY_V1:` on stdout immediately before exec. Pre-exec failures
  emit `DEN_ATTACH_ERROR_V1 ` followed by the `ApiError` JSON on stdout, so the
  client reads both markers from one stream; human diagnostics stay on stderr.
  Capability 32 lets a client require this handshake before attempting an attach;
  without the opt-in, CLI behavior is unchanged. Readiness proves daemon acceptance before exec,
  not that zmx stayed alive. Accepted limitation: if the session disappears after
  daemon validation and before or during the zmx handoff, plain `zmx attach` can
  create and attach a replacement. The CLI does not guarantee full identity
  protection. The internal `den detach-viewer <session> <route>` command
  idempotently forgets only that exact viewer route and never kills zmx.
- The picker of `den ssh` starts with `+ new workspace`. It opens a tab whose
  session is `ssh-newworkspace-<pid>`; the host runs the fixed built-in
  `den pick-workspace` in it (fzf over `den dirs`, then `den open`, routed to
  the client's screen). The first workspace opens in the picker tab's own
  screen (the terminal that ran `den ssh`); folders picked with `--multi`
  after the first each open a screen. The tab ends with the picker. Only the
  `ssh-newworkspace-<pid>` prefix identifies that picker; a pre-rename
  `ssh-newproject-<pid>` session is treated as an ordinary ssh session and
  must be cleaned up explicitly.
- Taking a workspace back (opened on the host again): the host ends the
  `zmx attach` processes the client screens hold (it records the pid of each
  `attach-session` connection and checks `/proc/<pid>/cmdline` first), asks
  the client to close with a 2 s limit, and remembers the claim. A tab
  that reconnects later gets error code `claimed-by-other` (exit 1, so its wrapper
  ends instead of retrying) until the client opens the workspace afresh
  (`claim`). Nothing depends on the client answering: a sleeping notebook
  cannot block the host. A plain `focus` of a session a client screen views
  counts as opening it here and takes the workspace back the same way.
- A request made from inside a session that a client screen shows (`routed`
  `focus`, `open` and `tab`) never takes its own workspace away from that
  screen. A live-viewed routed `restore` is also refused with
  `unreachable-host` rather than drawing on the host. If the screen does not
  answer, the request fails with `unreachable-host` and nothing changes: the
  route and the viewer stay. A screen that refuses the connection or closes it
  without answering gets one retry after 250 ms first, for a dend that is
  restarting.
- The viewer table and the routes are rebuilt when the host's dend starts: a
  tab that outlived the restart still has its `zmx attach` (`DEN_CLIENT` and
  `DEN_SESSION` in its environment), and the ssh command that started it, a
  level or two above, still carries the `DEN_ROUTE=` den itself strips from
  the attach. Listings keep saying which screen draws a session, and images
  keep their way back, across an upgrade.
- Known limits: the claim mark lives in the host dend's memory, so a dend
  restart (an upgrade included) forgets it, and a client whose link returns
  after that can attach again. Taking a workspace back waits
  up to about 6 s in the worst case (2 s of close requests, then the ended
  attaches, then the session table); a client request timeout shorter than
  that sees the open fail while the host still finishes it. A viewer is
  identified by its pid and start time, so a reused pid is never signalled.
- Each tab also forwards the other way: `ssh -L` binds
  `<client runtime dir>/clip-<hash of host>.sock` here and ends at the
  host's own `den.sock`, so this dend can send the host one `clipboard`
  request when an image is copied here (Copied images, below).
- `routed` carries `DEN_SESSION` of the asking shell. If that session has a
  live route, `open`, `tab` and `focus` are drawn on the client's screen
  (the host dend sends it the client requests below); otherwise, or when
  the route is dead, they are handled normally.

### Thin-client route bridge

The hidden `den route-bridge <absolute-path>` command serves a client UNIX route
over its stdin/stdout byte stream. It is for SSH clients that cannot request
OpenSSH streamlocal forwarding themselves. It uses the same matching daemon/CLI
version contract as capability 32; it adds no daemon operation or TCP listener.

Both sides first exchange the eight ASCII bytes `DENRTE01`. Every frame then has
a 9-byte header: type `u8`, connection id `u32` big-endian, and payload length
`u32` big-endian, followed by the payload.

| type | value | direction | payload |
| ---- | ----- | --------- | ------- |
| `OPEN` | 1 | host to client | empty; allocates a host-assigned nonzero id |
| `DATA` | 2 | both | 1 to 65536 bytes; JSON may be fragmented across frames |
| `CLOSE` | 3 | both | empty; the sender will send no more DATA on this id (half-close) |
| `ERROR` | 4 | both | 1 to 1024 bytes of UTF-8; aborts this connection |

The client answers only on an id opened by the host. IDs increase monotonically,
are never reused, and exhaustion is stream-fatal. At most 64 connections are
active and 64 retired ids are remembered so late frames cannot confuse a new
connection. All queues are bounded. A CLOSE still permits the other direction to
finish its reply. ERROR aborts both directions. Bad magic, unknown frame types,
and invalid lengths are stream-fatal because framing cannot be resynchronized.
Unknown ids, app OPEN, and DATA after the sender's CLOSE abort only that
connection; frames for recently retired ids are ignored.

The helper refuses relative and pre-existing paths, so every attach uses a fresh
nonce path. It requires a private owner-checked parent, creates the socket with
mode 0600 before accepting, and accepts only peers with its own uid. The private
parent prevents other uids from using the bind-to-chmod window. It removes the
path on exit only when it is still the same socket inode and owner. SSH stream
EOF or transport loss stops the helper; invalid framing remains stream-fatal.
Every magic and frame write is flushed, including through piped stdio. Its
connection-map mutex protects only ids, state, and channel senders; socket and
channel I/O happens after releasing that lock. Normal DATA and CLOSE frames share
one ordered writer queue per connection and direction, so CLOSE cannot overtake
a pending reply. Queue overflow aborts only that connection immediately instead
of blocking den's UNIX write or the shared SSH reader. The command refuses
terminal stdio; the exec stream runs without a PTY and keeps stderr separate.

Den's route client currently opens one UNIX connection per request, writes one
JSON line, reads one reply, and closes. The helper remains a transparent byte
multiplexer. The Android endpoint must also accept repeated request/reply lines
on one connection until CLOSE. It must support up to 64 simultaneous connections,
reassemble newline-delimited `ClientRequest` and `Reply` JSON across DATA frames,
cap each JSON line at den's 24 MiB request limit, and send CLOSE only when that
connection closes, behind all pending reply DATA.

### Client socket

The client socket speaks only `ClientRequest` (`crates/protocol`), a type of
its own, not a subset of the ops above. Which host a request comes from is
which socket it arrived on; the request never names a host. Names only -
never a command line or a screen id. Three payloads are not names, and all
are bounded before the client uses them: a `status` (display text, cleaned
and cut to 64 characters the way `den status` shows it), a `clipboard` image
(an `image/*` type, at most 16 MiB, written to the clipboard and nowhere
else) and an `open-url` link (an `http`, `https` or `mailto` URL of at most
2048 characters with no control characters, opened with `xdg-open` and
nowhere else).

| op             | fields                | does                                                              |
| -------------- | --------------------- | ----------------------------------------------------------------- |
| `open-workspace` | `workspace`, `members`, `from` (the asking session, when its ask came from a terminal) | first member in the asking tab's screen, else a screen; the others as tabs |
| `ensure-tab`   | `workspace`, `session`  | a tab for a member of a workspace opened from that host             |
| `focus-tab`    | `session`             | bring the tab of a session forward                                |
| `close`        | `workspace`             | close the tabs of a workspace here (it is open elsewhere now)       |
| `status`       | `session`, `status`   | the host's status of a session viewed here; recorded as `host/session` |
| `notify`       | `session`, `body`     | a notification a tab on the host raised: show it here (`notify-send`); the body is cleaned and cut to 256 characters |
| `clipboard`    | `mime`, `data`        | base64 image from the host's clipboard: put it on this screen's clipboard |
| `open-url`     | `url`                 | a link clicked in a session on the host: open it here (`xdg-open`, detached); the url is validated (scheme `http`/`https`/`mailto`, any letter case, at most 2048 characters, no control characters) and an invalid one is refused with `invalid-argument`; the reply is `{"ok":{"op":"open-url"}}` |

The client accepts `ensure-tab`, `focus-tab` and `close` only for workspaces
it opened: sockets are per host and the host is no more trusted than that.
What it opened is rebuilt after a restart when picker, client, or direct-attach
requests recover the tab wrappers that are still running (`den host attach
<host> <session>`), so an upgrade of dend does not cut a running workspace off
from its host.

## Copied images

ssh has no clipboard channel. Both sides read and write their own clipboard:
the tab on the host calls `wl-paste`/`wl-copy` there, the terminal in front of
the user has the client's. dend carries an image between them when one
appears, in the direction its transport allows:

- this machine views a session on a host: `clipboard` over that tab's own
  forward (the `-L` socket, above), one request per copied image; nothing is
  sent when a tab connects, so an image copied before the tab opened does not
  follow;
- a client screen views one of this machine's sessions: `clipboard` over that
  session's route, one client request per copied image.

Both sides then write what they received to their own clipboard. Rules:

- Only `image/*` types, only payloads up to 16 MiB, base64 in one line.
- The same image is not sent back where it came from (each side remembers the
  fingerprint of what it wrote or just sent), so nothing loops.
- The bridge is off by default; `[remote] clipboard = true` enables both
  directions. With it off, `clipboard` is answered with `unsupported` and
  nothing is read from either clipboard.
- Both machines need wl-clipboard and a Wayland session. Without one the
  bridge logs why it is not running and does nothing else.

## Environment for tabs

dend exports `DEN_SESSION`, `DEN_WORKSPACE` and `DEN_KIND` for local tab
sessions. `DEN_KIND` carries the frozen kind values `workspace`/`tab`.
Sessions also carry `DEN_PORT_<NAME>` for each `[port]` declaration (see
howto.md, "Port forwards"). With them, a program inside a session can say "my
workspace" to `den tab`. They are routing hints, not authority. dend checks
them again. dend does not forward them over ssh.

Every launch also carries `DEN_LAUNCH`, a per-launch marker (32 hex) that is
how dend finds the screen a launch drew: zmx records it (`ZMX_TRACK_ENV`), and
dend reads it back from `/proc/<pid>/environ`, walks up to the ancestor
process whose pid niri reports for the screen, and binds that screen to the
session. A screen's title is the plain human name from the first frame; titles
never carry the marker, so what a person reads is never an identifier.

## Reporting status from a tab

dend reads the terminal output of tab sessions. It turns these sequences into
`status-changed` events:

| sequence                                         | meaning                                              |
| ------------------------------------------------ | ---------------------------------------------------- |
| `ESC ] 7501 ; <text> BEL`                        | den's own: the status is `<text>`, empty clears it   |
| `ESC ] 9 ; 4 ; <state> [; <pct>]`                | progress: 0 idle, 1 and 3 working, 2 error, 4 paused |
| `ESC ] 9 ; <text>` or `ESC ] 777 ; notify ; ...` | notification: blocked (the tab wants attention)     |

dend cuts status text at 64 characters and removes control characters.
Example from a shell script: `printf '\e]7501;building\a'`.

A session that a client screen views has its status tailed on the host (the
output is there). The host relays every change over the route as `status`,
and the client dend records it under `host/session`: `den status` and
`den events` show `blocked` for it, like for a local session. A screen that
attaches to a session gets the status the host holds at that moment, so a tab
opened on a session that already waits for you shows `blocked` without waiting
for the next change. The status goes when the session leaves the host's
table.
