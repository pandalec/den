# Vocabulary

Five words name everything den shows. Every other term is defined with them,
and docs, help text, case titles and internal names use these words rather
than a synonym. Issue #28 freezes this list; until that lands, the older
spellings below are still accepted where a script or a session may use them.

| word | means | older spellings still read |
| --- | --- | --- |
| `workspace` | a directory den works in, and the sessions that belong to it | `project` (wire kind, zmx label `project`, `--project`) |
| `session` | one running program den tracks, in zmx | - |
| `tab` | a session shown as a tab of a window; a tool is a tab that runs a program | `tool` (the `den tool` command and the wire kind) |
| `screen` | a machine's display that den can draw on | `window`, `surface` |
| `host` | a machine den reaches over ssh | - |

Rules that follow from the list:

- A workspace is named from its directory, so the same directory is the same
  workspace on every screen that can reach it.
- A session belongs to at most one workspace; a tab belongs to the workspace
  of the window that shows it.
- A screen either draws a session or does not; a host either has a screen or
  is driven from one that has.
- Nothing is named after the tool that produced it (`nvim`, `yazi`): those are
  commands a tab runs, not kinds of thing den tracks.
