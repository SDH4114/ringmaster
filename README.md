<p align="center"><img src="assets/icon.png" width="160" alt="Ringmaster icon"></p>

# Ringmaster

**One app to rule them all.** A terminal for macOS and Linux for delegating work to many coding agents (Claude Code, Codex, …) and controlling them from one place: spaces per project, agent status at a glance, a CLI (`ring`) agents and scripts use to start and steer each other. Written in Rust, drawn on the GPU with Metal (macOS) or wgpu (Linux: Vulkan or OpenGL, on its own render thread).

Formerly Silk: on first launch your Silk settings, spaces and Claude Code integration move over by themselves. Fixed core; themes, fonts, prompt, keybinds and settings are plain files you can change.

Status: 1.7.0. Windows, spaces, tabs and splits in one process; a core that keeps terminals and agents running.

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

### Linux

Releases have packages for x86_64 and aarch64 (ARM64), built on Ubuntu 22.04 (glibc 2.35 or newer):

| Distribution | File | Install |
|---|---|---|
| Ubuntu 22.04+, Debian 12+, Mint, Pop!_OS | `ringmaster_<version>_amd64.deb` / `_arm64.deb` | `sudo apt install ./ringmaster_<version>_amd64.deb` |
| Fedora 39+, RHEL/Rocky/Alma 9+ | `ringmaster-<version>-1.x86_64.rpm` / `.aarch64.rpm` | `sudo dnf install ./ringmaster-<version>-1.x86_64.rpm` |
| Arch, Manjaro, EndeavourOS | `PKGBUILD` (from the release) | `makepkg -si` |
| Any other | `ringmaster-<version>-linux-x86_64.tar.gz` | unpack, then `./install.sh` (`PREFIX=~/.local ./install.sh` without root) |

It needs a GPU driver with Vulkan or OpenGL ES 3 (Mesa is fine). Optional tools it uses when present: `wl-clipboard` or `xclip` (clipboard), `notify-send` (notifications), `zenity` or `kdialog` (dialogs), `poppler-utils` (PDFs in `ring view`), ImageMagick (pictures other than PNG). Keys follow Ghostty on Linux: Ctrl+Shift+T new tab, Ctrl+Shift+N new window, Ctrl+Shift+O / Ctrl+Shift+E split right / down, Ctrl+Shift+C / V copy / paste, Ctrl+Shift+P command palette, Ctrl+Shift+G Go To, Alt+1…9 tabs.

Not on Linux yet: Liquid Glass, SF Symbols (text marks instead), the menu bar (every command is in the palette), global hotkeys, installing updates from inside the app.

## Build from source

