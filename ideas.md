# Ideas and what's left

Ringmaster = fixed core + user layer. Users change everything outside the core
through plain files in `~/.config/ringmaster/`. Done features are listed in
AGENTS.md (Status); this file is what is still open.

## From Herdr / herdr-app (not ported yet)
- **Ringmaster core on the remote machine.** Today a machine space runs plain
  `ssh -t`: its shells end when the connection or the window goes.
  herdr-core keeps remote terminals alive in a core on that machine
  (`hc machine`). Biggest missing piece.
- **Window state for scripts**: `ring do` runs actions; a `ring window`
  query (spaces, tabs, panes as JSON) is still missing.
- **Drag panes and tabs with the mouse** to rearrange them; floating panes.
- **Program icons beyond agents** (herdr-app `programs.json` has git,
  node, cargo...): Ringmaster shows logos of agents and model makers only.
- **Sidebar row layouts** (tokens: which fields a row shows).
- **What's New / welcome screens** after an update or on first launch.
- **Window place**: remember display, maximized and full screen state
  (`place.rs` in herdr-app); today only position and size on Quit.
- Mods in JavaScript: not taken on purpose (plugins are plain commands).

## Interface
- Two "+" in the tab row (new tab after the tabs, the menu at the right):
  decide whether the left one stays.
- Agent templates (`~/.config/ringmaster/templates`) in the "+" menu next to the
  known agents.
- A narrow sidebar drops footer buttons that don't fit: could switch to
  short labels or icons instead.
- Icons for Files / Changes like herdr-app (SF Symbols: sidebar.right,
  arrow.triangle.branch).
- Liquid Glass: pane headers and the Changes/Files panel on glass too; a
  close animation for panels (they only animate in).
- Older interface code still lays out by cells: move widths to measured SF
  text everywhere (footers, hint rows) for tighter spacing.
- CPU renderer: the usage bar's meter tracks are almost invisible there.
- The Dock-icon reopen of a hidden empty window is untested live.

## Customization
- **Mods inside the window**: `on_key` / `on_output` hooks would need an
  in-process language (Lua via `mlua`).
- **Theme**: switch light/dark with the macOS appearance; a theme gallery
  with previews in Settings.
- Skills for more agents than Claude Code (`ring integration install` for
  Codex and others; `ring skills` already prints them for anyone).

## Core and agents
- Notifications when a long (non-agent) command finishes.
- Usage bar for more agents: only Claude Code (status line) and Codex
  (`account/rateLimits/read`) report plan limits Ringmaster can read today.
  Gemini CLI, OpenCode, Cursor... need a verified source first.
- The New Space window: more than one tab, recent folders, worktree
  as the folder.

## Terminal features
- A wgpu backend for Linux and Windows: render the same `scene::Scene` as `metal.rs` (the rest of Ringmaster is macOS-only today: AppKit, CoreText, muda, PTY details).
- Render on a separate thread (Ghostty does): today `draw()` builds the scene and Metal waits until the frame is scheduled on the main thread.
- An ssh wrapper like Ghostty's `ssh-env`/`ssh-terminfo`: not needed while
  TERM is `xterm-256color` (every remote has it); needed if Ringmaster ever
  gets its own terminfo entry.
- `check_for_updates` only says the version: Ringmaster has no update feed.
- Not verified live (the shells aren't installed here): the fish, elvish
  and nushell integration files, and the bash 4.4+ PS0 path (macOS ships
  bash 3.2).
- Underline color (SGR 58) isn't kept, so kitty unicode placeholders
  can't pick a placement id: they show the image's newest virtual
  placement.

## Later / out of scope for now
- Built-in browser (see `browser.md`: WKWebView or Servo, never Chromium).
- MCP server for agents.
