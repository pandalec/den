# den - the CLI client

Human-facing client of dend. Companion docs: `den-design.md` (system
overview) and `dend-design.md` (the daemon). The CLI **owns nothing**: no
registry, no polling, no WM or zmx access, no cache. Every command is one
socket round-trip; if dend is down, den says so and does nothing else.

## 1. Position

den is the first client among equals:

```
den CLI ──┐
noctalia ──┼── den.sock ──▶ dend ──▶ niri / ghostty / zmx / ssh
nvim ─────┤
agents ───┘
```

The other clients speak the protocol directly; they never shell out to the
CLI. The CLI is special only in being interactive and human-optimized.

## 2. Command reference

All commands map 1:1 to socket ops (§5 of dend-design.md).

| Command | Op | Behavior |
| --- | --- | --- |
| `den open [dir] [-- cmd...]` | `open` | focus existing project session or create it (launcher from config, nvim default); remote path `host:~/dir` per §13 |
| `den tool <name> [dir]` | `tool` | focus or create a tool session as a tab in the project window |
| `den ssh <host> [args...]` | `ssh` | remote zmx session; attach creates window if needed |
| `den focus <session>` | `focus` | focus-or-reattach; session addresses: full name, `host/name`, unique suffix |
| `den attach <session>` | `attach` | force a new window/tab reattaching the session |
| `den list [-j] [--kind ...] [--host ...]` | `list` | merged local+remote session table |
| `den restore [project]` | `restore` | reattach all sessions of a project |
| `den kill <session...> [--project]` | `kill` | end sessions (asks only in TTY mode; `--force` skips) |
| `den status [session]` | `status` | tool states from OSC 7501, 9;4 progress and 9/777 notifications (M4); explains an empty result |
| `den send <session> [text...]` | `send` | text from argv or stdin; bracketed-paste safe |
| `den capture <session> [--screen] [--vt\|--html]` | `capture` | scrollback/screen dump (explicit, as §14.1.6 requires) |
| `den dirs` | `dirs` | folder scan (for pickers/launchers) |
| `den host add <user@host> [--fingerprint SHA256:...]` | `host-add` | see §4 - confirms the host key interactively |
| `den pick` | `list` + local fzf | picker UI (see §4) |
| `den events [-j]` | `events` | stream NDJSON until Ctrl-C |
| `den env <session> <key>` | `env` | print a variable of a tracked local session |
| `den daemon [status]` | - / `daemon-status` | `den daemon` execs dend (for niri `spawn-at-startup`); `status` queries health |
| `den config (check\|reload)` | `check`: local; `reload`: `config-reload` | `check` parses and validates with the shared config module - works with the daemon down or broken, exactly when it's needed; `reload` asks a running daemon to hot-reload |

The canonical op set (17 ops) lives in dend-design.md §5; this table is its
CLI projection - the two must not drift apart.

Ambiguity is exit 3 with the match list printed (Rex contract); unknown
session = exit 1 `not-found`; unreachable host = exit 2 `unreachable-host`;
every other error code exits 1.
Exit codes and `--json` output shapes are the script contract - stable
across versions, covered by fixture tests in `protocol`.

## 3. Design rules

- **Stateless and side-effect-free locally.** No file writes, no mounts, no
  spawns except fzf (pick) and dend (`den daemon`). Everything else happens
  in the daemon, where it's logged and observable.
- **No auto-spawn of the daemon.** Missing-socket error prints the fix
  (`den daemon` or the niri `spawn-at-startup` line). Auto-spawning hides
  lifecycle bugs and races; a daemon must be started, watched, and dumped.
- **Config is owned by the daemon, parsed in the shared crate.** The CLI
  links the same config module dend loads, so `den config check` is a local
  parse - valid exactly when the daemon is down or refusing to start -
  while policy decisions (launchers, per-host tools) remain the daemon's
  alone. The CLI never invents its own interpretation of a config value.
- **Human output is decoration.** Every command accepts `--json`; human
  formatting (columns, age strings, glyphs) never carries information that
  `--json` lacks.

## 4. Interactive flows

- `den host add`: two round-trips. The first `host-add` (no fingerprint)
  makes dend resolve the host as ssh will (`ssh -G`), scan its keys and
  answer `unconfirmed` with the fingerprints; nothing is provisioned. The
  CLI shows them and asks y/N at a terminal (ED25519 preferred), then sends
  `host-add` again with the confirmed fingerprint; dend refuses a
  mismatch, pins the key in known_hosts if ssh does not know the host yet,
  provisions zmx if missing and registers. Without a terminal the CLI
  refuses and prints the `--fingerprint` to pass after checking it out of
  band. The CLI runs no ssh tools itself; the daemon never asks.
- `den kill`: asks y/N when stdin and stderr are terminals; `--force`,
  scripts and agents go straight through.
- `den pick`: pipes `den list` rows into fzf; Enter = `den focus`; keys for
  kill/kill-project (absorbing today's `ns` bindings). Without fzf installed:
  plain numbered list prompt. Never a Lua callback anywhere near it (the
  noctalia lesson applies to pickers too).

## 5. Degraded UX

| Condition | Message |
| --- | --- |
| socket missing | "dend not running - start with `den daemon`" |
| socket busy starting | retry with backoff up to 2 s, then same hint |
| zmx down | "zmx not answering - sessions unavailable" |
| host unreachable | host name + last error, local rows unaffected |

Errors are one line, actionable, and typed - never a stack trace in TTY
mode. `--json` errors carry the typed code instead.

## 6. Wrappers (migration, from overview §9)

| Wrapper | Becomes |
| --- | --- |
| `s host` | `den ssh host` |
| `n [dir]` | `den open dir` (picker path -> `den pick`) |
| `ns` | `den pick` |
| `__zmx_focus` / `__zmx_resume` | deleted |
| noctalia `focusOrOpenCmd` | `den focus <name>` (direct op, no fish) |
| noctalia `launchSessionCmd` | `den open <dir>` |

Wrappers keep their names and argv shapes; only the implementation swaps, so
muscle memory and the panel survive the migration untouched.

## 7. Agent/script contract

- Context env in every den-managed terminal: `DEN_SESSION`, `DEN_PROJECT`,
  `DEN_KIND` (injected at launch by dend).
- Session resolution accepts the same addresses everywhere: full name,
  `host/name`, unique suffix (>=4 chars).
- Composition examples:

```
den open proj -- make test            # command runs as a tracked session
den send proj:vibe "run the tests"
den capture proj:build --screen | tail -20
den events -j | jq 'select(.type=="status-changed")'
```

Agents get the same ops as humans - no parallel API (§14.1.5's fixed op set
is the agent surface too). A `den skill` sketch (vibe/claude integration)
arrives with M5 and is documentation over these primitives, not new
machinery.

## 8. Non-goals

- No local state or cache of any kind.
- No direct niri/ghostty/zmx/ssh access, even where a shortcut is tempting -
  side effects outside the daemon would be invisible to the event stream,
  the logs, and other clients.
- No daemon management beyond exec (`den daemon`) and health query; systemd
  integration, if ever, is a packaging concern.
