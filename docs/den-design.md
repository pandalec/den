# den - a niri-native session manager over zmx + Ghostty

**den** - where the panda's sessions live while it's away. The daemon is
`dend`. Design doc, v1 - implemented. Where this text and the code
disagree, the code is the reference and the doc is out of date.

Document set: this file is the **system overview** (architecture, session
model, coupler, remotes, security). It is specialized by two companions:

- `dend-design.md` - the daemon: state ownership, modules, protocol server,
  lifecycle, degradation, testing
- `den-cli-design.md` - the CLI client: command surface, exit codes,
  interactive flows, wrappers, agent contract

den and dend are a real client-server pair: dend owns all state and all
side effects (niri, Ghostty, zmx, ssh); den is a stateless socket client and
merely the first among equals - noctalia, nvim, and agents speak the same
protocol directly. One repo, one package, two binaries
(`crates/protocol` + `crates/daemon` + `crates/cli`).

## 1. Problem

Today's sessions stack is correct in its data plane (zmx owns PTYs, the noctalia
service owns state, panels are thin renderers) but the **control plane lives in
Neovim**:

| Coupling                                     | Where                                                          |
| -------------------------------------------- | -------------------------------------------------------------- |
| "project session" == nvim by definition      | `n.fish` (`nvim --listen ...`)                                   |
| reattach requires a live nvim socket         | `__zmx_resume` calls `workspace.restore()`                     |
| naming scheme encodes nvim ownership         | `hash-name` (nvim project), `hash-name:tool` (nvim-owned tool) |
| tool TUIs are tabs on nvim's Ghostty surface | `workspace/tabs.lua` (`+new-tab --surface-id`)                 |
| grouping/kill keyed on nvim server id        | `owner=` / `nvim=` labels, `quit_all`                          |
| classification defaults to nvim              | `ns` `__ns_rows`, noctalia `classify`                          |
| panel/picker launch nvim only                | `shared.launchSessionCmd` -> `n <dir>`                          |

Two verified reliability findings (tested this session):

1. **`present-surface` never fails.** `gdbus ... Activate present-surface` with a
   bogus surface ID returns `rc=0, ()`. After the window that hosted a session
   is closed, `__zmx_focus` "succeeds", focuses nothing, and its fallback
   (`could not focus, attaching here`) is dead code. `s host` silently does
   nothing. Surface IDs are also heap pointers, so a stale one can in principle
   present a _different_ window.
2. **zmx itself is fine.** A session created in a PTY survives its client being
   killed; reattach works. The multiplexer layer, not zmx, is the weak part.

## 2. Goals

- Decouple session orchestration from Neovim; nvim becomes one configurable
  launcher among many.
- Focus that never silently misses (niri window IDs, not Ghostty surface pointers).
- Project windows: one Ghostty window per project - master session plus tool
  sessions as its tabs - owned by den, placed by the compositor.
- One Rust binary: `den` CLI + `dend` service. Shareable: anyone on a
  supported compositor + terminal + zmx can use it. Compositor and terminal
  sit behind small traits (§4.1), so a new backend is one implementation of
  a trait, not a rewrite of the registry or focus logic.
- Rex-inspired where it pays: server-owned state, addressable sessions, event
  stream, OSC 7501 status, agent-friendly surface.

## 3. Non-goals

- Not a replacement for zmx (it stays the PTY/scrollback server).
- Not a terminal emulator.
- v1 implements exactly one coupler backend (niri) and one terminal
  (Ghostty). Both sit behind small traits (§4.1: `Coupler`, `Terminal`).
  Other compositors and terminals are not built until someone needs them.
- No tmux emulation, no port forwarding, no Tailscale - plain ssh covers
  remotes (§13).

## 4. Architecture

```
            ┌────────────────────────── dend (Rust) ──────────────────────────┐
            │                                                                    │
 coupler event-stream ─▶ window registry    zmx list/poll ─▶ session table     │
 (niri today; WindowOpened/ session ⇄ compositor-window   (from zmx labels)  │
  Closed/TitleChanged)      persisted to ~/.local/state/den/registry.json    │
            │                                                                    │
            │  JSON API on $XDG_RUNTIME_DIR/den.sock (request/reply)           │
            │  NDJSON event stream (`den events`)                               │
            └───────┬─────────────────┬──────────────────┬──────────────────────┘
                    ▼                 ▼                  ▼
             den CLI          noctalia sessions    nvim workspace plugin
          (human + scripts;      service (panel,     (demoted: float mode,
           fish wrappers          picker, launcher    send-to-TUI; no longer
           s / n / ns)            consume events)    owns tool placement)
```

