# Vocabulary

Five words name everything den shows. Every other term is defined with them,
and docs, help text, case titles and internal names use these words rather
than a synonym. Issue #28 froze this list. Since 0.10.9, these are the only
accepted external spellings; the 0.10.8 command, config, environment, label
and serde aliases were removed by #35.

| word | means |
| --- | --- |
| `workspace` | a directory den works in, and the sessions that belong to it |
| `session` | one running program den tracks, in zmx |
| `tab` | a session shown as a tab on a screen; a tab runs a program |
| `screen` | a machine's display that den can draw on, and what den draws on it |
| `host` | a machine den reaches over ssh |

The command and config spellings are:

| spelling | meaning |
| --- | --- |
| `den tab` | open or focus a tab |
| `den mount` | mount a remote directory and print where it is |
| `den pick-workspace` | pick a workspace directory |
| `den open --screen` | force a new screen |
| `den capture --visible` | dump what is currently visible |
| `den kill --workspace` | kill a workspace and its tabs |
| `den list --kind workspace\|tab` | filter by frozen kind |
| `den claim [workspace]`, `den restore [workspace]` | claim or restore a workspace |
| `[workspace]`, `[[workspace.autostart]]` | workspace config in den.toml |
| tab_title mode `tab` | use the tab or workspace name as the title |
| `DEN_WORKSPACE` | the workspace inherited by a tab |

`DEN_LAUNCH` is the per-launch marker in a session's environment that binds a
launch to its screen. It replaces the correlation token older releases put in
screen titles; titles are plain human names from the first frame now.

Two decisions of the freeze worth naming here: `den capture --visible` dumps
what is currently visible, and `den mount` mounts a remote directory and
prints where it is. The mount reply key `path` remains a literal path, not a
vocabulary concept.

Wire names use the same frozen vocabulary in protocol version 2. The old
wire names and read aliases were removed in 0.10.9. A v1-only peer is refused
for den-routed mode; the separate plain-SSH fallback keeps its upgrade hint.
Rollback requires reinstalling 0.10.8 on every peer. The
command formerly known as `den remote-attach` is `den host attach`, and old
attach argv is no longer recovered. The compositor backend section is
`[screen]`, and `DEN_KIND` emits the frozen kind values.

Rules that follow from the list:

- A workspace is named from its directory, so the same directory is the same
  workspace on every screen that can reach it.
- A session belongs to at most one workspace; a tab belongs to the workspace
  of the screen that shows it.
- A screen either draws a session or does not; a host either has a screen or
  is driven from one that has.
- Nothing is named after the program that produced it (`nvim`, `yazi`): those
  are commands a tab runs, not kinds of thing den tracks.
