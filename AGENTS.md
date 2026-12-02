# AGENTS.md: Silk

## Purpose
Silk is Haos's own terminal for macOS, written in Rust. It's meant to be fast and fully customizable: a fixed core plus user-editable parts (themes, fonts, prompt, keybinds, features, later mods). It's inspired by Ghostty (keybinds, config), Herdr (fixed core + plain-file user layer) and Orca. Plan: open source under MIT later.

## Working rule
Haos leads decisions. Claude implements at Haos's request.
Branding: web/thread motif, red on dark (icon = red silk web + dew drop). **Never use spider names, images or spider logos.**

## Status
v1.15.0 (2026-12-02), active. Branch `design`: Apple-style interface (SF Pro text, SF Symbols, rounded shapes, switches) on Liquid Glass, in the system accent color (`macos::system_accent`, `Colors.tint`): macOS-style menus, a Spotlight-style palette (per-command SF Symbols, `chrome::command_symbol`), a Finder-style sidebar (folder/terminal/server icons, state badges), System Settings–style settings (icon tiles, grouped rows), notification-style toasts, empty states with a large symbol and an accent button. Text roles are `chrome::Style` (Body/Emphasis/Title/Large/Input/Heading/Caption) drawn with `Painter::label`. Working: GPU rendering with Metal (CPU fallback), multiple windows in one process, command palette, undo/redo close, quick terminal, key sequences, key tables, `global:` hotkeys, kitty keyboard protocol (all flags), real italic faces, ligatures, color emoji, grapheme clusters (ZWJ emoji, flags, combining marks), kitty graphics like Ghostty (images, animation, shm/zlib, unicode placeholders, z-layers, reflow, survives core reattach), background opacity/blur, confirm close of running programs, window/tab/split restore after relaunch, terminal inspector, cursor blink, native menu bar + right-click menu, splits, reflow, Ghostty keybinds and every macOS Ghostty action, mouse reporting, scrollback search, shell integration (zsh/bash/fish/elvish/nushell: OSC 133 prompt marks, OSC 7 cwd, title, bar cursor at the prompt), Cmd+click links and file paths, clear_to_scrollback / scrollback_restore settings (off), OSC 52/9/777, fonts by name, themes (17 built in, incl. Gruvbox/Catppuccin/Tokyo Night/Dracula/Nord/... with colors from the iTerm2-Color-Schemes files Ghostty ships), shell by name, prompt (zsh/bash), app bundle with icon. Branch `feat/herdr` (plan: `herdr.md`) makes Silk a Herdr-like app: a core daemon that keeps terminals alive (`silk core`), a CLI (`silk run/ls/read/send/wait/attach...`), agent status (OSC 7501) with badges and notifications, a sidebar (spaces, agents, background terminals), agent templates, plugins (`silk-plugin.toml`), cell size/scroll settings, Claude Code integration (`silk integration install claude`: hooks → `silk status`), Go To picker (Cmd+P), copy mode (Cmd+Shift+C, `engine/copymode.rs`), swap panes, mouse-draggable sidebar edge and split dividers, system font fallback (CoreText cascade for symbols no bundled font has), herdr-app window model: spaces and tabs inside one window (`workspace.rs`), a drawn tab row (click, ×, middle-click, +), next/previous space and agent, move tab to a new window; a clickable interface (`chrome.rs`): agent cards tinted by state with spinners, red frame/tab/space dot and Dock badge count when an agent needs you, pane headers with split/zoom/close buttons, in-app toasts and sounds, peek (background terminals and diffs over the tab), palette text editing + mouse + keyboard shortcuts list (Cmd+/), settings screen (Cmd+,), tab row status (zoom/space/time/host/command), git worktree spaces grouped under their parent, right-click menus on spaces/tabs/machines, stop buttons for background terminals (row ×, "stop all", peek Stop), "+" menu at the top right (drawn by Silk, `popup.rs`: terminal, agents with logos and 1–9, presets, spaces, worktrees; `new_menu`), a spaces menu on the SPACES "+" (`space_menu`: New Space…/Empty Space/New Worktree…, saved spaces with their folders, × or Backspace deletes one after a confirm sheet, key hints), a New Space window (`spaceform.rs`: name, folder with a Choose… panel, agent, panes, save as preset; or Empty Space), an empty window state instead of quitting, spaces as project folders (a space without terminals stays, with New Terminal/Start Agent/Close Space; × on its sidebar row; saved in the session), agent/model logos on agent cards, tabs, pane headers, toasts, palette/Go To and the + menu (`icons.rs`), an AGENTS sidebar section with every running agent (status reports or a known agent program in front, `agents::is_agent`), a usage bar of Claude Code/Codex plan limits at the bottom (`usage.rs`, `silk usage`, `silk statusline`), `silk` on PATH inside Silk terminals + Silk > Install silk Command, preset save/launch/delete from the space menu, `silk do <action>` (window actions from a shell: CLI → core `Do` → window apps), restart_core and left-over shell cleanup, space presets (`~/.config/silk/spaces/<name>.toml`: folder, tabs, splits, programs; `open_space:<name>`, `open_on_launch`), agent skills (`skills/`, `silk skills`, installed by `silk integration install claude`), Changes and Files panels, SSH machines (spaces whose panes run `ssh -t`). Next there: a Silk core on the remote machine (today a machine space runs plain ssh). Out of scope for now: browser (`browser.md`), MCP.