- **dend owns all live state** and is the only component that talks to niri
  IPC and Ghostty actions. Panels, pickers, nvim, and scripts are clients.
- **zmx stays the PTY server.** dend spawns everything through
  `zmx attach` (labels at creation, never a separate `zmx set` step).
- **Ghostty is only a renderer**: dend creates windows and tabs
  (`+new-window` / `+new-tab`); `present-surface` is a _refinement only_ -
  Ghostty can never confirm it worked (verified: it returns success for any
  surface ID), so it is never the source of truth for focus or liveness.

### 4.1 The coupler - pluggable window managers

dend needs exactly three window-manager powers: **enumerate windows, know
when one closes, focus one**. Placement and hints are optional extras. So the
compositor sits behind one trait (`crates/daemon/src/coupler.rs`):

```rust
#[async_trait]
pub trait Coupler: Send + Sync {
    fn backend(&self) -> &'static str;
    async fn snapshot(&self) -> Result<Vec<Window>, CouplerError>;
    async fn focus(&self, id: WindowId) -> Result<(), CouplerError>;
    /// Streams WmEvents forever, reconnecting as needed. Every (re)connection
    /// starts with a WmEvent::Snapshot so the registry reconciles in order.
    async fn event_loop(&self, tx: mpsc::Sender<WmEvent>) -> Result<(), CouplerError>;
}

enum WmEvent {
    Opened(Window),                       // opened or changed: id, title, app_id, workspace
    Closed(WindowId),
    FocusChanged { id: Option<WindowId> },
    Snapshot(Vec<Window>),
}
```

Only the niri backend exists. `[wm] backend` accepts `auto` and `niri`; any
other value is rejected when the config is parsed.

The terminal sits behind a second trait, `Terminal`
(`crates/daemon/src/terminal.rs`): it builds the argv for a new window, a new
tab next to an existing surface, and a best-effort "present this tab" call,
and names the environment variable that carries a session's surface id and
the terminfo entry remote hosts need. Ghostty is the only implementation and
`terminal::current()` returns it; there is no config key to choose another
yet. The contract assumes the terminal can add a tab to an existing window -
den's tools-as-tabs model needs that. A terminal without tab IPC would need a
tools-in-own-window mode, which changes focus and liveness semantics and is
not designed yet.

**Identity is the title token, not the WM id.** The `den:<token>` launch title
is the one thing every compositor exposes; WM ids differ in stability and are
treated as a _cache_. The registry stores `(session -> token, backend, wm id)`;
on startup, backend switch, or an id the backend no longer recognizes, it
reconciles against `snapshot()` by token. A new backend therefore only has to
implement the trait above; the registry, correlation and focus logic stay
untouched.

```toml
[wm]
backend = "auto"        # auto | niri   (auto = detect from the environment)
```

Porting notes for further backends (not implemented; verify the exact
dispatch spellings when implementing):

|              | niri                                     | Hyprland                                                                                                              | Sway                            |
| ------------ | ---------------------------------------- | --------------------------------------------------------------------------------------------------------------------- | ------------------------------- |
| events       | `niri msg --json event-stream` (JSON is a global flag in niri 26.04; dend speaks $NIRI_SOCKET directly anyway) | socket2 (`$XDG_RUNTIME_DIR/hypr/$SIG/.socket2.sock`): `openwindow`, `closewindow`, `windowtitle`, `activewindowv2`    | i3 IPC `subscribe ["window"]`   |
| snapshot     | `niri msg --json windows`                | `hyprctl clients -j`                                                                                                  | `swaymsg -t get_tree` (flatten) |
| focus        | `action focus-window --id N`             | `dispatch focuswindow address:0x...` / `id:`                                                                            | `[con_id=N] focus`              |
| id stability | numeric `id`, stable                     | `address` changes on some ops (floating, split, output moves) -> prefer `mapped_id`, fall back to token re-correlation | `id` / `con_id`, stable         |
| placement    | `move-window-to-workspace`, column width | `movetoworkspacesilent`, windowrules                                                                                  | `move container to workspace`   |

Hyprland's shifting addresses are the reason the design never trusts WM ids:
a `movewindow`-style event or an unrecognized id triggers token
re-correlation, not a lost session.

