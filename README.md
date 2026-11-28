<p align="center"><img src="assets/icon.png" width="160" alt="Silk icon"></p>

# Silk

A fast terminal for macOS, written in Rust. Fixed core; themes, fonts, prompt, keybinds and settings are plain files you can change.

Status: early (0.5). Windows, native tabs and splits in one process.

## Requirements
- macOS 11+
- Rust (stable, edition 2024)

## Build & run
```sh
cargo run --release
```

App bundle with the icon (`target/release/Silk.app`):
```sh
scripts/bundle.sh
cp -R target/release/Silk.app /Applications/
```

## Features
- Your shell (zsh, bash, fish, nu... by name) in a real PTY; 16/256/truecolor, bold/dim/underline/inverse/strikethrough
- Tabs (native macOS): Cmd+T new, Cmd+1…8 / Cmd+9 last, Ctrl+Tab and Cmd+Shift+[ ] to switch, Cmd+Alt+W close; Window menu moves tabs and shows all tabs
- Windows in one process: Cmd+N new window, Cmd+Shift+W close window
- Splits: Cmd+D right, Cmd+Shift+D down, Cmd+[ / Cmd+] and Cmd+Alt+arrows to move, Cmd+Ctrl+arrows to resize, Cmd+Ctrl+= equalize, Cmd+Shift+Enter zoom, Cmd+W close
- Text reflows when a pane gets narrower or wider (scrollback included)
- Full-screen apps (vim, less, htop), scroll regions, bracketed paste
- Mouse in apps (vim, htop, tmux: modes 1000/1002/1003, SGR 1006); hold Shift to select text anyway; focus events (1004)
- Search in scrollback: Cmd+F, type, Enter / Shift+Enter or Cmd+G / Cmd+Shift+G, Escape to close; Cmd+E searches the selection
- Shell integration (zsh, bash): Cmd+Up / Cmd+Down jump between prompts, new tabs and splits open in the shell's folder (OSC 7), automatic tab title
- Links: Cmd+hover underlines a URL, Cmd+click opens it
- OSC 52 clipboard writes, notifications (OSC 9 / 777), bell bounces the Dock icon when Silk is in the background
- Command palette: Cmd+Shift+P, type to filter, Enter runs
- Undo close: Cmd+Z brings back a closed split, tab or window with its running shell (for `undo_timeout` seconds), Cmd+Shift+Z closes it again
- Quick terminal: a dropdown terminal at the top of the screen (`toggle_quick_terminal`), best bound globally: `keybind = global:ctrl+alt+grave=toggle_quick_terminal`
- Key sequences (`keybind = ctrl+a>n=new_tab`) and system-wide `global:` keybinds
- Kitty keyboard protocol (disambiguate, all keys as escapes) for neovim, helix and others
- Italic (synthetic), blinking cursor, Shift+click extends a selection, Cmd+Shift+V pastes the last mouse selection
- Save screen/scrollback/selection to a file (Cmd+Shift+J pastes its path, Cmd+Ctrl+Shift+J copies it, Cmd+Alt+Shift+J opens it)
- Selection: drag, double-click word, triple-click line; Cmd+C/V; optional copy-on-select
- Fonts: JetBrains Mono and Fira Code built in, plus any installed monospace font by name
- Themes: `silk`, `silk-light`, `ember`, `graphite`, or your own
- Custom prompt for zsh and bash, without editing your dotfiles
- Native macOS menu bar (Silk, File, Edit, View, Window, Help) and right-click menu; shortcuts shown in menus follow your keybinds
- Per-pane read-only mode, custom terminal titles, Secure Keyboard Entry, theme switching from the View menu
- Ghostty's default macOS keybinds; works with non-Latin keyboard layouts

## Configuration
Press **Cmd+,** to create and open `~/.config/silk/`. **Cmd+Shift+,** reloads it.

- `config.toml`: font, theme, colors, shell, working directory, prompt, splits, mouse, window size. `silk +show-config` prints every option with comments.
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
prompt = "silk"          # presets: silk, minimal, classic, arrow; or your own
working_directory = "~/projects"
```

Commands: `silk +list-fonts`, `silk +list-themes`, `silk +show-config`, `silk +version`.

## Tests
```sh
cargo test
```

## Fonts
Bundled fonts are under the SIL Open Font License 1.1: JetBrains Mono (`assets/fonts/JetBrainsMono-OFL.txt`) and Fira Code (`assets/fonts/FiraCode-OFL.txt`).
