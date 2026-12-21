# Integrations

den only starts programs and tells them which workspace they belong to
(`DEN_SESSION`, `DEN_WORKSPACE`, `DEN_KIND`). It does not know how one tool
asks another tool to do something. This knowledge stays in the tools. There
it keeps working when dend is down. These files show my setup as a pattern
that you can copy. The tools are yazi, lazygit and scooter. All of them call
the same script. I run these setups daily. For this documentation I tested
only `nvim-open` itself (see below).

| file                                       | what it does                                                                                             |
| ------------------------------------------ | -------------------------------------------------------------------------------------------------------- |
| [nvim/nvim-open](nvim/nvim-open)           | opens files in the workspace's running Neovim; finds the Neovim socket from `$NVIM` or from `$DEN_WORKSPACE` |
| [yazi/keymap.toml](yazi/keymap.toml)       | yazi key bindings that call `nvim-open`                                                                  |
| [lazygit/config.yml](lazygit/config.yml)   | lazygit's `os.edit` settings, so editing a file or a hunk's line goes to Neovim                          |
| [scooter/config.toml](scooter/config.toml) | scooter's `[editor_open]` command, so a search hit opens at its line in Neovim                           |

## The pattern

1. The editor listens on a socket. The workspace gives the name of the socket.
   An autostart entry in `den.toml` creates it.

   ```toml
   [[workspace.autostart]]
   name = "neovim"
   cmd = "nvim --listen {runtime}/nvim/{hash}.sock"
   ```

   `{hash}` is the part of the workspace name before the first `-`. For
   example, `DEN_WORKSPACE=0123abcd-den` means `$XDG_RUNTIME_DIR/nvim/0123abcd.sock`.

2. A tool that you start with `den tab` inherits `DEN_WORKSPACE` (older
   sessions set `DEN_PROJECT`, which `nvim-open` still reads as a fallback).
3. A small script turns "open this file" into a call on that socket.

The same pattern works for any tool that can run a command on a key press.
It also works for any editor that you can reach over a socket.

## Requirements and status

- `nvim-open` calls `require("den").edit(...)` inside Neovim.
  This call hides floating tools, brings the Neovim tab forward, and handles
  splits and line numbers. The function comes from the `den.nvim`
  plugin, which is published separately from den. Without the plugin, `nvim-open` reports a
  Lua error and exits 1. Sometimes a workspace socket exists but does not
  answer, for example after a crash of Neovim. In this case `nvim-open`
  skips it and tries the next candidate.
- I ran the script against a real headless Neovim. I tested these cases:
  socket derived from `DEN_WORKSPACE`, socket from `$NVIM`, split plus several
  files, a path with a space, a dead socket, and no Neovim running. The yazi,
  lazygit and scooter settings are copied from my own configuration. I did
  not run them end to end.