A Wayland-native alternative - `wlr-foreign-toplevel-management` - could give
one backend for _all_ compositors (niri and Hyprland implement it), but it
lacks workspace/placement info and needs a wayland-client dependency; CLI/IPC
backends stay simpler and debuggable. Revisit only if we ever exceed three
backends.

### Focus resolution (the core fix)

The registry maps `zmx session -> compositor window id` (via the coupler),
established at launch:

1. `dend` launches `ghostty +new-window --title="den:<token> <display>" -e ...`
   with a unique token. Correlation may arrive via the coupler's `Opened`
   event **or** a `TitleChanged` within a grace window: Ghostty may apply
   `--title` only after niri first sees the window, so pending launches are
   kept in a table and matched against both events. (Verified 2026-12
   against niri 26.04 + ghostty 1.4.1-dev: the full title is already
   present in the first event - niri `WindowOpenedOrChanged` - so the
   grace window is a safety net, not the primary path.)
2. `TitleChanged` afterwards does not break the mapping (id is already
   recorded); the daemon keeps each window's current title for display only.
3. `Closed` evicts the entry - this is the liveness signal Ghostty cannot
   give us.
4. `den focus <session>`:
   - registry hit and window alive -> coupler `focus(id)`
     (niri: `focus-window --id`), **verified via the focus event** - success
     is a fact, not an assumption; Ghostty's silent no-op cannot recur here,
   - then `present-surface` as a refinement (see window model below),
   - miss -> reattach: new Ghostty window via `den attach <session>` (which
     re-correlates), same as today's fallback - but now it actually triggers.
5. Registry persisted to disk; reconciled against `coupler.snapshot()` and
   `zmx list` on daemon start **and whenever the event stream dies**: the
   coupler auto-reconnects and re-runs the full reconcile, so a niri restart
   (or a crashed stream child) costs one snapshot, not lost mappings.

### Window model - master session + tool tabs

One Ghostty window per project: the master session (launcher output) is the
first tab, tool sessions are further tabs, created by dend with
`ghostty +new-tab --surface-id=<master surface>`.

Tab liveness is not observable through Ghostty - so it is never asked for:

- A tool session with `clients=0` has no live tab: focus **reattaches it with
  `+new-tab`** (a fresh tab is active, which shows up in the event stream -
  verifiable).
- `clients>0` -> focus the project window (exact, via the registry), then
  best-effort `present-surface` to bring its tab forward.

This reduces surface IDs to pure refinement: they are never used for
liveness or window focus, which is what makes the current `__zmx_focus`
bug unrepeatable. nvim's `tabs.lua` becomes redundant - den owns all tab
creation.

### Session launching

- All programs start through `zmx attach --labels ... <name> den gate -- <argv>`;
  dend wraps argv in the gate (the old `zmx-gate` logic, now a `den gate`
  subcommand: hold the command until the first client appears, so terminal
  startup queries - DSR/OSC 11/DECRPM 2026 - are answered by the real
  terminal instead of being swallowed in the pre-attach window).
- New windows get a title via `--title`; additionally the wrapper OSC-sets the
  title once the program starts (what `__zmx_resume`/`__ns_open` do today).
- Context env injected at creation: `ZMX_SESSION` (zmx, existing),
  `DEN_SESSION`, `DEN_PROJECT`, `DEN_KIND` - the Rex `REX_BLOCK` pattern.

## 5. Session model

Naming stays zmx-compatible (existing sessions must keep working):

| Kind    | Name                      | Labels                                                                                             |
| ------- | ------------------------- | -------------------------------------------------------------------------------------------------- |
| project | `<dirhash>-<slug>`        | `kind=project dir=<path> launcher=<used launcher>`                                                 |
| tool    | `<dirhash>-<slug>:<tool>` | `kind=tool tool=<name> dir=<path> project=<dirhash>-<slug>` - lives as a tab in the project window |
| ssh     | `ssh-<hostslug>`          | `kind=ssh host=<host>`                                                                             |

- `owner`/`nvim` labels remain _hints_ for nvim's own restore; the canonical
  grouping becomes `project=<dirhash>-<slug>`.
- Classification (panel groups Projects / SSH / Other) is derived from
  `kind=`, falling back to name-shape sniffing for pre-existing unlabeled
  sessions - same rules as noctalia `classify` today, so nothing regresses.

