# Ideas and what's left

Ringmaster = fixed core + user layer. Users change everything outside the core
through plain files in `~/.config/ringmaster/`. Done features are listed in
AGENTS.md (Status); this file is what is still open.

## From Herdr / herdr-app (not ported yet)
- **Ringmaster core on the remote machine.** Today a machine space runs plain
  `ssh -t`: its shells end when the connection or the window goes.
  herdr-core keeps remote terminals alive in a core on that machine
  (`hc machine`). Biggest missing piece.
- Dragging a floating pane back into the tiles (today: Toggle Floating
  Pane or its header button).
- Mods in JavaScript: not taken on purpose (plugins are plain commands).

## Interface
- Not verified live: a restored window whose display is gone
  (unit-tested only); the right-click menus of pane headers, agents and
  blocks (built like the other context menus, no right-click driver);
  dragging agent and machine rows (same code path as spaces, verified);
  mouse text selection (double/triple click + drag, autoscroll, Option
  rectangle), click-to-move the cursor, sidebar folder clicks (chevron,
  +, ×, split pane rows), file drops from Files/Finder, the name asked for
  a new space (all unit-tested, no live input: the test window couldn't
  take focus).
- Seen once in test data: one core terminal shown by two windows at once
  (cause not found; fresh restore cycles are fine).
- Not verified live (1.4.0): dropping a tab/pane on another window and
  dropping a pane to float (need real mouse drags), the close animation
  and glass on the Files/Changes lists (the test window was covered, so
  it didn't draw). Glass pane headers were seen live.
- Toasts don't fade out on close yet (their own list, not one panel).
- PDF viewer: search inside the PDF and selecting text (needs PDFKit),
  two pages side by side.
- Older interface code still lays out by cells: move widths to measured SF
  text everywhere (footers, hint rows) for tighter spacing.
- The Dock-icon reopen of a hidden empty window is untested live.

## Customization
- **Mods inside the window**: `on_key` / `on_output` hooks would need an
  in-process language (Lua via `mlua`).
- Skills for more agents than Claude Code (`ring integration install` for
  Codex and others; `ring skills` already prints them for anyone).

## Core and agents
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
- Updates come from GitHub releases (`update.rs`); not tried live end to
  end yet (needs a release newer than the running app; the install path is
  tested on the real 1.0.0 zip with RING_UPDATE_LIVE=1).
- Not verified live (the shells aren't installed here): the fish, elvish
  and nushell integration files, and the bash 4.4+ PS0 path (macOS ships
  bash 3.2).
- Underline color (SGR 58) isn't kept, so kitty unicode placeholders
  can't pick a placement id: they show the image's newest virtual
  placement.

## Later / out of scope for now
- Built-in browser (see `browser.md`: WKWebView or Servo, never Chromium).
- MCP server for agents.
