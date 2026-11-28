# AGENTS.md: Silk

## Purpose
Silk is Haos's own terminal for macOS, written in Rust. It's meant to be fast and fully customizable: a fixed core plus user-editable parts (themes, fonts, prompt, keybinds, features, later mods). It's inspired by Ghostty (keybinds, config), Herdr (fixed core + plain-file user layer) and Orca. Plan: open source under MIT later.

## Working rule
Haos leads decisions. Claude implements at Haos's request.
Branding: web/thread motif, red on dark (icon = red silk web + dew drop). **Never use spider names, images or spider logos.**

## Status
v0.5.0 (2026-11-28), active. Working: multiple windows in one process + native macOS tabs, command palette, undo/redo close, quick terminal, key sequences, `global:` hotkeys, kitty keyboard protocol, synthetic italic, cursor blink, native menu bar + right-click menu, splits, reflow, Ghostty keybinds and most Ghostty actions, mouse reporting, scrollback search, shell integration (OSC 133 prompt marks, OSC 7 cwd, title), Cmd+click links, OSC 52/9/777, fonts by name, themes, shell by name, prompt (zsh/bash), app bundle with icon. Out of scope for now: browser (`browser.md`), MCP. Ghostty actions still `NotYet`: inspector, key tables, background opacity, set_window_theme (`ideas.md`).

## Stack
Rust edition 2024 (rustc 1.97 via Homebrew), Cargo. Crates: `winit` 0.30 (`ApplicationHandler`), `softbuffer` 0.4 (CPU framebuffer, 0x00RRGGBB), `fontdue` 0.9 (rasterizing), `ttf-parser` 0.25 (font names; already a fontdue dependency), `libc` (PTY, proc_pidinfo), `serde` + `toml`, `dirs`, `unicode-width`, `muda` 0.21 (native macOS menus, default features off), `objc2` 0.6 + `objc2-app-kit`/`objc2-foundation` 0.3 (native tabs, NSWindow calls winit lacks).

## Structure
```
src/main.rs          App (all windows) + Win (one window/tab): event loop, panes/layout, Actions, search bar, mouse/keys, CLI
src/macos.rs         AppKit helpers: NSWindow from winit, native tab group (add/move/overview), zoom, hide/activate app; `hotkeys`: Carbon global hotkeys
src/palette.rs       command palette entries + fuzzy filter (pure, tested)
src/menu.rs          menu bar (Silk/File/Edit/View/Window/Help) + right-click menu; Command enum
src/config.rs        USER LAYER: Config (all options), Theme + built-in themes, UserLayer::load
src/engine/          CORE, fixed
  pty.rs             openpty/fork/execve from a SpawnSpec, reader thread, resize, cwd(), SILK_TRACE
  shell.rs           SpawnSpec: shell by name, env, login, prompt integration (zsh ZDOTDIR, bash --rcfile)
  parser.rs          own VT state machine -> Perform trait
  grid.rs            Term: screens, scrollback, cursor, SGR, modes (mouse/focus), OSC (7/52/9/777/133/10-12), prompt marks, selection, reflow
  search.rs          scrollback search (smart case, across soft wraps) and URL under a point
  layout.rs          split tree: rects, dividers, neighbor, resize, equalize (pure, tested)
  render.rs          Renderer: draws a pane into a Rect; box-drawing in code; unfocused dimming
  fonts.rs           bundled fonts + system font lookup by family name
  action.rs          enum Action (Ghostty action names)
  keybind.rs         Ghostty keybind syntax + GHOSTTY_DEFAULTS
  input.rs           key -> trigger, key -> xterm bytes, physical-key fallback, xterm mouse encoding
assets/icon.png      app icon (from scripts/make_icon.swift)
assets/fonts/        JetBrains Mono, Fira Code (+ OFL licenses), embedded with include_bytes!
scripts/bundle.sh    builds target/release/Silk.app
```

## Architecture
- `App.wins: HashMap<WindowId, Win>`; `App.active` = window the current event/action is for (set at the top of `window_event`; menus use `key_win`). Use the `win!(self)` / `win_ref!(self)` macros. Pane ids are global; `activate_pane_window` finds a pane's window.
- A tab is a whole `Win` (its own NSWindow) in an AppKit tab group (`tabbing_identifier = "silk"`); `macos::tab_ids` gives the order, `Win.ns_id` maps it back.
- Each pane = Term + Parser + Pty. Its PTY reader thread sends `UserEvent::PtyOutput(PaneId, bytes)` → parse → replies + `Term.requests` (clipboard, notify, bell, color query) → `request_redraw`.
- `Layout` decides pane rects from the window size; `Win::relayout` fits each pane's grid and its shell (TIOCSWINSZ).
- Key press → binding (layout key, then physical key) → `App::perform(Action)`; unbound → `input::encode` → focused pane's PTY.
- Menus: muda sends MenuEvent → `UserEvent::Menu(id)` → `menu::Command` (an Action or a UI command: theme, read-only, rename, secure input). Menu shortcuts are built from the current keybinds (`Keybinds::triggers_for`), so rebinding a key changes the menu; the bar is rebuilt on reload.
- The user layer only configures the core or calls Actions. Defaults are compiled in; user files override; `super+shift+,` reloads.