**Launchers** make nvim optional: `den open <dir>` uses the configured
launcher for the directory (default nvim, overridable per-path or via
`-- <cmd>`; `den open ~/Git/foo -- fish` just works).

## 6. CLI (v1)

```
den open [dir] [-- cmd...]      project session: focus or create (+ new window)
den tool <name> [dir]         tool session as a tab in the project window
den ssh <host> [args...]        ssh session (s.fish becomes a wrapper)
den attach <session>          reattach in a new Ghostty window (correlates)
den focus <session>           focus-or-reattach
den list [-j] [--kind ...]     sessions with window/liveness/status
den restore [project]         reattach all of a project's sessions
den kill <session...> [--project]
den status [session]         OSC status: 7501, 9;4 progress, 9/777 (M4, see §8)
den events [-j]               NDJSON stream from the daemon
den host add <user@host>      register + self-provision a remote (absorbs zmx-push)
den pick                      fzf picker (absorbs ns; fzf stays external, like fd/jq today)
den send <session> [text...]     pass-through to zmx send (stdin or argv)
den capture <session> [--screen] [--vt|--html]   pass-through to zmx history
den dirs                      folder scan for the picker (absorbs the fd+jq scan)
```

Exit codes follow Rex's contract: ambiguity is a hard error that lists the
matches; suffix/label/position resolution for humans. The canonical op set
lives in dend-design.md §5; this list is its CLI projection.

## 7. Daemon protocol

- Unix socket `$XDG_RUNTIME_DIR/den.sock`. Requests: JSON
  `{"op": "list|focus|...", ...}` -> `{"ok": ...}` or `{"err": {...}}`. The
  complete 17-op set is in dend-design.md §5; the wire format is specified
  in [protocol.md](protocol.md). The CLI is a thin client of this socket.
- `den events`: NDJSON, at minimum
  `session-updated`, `session-ended`, `window-opened`, `window-closed`,
  `focus-changed`, `status-changed`. The noctalia service consumes this
  stream (decision) - with the runAsync lesson built in: the service
  restarts the stream child if it dies and runs a single `den list -j`
  poll as fallback whenever no event arrives within a timeout. No
  component may assume a long-running child in the panel VM stays alive.
- Daemon lifecycle: started by niri `spawn-at-startup` - a bare systemd user
  unit lacks the compositor session environment (`WAYLAND_DISPLAY`, session
  bus) that spawning Ghostty windows requires. (Equivalent alternative:
  systemd user service + `systemctl --user import-environment` from niri's
  startup.) niri config spawns nothing else.

## 8. Rex-inspired features

