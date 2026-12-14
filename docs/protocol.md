# den socket protocol

dend speaks newline-delimited JSON over a unix socket. The `den` CLI is one
client; a panel, an editor plugin or a script can be another. This document is
the reference for writing one. The types live in
[`crates/protocol/src/lib.rs`](../crates/protocol/src/lib.rs); where this text
and the code disagree, the code wins - please open an issue.

## Transport

- Socket: `$XDG_RUNTIME_DIR/den.sock`. Without `XDG_RUNTIME_DIR` dend uses a
  private `<tmp>/den-<uid>/den.sock` (mode 0700, owner-checked).
- Only the owning user may connect: dend checks the peer uid of every
  connection and drops anything else. There is no other authentication.
- One JSON object per line, UTF-8, `\n` terminated, in both directions.
- A connection is request/reply: send one request line, read one reply line,
  repeat. A malformed request gets an `io` error reply and the connection
  stays open.
- The `events` op is the exception: the connection turns into a one-way event
  stream (see Events). Use a separate connection for it.

## Requests

Every request is an object with an `op` tag. Fields marked optional can be
omitted.

| op | fields | does |
| --- | --- | --- |
| `list` | `kind`?, `host`? | merged local + remote session table |
| `focus` | `session` | focus the session's window, or reattach it |
| `open` | `dir`?, `cmd`? (array), `attach`? (bool) | project session for `dir` (absolute, or `host:path`): focus or create |
| `tool` | `name`, `dir`, `project`?, `argv`? (array), `env`? (array of `KEY=VALUE`) | tool session as a tab of the project window |
| `ssh` | `host`, `args`? (array) | ssh session living in the remote zmx |
| `attach` | `session` | force a new window or tab for the session |
| `restore` | `project`? | reattach all sessions of a project |
| `kill` | `sessions` (array), `project`? (bool), `force`? (bool) | end sessions |
| `status` | `session`? | idle / working / blocked state of tool sessions |
| `host-add` | `user_at_host`, `fingerprint`? | register and provision a remote host |
| `dirs` | - | folder scan for pickers |
| `send` | `session`, `text`? | type text into a session |
| `capture` | `session`, `screen`? (bool), `format`? (`vt` or `html`) | scrollback or screen dump |
| `events` | `since`? (seq) | switch the connection to the event stream |
| `config-reload` | - | re-read `den.toml` |
| `daemon-status` | - | health, version, host reachability |
| `env` | `session`, `key` | read one environment variable of a tracked local session |

Directories must be absolute; dend normalizes them lexically (`.`, `..`,
duplicate and trailing slashes) before hashing the project name. No op runs
anything outside the session model: every launch becomes a tracked session.

Session addresses are the full name, `host/name` for a remote session, or a
unique suffix. An address that matches several sessions is an `ambiguous`
error that lists the candidates.

## Replies

A reply is an object with exactly one of two keys:

```json
{"ok": {"session": "abcd1234-den"}}
{"err": {"code": "ambiguous", "message": "...", "matches": ["a", "b"]}}
```

The payload of `ok` depends on the op:

| op | `ok` payload |
| --- | --- |
| `list` | array of session objects (below) |
| `focus`, `attach` | `{"session", "host"}` |
| `open`, `tool`, `ssh` | `{"session", "existing"}`; remote targets add `"host"`; `open` with `"attach": true` may return an `attach` object instead (below) |
| `restore` | `{"restored": [...], "errors": [...]}` |
| `kill` | `{"killed": [...]}` |
| `status` | without `session`: `{"<session>": "<status>"}`; with: `{"session", "status"}` |
| `host-add` | `{"host", "registered", "linger", "zmx_pushed", "terminfo_pushed", "warnings"}` |
| `dirs` | `{"dirs": [...]}` |
| `send` | `{"sent": true}` |
| `capture` | `{"capture": "<text>"}` |
| `config-reload` | `{"path", "notes": [...]}` |
| `daemon-status` | `{"protocol_version", "version", "uptime_secs", "backend", "registry_size", "sessions", "last_reconcile_unix", "hosts": [...]}` |
| `env` | `{"value"}` |