## Stack
Rust edition 2024 (rustc 1.97 via Homebrew), Cargo. Crates: `winit` 0.30 (`ApplicationHandler`), `fontdue` 0.9 (rasterizing), `ttf-parser` 0.25 (font names; already a fontdue dependency), `rustybuzz` 0.20 (shaping, for ligatures), `png` 0.18 (kitty images), `libc` (PTY, proc_pidinfo), `serde` + `toml`, `dirs`, `unicode-width`, `muda` 0.21 (native macOS menus, default features off), `objc2` 0.6 + `objc2-app-kit`/`objc2-foundation`/`objc2-core-graphics`/`objc2-quartz-core`/`objc2-core-text`/`objc2-metal` 0.3 (NSWindow calls winit lacks, the Metal renderer and the CPU CALayer presenter, color emoji).

## Structure
```
src/main.rs          App (all windows) + Win (one window/tab): event loop, panes/layout, Actions, search bar, mouse/keys, CLI
src/macos.rs         AppKit helpers: NSWindow from winit, no native tabbing, zoom, hide/activate app, NSAlert sheet, notifications; `hotkeys`: Carbon global hotkeys
src/workspace.rs     Book: a window's spaces and tabs (order, current, parked tab states; pure, tested)
src/palette.rs       command palette entries + fuzzy filter + text field editing (pure, tested)
src/uifont.rs        interface text in SF Pro: CoreText -> alpha masks, cached; measure, fit with … (tested)
src/symbols.rs       SF Symbols as alpha masks via NSImage (tested)
src/glass.rs         Liquid Glass: runtime subclass of NSGlassEffectView (hitTest nil), per-window panel views synced each frame
src/chrome.rs        Silk's own interface: Painter + sidebar, tab row, pane header, toasts, palette, settings, side list; records click hits (snapshot tests: SILK_SNAPSHOT_DIR=dir cargo test chrome)
src/settings.rs      settings screen model: sections/options, step values, upsert one line of config.toml (tested)
src/tabstatus.rs     tab row status items, strftime, status command runner (tested)
src/worktree.rs      git worktree add/list/remove, slugs (tested against real git)
src/panels.rs        Changes (git status -z) and Files (tree) panels, preview commands (tested)
src/machines.rs      SSH machines: hosts from ~/.ssh/config, ssh argv, validation (tested)
src/sound.rs         agent sounds via afplay (system sound names or paths)
src/projects.rs      spaces as projects: spaces.toml load/save, same-project test (tested)
src/presets.rs       space presets: parse/list ~/.config/silk/spaces/*.toml (tested)
src/icons.rs         agent/model logos (assets/agents/*.png): name -> icon, decode, scaled draw, menu RGBA (tested)
src/usage.rs         plan limits (5 h / week): Claude via `silk statusline` cache, Codex via `codex app-server` account/rateLimits/read (session logs as fallback); poller thread (tested)
src/popup.rs         drawn menu model: entries (detail text, × remove action, hint rows), keyboard highlight, digits (tested)
src/spaceform.rs     New Space window model: fields, focus, to_preset (tested)
src/agents.rs        known coding agents for the "+" menu; which are installed (login-shell probe, tested)
skills/              SKILL.md files (silk-theme, silk-plugin, silk-commands), embedded by daemon/integration.rs
src/metal.rs         GPU renderer (macOS): Scene -> instanced quads in a CAMetalLayer; shared Gpu (device, pipeline, glyph + picture atlases), per-window Surface
src/present.rs       CPU presenter (fallback): pixel buffer -> CGImage -> CALayer, premultiplied alpha (background_opacity)
src/session.rs       window_save_state: save windows/tabs/splits/cwds on Quit, restore on launch (session.toml)
src/menu.rs          menu bar (Silk/File/Edit/View/Window/Help) + right-click menu; Command enum
src/config.rs        USER LAYER: Config (all options), Theme + built-in themes, UserLayer::load
src/backend.rs       pane backend: Local(Pty) or Core(CoreTerm: a terminal in the core)
src/sidebar.rs       sidebar rows from spaces/agents/machines/background terminals, git branch from .git/HEAD (pure, tested)
src/daemon/          the core (feat/herdr)
  mod.rs             socket path, autostart (`silk core serve`, setsid), Client (calls + events)
  proto.rs           JSON protocol: Req/Op, Run, Info, ErrorBody
  server.rs          the core: terminals (Term+Parser+Pty each), attach/snapshot, send, wait, status, kill, plugin hooks
  cli.rs             `silk run|ls|get|read|send|keys|wait|attach|kill|rm|label|rename|events|templates|plugin|core`
  templates.rs       agent templates ~/.config/silk/templates/<name>.md
  plugins.rs         plugins ~/.config/silk/plugins/<x>/silk-plugin.toml: discover, env, spawn, hooks
  integration.rs     agent integrations: Claude Code hooks (merge/remove only Silk's entries in settings.json)
src/engine/          CORE, fixed
  pty.rs             openpty/fork/execve from a SpawnSpec, reader thread, resize, cwd(), running_program(), SILK_TRACE
  shell.rs           SpawnSpec: shell by name, env, login, prompt integration (zsh ZDOTDIR, bash --rcfile)
  status.rs          OSC 7501 agent status reports (parse, states)
  parser.rs          own VT state machine -> Perform trait (incl. APC for kitty graphics)
  graphics.rs        kitty graphics protocol: images, frames/animation, placements (anchored to absolute lines, z, virtual), unicode placeholders, file Inliner (core)
  grapheme.rs        grapheme clusters interned to plane-16 stand-in chars (one char per cell)
  grid.rs            Term: screens, scrollback, cursor, SGR, modes (mouse/focus), OSC (7/52/9/777/133/10-12), prompt marks, selection, reflow
  search.rs          scrollback search (smart case, across soft wraps), URL and file path under a point
  layout.rs          split tree: rects, dividers, neighbor, resize, equalize (pure, tested)
  scene.rs           Frame (draw target: pixels on the CPU, or a Scene of rect/mask/picture prims for the GPU), Mask/Pic with ids
  render.rs          Renderer: draws a pane into a Rect of a Frame; box-drawing in code; ligature shaping; images; overlays (search, palette, inspector, key table)
  emoji.rs           color emoji via CoreText (Apple Color Emoji) into RGBA bitmaps; emoji sequences via CTLine
  fonts.rs           bundled fonts + system font lookup by family name
  action.rs          enum Action (Ghostty action names)
  keybind.rs         Ghostty keybind syntax + GHOSTTY_DEFAULTS, sequences, key tables (`name/...`)
  input.rs           key -> trigger, key -> xterm bytes, physical-key fallback, xterm mouse encoding
assets/icon.png      app icon (from scripts/make_icon.swift)
assets/agents/       agent/model logos, PNG 64 px from LobeHub icons (MIT) via scripts/make_agent_icons.sh (+ svg2png.swift, svg_arcs.py)
assets/fonts/        JetBrains Mono, Fira Code (+ OFL licenses), embedded with include_bytes!
scripts/bundle.sh    builds target/release/Silk.app
```

