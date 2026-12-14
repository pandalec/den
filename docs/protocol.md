# den socket protocol

dend speaks newline-delimited JSON over a unix socket. The `den` CLI is one
client. A panel, an editor plugin or a script can be another client. This
document is the reference for writing a client. The types are in
[`crates/protocol/src/lib.rs`](../crates/protocol/src/lib.rs). If this text
and the code disagree, the code is right - please open an issue.

## Transport

- Socket: `$XDG_RUNTIME_DIR/den.sock`. Without `XDG_RUNTIME_DIR`, dend uses a
  private `<tmp>/den-<uid>/den.sock` (mode 0700, owner-checked).
- Only the owning user can connect. dend checks the peer uid of every
  connection and drops all others. There is no other authentication.
- One JSON object per line, UTF-8, `\n` terminated, in both directions.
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
| `focus`         | `session`                                                                 | focus the session's window, or reattach it                            |
| `open`          | `dir`?, `cmd`? (array), `attach`? (bool)                                  | project session for `dir` (absolute, or `host:path`): focus or create |
| `tool`          | `name`, `dir`, `project`?, `argv`? (array), `env`? (array of `KEY=VALUE`) | tool session as a tab of the project window                           |
| `ssh`           | `host`, `args`? (array)                                                   | ssh session living in the remote zmx                                  |
| `attach`        | `session`                                                                 | force a new window or tab for the session                             |
| `restore`       | `project`?                                                                | reattach all sessions of a project                                    |
| `kill`          | `sessions` (array), `project`? (bool), `force`? (bool)                    | end sessions                                                          |
| `status`        | `session`?                                                                | idle / working / blocked state of tool sessions                       |
| `host-add`      | `user_at_host`, `fingerprint`?                                            | register and provision a remote host                                  |
| `dirs`          | -                                                                         | folder scan for pickers                                               |
| `send`          | `session`, `text`?                                                        | type text into a session                                              |
| `capture`       | `session`, `screen`? (bool), `format`? (`vt` or `html`)                   | scrollback or screen dump                                             |
| `events`        | `since`? (seq)                                                            | switch the connection to the event stream                             |
| `config-reload` | -                                                                         | re-read `den.toml`                                                    |
| `daemon-status` | -                                                                         | health, version, host reachability                                    |
| `env`           | `session`, `key`                                                          | read one environment variable of a tracked local session              |

Directories must be absolute. dend normalizes them lexically (`.`, `..`,
duplicate and trailing slashes) before it hashes the project name. No op runs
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

The payload of `ok` depends on the op:

| op                    | `ok` payload                                                                                                                       |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| `list`                | array of session objects (below)                                                                                                   |
| `focus`, `attach`     | `{"session", "host"}`                                                                                                              |
| `open`, `tool`, `ssh` | `{"session", "existing"}`; remote targets add `"host"`; `open` with `"attach": true` may return an `attach` object instead (below) |
| `restore`             | `{"restored": [...], "errors": [...]}`                                                                                             |
| `kill`                | `{"killed": [...]}`                                                                                                                |
| `status`              | without `session`: `{"<session>": "<status>"}`; with: `{"session", "status"}`                                                      |
| `host-add`            | `{"host", "registered", "linger", "zmx_pushed", "terminfo_pushed", "warnings"}`                                                    |
| `dirs`                | `{"dirs": [...]}`                                                                                                                  |
| `send`                | `{"sent": true}`                                                                                                                   |
| `capture`             | `{"capture": "<text>"}`                                                                                                            |
| `config-reload`       | `{"path", "notes": [...]}`                                                                                                         |
| `daemon-status`       | `{"protocol_version", "version", "uptime_secs", "backend", "registry_size", "sessions", "last_reconcile_unix", "hosts": [...]}`    |
| `env`                 | `{"value"}`                                                                                                                        |

The `attach` object: `open` with `"attach": true` means "the client is a
terminal and hosts the session itself". When the project has no live window,
dend does not start one. It returns
`{"session", "existing", "attach": {"session", "dir", "labels", "argv", "title"}}`
and the client runs `zmx attach [--labels <labels>] <session> den gate -- <argv>`
in `dir`, in its own terminal (the CLI does exactly that). A client that wants
dend to open a window sends `"attach": false`.

Session object (`list`): `name`, `kind` (`project`, `tool`, `ssh`, `other`),
`attached`, `created` (unix seconds), `display`, and optionally `cwd`, `host`,
`project`, `window_alive`, `labels`.

Payloads can get new fields. Ignore the keys you do not know.

### Error codes

A client must accept codes it does not know and handle them like `io`
(`den-protocol` decodes them as `unknown`; event types that are not known
also decode as `unknown`).

| code               | meaning                                                                                              | CLI exit |
| ------------------ | ---------------------------------------------------------------------------------------------------- | -------- |
| `ambiguous`        | address matched several sessions (`matches` lists them)                                              | 3        |
| `not-found`        | no such session                                                                                      | 1        |
| `no-session`       | reserved: declared and mapped to exit code 1, but dend does not send it today                        | 1        |
| `unreachable-host` | remote host did not answer                                                                           | 2        |
| `spawn-failed`     | the terminal or program could not be started                                                         | 1        |
| `not-provisioned`  | `host-add` scanned a host key that does not match the confirmed fingerprint (the name is historical) | 1        |
| `unsupported`      | the op does not apply (for example a remote `env` read)                                              | 1        |
| `focus-unverified` | the compositor accepted the focus but no focus event followed                                        | 1        |
| `invalid-argument` | bad directory, host name or config                                                                   | 1        |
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
| `window-opened`   | `seq`, `session`                             |
| `window-closed`   | `seq`, `session`                             |
| `focus-changed`   | `seq`, `session`? (absent = nothing focused) |
| `status-changed`  | `seq`, `session`, `status`                   |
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

## Compatibility rules

A client can rely on these rules:

1. Existing ops, fields, event types and error codes keep their meaning.
2. New fields and new event types only add to the protocol. They can appear in
   any release. A client must ignore object keys it does not know. It must
   skip events with a `type` it does not know.
3. New ops and error codes can be added. If you need to know what you talk
   to, check `protocol_version` from `daemon-status`. It changes only on a
   breaking change.
4. `den` and `dend` come from one package. But a dend that runs for a long
   time can be older than a newly installed `den`. After an upgrade, restart
   dend.

`PROTOCOL_VERSION` is 1 today.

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

## Environment for tools

dend exports `DEN_SESSION`, `DEN_PROJECT` and `DEN_KIND` for local tool
sessions. With them, a program inside a session can say "my project" to
`den tool`. They are routing hints, not authority. dend checks them again.
dend does not forward them over ssh.

## Reporting status from a tool

dend reads the terminal output of tool sessions. It turns these sequences into
`status-changed` events:

| sequence                                         | meaning                                              |
| ------------------------------------------------ | ---------------------------------------------------- |
| `ESC ] 7501 ; <text> BEL`                        | den's own: the status is `<text>`, empty clears it   |
| `ESC ] 9 ; 4 ; <state> [; <pct>]`                | progress: 0 idle, 1 and 3 working, 2 error, 4 paused |
| `ESC ] 9 ; <text>` or `ESC ] 777 ; notify ; ...` | notification: blocked (the tool wants attention)     |

dend cuts status text at 64 characters and removes control characters.
Example from a shell script: `printf '\e]7501;building\a'`.