## Commands (verified)
- Run: `cargo run --release`
- Test: `cargo test` (97 tests, incl. real-PTY shell round trip and real zsh/bash prompt integration)
- Lint: `cargo clippy --all-targets -- -D warnings`; format: `cargo fmt`
- App bundle: `scripts/bundle.sh`; icon: `swift scripts/make_icon.swift assets/icon.png 1024`
- Debug bytes: `SILK_TRACE=/tmp/silk.trace cargo run` (`<<` from the shell, `>>` to it)
- Test config without touching ~/.config/silk: `SILK_CONFIG_DIR=/tmp/cfg cargo run`
- Run something instead of the shell: `SHELL=/path/script cargo run` (with `shell = ""`)

## Decisions
- CPU rendering (softbuffer + fontdue). Move to `wgpu` when needed.
- Own PTY and parser on top of `libc` (no portable-pty/vte): Haos wants to own the core.
- Core module is `engine`, not `core` (clashes with Rust's `core` crate).
- Grid/PTY resizes are debounced (`RESIZE_SETTLE` 60 ms) for window resizes, split resizes and font size changes. Without it, zsh redraws its prompt for a width that's already gone and the leftover lines pile up (the "duplicated prompt" bug).
- Reflow on the primary screen only; the alt screen is cut/padded (apps redraw).
- Shell startup files are installed when `prompt`/`right_prompt` is set or `shell_integration` is on (default): zsh via a generated `.zshenv` in `~/Library/Caches/silk/shell/zsh` + `ZDOTDIR`, with a precmd hook moved to the end of `precmd_functions` after `.zshrc`. bash via `--rcfile` that emulates login.
- All windows and tabs live in one process. Tabs are native macOS tabs (each tab = NSWindow), like Ghostty on macOS, not drawn by Silk.
- Shell integration (`shell_integration = true`) also uses the zsh ZDOTDIR / bash --rcfile files, even without a custom prompt: precmd prints OSC 133;A + OSC 7 + title, preexec OSC 133;C + command title.
- Undo close keeps the real thing alive: a closed window is hidden (`Win.closed_until`), a closed split goes to `App.stash` with the layout before the close; both expire after `undo_timeout`. Shell exits are not undoable. The last open window really closes.
- Quick terminal = a normal `Win` created borderless/on-top at the top of the key window's screen, own tabbing id `silk-quick`; hides on focus loss.
- `global:` keybinds use Carbon `RegisterEventHotKey` (no Accessibility permission), re-registered on reload.
- Key sequences: `App.pending_keys`; a prefix wins over a single-key binding; a key that breaks a sequence is then tried alone; bare modifier presses are ignored.
- OSC 52 may write the clipboard (`clipboard_write`), never read it. Search "next" walks toward older output.
- Config in `~/.config/silk/` (XDG style, like Ghostty).
- winit's default menu is off (`with_default_menu(false)`); Silk installs its own after launch. Quit is Silk's own Action (clean exit), not NSApp terminate.
- Menu accelerators use physical key codes (`muda::accelerator::Code`), so shortcuts work on any keyboard layout. A menu shortcut consumes the key; winit does not see it (verified: Cmd+D makes one split).
- Theme chosen in View > Theme is for this session only (config file untouched).
- Browser later: WKWebView or Servo, never Chromium.

## Gotchas
- `fork`: build every CString (argv, envp, cwd) before forking; child only calls `setsid`, `ioctl`, `dup2`, `chdir`, `execve`. PTY fds get `FD_CLOEXEC` right after `openpty` so other panes' shells don't inherit them.
- `Pty::cwd()` right after spawn returns Silk's own cwd (the child hasn't run `chdir` yet).
- Older Apple fonts (Menlo, Monaco) have only Mac Roman name records; `fonts.rs` decodes them. Monaco lacks the monospace flag, so monospace is also detected by equal advances. SF Mono's internal name is `.SF NS Mono`.
- "Change Terminal Title…" uses an `osascript` dialog on a thread (takes ~1-2 s to appear); result comes back as `UserEvent::SetTitle`.
- Run unbundled, the menu bar shows the binary name `silk`; `Silk.app` shows `Silk`.
- A context menu runs a modal loop and can swallow mouse events, so the left-drag is reset on right-click and on focus loss.
- Haos uses a Russian layout: shortcuts and Ctrl/Alt fall back to the physical key.
- Keybind split: the key may be `=` or `+` (`super+==...`, `super++=...`).
- Prompt marks are a `Row.prompt` flag: reflow keeps it on the first row of a logical line; erasing whole rows (ED) clears it, EL does not (zsh PROMPT_SP erases the prompt row with EL).
- A new window may get `Focused(false)` before it is ever shown: the quick terminal's autohide checks it really had focus.
- Mouse reporting: Shift bypasses it; a drag keeps reporting to the pane it started in.
- To drive Silk in tests from osascript on a Russian layout use `key code`, not `keystroke`; System Events `click at` doesn't reach winit, post CGEvents instead.
- Not supported yet: real italic faces (italic is a synthetic slant), ligatures, color emoji, combining chars, key tables, background opacity (softbuffer has no alpha), kitty keyboard flags 2/4/16 and kitty graphics, inspector.
