# Integrations

den only starts programs and tells them which project they belong to
(`DEN_SESSION`, `DEN_PROJECT`, `DEN_KIND`). It does not know how one tool
asks another to do something: that stays in the tools, where it keeps
working when dend is down. These files show the author's setup as a pattern
you can copy. Everything here is tested against neovim and yazi only.

| file | what it does |
| --- | --- |
| [nvim/nvim-open](nvim/nvim-open) | opens files in the project's running Neovim; resolves the Neovim socket from `$NVIM` or from `$DEN_PROJECT` |
| [yazi/keymap.toml](yazi/keymap.toml) | yazi key bindings that call `nvim-open` |

## The pattern

1. The editor listens on a socket whose name follows from the project:
   an autostart entry in `den.toml` creates it.

   ```toml
   [[project.autostart]]
   name = "neovim"
   cmd = "nvim --listen {runtime}/nvim/{hash}.sock"
   ```

   `{hash}` is the part of the project name before the first `-`, so
   `DEN_PROJECT=0123abcd-den` means `$XDG_RUNTIME_DIR/nvim/0123abcd.sock`.
2. A tool started with `den tool` inherits `DEN_PROJECT`.
3. A small script turns "open this file" into a call on that socket.

The same shape works for any tool that can run a command on a key press and
any editor that can be reached over a socket.

## Requirements and status

- `nvim-open` calls `require("den-workspace").edit(...)` inside Neovim
  (hides floating tools, brings the Neovim tab forward, handles splits and
  line numbers). That function comes from the `den-workspace.nvim` plugin,
  which is published separately from den (the plugin's module is still
  called `den-workspace`). Without it `nvim-open` reports a Lua error and
  exits 1. A project socket that exists but does not answer (a crashed
  Neovim) is skipped in favour of the next candidate.
- The script was run against a real headless Neovim (socket derived from
  `DEN_PROJECT`, socket from `$NVIM`, split plus several files, a path with a
  space, no Neovim running). The yazi bindings are the author's own
  configuration.