The `attach` object: `open` with `"attach": true` means "the client is a
terminal and will host the session itself". When the project has no live
window, dend does not spawn one; it returns
`{"session", "existing", "attach": {"session", "dir", "labels", "argv", "title"}}`
and the client runs `zmx attach [--labels <labels>] <session> den gate -- <argv>`
in `dir`, in its own terminal (the CLI does exactly that). A client that wants dend to open a
window should send `"attach": false`.

Session object (`list`): `name`, `kind` (`project`, `tool`, `ssh`, `other`),
`attached`, `created` (unix seconds), `display`, and optionally `cwd`, `host`,
`project`, `window_alive`, `labels`.

Treat payloads as additive: new fields can appear, so ignore keys you do not
know.

### Error codes

A client must tolerate codes it does not know and treat them like `io`
(`den-protocol` decodes them as `unknown`; the same holds for event types,
which decode as `unknown`).

| code | meaning | CLI exit |
| --- | --- | --- |
| `ambiguous` | address matched several sessions (`matches` lists them) | 3 |
| `not-found` | no such session | 1 |
| `no-session` | reserved: declared and mapped to exit code 1, but dend does not send it today | 1 |
| `unreachable-host` | remote host did not answer | 2 |
| `spawn-failed` | the terminal or program could not be started | 1 |
| `not-provisioned` | `host-add` scanned a host key that does not match the confirmed fingerprint (the name is historical) | 1 |
| `unsupported` | the op does not apply (for example a remote `env` read) | 1 |
| `focus-unverified` | the compositor accepted the focus but no focus event followed | 1 |
| `invalid-argument` | bad directory, host name or config | 1 |
| `unconfirmed` | `host-add` scanned host keys nobody confirmed (`matches` = fingerprints) | 1 |
| `io` | everything else, including malformed requests | 1 |

## Events

Send `{"op":"events"}` (or `{"op":"events","since":<seq>}`) and the daemon
answers with one JSON event per line until either side closes.

| `type` | fields |
| --- | --- |
| `daemon-started` | `seq` |
| `session-updated` | `seq`, `session` |
| `session-ended` | `seq`, `session` |
| `window-opened` | `seq`, `session` |
| `window-closed` | `seq`, `session` |
| `focus-changed` | `seq`, `session`? (absent = nothing focused) |
| `status-changed` | `seq`, `session`, `status` |
| `gap` | `seq`, `last_contiguous` |

- `seq` increases monotonically per daemon run. A client that reconnects with
  `since` receives everything it missed that is still in the ring buffer
  (1024 events).
- If the buffer overflowed or a client lagged, the daemon sends a `gap` event.
  The correct reaction is to resync with `list`. Missed events are never
  silent.
- Events carry metadata only: no session output, no environment values.
- `focus-changed` describes the machine dend runs on; remote sessions never
  report focus.

## Compatibility rules

What a client may rely on:

1. Existing ops, fields, event types and error codes keep their meaning.
2. New fields and new event types are additive and may appear in any
   release. A client must ignore object keys it does not know and skip
   events whose `type` it does not know.
3. New ops and error codes may be added. Check `protocol_version` from
   `daemon-status` if you need to know what you are talking to; it is bumped
   on a breaking change only.
4. `den` and `dend` come from one package, but a long-running dend can be
   older than a freshly installed `den`. After an upgrade, restart dend.

`PROTOCOL_VERSION` is 1 today.

## Examples

These payloads are pinned by tests in `crates/protocol/tests/fixtures/`, so
they cannot drift from the code:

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

## Environment for tools

Local tool sessions get `DEN_SESSION`, `DEN_PROJECT` and `DEN_KIND` exported,
so a program inside a session can say "my project" to `den tool`. They are
routing hints, not authority: dend re-validates them. They are not forwarded
over ssh.

## Reporting status from a tool

dend tails the terminal output of tool sessions and turns these sequences into
`status-changed` events:

| sequence | meaning |
| --- | --- |
| `ESC ] 7501 ; <text> BEL` | den's own: the status is `<text>`, empty clears it |
| `ESC ] 9 ; 4 ; <state> [; <pct>]` | progress: 0 idle, 1 and 3 working, 2 error, 4 paused |
| `ESC ] 9 ; <text>` or `ESC ] 777 ; notify ; ...` | notification: blocked (the tool wants attention) |

Status text is cut at 64 characters and stripped of control characters.
Example from a shell script: `printf '\e]7501;building\a'`.