Linux packages (Docker; both architectures, x86_64 emulated on Apple silicon) go to `dist/`:
```sh
scripts/linux-release.sh            # or: scripts/linux-release.sh aarch64
```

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
- Chats with agents drawn by Ringmaster: Claude Code, Codex, OpenCode, Antigravity and other agents that speak the Agent Client Protocol, with their own account, settings and permissions. Questions show as cards, pictures and files drop into the message, messages queue up while the agent works. The pane's … menu switches between the chat and the agent's own interface without losing the conversation; + > Continue a Session… lists the saved ones. Each answer ends with the files its turn changed, also by shell commands: undo them, bring them back, or review and undo single changes. A pull request the agent opened stands there too, with its checks as they run; when some fail, Fix puts their logs beside your next message. An earlier message can be changed, and the files go back with the conversation. At the plan's usage limit a chat waits and goes on by itself after the reset ([docs](docs/chat-and-review.md))
- One look for everything: Settings > General > Interface draws chats, the review, pull requests, schedules, the other screens and the editor with buttons and cards (`app`), or all of it as text (`terminal`); text size and the width of chats are beside it
- Review the changes (Cmd+Option+V, `ring review`): comment on lines and send the comments to an agent as one message, stage or discard single lines, both versions side by side
- Conflicts of a merge or rebase in a pane (`ring conflicts`, the row in Changes): take a side by a key, decide on deleted files, continue, abort, or give them to an agent
- The branch's pull request in a pane (Cmd+Option+P, `ring pr`, needs `gh`): checks with their logs, comments, merging, a form that opens one; an agent fixes the failed checks. New worktrees from an issue, a pull request or a branch (Cmd+Option+B). On GitLab the same for merge requests, also on a host of your own (needs `glab`)
- `ring worktrees` says which checkouts can go and what is only in them; files that are nowhere else go to the Trash, not away
- A worktree with only some folders of a large repository (a Git sparse checkout), picked in the New Worktree window
- One task over several repositories: a folder with a worktree of each on the same branch, one Changes list, commit and push for all of them
- A worktree without a name is named after your first message to the agent; a project's `teardown` runs before a worktree is deleted
- Agent profiles (`agents.toml`): the same agent with another account, model, program or arguments, as an agent of its own in every menu ([docs](docs/chat-and-review.md#agent-profiles))
- Put a space to sleep to free its memory; a click wakes it, with its tabs and its agents' conversations. Agents of chats nobody writes to end after a while and come back with the next message
- Open In: a space's folder, or a file, in the editors and Git tools you have; the space's menu also has its issue, its pull request and the links in its note
- Tools at the top of the sidebar open all of Ringmaster's screens with a click; pick and order them in Settings > Layout or with `sidebar_tools` ([docs](docs/workspaces.md#tools-in-the-sidebar)). Buttons that are only a symbol say what they do when the mouse rests on them
- Resources (Cmd+Option+E, `ring top`): CPU, memory and ports of every terminal; the sidebar shows the servers of a space, a click opens them. Keep Awake holds the computer while agents work (`keep_awake`)
- Spending (`ring spending`): what your chats used, by day, project, agent and model, with the costs the agents report themselves ([docs](docs/chat-and-review.md#what-agents-used))
- Schedules (`ring schedules`): an agent gets a prompt at a time, say every weekday at nine, if you like in a new worktree or only when a command says so. What came of each run stays in a list, its conversation opens with a click ([docs](docs/workspaces.md#schedules))
- MCP, Skills and Plugins (`ring extensions`, in the Window menu and in Settings > Agents): the MCP servers and skills of Claude Code, Codex and OpenCode in one list, copied from one agent to another with a click, and Ringmaster's plugins with a switch. A plugin you add shows every command it runs and stays off until you turn it on ([docs](docs/workspaces.md#mcp-skills-and-plugins))
- Settings > Shortcuts lists every command with its keys: search by name or by pressing a key, press a new one, see what it is taken from, bring the built-in keys back. It edits only its own lines in `keybinds`
- A built-in code editor: click a file in the Files panel, pick Open File in Editor… in the palette, or run `ring edit src/main.rs:40`. Multiple cursors (Cmd+D, Cmd+Shift+L, Option-click), find and replace (Cmd+F, Cmd+Option+F), open files by name (Cmd+P), go to line (Ctrl+G), move/copy/delete lines, toggle comments (Cmd+/), auto-indent and bracket pairs, syntax colors in your theme's palette, undo/redo; it reloads files an agent changed. Also a command palette (F1), go to symbol (Cmd+Shift+O), expand/shrink selection (Ctrl+Shift+→/←), matching bracket (Ctrl+M), join lines, sort lines and case conversions; saving trims trailing spaces and ends the file with a newline. Buttons in its status row save, format (rustfmt, ruff, prettier... or your own) and switch autosave. `ring edit --help` lists the keys
- Pictures and PDFs in a pane: `ring view photo.heic` or `ring view paper.pdf` (also a click in the Files panel). Pages, zoom, panning; ← → walk through the folder's pictures
- GPU rendering with Metal (falls back to the CPU where there is no GPU; `RING_RENDERER=cpu` forces it)
- Your shell (zsh, bash, fish, nu... by name) in a real PTY; 16/256/truecolor, bold/dim/underline/inverse/strikethrough
- An Apple-style interface, gold on black by default (a theme's `accent` sets the interface color; themes without one follow your macOS accent color): one font for the terminal and the interface (the Font setting), SF Symbols, macOS-style menus, a Spotlight-like command palette, a Finder-like sidebar, settings laid out like System Settings, notification-style toasts; panels spring in (only fade with Reduce Motion); light themes get light glass; on macOS 26+ the sidebar, tab row, bottom bar and menus sit on Liquid Glass (`liquid_glass = false` in config.toml, or Settings > Look, turns it off). The terminal keeps your monospaced font.
- The SPACES "+" opens a menu: make a new space (New Space… asks for folder, agent and panes; Empty Space opens a shell), or open a saved space. Saved spaces show their folder; the × (or Backspace) deletes one after asking. Bind it with `space_menu`.
- Spaces are projects (like in Codex or Claude Code desktop) and are remembered in `spaces.toml`: they stay when their terminals close, when the window closes (Ringmaster keeps running; the Dock icon brings the window back), after a relaunch or a crash. Close Space removes one.
- Spaces are project folders in the sidebar: each holds tabs; a space with no terminals stays (New Terminal, Start Agent, Close Space) until you close it (Cmd+W there, or × on its row). The SPACES "+" opens a New Space window (folder, agent, panes, save as preset)
- Tabs (drawn in the tab row): Cmd+T new, Cmd+1…8 / Cmd+9 last, Ctrl+Tab and Cmd+Shift+[ ] to switch, Cmd+Alt+W close
- Windows in one process: Cmd+N new window, Cmd+Shift+W close window
- Drag a pane by its header onto another pane (an edge puts it there, the middle swaps them), onto the tab row (a tab of its own), onto a space in the sidebar (a tab there, also in another window) or out of the window (a window of its own). Drag a tab to reorder it, onto a pane (its panes join the tab you see), onto a space or out of the window. A copy follows the mouse and the place it lands lights up; Esc cancels. Toggle Floating Pane (palette, the pane header button or its right-click menu) floats a pane over its tab: drag its header to move it, its bottom right corner to resize it
- Move the interface around: drag the sidebar, the usage bar, Files or Changes by an empty part to another edge of the window (the sidebar, Files and Changes go to any edge, the usage bar to the top or bottom), or let go in the middle to float it (resize a floating one by its corner). Files and Changes are separate and can be open together. Right-click a block for Dock Left/Right/Top/Bottom, Float and Reset Position. Places and open lists are kept in `ui.toml`
- Spaces are folders in the sidebar: unfold one (its chevron) to see its terminals and agents with their logos and state; + on a space adds a terminal there, × closes one; opening a space without terminals starts one in its folder. Drag a terminal row onto another space, a pane or out of the window like a tab. A split tab lists its panes one step further in (fold it with its chevron, close a pane with its ×; a click focuses it)
- A command that ran 10 s or more says when it's done if you aren't looking at its terminal: a toast, or a notification when Ringmaster is in the background (`command_notify_after`, 0 = off; needs shell integration)
- `theme = "light:ringmaster-light,dark:ringmaster"` follows the macOS appearance (until a theme is picked in View > Theme); floating panes come back floating after a relaunch
- Ringmaster looks for a newer release on GitHub at launch and once a day (`update_check`); Ringmaster > Check for Updates… asks now, and one click downloads it, swaps Ringmaster.app and restarts (terminals keep running)
- Themes with a light and a dark version (ringmaster, gruvbox, catppuccin, solarized) follow macOS Light/Dark Mode (`theme_follow_system`, on by default)
- Agent templates (`~/.config/ringmaster/templates`) are in the "+" menu: the agent starts in a new tab and gets its role
- Settings > Themes shows every theme as a small terminal in its colors; click one (or pick it with the arrows and Enter) to use it
- Claude Code says right away when it asks for permission (a `PermissionRequest` hook; launch adds it to an older install)
- Copying a selection leaves out the blank lines above and below the text
- A space keeps the name it was given: a new space asks for one (its folder's name offered), `cd` never renames it; Rename Space changes it
- Drag a file or folder from the Files/Changes panel (or from Finder) onto a terminal, an agent card or a terminal row: its path is typed there, escaped like Terminal.app
- Reorder spaces, agents and SSH machines in the sidebar by dragging. Agents are sorted by what needs you first; pin one (drag it to the top, or right-click > Pin to Top) to keep it there
- Click the usage bar to choose the agents (Claude Code, Codex) and which comes first, the limits (5-hour, weekly, reset times), meters, and where the bar sits
- `ring window` prints the open windows, spaces, tabs and panes as JSON (for scripts and agents)
- An agent can direct helper agents: `ring agent start codex --task "..."` starts one in its own git worktree (a tab in the same space, listed under the agent in the sidebar), `ring asks` / `ring approve` / `ring deny` answer its permission dialogs (Settings > Agents: agents approve `safe` commands only, `all`, or `off`), its answer comes back to the agent as a message when it is done, `ring helpers` shows you all of them with their answers and changes, to merge or drop, `ring agent finish <t> --merge|--keep|--drop` ends it. At most 4 helpers per agent by default (`agent_helpers_max`); more wait and start by themselves when one is finished. `ring agent review <t>` has another agent read a helper's work before it is merged. `ring skills ringmaster-orchestrate` is the guide agents get. Agents you started yourself message and steer each other only when you allow it: a message waits for Allow / Always for These Two / Deny in a notification, or link two agents ahead of time (right-click an agent > Link With, `ring link t2 t5`)
- Windows come back on the display they were on, zoomed or full screen as you left them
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
- SIXEL images and iTerm2's inline images (`img2sixel`, `gnuplot`, `imgcat`), in the same way: they scroll, reflow and come back after a relaunch. Right-click an image for Copy Image and Save Image As…; Settings > Terminal > Inline images turns them off ([docs](docs/images.md))
- Emoji sequences (families, flags, skin tones) and combining marks in one cell
- Transparent background (`background_opacity`, `background_blur`, `toggle_background_opacity`)
- Asks before closing a split, tab or window where a program is still running (`confirm_close`)
- Windows, tabs and splits come back after Cmd+Q and relaunch, in the same folders (`window_save_state`); their scrollback too if you turn on `scrollback_restore` (off by default)
- `clear` / Ctrl+L at a prompt can keep what was on screen in scrollback (`clear_to_scrollback`, off by default)
- Terminal inspector (`inspector:toggle`, also in the command palette): grid, cursor, modes, recent keys and the bytes they send
- Blinking cursor, Shift+click extends a selection, Cmd+Shift+V pastes the last mouse selection
- Save screen/scrollback/selection to a file (Cmd+Shift+J pastes its path, Cmd+Ctrl+Shift+J copies it, Cmd+Alt+Shift+J opens it)
- Selection like macOS text: drag (a cell counts once the mouse passes its middle), double-click a word or triple-click a line and keep dragging to grow by words/lines, Shift+click extends, dragging past the top or bottom scrolls, Option+drag selects a rectangle, a click in the command you're typing moves the cursor there like in a text field (`cursor_click_to_move`, needs shell integration); double-click speed follows System Settings; Cmd+C/V; optional copy-on-select
- Fonts: JetBrains Mono, Fira Code, Hack, IBM Plex Mono and Source Code Pro built in, plus any installed monospace font by name; the interface keeps its size whichever you pick
- Themes: `ring`, `ring-light`, `ember`, `graphite`, or your own
- Custom prompt for zsh and bash, without editing your dotfiles
- Native macOS menu bar (Ringmaster, File, Edit, View, Window, Help) and right-click menu; shortcuts shown in menus follow your keybinds
- Per-pane read-only mode, custom terminal titles, Secure Keyboard Entry, theme switching from the View menu, light/dark window (`set_window_theme`)
- Settings taken over from Ghostty or Kitty: font, colors and theme, cursor, padding, shortcuts (Ringmaster > Import Settings; shows what changes first)
- Ghostty's default macOS keybinds; works with non-Latin keyboard layouts

## Configuration
**Cmd+,** opens the settings; they are plain files in `~/.config/ringmaster/`, and **Open Config File** there makes and opens them. **Cmd+Shift+,** reloads them.

- `config.toml`: font, theme, colors, shell, working directory, prompt, splits, mouse, window size. `ring +show-config` prints every option with comments.
- Coming from Ghostty or Kitty: **Ringmaster > Import Settings** (also in the palette) reads their files, lists what would change (old → new, and what stays behind) and writes it into `config.toml`, `themes/` and `keybinds` after you agree. Kitty's `map` lines have a syntax of their own and stay behind.
- `themes/<name>.toml`: your own colors (see `themes/example.toml.txt`).
- Sidebar rows: `sidebar_space_row = "name | branch machine"` and `sidebar_agent_row = "agent | place"` pick what a row shows (before `|` the text, after it the dim detail); tokens are listed in `ring +show-config`, `$key` shows a terminal's label (`ring label t3 task="fix login"`).
- `commands.toml`: quick commands (name, command, hotkey, folder, where it runs: tab, split, current or background). Make them in **+ > New Command…**; run them from the + menu, the palette or their hotkey.
- `keybinds`: Ghostty syntax, on top of the defaults:
  ```
  keybind = ctrl+shift+c=copy_to_clipboard
  keybind = super+d=new_split:down
  ```

```toml
font_family = "Fira Code"
theme = "ember"
shell = "bash"
prompt = "ringmaster"    # presets: ringmaster, minimal, classic, arrow; or your own
working_directory = "~/projects"
```

Commands: `ring +list-fonts`, `ring +list-themes`, `ring +show-config`, `ring +version`.

## Tests
```sh
cargo test
```
On Linux (in the build image): `docker build -f packaging/linux/Dockerfile -t ring-build .` then `docker run --rm -v "$PWD":/src -e TERM=xterm-256color -e USER=root ring-build cargo test`.

## Fonts
Bundled fonts are under the SIL Open Font License 1.1: JetBrains Mono (`assets/fonts/JetBrainsMono-OFL.txt`), Fira Code (`assets/fonts/FiraCode-OFL.txt`), IBM Plex Mono (`assets/fonts/IBMPlexMono-OFL.txt`) and Source Code Pro (`assets/fonts/SourceCodePro-OFL.txt`); Hack is under the MIT and Bitstream Vera licenses (`assets/fonts/Hack-LICENSE.txt`).

## Usage bar

The bar at the bottom shows the 5-hour and weekly plan limits of Claude Code and Codex (Settings > Agents picks which and how). `ring usage` prints them.

- Claude Code reports them to its status line: click "connect Claude Code" in the bar, or run `ring integration install claude` once (your own status line command, if any, keeps working).
- Codex: Ringmaster asks `codex app-server` every 5 minutes, using Codex's own login.
- OpenCode has no plan limits: turn it on in the bar's menu to see today's cost and tokens (from `opencode stats`).

## Icons

Program marks in `assets/programs/` (git, node, cargo, vim, docker...) come from [Simple Icons](https://simpleicons.org) (CC0) and [Lucide](https://lucide.dev) (ISC, `assets/programs/LICENSE-Lucide.txt`), rendered by `scripts/make_program_icons.sh`.

Agent and model logos in `assets/agents/` come from [LobeHub icons](https://github.com/lobehub/lobe-icons) (MIT, `assets/agents/LICENSE-LobeHub.txt`), rendered to PNG by `scripts/make_agent_icons.sh`. The brands are their owners' trademarks; Ringmaster shows them only to name the program running in a terminal.

## License

MIT, see [LICENSE](LICENSE). Bundled fonts are under the SIL Open Font License (Hack: MIT and Bitstream Vera); agent logos come from LobeHub icons (MIT), see `assets/`.