## Architecture
- `App.wins: HashMap<WindowId, Win>`; `App.active` = window the current event/action is for (set at the top of `window_event`; menus use `key_win`). Use the `win!(self)` / `win_ref!(self)` macros. Pane ids are global; `activate_pane_window` finds a pane's window.
- A window holds spaces, a space holds tabs, a tab holds a split layout (herdr-app's model). `Win.book` (`workspace::Book<TabState>`) keeps the order; the shown tab's state is in `Win` itself (`layout`, `focused`, `zoomed`, `title_override`), other tabs are parked in the book (`show_tab` swaps them). `Win.panes` holds the panes of every tab, so PTY output and badges work for hidden tabs. `Win.ns_id` orders windows.
- Each pane = Term + Parser + Pty. Its PTY reader thread sends `UserEvent::PtyOutput(PaneId, bytes)` → parse → replies + `Term.requests` (clipboard, notify, bell, color query) → `request_redraw`.
- `Layout` decides pane rects from the window size; `Win::relayout` fits each pane's grid and its shell (TIOCSWINSZ).
- Key press → binding (layout key, then physical key) → `App::perform(Action)`; unbound → `input::encode` → focused pane's PTY.
- Menus: muda sends MenuEvent → `UserEvent::Menu(id)` → `menu::Command` (an Action or a UI command: theme, read-only, rename, secure input). Menu shortcuts are built from the current keybinds (`Keybinds::triggers_for`), so rebinding a key changes the menu; the bar is rebuilt on reload.
- Core (feat/herdr): newline JSON over a Unix socket (`$SILK_SOCKET`, else `~/Library/Caches/silk/core.sock`; log `core.log` beside it). With `core = true` every pane's shell runs in the core; the window attaches (snapshot = `Term::snapshot()` VT bytes, then `data` events) and the core answers terminal queries. The GUI resizes its copy of a core Term only on the core's ordered `resize` event. Quit keeps core terminals (`Backend::keep`); closing a pane removes its terminal. Session stores terminal ids and reattaches.
- Interface clicks: every frame `draw()` paints chrome through `chrome::Painter`, which collects `(Rect, Ui)` hits into `Win.hits` (later = on top). Mouse press: sidebar edge → split divider → `ui_hit()` → pane. Right-click on a space/tab/machine hit opens its muda menu. Overlays (palette, settings) are drawn last and append their hits.
- Peek: `Win.peek` is a pane in `Win.panes` but in no tab; while shown it has the focus and `rects()` returns only it. Layout actions and tab switches end it first. Closing it keeps the core terminal (`pty.keep()`).
- Spaces on a machine: `Space.machine`; `open_pane` spawns `ssh -t` when the current space has one (`App.machine_next` / `local_next` override while making spaces and windows).
- Agents: OSC 7501 → `Request::Status` → core `status` event + pane badge; OSC 133;A clears a status. A child's parent = caller's `SILK_TERMINAL_ID`; an agent parent gets `<silk from="t5 name">…</silk>` lines when a child exits, blocks or errors.
- Plugins: actions/panes run from the window (palette, `plugin:`/`plugin_pane:` actions), startup/event hooks from the core's plugin thread. The `silk` CLI is the plugin API.
- The user layer only configures the core or calls Actions. Defaults are compiled in; user files override; `super+shift+,` reloads.

## Commands (verified)
- Run: `cargo run --release`
- Test: `cargo test` (232 tests, incl. real-PTY shell round trip, real zsh/bash prompt integration, foreground program detection)
- Lint: `cargo clippy --all-targets -- -D warnings`; format: `cargo fmt`
- App bundle: `scripts/bundle.sh` (ad-hoc signs the bundle: notifications need the bundle id in the signature); icon: `swift scripts/make_icon.swift assets/icon.png 1024`
- Debug bytes: `SILK_TRACE=/tmp/silk.trace cargo run` (`<<` from the shell, `>>` to it)
- Frame times: `SILK_FRAME_TIMES=1 cargo run --release` (stderr: whole frame, the present part, metal/cpu); CPU renderer: `SILK_RENDERER=cpu`
- Core in tests: `SILK_SOCKET=/tmp/x/core.sock` (keep the path short: Unix socket paths max ~104 bytes); `silk core stop` waits until it's gone.
- Test config without touching ~/.config/silk: `SILK_CONFIG_DIR=/tmp/cfg cargo run`; saved session: `SILK_STATE_DIR=/tmp/state` (default `~/Library/Application Support/silk/session.toml`)
- Run something instead of the shell: `SHELL=/path/script cargo run` (with `shell = ""`)

## Decisions
- GPU rendering (Haos's call: Metal on macOS, wgpu later for Linux/Windows). Everything draws through `scene::Frame` with four ops (fill, shade, mask, pic), already clipped and 1:1 in pixels. On the GPU the frame records a `Scene`; `metal.rs` turns each prim into an instance (32-byte `Inst`, matches the MSL struct) and the fragment shader reads texels 1:1 (`texture.read`, no sampling), so output equals the CPU renderer (verified: same pixels within 2 levels). Glyphs (R8) and small pictures (BGRA, premultiplied) live in 2048² atlases shared by all windows, keyed by `Mask`/`Pic` id; a full atlas is emptied and the frame built again; pictures over 512 px get their own texture (dropped after 240 unused frames). The CAMetalLayer uses `presentsWithTransaction` (commit, waitUntilScheduled, present) so frames match window resizes, and device RGB like the CPU path. Rect prims in the theme/chrome background color get `background_opacity`. Fallback to the CPU path (fontdue pixels, `present.rs` CGImage presenter; softbuffer was dropped: no alpha) when there is no Metal device, or with `SILK_RENDERER=cpu`. Rasterizing (fontdue, CoreText emoji) stays on the CPU, cached. Measured on a 3440×2140 window: CPU ~38 ms per frame, Metal ~1–3 ms.
- Interface look (Haos's call: Apple design + Liquid Glass, SF Pro): chrome text goes through `uifont` (system font via CoreText), not the terminal font; the terminal keeps its monospaced font. Layouts still budget a cell a character: text within that many characters is never cut (SF ⌘/⌥ are wider than a cell), longer text is fitted by measured width. Shapes come from `Painter::round`/`panel`/`switch`/`ring`/`icon_button` (cached antialiased corner masks); icons are SF Symbols (`symbols.rs`), a text mark where missing.
- Liquid Glass (`liquid_glass = true`, GPU on macOS 26+, `SILK_GLASS=0` turns it off): the window has three CAMetalLayers (z -1 terminals, 10 bar content, 30 floating panel content) and `NSGlassEffectView`s between them (z 5 bars: sidebar/tab row/bottom bar, z 20 menus/palette/settings/toasts). `Frame::set_layer` picks the scene list (`prims`/`over`/`top`), `Frame::glass` records a panel, `glass::Panels::sync` moves the views after rendering and tints them with the theme's chrome color. `Painter::panel` switches to layer 2, so everything drawn after a floating panel is above the bars. On glass, `c.selected`/`c.hover` fills become see-through washes. The CPU renderer has no glass: solid panels as before.
- Default `background_opacity = 0.9`, `background_blur = 20` (Ghostty's `background-blur = true` is radius 20). A see-through window colors only its title bar container layer (`macos::set_titlebar_background`): an NSWindow background color would lie under the content too and make it ~0.99 opaque.
- A space is a project folder (Haos's call): closing its last tab or its last shell exiting leaves the space with a placeholder tab ("ghost": its layout's pane id is in no `Win.panes`; `Win::is_ghost`, `shown_ghost`) that shows "No terminals in this space". Only Close Space (Cmd+W there, the row's ×, the button) removes it. The tab row, the sidebar tab list and Go To skip ghosts; a new tab in the space drops them (`drop_ghosts`). `Space.dir` remembers the folder for new terminals and the name. The session saves ghosts as `empty = true` tabs and `dir`; they come back without a shell.
- Agents live in spaces: a window terminal no window shows that runs an agent (`daemon::leftover_agents`) opens at launch as a tab in the space whose folder holds it (else a new space); clicking such an agent (sidebar, Go To) does the same instead of a peek.
- Silk never quits by itself (Haos's call): closing the last space of the last regular window leaves the window open and empty (`Win.empty`; the book keeps a ghost tab, the next new tab replaces it; most actions are ignored there). Its red button hides it; the Dock icon (`applicationShouldHandleReopen:` added to winit's delegate class, `macos::on_reopen`) or a new tab/window shows it again. The quick terminal never counts as the last window. Losing the core (`CoreGone`) closes its panes like exited shells.
- Spaces are projects (Haos's call, like Codex/Claude Code desktop): `projects.rs` keeps every space (folder, name, machine, preset; one project per canonical folder + machine) in `spaces.toml` beside session.toml, written at most once a second when the list changes (`sync_projects` in about_to_wait) and right away on window close/Quit, so spaces survive window close, relaunch and crashes. At launch `place_saved_projects` adds saved ones no window has to the first window as spaces without terminals; the file is written only after that. Closing a non-last window moves its spaces into another window; closing the last window (red button, Cmd+Shift+W, close_all_windows) retires it instead of quitting: every terminal ends, spaces stay, the window hides (`Win.retired`); the Dock icon or a new tab/window shows it again. Only Close Space removes a space for good.
- `silk do`: the window registers with `Op::WindowApp`; `Op::Do{action,t}` is forwarded by the core to window apps as a `do` event (error `not_found` without one); the window parses it as an Action and runs it in the window/pane of `t` (the caller's `SILK_TERMINAL_ID` by default), else the front window. The CLI checks the action syntax first and never starts a core for it.
- Core updates: at launch an already running core of another version with no terminals is stopped before anything attaches (`App::update_idle_core`), so the new version starts. With terminals it keeps running: a toast says so and `restart_core` (palette, asks first) stops it and opens a fresh terminal. Shells left by an earlier window (`daemon::orphans`: window terminal, no viewer, no program in front, no agent status) are offered for stopping in a sheet at launch (a toast under SILK_NO_ACTIVATE: a sheet brings Silk to the front).
- Logos are PNGs made once by `scripts/make_agent_icons.sh` (pinned LobeHub version, AppKit renders the SVGs), not an SVG library at runtime. `svg_arcs.py` splits packed arc flags (`a14 14 0 01-4.45`) first: CoreSVG misreads them (Gemini rendered as a dot, Codex/Hermes slightly off). Mono marks are tinted with the text color. A pane's logo: its agent status app, else the foreground program (local PTY) or the core's `foreground`/`command`.
- The "+" menu is drawn by Silk, not a muda menu: icons on muda IconMenuItems didn't show in the popup on Haos's Mac (they reach the NSMenuItem in isolation; not resolved), and a drawn menu can be snapshot-tested and has number keys. Right-click menus stay native.
- Usage numbers come only from the agents themselves: Claude Code gives `rate_limits` to its status line command (`silk integration install claude` sets `statusLine` to `hooks/silk-statusline.sh`, keeping the user's own command in `hooks/silk-statusline-original` and running it), Codex answers `account/rateLimits/read` on `codex app-server` (asked every 5 min; Codex 0.17x keeps sessions in SQLite, so the old jsonl logs are only a fallback). Silk never reads credentials or calls a provider API itself.
- Shell integration appends `$SILK_BIN_DIR` (the running binary's folder) to PATH after the user's rc files, so `silk` works in Silk terminals.
- Commands for new panes (`start_agent`, presets) go through `App.type_into`: sent at the shell's first OSC 133 prompt, or after `TYPE_WAIT` (3 s) without shell integration, so the command isn't echoed above the prompt.
- `start_agent:<cmd>` opens a tab and types the command into its shell (the tab stays a shell after the agent exits). Installed agents are found once per launch with `$SHELL -lic` (Silk.app gets launchd's short PATH).
- Quit keeps core terminals only when the session is saved (relaunch reattaches them), and only those of open windows: panes, tabs and windows waiting for Undo end (kept, they ran on with no space). Quit doesn't ask to confirm for kept core terminals (nothing ends).
- Own PTY and parser on top of `libc` (no portable-pty/vte): Haos wants to own the core.
- Core module is `engine`, not `core` (clashes with Rust's `core` crate).
- Grid/PTY resizes are debounced (`RESIZE_SETTLE` 60 ms) for window resizes, split resizes and font size changes. Without it, zsh redraws its prompt for a width that's already gone and the leftover lines pile up (the "duplicated prompt" bug).
- Reflow on the primary screen only; the alt screen is cut/padded (apps redraw).
- Shell startup files are installed when `prompt`/`right_prompt` is set or `shell_integration` is on (default): zsh via a generated `.zshenv` in `~/Library/Caches/silk/shell/zsh` + `ZDOTDIR`, with a precmd hook moved to the end of `precmd_functions` after `.zshrc`. bash via `--rcfile` that emulates login.
- All windows and tabs live in one process. Tabs are drawn by Silk inside the window (the tab row, `tab_bar` config), like herdr-app; native macOS tabbing is disallowed (`macos::disallow_native_tabs`). Ghostty's tab actions work on the current space's tabs; `toggle_tab_overview` opens the Go To picker.
- Closing a tab by the user stashes it (`App.tab_stash`, panes still running) for undo like a closed window; a tab's last pane closing closes the tab, a space's last tab leaves the space empty (see spaces above).
- Shell integration (`shell_integration = true`) also uses the zsh ZDOTDIR / bash --rcfile files, even without a custom prompt: precmd prints OSC 133;A + OSC 7 + title, preexec OSC 133;C + command title. fish/elvish/nushell get files in `integration_dir()` found through `XDG_DATA_DIRS` (Ghostty's way; `SILK_XDG_DIR` lets the shell take it out again). `shell_cursor` → `SILK_CURSOR` (DECSCUSR 5/6 at the prompt, 0 before a command; bash only 4.4+ via PS0).
- Undo close keeps the real thing alive: a closed window is hidden (`Win.closed_until`), a closed split goes to `App.stash` with the layout before the close; both expire after `undo_timeout`. Shell exits are not undoable. The last open window really closes.
- Quick terminal = a normal `Win` created borderless/on-top at the top of the key window's screen; no sidebar or tab row; new tabs from it open a new window; hides on focus loss.
- `global:` keybinds use Carbon `RegisterEventHotKey` (no Accessibility permission), re-registered on reload.
- Key sequences: `App.pending_keys` (+ `pending_bytes`, what they'd send); a prefix wins over a single-key binding; a key that breaks a sequence flushes the earlier keys to the program and is then tried alone; bare modifier presses are ignored.
- Key tables: `App.key_tables` stack (innermost last, `once` flag). Lookup: tables innermost-first, then defaults; every spelling of a key (layout, physical) is tried before any `catch_all`.
- Confirm close: `Pty::running_program` = `tcgetpgrp` of the PTY != the shell's pid. The dialog is a native NSAlert sheet (`macos::confirm_sheet`); "Close" comes back as `UserEvent::ConfirmClose` and runs the action with `App.confirmed` set.
- Ligatures: rows are shaped with rustybuzz per run of ASCII cells of one style (cached by row content); a ligature glyph is drawn per cell, never under the cursor. Real italic/bold faces come from the family (JetBrains Mono bundles Italic/BoldItalic); synthetic slant/smear only as fallback.
- Color emoji: pictograph blocks (U+1F000+) always in color; other emoji-capable symbols only if no text font has them.
- Kitty images live in `Term.graphics`, anchored at absolute lines; scrollback eviction, ED 2/3, alt-screen exit, scroll regions and reflow update them. Replies only when the command has `i=`. The core turns file/temp-file transfers into direct data (`graphics::Inliner`) before its Term and the GUI see them: the core would delete a temp file before the GUI read it. Snapshots resend images (private key `N` keeps the image number) and placements.
- Grapheme clusters: a cell stays one `char`; a cluster of several is interned (`grapheme::intern`) and the cell holds a stand-in from U+100000..U+10DFFF. Text out (copy, search, snapshot) expands it; the renderer draws emoji sequences through CTLine. Kitty's placeholder U+10EEEE is not a stand-in.
- `clear_to_scrollback` (off): ED 2 at a prompt row moves the screen into scrollback. `scrollback_restore` (off): Quit writes each pane's `Term::history()` next to session.toml, restore feeds it to the new Term (`Run.history` for core panes).
- Window restore: saved only on Quit (Cmd+Q), the session file is removed when read, so closing the last window leaves nothing to restore. `window_save_state` default "always"; "default" follows the macOS "Close windows when quitting an application" setting like Ghostty. Scrollback only with `scrollback_restore`.
- OSC 52 may write the clipboard (`clipboard_write`), never read it. Search "next" walks toward older output.
- Config in `~/.config/silk/` (XDG style, like Ghostty).
- winit's default menu is off (`with_default_menu(false)`); Silk installs its own after launch. Quit is Silk's own Action (clean exit), not NSApp terminate.
- Menu accelerators use physical key codes (`muda::accelerator::Code`), so shortcuts work on any keyboard layout. A menu shortcut consumes the key; winit does not see it (verified: Cmd+D makes one split).
- Theme chosen in View > Theme is for this session only (config file untouched).
- Browser later: WKWebView or Servo, never Chromium.

## Gotchas
- `silk run` without `--bg` attaches and blocks: in scripts and tests always use `silk run --bg` (and `timeout`).
- Looking at the GUI in tests without taking Haos's focus: `SILK_NO_ACTIVATE=1` (no app activation, windows open inactive, restore doesn't focus), then `screencapture -x -o -l <window number>`; drive it with input only when Silk is frontmost.
- `fork`: build every CString (argv, envp, cwd) before forking; child only calls `setsid`, `ioctl`, `dup2`, `chdir`, `execve`. PTY fds get `FD_CLOEXEC` right after `openpty` so other panes' shells don't inherit them.
- `Pty::cwd()` right after spawn returns Silk's own cwd (the child hasn't run `chdir` yet).
- Older Apple fonts (Menlo, Monaco) have only Mac Roman name records; `fonts.rs` decodes them. Monaco lacks the monospace flag, so monospace is also detected by equal advances. SF Mono's internal name is `.SF NS Mono`.
- Never AppleScript/`osascript` (Haos's rule): text input is the palette in ask mode (`palette::Ask`, titles, space name), confirmations are NSAlert sheets, notifications are UserNotifications (`macos::notify`, only from Silk.app: unbundled runs have no bundle id and the framework would throw).
- Run unbundled, the menu bar shows the binary name `silk`; `Silk.app` shows `Silk`.
- Undo keeps closed panes and tabs running in `App.stash` / `App.tab_stash`: their output still goes to their Term (`on_pty_output`), and `undoable_terminals()` keeps them out of BACKGROUND and Go To.
- Sidebar rows with a hover button must still add their own hit (a press is always on a hovered row): the hover branch once skipped it, so background rows were not clickable.
- A context menu runs a modal loop and can swallow mouse events, so the left-drag is reset on right-click and on focus loss.
- Haos uses a Russian layout: shortcuts and Ctrl/Alt fall back to the physical key.
- Keybind split: the key may be `=` or `+` (`super+==...`, `super++=...`).
- Prompt marks are a `Row.prompt` flag: reflow keeps it on the first row of a logical line; erasing whole rows (ED) clears it, EL does not (zsh PROMPT_SP erases the prompt row with EL).
- A new window may get `Focused(false)` before it is ever shown: the quick terminal's autohide checks it really had focus.
- Mouse reporting: Shift bypasses it; a drag keeps reporting to the pane it started in.
- To drive Silk in tests post CGEvents (keys and clicks) from a small Swift tool; never osascript. Use virtual key codes (layout-independent).
- AppKit symbol images: draw them into an RGBA context and take alpha (an alpha-only context draws outlines). Class methods: check `AnyClass::metaclass().responds_to`, not `responds_to` (instances).
- Glass views are subviews of winit's view; they must never take the mouse (`hitTest:` nil) or clicks stop reaching winit. winit's `view()` is the window's contentView, so the content view can't be replaced by a container.
- Not supported yet: SGR 58 underline color (so unicode placeholders use the image's newest virtual placement). fish/elvish/nushell integration files aren't verified live (not installed on Haos's Mac).
- `hooks/silk-statusline.sh` must not put the binary path in `"${SILK_BIN_PATH:-'...'}"`: sh keeps the single quotes, the script then exits quietly outside core terminals and the usage bar freezes. Launch repairs old scripts (`integration::repair_statusline`). Test it with `CLAUDE_CONFIG_DIR` pointing at a temp folder, never the real ~/.claude.
- An image reply (`ESC _ G ... ;OK`) that the program doesn't read lands in the shell's input (same in kitty); tools use `q=2` or read it.
