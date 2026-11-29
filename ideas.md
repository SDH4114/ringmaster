# Ideas and what's left

Silk = fixed core + user layer. Users change everything outside the core
through plain files in `~/.config/silk/`. Done features are listed in
AGENTS.md (Status); this file is what is still open.

## From Herdr / herdr-app (not ported yet)
- **Silk core on the remote machine.** Today a machine space runs plain
  `ssh -t`: its shells end when the connection or the window goes.
  herdr-core keeps remote terminals alive in a core on that machine
  (`hc machine`). Biggest missing piece.
- **Window state for scripts**: `silk do` runs actions; a `silk window`
  query (spaces, tabs, panes as JSON) is still missing.
- **Drag panes and tabs with the mouse** to rearrange them; floating panes.
- **Program icons beyond agents** (herdr-app `programs.json` has git,
  node, cargo...): Silk shows logos of agents and model makers only.
- **Cmd+click on file paths** (Ghostty's path pattern), not only URLs.
- **Sidebar row layouts** (tokens: which fields a row shows).
- **What's New / welcome screens** after an update or on first launch.
- **Window place**: remember display, maximized and full screen state
  (`place.rs` in herdr-app); today only position and size on Quit.
- Mods in JavaScript: not taken on purpose (plugins are plain commands).

## Interface
- The "+" menu is a native menu: no 1/2/3 shortcuts like herdr-app's
  drawn menu. A drawn popup would allow them.
- Two "+" in the tab row (new tab after the tabs, the menu at the right):
  decide whether the left one stays.
- Agent templates (`~/.config/silk/templates`) in the "+" menu next to the
  known agents.
- A narrow sidebar drops footer buttons that don't fit: could switch to
  short labels or icons instead.
- Icons for Files / Changes like herdr-app.
- The Dock-icon reopen of a hidden empty window is untested live.

## Customization
- **Mods inside the window**: `on_key` / `on_output` hooks would need an
  in-process language (Lua via `mlua`).
- **Theme**: switch light/dark with the macOS appearance; a theme gallery
  with previews in Settings.
- Skills for more agents than Claude Code (`silk integration install` for
  Codex and others; `silk skills` already prints them for anyone).

## Core and agents
- Notifications when a long (non-agent) command finishes.
- Usage bar for more agents: only Claude Code (status line) and Codex
  (`account/rateLimits/read`) report plan limits Silk can read today.
  Gemini CLI, OpenCode, Cursor... need a verified source first.
- A Settings button that runs `silk integration install claude` (today
  it is a CLI command).

## Terminal features
- Ghostty actions still `NotYet`: `set_window_theme`, `check_for_updates`,
  `show_on_screen_keyboard`, `show_gtk_inspector`, `crash`.
- Kitty graphics extras: shared memory (`t=s`), zlib (`o=z`), animation,
  unicode placeholders, images below text (`z<0`).
- Kitty keyboard protocol flags 2, 4 and 16.
- Emoji sequences (ZWJ families, flags, skin tones) and combining
  characters: needs grapheme clusters in cells.
- Kitty images and reflow: placements stay on their old absolute lines
  when a pane changes width; move them with their text.
- GPU rendering with `wgpu`.
- Shell integration for fish/nu; cursor shape at the prompt; an ssh
  wrapper like Ghostty's (terminfo on the remote).
- Save scrollback with the session.

## Later / out of scope for now
- Built-in browser (see `browser.md`: WKWebView or Servo, never Chromium).
- MCP server for agents.