| Rex idea                              | den take                                                                                                                                                                                                                                                                                      |
| ------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| server owns state, clients disposable | zmx owns PTYs, dend owns window/session state                                                                                                                                                                                                                                                 |
| addressable targets + context env     | `DEN_SESSION/PROJECT/KIND` env; suffix resolution                                                                                                                                                                                                                                             |
| `capture`                             | `zmx history --vt/--html --screen` already covers it                                                                                                                                                                                                                                           |
| `run/send/wait`                       | `zmx run/send/wait` already covers it                                                                                                                                                                                                                                                          |
| OSC 7501 status badges                | dend subscribes to `kind=tool` sessions only via zmx's session-socket IPC (`.Tail` subscribe, `.Output` frames carry the raw PTY stream), parses the status OSCs (below), publishes `status-changed`; panel shows idle/working/blocked per session. Recognized: `\e]7501;<state>` (den's own, verbatim), OSC 9;4 progress (0 idle, 1/3 working, 2 error, 4 paused) and OSC 9 / OSC 777 notifications (blocked: the tool wants attention). Claude Code emits OSC 9;4 progress and title spinners, not 7501 - status comes from 9;4. Zero zmx modifications: the stock packaged binary serves this directly, and a zmx wire-format change degrades only this optional feature. **Verified live against stock zmx 1.0.2; wire format fixture-pinned from a real session socket** |
| OSC 7577 resume                       | later - PTY persistence already covers the running case (the program keeps running while you're away); 7577 would add crashed/exited recovery |
| agent skill                           | later: `den skill` writing a vibe/claude skill that uses capture/run/wait                                                                                                                                                                                                                     |
| self-describing JSON API              | keep the op set tiny instead; document in README                                                                                                                                                                                                                                               |
| niri integration                      | **the differentiator Rex cannot have**: focus, placement, and per-session workspaces are compositor-native (v1: focus only)                                                                                                                                                                    |

## 9. Rewiring plan (what changes where)

| Piece                          | Change                                                                                                                                                                                                               |
| ------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `s.fish`                       | becomes `den ssh $argv` (keep the name); semantics change: the session now lives in the *remote* zmx (§13), so it survives disconnects by design                                                                                                                                              |
| `n.fish`                       | becomes `den open` + fzf picker (keep `n`); picker moves to `den pick`                                                                                                                                             |
| `ns.fish`                      | thin wrapper over `den pick`                                                                                                                                                                                        |
| `__zmx_focus` / `__zmx_resume` | deleted; superseded by `den focus`/`den attach`                                                                                                                                                                    |
| `zmx-gate`                     | absorbed into dend (`den gate` wraps every local session command; polls the session's zmx socket over raw IPC until a client attaches)                                                                                                                                                                                 |
| noctalia `shared.luau`         | `focusOrOpenCmd` -> `den focus <name>`; `launchSessionCmd` -> `den open <dir>`; one command each, still fire-and-forget shell (the no-callbacks lesson stands)                                                       |
| noctalia `service.luau`        | consumes `den events` (watchdog + `den list -j` poll fallback); folder scan and remote hosts move behind `den` ops (`den dirs`, `den host add`)                                                                    |
| nvim workspace plugin          | demoted to a client: keeps float mode, `M.send` (now via `den send`); tool tabs (`tabs.lua`) deleted and restore glue (`UIEnter` label + `den restore`) removed - den owns tool tabs and auto-restores a project's members when the project session attaches; owned-session kill moves to `den kill --project` |
| niri config                    | unchanged in v1 (Mod+N already toggles the panel)                                                                                                                                                                    |

Migration is incremental: each wrapper can keep working while the layer below
it switches, since naming and labels stay compatible.

## 10. Milestones

- **M1 - core + fix the bug.** Cargo project, dend with registry + pending-token
  correlation, `open/ssh/focus/attach/list/kill` (+ `send/capture/dirs`
  pass-throughs), started via niri `spawn-at-startup`; rewire `s`, `n`, `ns`;
  delete `__zmx_*` only after the wrappers have run on den for a few days.
  Day-one tests: the Opened/TitleChanged correlation race; daemon env
  plumbing; event-stream reconnect. Acceptance: closed-window `s host` and
  `den focus` reopen reliably; daemon restart and niri restart lose nothing.
- **M2 - tools as tabs.** `den tool` (master window + `+new-tab`), launcher
  config, `restore`, nvim plugin demotion, `tabs.lua` deleted.
- **M3a - clients on the bus.** socket API + events, noctalia service
  migration (stream child + watchdog + poll fallback) + the `shared.luau`
  swap (`den focus` / `den open`). Acceptance: panel click reopens
  reliably.
- **M3b - remotes on the bus.** `den host add` (self-provisioning + linger
  check), host registry, per-host `ControlMaster` polls, session-table
  merge, project->host resolution, remote focus semantics (§13.1). M1's
  `den ssh` is the stateless form; this is registered remotes. Acceptance:
  from PC B, a PC A session lists and reopens after PC B's restart.
- **M4 - status.** OSC status tailing (7501, 9;4, 9/777; tool sessions only) + panel badges +
  attention pings (status-changed -> niri urgent / panel badge) - local
  first; remote tailing folds into Q5's single mechanism decision.
- **M5 - shareable.** README, config docs, packaging. `den` is taken on the
  AUR (an unrelated Python tool that installs the same `/usr/bin/den`), so
  the AUR package is named `den-session` with `conflicts=(den)`; the binaries
  stay `den` and `dend`. The crates are not published (`publish = false`);
  releases are binary tarballs plus the PKGBUILD in `packaging/aur`.

**Post-v1 backlog (designed, deliberately unscheduled):**
`tools = "local"` sshfs mounts (§13) - the most fragile feature in the doc
(no inotify through FUSE, mount lifecycle, mountpoint symlink checks), so
it ships only after M5 proves the core. Until then the remote policy is
`tools = "remote"` only.

Each milestone ships with a short manual acceptance checklist (reopen after
window close, survive daemon restart, survive compositor restart, remote host
flows) - the failure reproduced today is checklist item one.

## 11. Open questions

1. ~~Repo/name~~ - resolved: **den** (daemon `dend`); collision check found no
   Rust crate, terminal tool, or major project under that name.
2. Should `den tool` windows land on the _project's_ workspace (niri
   `focus-window` is global, but initial placement could use
   `move-window-to-workspace`)? Default: same workspace, follow focus.
3. Per-tool placement hints (lazygit narrow, vibe wide) - expressed as generic
   sizes/widths in config, translated by each coupler backend into its own
   dialect (niri column width, Hyprland windowrule); capability-gated. v1 or
   later?
4. Gate behavior for ssh sessions: not needed (no terminal queries) - confirm
   by testing `s` against a real host during M1.
5. ~~Status parsing~~ - resolved: zmx session-socket tail per tool session,
   parsing 7501, 9;4 and 9/777 (§8).
6. ~~Coupler scope~~ - resolved: niri only; a Hyprland backend is built when
   the switch actually happens (the coupler keeps it config, not code).

Settled in review: master window + tool tabs (liveness via zmx clients, not
surface IDs); noctalia on the event stream with watchdog + poll fallback;
`send/capture/dirs` pass-throughs in v1; no `SessionServer` abstraction -
zmx is the declared dependency.

## 12. Dependencies

**Hard runtime** (must be installed): `zmx` (data plane: attach/labels/list/
send/history/print-env/gate), `ghostty` (the `Terminal` implementation), `niri` (coupler
backend v1), `gdbus` from glib2 (Ghostty's `present-surface` action).

**Soft** (feature-gated, degrade gracefully): `fzf` (`den pick` only),
`ssh`/`scp` (`den host add` provisioning, remote refresh).

**Dropped vs the pre-den stack:** `fish` (panel actions no longer shell out to
`fish -c __zmx_resume`), `fd`+`jq` (folder scan goes native - the 36k-folder
scan is what blew the Lua VM's CPU budget), systemd as the *required* supervisor (niri
`spawn-at-startup` is the designed path; [dist/den.service](../dist/den.service)
is the supported alternative), and nvim (one launcher among many). `gdbus` stays: a
native zbus client was planned but not worth a D-Bus stack for one call.

**Crates:** tokio (async), serde + serde_json (protocol, registry, zmx list
parsing), clap (CLI), toml (config), niri-ipc (niri backend - the
compositor's own event/action types, instead of spawning `niri msg`
children and hand-parsing JSON; GPL-3.0-or-later, which is why den as a
whole is GPL-3.0-or-later), thiserror (typed errors, ambiguity =
exit 3), tracing + tracing-subscriber (daemon logs), jwalk (`den dirs`
scan), sha2 + rand (project hashes, correlation tokens).

Backends are modules in the single binary, not cargo features - a Hyprland
backend later is code + config, no build matrix.

## 13. Remote hosts - first-class, one command each

Transport is **plain ssh** (keys are the auth; no ports, no extra trust
surface, no native protocol in v1) - but the user never types ssh. The
backend provisions, merges, mounts, and attaches.

**UX surface (all a user ever runs):**

```
den host add panda@pandale.de     # once per host: connect, push zmx
                                   # binary + terminfo if absent, register
den ssh panda@pandale.de          # be on that machine: creates a zmx
                                   # session ON the remote, attaches to it
den open pandale.de:~/Git/proj    # project on the remote (policy below)
den focus pandale.de/<session>    # or click the panel row
```

**Model:**

- A registered host is a session source. The daemon polls `zmx list` on each
  host over a persistent ssh `ControlMaster` (~free) and merges the result
  into its session table: local and remote sessions appear side by side,
  addressed `host/session`, grouped per host in the panel as today.
- `den ssh` creates the session **on the remote zmx** - not a local session
  wrapping ssh. The shell, cwd, and scrollback live on the host; a dropped
  connection or powered-off desktop loses nothing. Reattach is a click.
- Attaching is just a local window whose argv is `ssh host zmx attach name`
  instead of `zmx attach name`: same token correlation, same registry, same
  niri focus. Window liveness = niri (local); session liveness = remote
  `clients`. No new machinery beyond: host registry, self-provisioning,
  session-table merge.
- **Remote session lifecycle** (verified against running zmx): there is no
  zmx daemon - each session is its own server process, started on demand by
  the first `zmx attach` and surviving client death. So nothing needs
  starting on the host beyond the binary - with one requirement: session
  processes are children of the user's login session, so **`den host add`
  checks `loginctl enable-linger` for the user and warns** - without
  lingering, remote sessions die when the last ssh logout ends the user
  manager. A host reboot empties its sessions (inherent to the model; the
  next poll shows it clean).
- Provisioning (pushing the right-arch static zmx binary + Ghostty terminfo)
  happens inside `den host add`, with user consent implied by adding the
  host - never silently on connect. This absorbs and supersedes `zmx-push`.

**Remote projects - per-host policy, backend-executed:**

```toml
[host."pandale.de"]
tools = "remote"     # default: launcher runs on the host inside remote zmx
# tools = "local"    # daemon sshfs-mounts the project under
                     # /run/user/$UID/den/mnt/<host>/ and runs the local
                     # launcher (configs/plugins/LSP local; mount lifecycle
                     # automatic; inotify does not fire through FUSE)
```

Caveats that remain true either way: keystrokes over ssh cost one RTT (fine
on LAN); FUSE mounts don't deliver inotify (external changes detected by
polling); heavy indexers crawl over the link. Clipboard works both ways via
OSC 52 (Ghostty native; nvim needs an osc52 provider).

### 13.1 Roaming - two-PC pickup

A second workstation needs no new machinery: from PC B, PC A is just a
registered host. What makes pickup one command instead of an address from
memory:

- **Mutual registration**: `den host add` run once on each side. The host
  registry is a plain `~/.config/den/hosts.toml` - syncable via dotfiles;
  den does no syncing of its own (same as per-path launcher config).
- **Project->host resolution is a table lookup**: session names embed a hash
  of the directory path relative to the home directory of the machine the
  directory lives on (`~/Git/den`; the absolute path outside the home;
  `dir_key` in `naming.rs`). The same project below two different homes
  therefore yields the same key; for a remote project dend asks the host for
  its `$HOME` when it resolves the path. A project outside the home must
  sit at the same absolute path on both machines.
  `den open proj` from PC B searches the merged session table, finds proj running on PC A, and attaches - `den restore proj` reattaches
  its remote sessions. No addresses typed from memory. Boundaries stated,
  not implied: resolution finds projects that *already have sessions*; a
  project that exists on PC A but was never opened is addressed explicitly
  (`den open pcA:~/Git/proj`) - a remote `dirs` op is post-v1. If live
  sessions exist on both machines, **local wins**; the remote set is
  reachable via `den focus host/proj` explicitly.
- **Semantics that stay local on purpose**: `focus-changed` describes the
  machine you are on - a remote session's window focus is meaningful only
  where its window lives. The panel shows remote sessions with liveness
  (clients, age, status) but never remote focus state. Status
  tailing (M4) is local only: remote sessions show liveness but no
  idle/working/blocked state.

Not in v1: Rex-style native transports (socket/Tailscale device pairing).
ssh covers control + data; revisit only if latency measurably hurts.

## 14. Security model

den invents no crypto and opens no ports: every remote channel is a plain
outbound `ssh`/`scp` call, so the security model is "your ssh config, never
weakened."

**Trust:** whoever can log in as you on a server gets its sessions - the same
trust as Rex's SSH transport. The remote zmx socket lives in the remote user's
`$XDG_RUNTIME_DIR` (tmpfs, `0700`), reachable only by processes already
running as that user there. No second credential store exists to attack.

**Daemon rules:**

1. every daemon-initiated connection uses `BatchMode=yes` - it can never hang
   on a password prompt or silently fall back to weaker auth; an
   unauthenticated host renders as unreachable,
2. host-key checking is never bypassed - `StrictHostKeyChecking no` /
   `UserKnownHostsFile /dev/null` shortcuts are banned in den's ssh
   invocations; a changed host key fails loudly (ssh default),
3. `den host add` is trust-on-first-use with eyes open: dend resolves the
   host as ssh will (`ssh -G`: HostName, Port, HostKeyAlias, known_hosts
   file), scans that address, and provisions nothing until the client
   confirms a scanned fingerprint (the CLI asks at a terminal, otherwise
   requires `--fingerprint SHA256:...`). The confirmed key is pinned in
   known_hosts so later BatchMode connections trust exactly it;
   provisioning runs only in that consenting step, never silently later,
4. the host registry stores `user@host`, paths, and policy - never keys or
   passwords; key material stays in `~/.ssh` and the agent,
5. the control channel is a fixed command set (`zmx list/kill/set/attach`),
   not arbitrary remote shell,
6. local sockets (`den.sock`, ssh `ControlMaster`) live in `$XDG_RUNTIME_DIR`
   (without it: a private `<tmp>/den-<uid>`, 0700 and owner-checked, never a
   shared name in /tmp) - user-only, nothing network-exposed. dend checks
   each client's peer uid; the CLI checks the socket's owner before trusting
   replies it may execute.

**Inherited for free:** ed25519 / FIDO2 hardware keys, agent and passphrase
policies, `ProxyJump` bastions, Tailscale as network layer, CA-based fleet
keys - all work because ssh itself is the transport.

**Honest limits:** anyone with your key sees your sessions (by design - same
person, same trust); ControlMaster shares one auth across channels (standard
ssh tradeoff, user-scoped sockets); remote sessions are as private as the
remote machine; text passed to `den send` travels as a `zmx send` argument,
so it is visible in `/proc/<pid>/cmdline` (locally and on the host) while the
command runs - do not send secrets on a shared machine (zmx has no stdin
form for `send`). den's added attack surface over `s host` today is
approximately zero: no custom crypto, no stored secrets, no telemetry.

`DEN_SESSION` / `DEN_PROJECT` / `DEN_KIND` are exported into local tool
processes so a client (nvim, agents) can say "my project" to `den tool`. They
are advisory routing, not authority: dend re-validates the name (one plain
session name, no `:`, no control characters), requires that the project
already has sessions, and fails closed otherwise - a project is never created
from env. The uid check on `den.sock` stays the only trust boundary. The
variables are not forwarded over ssh.

### 14.1 Flaws to prevent

1. **Command injection.** Directory names, host strings, and session names
   flow into commands. Local spawns: argv arrays only, never `sh -c` with
   interpolated strings. Remote (ssh forces one command string): a single
   shell-quoting function (`sh_quote`, `remote.rs`) for every remote command.
   It is tested with hostile names (`$(x)`, `;`, backticks, quotes, newlines,
   a leading `=`) executed through whichever of sh, bash, dash, zsh and fish
   are installed (a missing shell is skipped, so CI may cover fewer) - a
   fixed payload list, not a property test.
2. **Binary supply chain.** `den host add` uploads zmx to the host. den
   never downloads anything: it copies the zmx binary already installed on
   the machine running dend (`command -v zmx`), so the trust root is the
   package the user installed locally. Consequences, stated plainly: the
   push is same-architecture only (a local/remote `uname -m` mismatch is a
   hard error telling the user to install zmx on the host manually), there
   is no hash table inside den, and a compromised local zmx is pushed as
   is. If zmx is already on the host (`command -v zmx`), nothing is pushed.
3. **Permission by umask.** The bug class that CI umask differences expose.
   `den.sock` explicitly `0600`; mountpoints created `0700` by den itself,
   verified empty and not a symlink before mounting (mount-over-symlink
   redirects file access - classic FUSE flaw).
4. **Name/label/title injection.** Crafted directory names must not become
   fake labels (`kind=ssh` misclassification) or control chars in titles
   (OSC confusion). Strict slug whitelist; labels validated when parsing
   `zmx list`; control chars stripped from titles; correlation tokens
   unguessable (random 128-bit - a guessed `den:<token>` title must not
   hijack session correlation).
5. **Protocol scope creep.** No op executes anything *outside the session
   model*: every launch (`open -- cmd`, `tool`, `ssh`) creates a tracked
   session visible in registry and events; `send` types into a session the
   user already owns. Those are execution by design, and the boundary that
   makes them safe is the user-only socket - the claim to enforce is
   **nothing runs untracked**. Forbidden is an `exec`-style escape hatch
   that runs commands with no session, no registry entry, no events. (A
   `den run` sugar op was considered and dropped: `open -- cmd` already
   covers it, tracked.)
6. **Secret leakage.** Scrollback contains everything typed, and
   `den capture` can ship it. The events stream carries metadata only;
   capture is an explicit op; daemon logs never record session output or
   env values.
7. **Identity boundaries.** dend never runs as root or system-wide service
   (it manages one user's sessions); ssh `ControlPersist` bounded; master
   sockets only in `$XDG_RUNTIME_DIR`.
8. **Host-key bypass.** den's ssh invocations never pass
   `StrictHostKeyChecking no` or `UserKnownHostsFile /dev/null`; daemon-side
   calls carry `BatchMode=yes` and a bounded `ControlPersist=600`
   (`ssh_argv_shapes` asserts the latter two). A test that forbids the
   banned options outright is still to be written.