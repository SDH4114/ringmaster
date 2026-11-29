# Ideas and what's left

Silk = fixed core + user layer. Users change everything outside the core
through plain files in `~/.config/silk/`. Done features are listed in
AGENTS.md (Status); this file is what is still open.

## From Herdr / herdr-app (not ported yet)
- **Silk core on the remote machine.** Today a machine space runs plain
  `ssh -t`: its shells end when the connection or the window goes.
  herdr-core keeps remote terminals alive in a core on that machine
  (`hc machine`). Biggest missing piece.
- **Drive the open window from a shell** (like `herdr-app do <command>`,
  `ls`, `status`): the `silk` CLI talks to the core, not to the window
  (open a tab, switch space, run an action from a script or agent).
- **Drag panes and tabs with the mouse** to rearrange them; floating panes.
- **Program table with names and icons** (herdr-app `programs.json`):
  tabs and agent cards show the program's icon.
- **Cmd+click on file paths** (Ghostty's path pattern), not only URLs.
- **Sidebar row layouts** (tokens: which fields a row shows).
- **What's New / welcome screens** after an update or on first launch.
- **Window place**: remember display, maximized and full screen state
  (`place.rs` in herdr-app); today only position and size on Quit.
- Mods in JavaScript: not taken on purpose (plugins are plain commands).

## Interface
- The "+" menu is a native menu: no agent icons, no 1/2/3 shortcuts like
  herdr-app's drawn menu. A drawn popup would allow both.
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
- **Space presets** (config): a named space that opens in a set folder
  with a set number of tabs/splits and what runs in each (a shell, an
  agent like `claude` or `codex`, a dev server). Opened from the "+"
  menu, the palette, a keybind (`open_space:<name>`) or on launch.
  Possible shape in `~/.config/silk/spaces/<name>.toml`:

  ```toml
  name = "silk"
  dir = "~/giti/spidey"
  [[tabs]]
  title = "agents"
  split = "right"            # two panes side by side
  panes = ["claude", "codex"]
  [[tabs]]
  title = "shell"
  panes = [""]               # "" = plain shell
  ```
  Builds on what exists: `start_agent`, worktree spaces, session restore.
- Skills for more agents than Claude Code (`silk integration install` for
  Codex and others; `silk skills` already prints them for anyone).

## Core and agents
- Orphan terminals: if the window process is killed (not Quit), its
  shells stay in the core and show up in BACKGROUND; maybe mark them and
  offer to reattach or stop them on next launch.
- After an update the old core keeps running the old version until
  `silk core stop`: detect a version mismatch and offer a restart.
- Notifications when a long (non-agent) command finishes.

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
