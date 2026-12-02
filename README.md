<p align="center"><img src="assets/icon.png" width="160" alt="Ringmaster icon"></p>

# Ringmaster

**One app to rule them all.** A terminal for macOS for delegating work to many coding agents (Claude Code, Codex, …) and controlling them from one place: spaces per project, agent status at a glance, a CLI (`ring`) agents and scripts use to start and steer each other. Written in Rust, drawn on the GPU with Metal.

Formerly Silk: on first launch your Silk settings, spaces and Claude Code integration move over by themselves. Fixed core; themes, fonts, prompt, keybinds and settings are plain files you can change.

Status: 1.0.0. Windows, spaces, tabs and splits in one process; a core that keeps terminals and agents running.

![Ringmaster: spaces, three agents and their status, the gold theme](docs/screenshots/main.png)

| New menu | Command palette | Settings |
|---|---|---|
| ![The + menu: terminal, agents, spaces](docs/screenshots/new-menu.png) | ![The command palette](docs/screenshots/palette.png) | ![Settings](docs/screenshots/settings.png) |

## Install

Download `Ringmaster-<version>-macos-arm64.zip` from the [latest release](https://github.com/SDH4114/ringmaster/releases/latest) (Apple Silicon), unzip it and move `Ringmaster.app` to `/Applications`.

The app is signed ad hoc, not notarized by Apple, so macOS blocks the first launch. Open it once with right-click > Open, or run:
```sh
xattr -dr com.apple.quarantine /Applications/Ringmaster.app
```

## Build from source

Requirements: macOS 11+ (Liquid Glass needs macOS 26), Rust (stable, edition 2024), Xcode Command Line Tools.

```sh
cargo run --release
```

App bundle with the icon (`target/release/Ringmaster.app`):
```sh
scripts/bundle.sh
cp -R target/release/Ringmaster.app /Applications/
```

## Features
- GPU rendering with Metal (falls back to the CPU where there is no GPU; `RING_RENDERER=cpu` forces it)
- Your shell (zsh, bash, fish, nu... by name) in a real PTY; 16/256/truecolor, bold/dim/underline/inverse/strikethrough
- An Apple-style interface, gold on black by default (a theme's `accent` sets the interface color; themes without one follow your macOS accent color): SF Pro and SF Symbols, macOS-style menus, a Spotlight-like command palette, a Finder-like sidebar, settings laid out like System Settings, notification-style toasts; panels spring in (only fade with Reduce Motion); light themes get light glass; on macOS 26+ the sidebar, tab row, bottom bar and menus sit on Liquid Glass (`liquid_glass = false` in config.toml, or Settings > Look, turns it off). The terminal keeps your monospaced font.
- The SPACES "+" opens a menu: make a new space (New Space… asks for folder, agent and panes; Empty Space opens a shell), or open a saved space. Saved spaces show their folder; the × (or Backspace) deletes one after asking. Bind it with `space_menu`.
- Spaces are projects (like in Codex or Claude Code desktop) and are remembered in `spaces.toml`: they stay when their terminals close, when the window closes (Ringmaster keeps running; the Dock icon brings the window back), after a relaunch or a crash. Close Space removes one.
- Spaces are project folders in the sidebar: each holds tabs; a space with no terminals stays (New Terminal, Start Agent, Close Space) until you close it (Cmd+W there, or × on its row). The SPACES "+" opens a New Space window (folder, agent, panes, save as preset)
- Tabs (drawn in the tab row): Cmd+T new, Cmd+1…8 / Cmd+9 last, Ctrl+Tab and Cmd+Shift+[ ] to switch, Cmd+Alt+W close
- Windows in one process: Cmd+N new window, Cmd+Shift+W close window
- Splits: Cmd+D right, Cmd+Shift+D down, Cmd+[ / Cmd+] and Cmd+Alt+arrows to move, Cmd+Ctrl+arrows to resize, Cmd+Ctrl+= equalize, Cmd+Shift+Enter zoom, Cmd+W close
- Text reflows when a pane gets narrower or wider (scrollback included)
- Full-screen apps (vim, less, htop), scroll regions, bracketed paste
- Mouse in apps (vim, htop, tmux: modes 1000/1002/1003, SGR 1006); hold Shift to select text anyway; focus events (1004)
- Search in scrollback: Cmd+F, type, Enter / Shift+Enter or Cmd+G / Cmd+Shift+G, Escape to close; Cmd+E searches the selection
- Shell integration (zsh, bash, fish, nushell; elvish with `use ring-integration` in rc.elv): Cmd+Up / Cmd+Down jump between prompts, new tabs and splits open in the shell's folder (OSC 7), automatic tab title, a bar cursor at the prompt (`shell_cursor`)
- Links: Cmd+hover underlines a URL or a file path (`/abs`, `./rel`, `~/x`, `src/main.rs:12`), Cmd+click opens it
- OSC 52 clipboard writes, notifications (OSC 9 / 777), bell bounces the Dock icon when Ringmaster is in the background
- Command palette: Cmd+Shift+P, type to filter, Enter runs
- Undo close: Cmd+Z brings back a closed split, tab or window with its running shell (for `undo_timeout` seconds), Cmd+Shift+Z closes it again
- Quick terminal: a dropdown terminal at the top of the screen (`toggle_quick_terminal`), best bound globally: `keybind = global:ctrl+alt+grave=toggle_quick_terminal`
- Key sequences (`keybind = ctrl+a>n=new_tab`) and system-wide `global:` keybinds
- Kitty keyboard protocol, every flag (key release/repeat, alternate keys, associated text) for neovim, helix and others
- Key tables: modes like vim's (`keybind = resize/h=resize_split:left,10`, `keybind = ctrl+b=activate_key_table:resize`, `catch_all`); the active table is shown in the corner
- Real italic and bold italic (JetBrains Mono ships them; slanted fallback for fonts without), programming ligatures (`font_ligatures`), color emoji
- Images like Ghostty: kitty graphics protocol (PNG, RGB, RGBA; direct, file, temp-file or shared-memory transfer, zlib), animation, unicode placeholders (tmux), images under text; works with `viu`, `timg`, `chafa`, `kitten icat`, also after relaunch
- Emoji sequences (families, flags, skin tones) and combining marks in one cell
- Transparent background (`background_opacity`, `background_blur`, `toggle_background_opacity`)
- Asks before closing a split, tab or window where a program is still running (`confirm_close`)
- Windows, tabs and splits come back after Cmd+Q and relaunch, in the same folders (`window_save_state`); their scrollback too if you turn on `scrollback_restore` (off by default)
- `clear` / Ctrl+L at a prompt can keep what was on screen in scrollback (`clear_to_scrollback`, off by default)
- Terminal inspector (`inspector:toggle`, also in the command palette): grid, cursor, modes, recent keys and the bytes they send
- Blinking cursor, Shift+click extends a selection, Cmd+Shift+V pastes the last mouse selection
- Save screen/scrollback/selection to a file (Cmd+Shift+J pastes its path, Cmd+Ctrl+Shift+J copies it, Cmd+Alt+Shift+J opens it)
- Selection: drag, double-click word, triple-click line; Cmd+C/V; optional copy-on-select
- Fonts: JetBrains Mono and Fira Code built in, plus any installed monospace font by name
- Themes: `ring`, `ring-light`, `ember`, `graphite`, or your own
- Custom prompt for zsh and bash, without editing your dotfiles
- Native macOS menu bar (Ringmaster, File, Edit, View, Window, Help) and right-click menu; shortcuts shown in menus follow your keybinds
- Per-pane read-only mode, custom terminal titles, Secure Keyboard Entry, theme switching from the View menu, light/dark window (`set_window_theme`)
- Ghostty's default macOS keybinds; works with non-Latin keyboard layouts

## Configuration
Press **Cmd+,** to create and open `~/.config/ringmaster/`. **Cmd+Shift+,** reloads it.

- `config.toml`: font, theme, colors, shell, working directory, prompt, splits, mouse, window size. `ring +show-config` prints every option with comments.
- `themes/<name>.toml`: your own colors (see `themes/example.toml.txt`).
- `keybinds`: Ghostty syntax, on top of the defaults:
  ```
  keybind = ctrl+shift+c=copy_to_clipboard
  keybind = super+d=new_split:down
  ```

```toml
font_family = "Fira Code"
theme = "ember"
shell = "bash"
prompt = "ring"          # presets: ring, minimal, classic, arrow; or your own
working_directory = "~/projects"
```

Commands: `ring +list-fonts`, `ring +list-themes`, `ring +show-config`, `ring +version`.

## Tests
```sh
cargo test
```

## Fonts
Bundled fonts are under the SIL Open Font License 1.1: JetBrains Mono (`assets/fonts/JetBrainsMono-OFL.txt`) and Fira Code (`assets/fonts/FiraCode-OFL.txt`).

## Usage bar

The bar at the bottom shows the 5-hour and weekly plan limits of Claude Code and Codex (Settings > Agents picks which and how). `ring usage` prints them.

- Claude Code reports them to its status line: click "connect Claude Code" in the bar, or run `ring integration install claude` once (your own status line command, if any, keeps working).
- Codex: Ringmaster asks `codex app-server` every 5 minutes, using Codex's own login.

## Icons

Agent and model logos in `assets/agents/` come from [LobeHub icons](https://github.com/lobehub/lobe-icons) (MIT, `assets/agents/LICENSE-LobeHub.txt`), rendered to PNG by `scripts/make_agent_icons.sh`. The brands are their owners' trademarks; Ringmaster shows them only to name the program running in a terminal.

## License

MIT, see [LICENSE](LICENSE). Bundled fonts (JetBrains Mono, Fira Code) are under the SIL Open Font License; agent logos come from LobeHub icons (MIT), see `assets/`.
