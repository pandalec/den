# Vocabulary

Five words name everything den shows. Every other term is defined with them,
and docs, help text, case titles and internal names use these words rather
than a synonym. Issue #28 has landed: this list is frozen, and the older
spellings column below is now the deprecation list. The old spellings are
still read for one release (as command aliases, flag aliases and serde
aliases) and are removed in the release after that.

| word | means | older spellings (deprecated, still read this release) |
| --- | --- | --- |
| `workspace` | a directory den works in, and the sessions that belong to it | `project` (wire kind, zmx label `project`, `--project`, `DEN_PROJECT`, `[project]`) |
| `session` | one running program den tracks, in zmx | - |
| `tab` | a session shown as a tab on a screen; a tab runs a program | `tool` (the `den tool` command, the wire kind, tab_title mode `tool`) |
| `screen` | a machine's display that den can draw on, and what den draws on it | `window`, `surface` (`--window`, wire field `surface`) |
| `host` | a machine den reaches over ssh | - |

Command and config spellings that changed with the freeze (the old forms are
kept as deprecated aliases for one release):

| new | old (deprecated) |
| --- | --- |
| `den tab` | `den tool` |
| `den mount` | `den path` |
| `den pick-workspace` | `den pick-dir` |
| `den open --screen` | `den open --window` |
| `den capture --visible` | `den capture --screen` |
| `den kill --workspace` | `den kill --project` |
| `den list --kind workspace\|tab` | `den list --kind project\|tool` |
| `den claim [workspace]`, `den restore [workspace]` | `den claim [project]`, `den restore [project]` |
| `[workspace]`, `[[workspace.autostart]]` in den.toml | `[project]`, `[[project.autostart]]` |
| tab_title mode `tab` | tab_title mode `tool` |
| `DEN_WORKSPACE` | `DEN_PROJECT` (no longer set since 0.10.6; the CLI still reads it as a fallback) |

`DEN_LAUNCH` (new this release, no older spelling) is the per-launch marker in
a session's environment that binds a launch to its screen. It replaces the
correlation token older releases put in screen titles; titles are plain human
names from the first frame now.

Two decisions of the freeze worth naming here: `den capture --visible` dumps
what is currently visible (the old flag was `--screen`, kept as an alias), and
`den mount` mounts a remote directory and prints where it is (the old command
was `den path`, kept as an alias).

Wire names (op tags, field names, kind values, error codes, event tags) are
pinned for compat with peers older than this release and keep the older
spellings on the wire; see [protocol.md](protocol.md). The command formerly known
as `den remote-attach` is `den host attach`; the old spelling was removed in
0.10.6 and the daemon emits the new spelling in attach argv. Read-aliases for
the remaining wire spellings are in place; the emit flip itself is tracked in
#35. Since 0.10.6 the compositor backend section is `[screen]` (`[wm]` is
still read as an alias) and `DEN_KIND` emits the frozen kind values.

Rules that follow from the list:

- A workspace is named from its directory, so the same directory is the same
  workspace on every screen that can reach it.
- A session belongs to at most one workspace; a tab belongs to the workspace
  of the screen that shows it.
- A screen either draws a session or does not; a host either has a screen or
  is driven from one that has.
- Nothing is named after the program that produced it (`nvim`, `yazi`): those
  are commands a tab runs, not kinds of thing den tracks.
