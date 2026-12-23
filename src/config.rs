//! The user layer: `~/.config/ringmaster/` with `config.toml`, `themes/*.toml`
//! and `keybinds`. Everything has a built-in default, so all files are
//! optional and a broken file never stops Ringmaster from starting.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::engine::grid::CursorShape;
use crate::engine::keybind::Keybinds;

/// `editor_autosave`.
pub const EDITOR_AUTOSAVE: [&str; 3] = ["off", "focus", "delay"];

pub const DEFAULT_CONFIG: &str = r##"# Ringmaster config. Every line is optional: delete what you don't change.
# Reload with Cmd+Shift+, (open this file with Cmd+,).

# --- Interface -------------------------------------------------------
# "app" = agents open as chats, and Ringmaster's own screens (review, pull
# request, schedules, editor...) have buttons, cards and roomy rows.
# "terminal" = agents open in their own interface and the screens are drawn
# as text, like any program in a terminal.
interface = "app"
# Text of chats and screens, in percent of the interface's text.
view_text_size = 120
# Chats: "full" = as wide as the pane, "column" = a column in the middle.
chat_width = "full"

# --- Font ------------------------------------------------------------
# Built in: "JetBrains Mono", "Fira Code". Or any installed monospace
# font ("Menlo", "SF Mono", "Monaco"...), or a path to a .ttf/.otf/.ttc.
# List them with: ring +list-fonts
font_family = "JetBrains Mono"
font_size = 14.0
# Programming ligatures (-> != === ...) where the font has them
# (JetBrains Mono and Fira Code do). Like Ghostty's calt/liga features.
font_ligatures = true
# Make cells wider/taller than the font asks for: points ("2", "-1") or
# percent ("10%"). Height is line spacing; text stays centered.
adjust_cell_width = ""
adjust_cell_height = ""

# --- Look --------------------------------------------------------------
# Built in: "ringmaster", "ringmaster-light", "ember", "graphite", "gruvbox-dark",
# "gruvbox-light", "catppuccin-mocha", "catppuccin-latte", "tokyonight",
# "dracula", "nord", "rose-pine", "kanagawa", "everforest", "one-dark",
# "solarized-dark", "solarized-light".
# Your own: ~/.config/ringmaster/themes/<name>.toml. List: ring +list-themes
# Or pick per appearance: theme = "light:ringmaster-light,dark:nord"
theme = "ringmaster"
# Themes with a light and a dark version (ringmaster, gruvbox, catppuccin,
# solarized) switch with the macOS appearance.
theme_follow_system = true
# Space around the text in each pane, in points.
padding = 10
# "block", "bar" or "underline"
cursor_style = "block"
# Blink the cursor (programs can still turn it on/off for themselves).
cursor_blink = true
# Bold text in the 8 basic colors uses the bright variant.
bold_is_bright = false
# Window background transparency (1.0 = opaque). Only the default
# background is see-through; colored cells and text stay solid.
background_opacity = 0.9
# Blur behind a transparent background, in points (0 = none). With
# liquid_glass the blur is the glass's own: 20 and up is full, less is weaker.
background_blur = 20
# Sidebar, tab row and menus on Liquid Glass (macOS 26+, GPU drawing).
liquid_glass = true
# Panes without focus fade toward the background (1.0 = no fading).
unfocused_split_opacity = 0.85
# Divider between panes. Empty = from the theme.
split_divider_color = ""

# Override single theme colors without a theme file:
# [colors]
# background = "#000000"
# cursor = "#ff0000"

# --- Shell ------------------------------------------------------------
# "zsh", "bash", "fish", "nu", "sh"... or a full path. Empty = $SHELL.
shell = ""
# Start the shell as a login shell (reads .zprofile / .bash_profile).
shell_login = true
# Where the first shell starts: "home", "inherit" (Ringmaster's own folder)
# or a path. New splits, tabs and windows open in the folder of the
# focused pane when these are on.
working_directory = "home"
split_inherit_cwd = true
tab_inherit_cwd = true
window_inherit_cwd = true
# A shell moved to another space (menu or drag) goes to that space's
# folder with `cd`, when it waits at an empty prompt.
move_follows_folder = true

# --- Prompt (zsh and bash) -------------------------------------------
# "" keeps your shell's own prompt. Presets: "ringmaster", "minimal",
# "classic", "arrow". Anything else is used as-is in your shell's prompt
# syntax, e.g. zsh: "%F{red}%~%f > "   bash: "\w > "
prompt = ""
# zsh only: text on the right side of the prompt, e.g. "%T".
right_prompt = ""
# zsh, bash, fish, elvish, nushell: mark prompts (Cmd+Up/Down jumps
# between them), report the current folder and set the tab title. Like
# Ghostty's shell-integration (elvish: add `use ring-integration` to rc.elv).
shell_integration = true
# With shell integration: a bar cursor at the prompt, the normal cursor
# while a command runs (Ghostty's shell-integration-features = cursor).
shell_cursor = true

# --- Behavior ---------------------------------------------------------
scrollback_lines = 10000
# Clearing the screen at a prompt (Ctrl+L, `clear`) moves what was on it
# up into the scrollback instead of erasing it (Ghostty's behavior).
clear_to_scrollback = false
# Show images that programs send as SIXEL (img2sixel, gnuplot...) or with
# iTerm2's protocol (imgcat). Kitty graphics always work.
inline_images = true
# Save each pane's scrollback on Quit and show it again after relaunch.
scrollback_restore = false
# Option key sends Alt (ESC prefix) instead of typing special characters.
option_as_alt = false
# Copy to the clipboard as soon as you select with the mouse.
copy_on_select = false
# A click in the command you're typing moves the cursor there, like in a
# text field (needs shell integration). Option+drag selects a rectangle.
cursor_click_to_move = true
# Hide the mouse pointer while typing.
mouse_hide_while_typing = false
# How fast the wheel/trackpad scrolls (1.0 = 3 lines per wheel click).
mouse_scroll_multiplier = 1.0
# Programs like vim, htop and tmux may use the mouse. Hold Shift to
# select text anyway.
mouse_reporting = true
# Programs may set the clipboard (OSC 52). Reading it is never allowed.
clipboard_write = true
# Look for a newer Ringmaster on GitHub at launch and once a day.
update_check = true
# Programs may show notifications (OSC 9 / OSC 777).
desktop_notifications = true
# A command that ran this many seconds says when it's done, if you aren't
# looking at its terminal (0 = never).
command_notify_after = 10
# Cmd+click opens links; Cmd+hover underlines them.
link_url = true
# Characters that end a word for double-click selection.
word_separators = " \t'\"│`|:;,()[]{}<>$"

# Seconds a closed split, tab or window can come back with Cmd+Z (its
# shell keeps running meanwhile). 0 = off. Cmd+Shift+Z closes it again.
undo_timeout = 5.0
# Run shells in the Ringmaster core, so they keep running when a window closes
# or Ringmaster quits (`ring ls` lists them; relaunching reattaches). Off =
# every shell belongs to its window.
core = true
# The sidebar: spaces and their tabs, agents with their status from
# every window, and core terminals no window shows. Cmd+\ toggles it.
sidebar = true
sidebar_width = 30
# What a sidebar row shows: tokens before | make its text, those after it
# the dimmer detail (joined with " · "; a token without a value is left out).
# Space rows: name, branch, sync (↑ahead ↓behind its upstream, counted every
# 30 s without fetching), pr (the branch's pull request, asked through
# `gh`, on GitLab the merge request, through `glab`), ports (servers running in its terminals), machine, folder, path,
# tabs, muted, pinned (a pinned space has a pin anyway).
# Agent cards: agent, state, place, space, tab, folder, title, terminal,
# and $<key> for a terminal's label (`ring label t3 task="fix login"`).
sidebar_space_row = "name | branch sync machine ports muted asleep"
sidebar_agent_row = "agent | place"
# The screens listed under Tools at the top of the sidebar, in this order;
# "" hides the section: schedules, helpers, review, pull_request, worktrees,
# resources, sessions, browser (macOS), spending, extensions. A click on the
# heading folds it.
sidebar_tools = "schedules helpers review pull_request worktrees resources sessions browser spending extensions"
# The tab row above the panes: "always", "auto" (only when the space has
# more than one tab) or "never".
tab_bar = "always"
# Header above each pane (title, agent state, split/zoom/close buttons):
# "auto" (when the tab is split), "always" or "never".
pane_header = "auto"
# Right end of the tab row: zoom, space, resources (CPU and memory of
# everything in the terminals), awake (said while keep_awake keeps the
# computer from sleeping), time (or time:<strftime format>), host, command,
# or any word. `command` shows the last line of tab_bar_command, re-run
# every tab_bar_command_interval seconds.
tab_bar_status = "zoom space awake time"
tab_bar_command = ""
tab_bar_command_interval = 5.0
# Where "New Worktree" puts checkouts: <worktree_dir>/<repo>/<branch>.
worktree_dir = "~/.ring/worktrees"
# Put before the names of branches Ringmaster makes itself, "haos/" for
# haos/fix-login: a worktree without a typed branch, one for an issue, a
# fork, a schedule's. Not before a branch you typed or that exists, a pull
# request's, or a helper agent's (ring/<name>).
branch_prefix = ""
# Width of the Changes / Files panel, in columns.
panel_width = 34
# Show how pull requests stand: the branch's above Changes, those an agent
# opened or pushed to under its answer in a chat. While they show, or their
# checks run, GitHub is asked through your `gh` every minute or two (GitLab
# through your `glab`).
pull_request_status = true
# Hosts that run GitLab, as "git.example.com". gitlab.com is known, and so is
# every host `glab` is signed in to (glab auth login --hostname HOST).
gitlab_hosts = []
# Safari's web inspector may look into pages of browser panes.
web_inspector = false
# SSH machines in the sidebar (user@host or a Host from ~/.ssh/config).
# A space on a machine starts `ssh -t <machine>` for its tabs and splits.
machines = []
# When an agent finishes or needs you while you look elsewhere: a toast in
# the window (Ringmaster in front) or a system notification (Ringmaster behind), and
# a sound: a macOS sound name (Glass, Ping, Tink...), a file path, or "".
agent_toasts = true
# Which agent news alerts you (notification, toast, sound): finishing, and
# needing you (a question or a failure). A space can be muted from its right-click menu.
notify_finished = true
notify_needs_you = true
# How agents you start open: "chat" = Ringmaster draws the conversation
# (Claude Code, Codex, OpenCode, Antigravity...), "terminal" = the agent's
# own interface. Chat ⇄ Terminal in the pane's … menu switches one.
# "auto" = as `interface` says.
agent_view = "auto"
# A chat that hit the plan's usage limit goes on by itself when it resets
# (the row over its composer says when, and can turn it off for that chat).
continue_after_limit = true
# An agent whose chat had nothing to do for this many minutes ends, to free
# its memory. The chat stays; the next message starts the agent again with the
# same conversation. 0 = never. Agents with something planned stay.
chat_idle_stop = 30
# Chats keep a snapshot of the project's files before and after each turn, so
# the turn can be undone. They are in Ringmaster's state folder (also of files
# that aren't in Git; not of ignored ones) for two to three weeks.
chat_snapshots = true
# Diagrams (mermaid) and charts in answers are drawn. false = as code.
chat_diagrams = true
# More apps for "Open In" (menus of spaces and files), by name: on macOS as
# in the Applications folder, on Linux the program. Known editors are found
# by themselves.
open_in = []
# The `teardown` command of a project's ringmaster.toml, before one of its
# worktrees is deleted: "ask" = shown first, "run" = without asking,
# "skip" = never.
worktree_teardown = "ask"
# Worktrees nobody needs any more: "off" = they stay until you remove them
# (`ring worktrees`), "ask" = Ringmaster says once a day at most which could
# go, "auto" = it removes them and says so. Only ones it made itself in
# worktree_dir, merged or pushed, that nobody touched for so many days. Never
# one with changes or files that are only there, with unpushed commits, a
# pinned, sleeping or archived space, a lock, or a program running in it.
worktree_cleanup = "off"
worktree_cleanup_days = 14
# Keep the computer from falling asleep: "agents" = while an agent works,
# "on" = while Ringmaster is open, "off" = never. The screen may still turn
# off, and a closed lid still puts it to sleep.
keep_awake = "off"
# Agents directing helper agents (`ring agent start`, `ring approve`): may
# an agent answer its helpers' permission dialogs? "safe" = only commands
# on agent_safe_commands (and refusals), "all" = anything, "off" = only you.
agent_approvals = "safe"
agent_safe_commands = ["git status", "git diff", "git log", "git show", "ls", "pwd", "cat", "head", "tail", "wc", "rg", "grep", "cargo test", "cargo check", "cargo build", "cargo clippy", "cargo fmt --check", "npm test", "npm run test", "npm run lint", "npm run build", "pnpm test", "yarn test", "pytest", "python -m pytest", "go test", "go build", "go vet", "make test", "ruff check", "mypy"]
# Most helpers one agent has at once; more wait until one is finished.
agent_helpers_max = 4
# Dictation (the microphone in a chat's composer, or toggle_dictation), macOS:
# "system" or a language like "ru-RU" or "en-US". Speech becomes text on this
# computer; nothing is recorded or sent to a server.
dictation_language = "system"
# Seconds without a word after which it stops listening; 0 = never.
dictation_silence = 5
sound_done = "Glass"
sound_blocked = "Ping"
# Usage bar at the bottom of the window: the 5-hour and weekly plan
# limits of Claude Code, Codex and Antigravity (`ring usage` prints the
# saved Claude Code and Codex numbers).
# usage_style: "bars" (meters and percents) or "text" (percents only).
# Claude Code reports its limits after `ring integration install claude`.
usage_bar = true
usage_claude = true
usage_codex = true
# OpenCode has no plan limits: today's cost and tokens (opencode stats).
usage_opencode = false
# Antigravity's quota (`agy usage`).
usage_agy = false
usage_style = "bars"
usage_resets = true
# What each finished turn of a chat used (tokens, and the cost where the
# agent reports one), on this computer only: `ring spending`.
spending_history = true
# Which limits each agent shows, and the agents' order left to right
# (drag them in the bar to change it). Click the usage bar for these too.
usage_five_hour = true
usage_week = true
usage_order = "claude codex opencode agy"
# Reopen windows, tabs and splits (in the same folders) after quitting
# with Cmd+Q: "always", "never", or "default" = follow macOS "Close
# windows when quitting an application" (Desktop & Dock settings).
window_save_state = "always"
# Ask before closing a split, tab or window where a program (not just
# the shell) is running.
confirm_close = true
# Quick terminal (toggle_quick_terminal): share of the screen height.
quick_terminal_height = 0.4

# --- Editor (ring edit) -----------------------------------------------
# Save by itself: "off", "focus" (when you leave the file or the pane) or
# "delay" (a second after you stop typing). It never writes over a file that
# changed, moved or was deleted on disk.
editor_autosave = "off"
# Cmd+S and Save run the formatter that fits the file first (autosave never
# does): rustfmt, ruff, gofmt, clang-format, swift-format or prettier, if
# installed, or one of your own.
editor_format_on_save = false
# Your own, by file name pattern or extension: a command that reads the text
# on stdin and prints it formatted; {path} is the file's path. It is started
# without a shell, in the file's folder. "" = none for these files. A table
# goes to the end of this file:
# [formatters]
# "*.rs" = "rustfmt --edition 2024"
# "*.md" = "prettier --stdin-filepath {path}"

# --- Window -----------------------------------------------------------
# Size of a new window, in cells.
columns = 110
rows = 32
"##;

pub const DEFAULT_KEYBINDS: &str = r#"# Ringmaster keybinds, Ghostty syntax. Ghostty's default macOS keybinds are
# already active; lines here override them (later lines win).
#
#   keybind = super+k=clear_screen
#   keybind = ctrl+shift+c=copy_to_clipboard
#   keybind = super+d=unbind          # remove one default
#   keybind = clear                   # remove ALL defaults
#
# Splits: new_split:right|down|left|up, goto_split:previous|next|up|down|left|right,
# resize_split:<dir>,<pixels>, equalize_splits, toggle_split_zoom, close_surface.
# Tabs: new_tab, next_tab, previous_tab, last_tab, goto_tab:<n>, move_tab:<+-n>,
# close_tab:this|other|right, toggle_tab_overview, move_tab_to_new_window,
# new_space, next_space, previous_space, goto_space:N, move_space:N,
# next_agent, previous_agent.
# Windows: new_window, close_window, close_all_windows, goto_window:next|previous,
# toggle_maximize, toggle_window_float_on_top, toggle_window_decorations,
# reset_window_size, toggle_visibility, toggle_fullscreen.
# Search: start_search, search:<text>, search_selection, navigate_search:next|previous,
# end_search. Prompts: jump_to_prompt:<+-n>. Scrolling: scroll_page_fractional:<f>,
# scroll_to_row:<n>, scroll_to_selection. Files: write_screen_file|write_scrollback_file|
# write_selection_file:copy|paste|open. Other: adjust_selection:<dir>, copy_url_to_clipboard,
# copy_title_to_clipboard, prompt_surface_title, prompt_tab_title, set_tab_title:<t>,
# toggle_readonly, toggle_secure_input, toggle_mouse_reporting.
# Modifiers: shift, ctrl, alt (opt), super (cmd). Prefixes: performable:, unconsumed:,
# global: (works while Ringmaster is in the background, e.g.
#   keybind = global:ctrl+alt+grave=toggle_quick_terminal)
# Sequences: keybind = ctrl+a>n=new_tab
# More: toggle_command_palette, undo, redo, toggle_quick_terminal, paste_from_selection.
"#;

const THEME_EXAMPLE: &str = r##"# Copy this file to <name>.toml, edit it and set `theme = "<name>"` in config.toml.
# Any key you leave out comes from the "ringmaster" theme.
background = "#0d0c0a"
foreground = "#efe7d4"
cursor = "#f2c14e"
cursor_text = "#0d0c0a"
selection_background = "#4d3d12"
selection_foreground = "#fff8e6"
split_divider = "#2f2a1f"
# The interface's accent (selection, switches, default buttons). Leave it
# out to follow the macOS accent color.
accent = "#eab843"
palette = [
  "#1c1a15", "#e5584f", "#9fc46b", "#f2c14e", "#7aa2d6", "#c993d8", "#6fc3b8", "#d9d0bc",
  "#5e5749", "#ff6e64", "#b8dc84", "#ffd772", "#9cbcec", "#dcaef0", "#8fdccf", "#ffffff",
]
"##;

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub font_family: String,
    pub font_size: f32,
    pub font_ligatures: bool,
    pub adjust_cell_width: String,
    pub adjust_cell_height: String,
    pub theme: String,
    pub colors: Option<ThemeFile>,
    pub padding: f32,
    pub cursor_style: String,
    pub cursor_blink: bool,
    pub bold_is_bright: bool,
    pub unfocused_split_opacity: f32,
    pub background_opacity: f32,
    pub background_blur: u32,
    pub liquid_glass: bool,
    /// Old options (a display face for titles, a separate interface
    /// font): read so older files still load, not used. The interface uses
    /// `font_family` everywhere.
    #[serde(rename = "title_font", skip_serializing)]
    pub old_title_font: Option<toml::Value>,
    #[serde(rename = "ui_font", skip_serializing)]
    pub old_ui_font: Option<toml::Value>,
    pub split_divider_color: String,
    pub shell: String,
    pub shell_login: bool,
    pub working_directory: String,
    pub split_inherit_cwd: bool,
    pub tab_inherit_cwd: bool,
    pub window_inherit_cwd: bool,
    pub prompt: String,
    pub right_prompt: String,
    pub shell_integration: bool,
    pub shell_cursor: bool,
    pub mouse_reporting: bool,
    pub clipboard_write: bool,
    pub desktop_notifications: bool,
    pub theme_follow_system: bool,
    pub update_check: bool,
    pub command_notify_after: u64,
    pub link_url: bool,
    pub undo_timeout: f32,
    pub core: bool,
    pub sidebar: bool,
    /// In columns.
    pub sidebar_width: u16,
    pub sidebar_space_row: String,
    pub sidebar_agent_row: String,
    pub sidebar_tools: String,
    pub tab_bar: String,
    pub pane_header: String,
    pub tab_bar_status: String,
    pub tab_bar_command: String,
    pub tab_bar_command_interval: f64,
    pub worktree_dir: String,
    pub branch_prefix: String,
    pub panel_width: u16,
    pub pull_request_status: bool,
    pub gitlab_hosts: Vec<String>,
    pub web_inspector: bool,
    pub machines: Vec<String>,
    pub agent_toasts: bool,
    pub notify_finished: bool,
    pub move_follows_folder: bool,
    pub notify_needs_you: bool,
    pub agent_view: String,
    pub interface: String,
    pub view_text_size: u32,
    pub chat_width: String,
    pub continue_after_limit: bool,
    pub chat_idle_stop: u32,
    pub chat_snapshots: bool,
    pub chat_diagrams: bool,
    pub keep_awake: String,
    pub dictation_language: String,
    pub dictation_silence: u32,
    pub agent_approvals: String,
    pub agent_safe_commands: Vec<String>,
    pub open_in: Vec<String>,
    pub worktree_teardown: String,
    pub worktree_cleanup: String,
    pub worktree_cleanup_days: u32,
    pub agent_helpers_max: usize,
    pub usage_bar: bool,
    pub usage_claude: bool,
    pub usage_codex: bool,
    pub usage_opencode: bool,
    pub usage_agy: bool,
    pub spending_history: bool,
    pub usage_style: String,
    /// Show when each window starts over.
    pub usage_resets: bool,
    pub usage_five_hour: bool,
    pub usage_week: bool,
    /// Agent ids in the order the bar shows them.
    pub usage_order: String,
    pub sound_done: String,
    pub sound_blocked: String,
    pub window_save_state: String,
    pub confirm_close: bool,
    pub quick_terminal_height: f32,
    pub scrollback_lines: usize,
    pub option_as_alt: bool,
    pub copy_on_select: bool,
    pub cursor_click_to_move: bool,
    pub clear_to_scrollback: bool,
    pub inline_images: bool,
    pub scrollback_restore: bool,
    pub mouse_hide_while_typing: bool,
    pub mouse_scroll_multiplier: f64,
    pub word_separators: String,
    pub editor_autosave: String,
    pub editor_format_on_save: bool,
    /// File name pattern or extension -> command (see editor/format.rs).
    pub formatters: std::collections::BTreeMap<String, String>,
    pub columns: u16,
    pub rows: u16,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            font_family: crate::engine::fonts::DEFAULT_FAMILY.into(),
            font_size: 14.0,
            font_ligatures: true,
            adjust_cell_width: String::new(),
            adjust_cell_height: String::new(),
            theme: "ringmaster".into(),
            colors: None,
            padding: 10.0,
            cursor_style: "block".into(),
            cursor_blink: true,
            bold_is_bright: false,
            unfocused_split_opacity: 0.85,
            background_opacity: 0.9,
            background_blur: 20,
            liquid_glass: true,
            old_title_font: None,
            old_ui_font: None,
            split_divider_color: String::new(),
            shell: String::new(),
            shell_login: true,
            working_directory: "home".into(),
            split_inherit_cwd: true,
            tab_inherit_cwd: true,
            window_inherit_cwd: true,
            prompt: String::new(),
            right_prompt: String::new(),
            shell_integration: true,
            shell_cursor: true,
            mouse_reporting: true,
            clipboard_write: true,
            desktop_notifications: true,
            theme_follow_system: true,
            update_check: true,
            command_notify_after: 10,
            link_url: true,
            undo_timeout: 5.0,
            core: true,
            sidebar: true,
            sidebar_width: 30,
            sidebar_space_row: crate::sidebar::SPACE_ROW.into(),
            sidebar_agent_row: crate::sidebar::AGENT_ROW.into(),
            sidebar_tools: crate::tools::DEFAULT.into(),
            tab_bar: "always".into(),
            pane_header: "auto".into(),
            tab_bar_status: "zoom space awake time".into(),
            tab_bar_command: String::new(),
            tab_bar_command_interval: 5.0,
            worktree_dir: "~/.ring/worktrees".into(),
            branch_prefix: String::new(),
            panel_width: 34,
            pull_request_status: true,
            gitlab_hosts: Vec::new(),
            web_inspector: false,
            machines: Vec::new(),
            agent_toasts: true,
            notify_finished: true,
            move_follows_folder: true,
            notify_needs_you: true,
            agent_view: "auto".into(),
            interface: "app".into(),
            view_text_size: 120,
            chat_width: "full".into(),
            continue_after_limit: true,
            chat_idle_stop: 30,
            chat_snapshots: true,
            chat_diagrams: true,
            keep_awake: "off".into(),
            dictation_language: "system".into(),
            dictation_silence: 5,
            agent_approvals: "safe".into(),
            open_in: Vec::new(),
            worktree_teardown: "ask".into(),
            worktree_cleanup: "off".into(),
            worktree_cleanup_days: 14,
            agent_safe_commands: [
                "git status",
                "git diff",
                "git log",
                "git show",
                "ls",
                "pwd",
                "cat",
                "head",
                "tail",
                "wc",
                "rg",
                "grep",
                "cargo test",
                "cargo check",
                "cargo build",
                "cargo clippy",
                "cargo fmt --check",
                "npm test",
                "npm run test",
                "npm run lint",
                "npm run build",
                "pnpm test",
                "yarn test",
                "pytest",
                "python -m pytest",
                "go test",
                "go build",
                "go vet",
                "make test",
                "ruff check",
                "mypy",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
            agent_helpers_max: 4,
            usage_bar: true,
            usage_claude: true,
            usage_codex: true,
            usage_opencode: false,
            usage_agy: false,
            spending_history: true,
            usage_style: "bars".into(),
            usage_resets: true,
            usage_five_hour: true,
            usage_week: true,
            usage_order: "claude codex opencode agy".into(),
            sound_done: "Glass".into(),
            sound_blocked: "Ping".into(),
            window_save_state: "always".into(),
            confirm_close: true,
            quick_terminal_height: 0.4,
            scrollback_lines: 10_000,
            option_as_alt: false,
            copy_on_select: false,
            cursor_click_to_move: true,
            clear_to_scrollback: false,
            inline_images: true,
            scrollback_restore: false,
            mouse_hide_while_typing: false,
            mouse_scroll_multiplier: 1.0,
            word_separators: " \t'\"│`|:;,()[]{}<>$".into(),
            editor_autosave: "off".into(),
            editor_format_on_save: false,
            formatters: Default::default(),
            columns: 110,
            rows: 32,
        }
    }
}

impl Config {
    /// Ringmaster's own screens are drawn as interface, not as terminals.
    pub fn app_look(&self) -> bool {
        self.interface != "terminal"
    }

    /// How big the text of chats and screens is, against the interface's.
    pub fn view_zoom(&self) -> f64 {
        f64::from(self.view_text_size.clamp(70, 250)) / 100.0
    }

    /// Whether agents that can be a chat open as one.
    pub fn opens_chats(&self) -> bool {
        match self.agent_view.as_str() {
            "chat" => true,
            "terminal" => false,
            _ => self.app_look(),
        }
    }

    pub fn cursor_shape(&self) -> CursorShape {
        match self.cursor_style.as_str() {
            "bar" => CursorShape::Bar,
            "underline" => CursorShape::Underline,
            _ => CursorShape::Block,
        }
    }

    /// Folder for the first shell of a window.
    pub fn start_dir(&self) -> PathBuf {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        match self.working_directory.as_str() {
            "" | "home" => home,
            "inherit" => std::env::current_dir().unwrap_or(home),
            path => {
                let expanded = match path.strip_prefix("~/") {
                    Some(rest) => home.join(rest),
                    None => PathBuf::from(path),
                };
                if expanded.is_dir() { expanded } else { home }
            }
        }
    }
}

/// Colors as 0x00RRGGBB (softbuffer's pixel format).
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub background: u32,
    pub foreground: u32,
    pub cursor: u32,
    pub cursor_text: u32,
    pub selection_background: u32,
    pub selection_foreground: u32,
    pub split_divider: u32,
    /// The interface's accent (selection, switches, default buttons);
    /// None = the macOS accent color (System Settings > Appearance).
    pub accent: Option<u32>,
    pub palette: [u32; 16],
}

/// A theme file (or the `[colors]` table): every key optional.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeFile {
    background: Option<String>,
    foreground: Option<String>,
    cursor: Option<String>,
    cursor_text: Option<String>,
    selection_background: Option<String>,
    selection_foreground: Option<String>,
    split_divider: Option<String>,
    accent: Option<String>,
    palette: Option<Vec<String>>,
}

pub const BUILTIN_THEMES: &[&str] = &[
    "ringmaster",
    "ringmaster-light",
    "ember",
    "graphite",
    "gruvbox-dark",
    "gruvbox-light",
    "catppuccin-mocha",
    "catppuccin-latte",
    "tokyonight",
    "dracula",
    "nord",
    "rose-pine",
    "kanagawa",
    "everforest",
    "one-dark",
    "solarized-dark",
    "solarized-light",
];

impl Theme {
    /// Ringmaster: gold on warm black (the ring of the icon).
    pub fn ringmaster() -> Theme {
        Theme {
            background: 0x0d0c0a,
            foreground: 0xefe7d4,
            cursor: 0xf2c14e,
            cursor_text: 0x0d0c0a,
            selection_background: 0x4d3d12,
            selection_foreground: 0xfff8e6,
            split_divider: 0x2f2a1f,
            accent: Some(0xeab843),
            palette: [
                0x1c1a15, 0xe5584f, 0x9fc46b, 0xf2c14e, 0x7aa2d6, 0xc993d8, 0x6fc3b8, 0xd9d0bc,
                0x5e5749, 0xff6e64, 0xb8dc84, 0xffd772, 0x9cbcec, 0xdcaef0, 0x8fdccf, 0xffffff,
            ],
        }
    }

    pub fn builtin(name: &str) -> Option<Theme> {
        Some(match name {
            // "silk"/"silk-light": the names from when the app was Silk.
            "ringmaster" | "silk" => Theme::ringmaster(),
            "ringmaster-light" | "silk-light" => Theme {
                background: 0xfbf7ec,
                foreground: 0x1f1b12,
                cursor: 0xb07d0a,
                cursor_text: 0xfbf7ec,
                selection_background: 0xf1dea2,
                selection_foreground: 0x1f1b12,
                split_divider: 0xe5dcc5,
                accent: Some(0xb8860b),
                palette: [
                    0x1f1b12, 0xc0362c, 0x3f7d3a, 0x8a6400, 0x2f5f9a, 0x8e3f86, 0x2a7a78, 0xd8cfb9,
                    0x6b6352, 0xde4a3f, 0x4f9a48, 0xa87a00, 0x3e74b8, 0xa8509f, 0x359a96, 0x857b66,
                ],
            },
            "ember" => Theme {
                background: 0x17110d,
                foreground: 0xeadbc8,
                cursor: 0xff7a3d,
                cursor_text: 0x17110d,
                selection_background: 0x5a2f18,
                selection_foreground: 0xfff3e6,
                split_divider: 0x3b2c22,
                accent: None,
                palette: [
                    0x2a1f19, 0xe8553d, 0x9cb36b, 0xf0b35a, 0x7f9cb3, 0xc98aa8, 0x80b8a8, 0xd9c8b4,
                    0x6a564a, 0xff7058, 0xb5cf84, 0xffcb73, 0x9ab8cf, 0xe3a3c2, 0x9ad4c3, 0xfff3e6,
                ],
            },
            "graphite" => Theme {
                background: 0x16171a,
                foreground: 0xd7d9de,
                cursor: 0xe5383b,
                cursor_text: 0x16171a,
                selection_background: 0x3a3d44,
                selection_foreground: 0xffffff,
                split_divider: 0x30333a,
                accent: None,
                palette: [
                    0x23252a, 0xe5383b, 0x8fbf7f, 0xe2c08d, 0x86a6d1, 0xc49fd1, 0x7fc1c1, 0xc8cbd2,
                    0x545862, 0xff5c5f, 0xa8d898, 0xf0d4a8, 0xa5c2e8, 0xdab9e6, 0xa0dcdc, 0xffffff,
                ],
            },
            // Gruvbox Dark (iTerm2-Color-Schemes, as Ghostty ships it)
            "gruvbox-dark" => Theme {
                background: 0x282828,
                foreground: 0xebdbb2,
                cursor: 0xebdbb2,
                cursor_text: 0x282828,
                selection_background: 0x665c54,
                selection_foreground: 0xebdbb2,
                split_divider: 0x4b4841,
                accent: None,
                palette: [
                    0x282828, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0xa89984,
                    0x928374, 0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c, 0xebdbb2,
                ],
            },
            // Gruvbox Light (iTerm2-Color-Schemes, as Ghostty ships it)
            "gruvbox-light" => Theme {
                background: 0xfbf1c7,
                foreground: 0x3c3836,
                cursor: 0x3c3836,
                cursor_text: 0xfbf1c7,
                selection_background: 0x3c3836,
                selection_foreground: 0xfbf1c7,
                split_divider: 0xd9d0ad,
                accent: None,
                palette: [
                    0xfbf1c7, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0x7c6f64,
                    0x928374, 0x9d0006, 0x79740e, 0xb57614, 0x076678, 0x8f3f71, 0x427b58, 0x3c3836,
                ],
            },
            // Catppuccin Mocha (iTerm2-Color-Schemes, as Ghostty ships it)
            "catppuccin-mocha" => Theme {
                background: 0x1e1e2e,
                foreground: 0xcdd6f4,
                cursor: 0xf5e0dc,
                cursor_text: 0x1e1e2e,
                selection_background: 0xf5e0dc,
                selection_foreground: 0x1e1e2e,
                split_divider: 0x3e3f52,
                accent: None,
                palette: [
                    0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de,
                    0x585b70, 0xf7aec2, 0xc2ecbf, 0xfcd682, 0xaeccfc, 0xf398da, 0xb1eae1, 0xa6adc8,
                ],
            },
            // Catppuccin Latte (iTerm2-Color-Schemes, as Ghostty ships it)
            "catppuccin-latte" => Theme {
                background: 0xeff1f5,
                foreground: 0x4c4f69,
                cursor: 0xdc8a78,
                cursor_text: 0xeff1f5,
                selection_background: 0xdc8a78,
                selection_foreground: 0xeff1f5,
                split_divider: 0xd2d4dc,
                accent: None,
                palette: [
                    0xbcc0cc, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0x5c5f77,
                    0xacb0be, 0xe7103f, 0x46b02f, 0xe49931, 0x3878f6, 0xef95d7, 0x19a1a8, 0x6c6f85,
                ],
            },
            // TokyoNight (iTerm2-Color-Schemes, as Ghostty ships it)
            "tokyonight" => Theme {
                background: 0x1a1b26,
                foreground: 0xc0caf5,
                cursor: 0xc0caf5,
                cursor_text: 0x15161e,
                selection_background: 0x33467c,
                selection_foreground: 0xc0caf5,
                split_divider: 0x383a4b,
                accent: None,
                palette: [
                    0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
                    0x414868, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xc0caf5,
                ],
            },
            // Dracula (iTerm2-Color-Schemes, as Ghostty ships it)
            "dracula" => Theme {
                background: 0x282a36,
                foreground: 0xf8f8f2,
                cursor: 0xf8f8f2,
                cursor_text: 0x282a36,
                selection_background: 0x44475a,
                selection_foreground: 0xffffff,
                split_divider: 0x4d4f58,
                accent: None,
                palette: [
                    0x21222c, 0xff5555, 0x50fa7b, 0xf1fa8c, 0xbd93f9, 0xff79c6, 0x8be9fd, 0xf8f8f2,
                    0x6272a4, 0xff6e6e, 0x69ff94, 0xffffa5, 0xd6acff, 0xff92df, 0xa4ffff, 0xffffff,
                ],
            },
            // Nord (iTerm2-Color-Schemes, as Ghostty ships it)
            "nord" => Theme {
                background: 0x2e3440,
                foreground: 0xd8dee9,
                cursor: 0xeceff4,
                cursor_text: 0x282828,
                selection_background: 0xeceff4,
                selection_foreground: 0x4c566a,
                split_divider: 0x4d535e,
                accent: None,
                palette: [
                    0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0,
                    0x596377, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xeceff4,
                ],
            },
            // Rose Pine (iTerm2-Color-Schemes, as Ghostty ships it)
            "rose-pine" => Theme {
                background: 0x191724,
                foreground: 0xe0def4,
                cursor: 0xe0def4,
                cursor_text: 0x191724,
                selection_background: 0x403d52,
                selection_foreground: 0xe0def4,
                split_divider: 0x3d3b49,
                accent: None,
                palette: [
                    0x26233a, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
                    0x6e6a86, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
                ],
            },
            // Kanagawa Wave (iTerm2-Color-Schemes, as Ghostty ships it)
            "kanagawa" => Theme {
                background: 0x1f1f28,
                foreground: 0xdcd7ba,
                cursor: 0xdcd7ba,
                cursor_text: 0x1f1f28,
                selection_background: 0xdcd7ba,
                selection_foreground: 0x1f1f28,
                split_divider: 0x414042,
                accent: None,
                palette: [
                    0x090618, 0xc34043, 0x76946a, 0xc0a36e, 0x7e9cd8, 0x957fb8, 0x6a9589, 0xc8c093,
                    0x727169, 0xe82424, 0x98bb6c, 0xe6c384, 0x7fb4ca, 0x938aa9, 0x7aa89f, 0xdcd7ba,
                ],
            },
            // Everforest Dark Hard (iTerm2-Color-Schemes, as Ghostty ships it)
            "everforest" => Theme {
                background: 0x1e2326,
                foreground: 0xd3c6aa,
                cursor: 0xe69875,
                cursor_text: 0x4c3743,
                selection_background: 0x4c3743,
                selection_foreground: 0xd3c6aa,
                split_divider: 0x3f403e,
                accent: None,
                palette: [
                    0x7a8478, 0xe67e80, 0xa7c080, 0xdbbc7f, 0x7fbbb3, 0xd699b6, 0x83c092, 0xf2efdf,
                    0xa6b0a0, 0xf85552, 0x8da101, 0xdfa000, 0x3a94c5, 0xdf69ba, 0x35a77c, 0xfffbef,
                ],
            },
            // Atom One Dark (iTerm2-Color-Schemes, as Ghostty ships it)
            "one-dark" => Theme {
                background: 0x21252b,
                foreground: 0xabb2bf,
                cursor: 0xabb2bf,
                cursor_text: 0x21252b,
                selection_background: 0x323844,
                selection_foreground: 0xabb2bf,
                split_divider: 0x3a3e46,
                accent: None,
                palette: [
                    0x21252b, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xabb2bf,
                    0x767676, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xabb2bf,
                ],
            },
            // iTerm2 Solarized Dark (iTerm2-Color-Schemes, as Ghostty ships it)
            "solarized-dark" => Theme {
                background: 0x002b36,
                foreground: 0x839496,
                cursor: 0x839496,
                cursor_text: 0x073642,
                selection_background: 0x073642,
                selection_foreground: 0x93a1a1,
                split_divider: 0x183e47,
                accent: None,
                palette: [
                    0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5,
                    0x335e69, 0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3,
                ],
            },
            // iTerm2 Solarized Light (iTerm2-Color-Schemes, as Ghostty ships it)
            "solarized-light" => Theme {
                background: 0xfdf6e3,
                foreground: 0x657b83,
                cursor: 0x657b83,
                cursor_text: 0xeee8d5,
                selection_background: 0xeee8d5,
                selection_foreground: 0x586e75,
                split_divider: 0xe2e0d2,
                accent: None,
                palette: [
                    0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xbbb5a2,
                    0x002b36, 0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3,
                ],
            },
            _ => return None,
        })
    }

    /// Applies the keys present in `file` on top of `self`.
    fn apply(mut self, file: &ThemeFile) -> Result<Theme, String> {
        let set = |slot: &mut u32, v: &Option<String>| -> Result<(), String> {
            if let Some(v) = v {
                *slot = parse_hex(v)?;
            }
            Ok(())
        };
        set(&mut self.background, &file.background)?;
        set(&mut self.foreground, &file.foreground)?;
        set(&mut self.cursor, &file.cursor)?;
        set(&mut self.cursor_text, &file.cursor_text)?;
        set(&mut self.selection_background, &file.selection_background)?;
        set(&mut self.selection_foreground, &file.selection_foreground)?;
        set(&mut self.split_divider, &file.split_divider)?;
        if let Some(v) = &file.accent {
            self.accent = Some(parse_hex(v)?);
        }
        if let Some(p) = &file.palette {
            if p.len() != 16 {
                return Err(format!("palette needs 16 colors, got {}", p.len()));
            }
            for (slot, v) in self.palette.iter_mut().zip(p) {
                *slot = parse_hex(v)?;
            }
        }
        Ok(self)
    }

    /// xterm 256-color table: 16 theme colors, 6x6x6 cube, 24 grays.
    pub fn indexed(&self, i: u8) -> u32 {
        match i {
            0..=15 => self.palette[i as usize],
            16..=231 => {
                let i = i - 16;
                let level = |v: u8| if v == 0 { 0 } else { 55 + v as u32 * 40 };
                (level(i / 36) << 16) | (level((i / 6) % 6) << 8) | level(i % 6)
            }
            _ => {
                let g = 8 + (i as u32 - 232) * 10;
                (g << 16) | (g << 8) | g
            }
        }
    }
}

fn parse_hex(s: &str) -> Result<u32, String> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return Err(format!("bad color `{s}` (want #rrggbb)"));
    }
    u32::from_str_radix(hex, 16).map_err(|_| format!("bad color `{s}` (want #rrggbb)"))
}

/// What `keep_awake` may be.
pub const KEEP_AWAKE: [&str; 3] = ["off", "agents", "on"];

/// `~/.config/ringmaster`, or `$RING_CONFIG_DIR` if set (handy for testing a
/// config without touching the real one).
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("RING_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/"))
        .join(".config")
        .join("ringmaster")
}

/// Loads a theme by name: built-in or `<dir>/themes/<name>.toml` (user
/// files win, so a user can shadow a built-in theme).
pub fn load_theme(dir: &Path, name: &str) -> Result<Theme, String> {
    let path = dir.join("themes").join(format!("{name}.toml"));
    if let Ok(text) = fs::read_to_string(&path) {
        return theme_from(&text).map_err(|e| format!("{}: {e}", path.display()));
    }
    Theme::builtin(name).ok_or_else(|| format!("unknown theme `{name}` (try `ring +list-themes`)"))
}

/// The theme a file's `text` describes. Colors it leaves out are those of
/// "ringmaster"; the accent is the computer's own then.
pub fn theme_from(text: &str) -> Result<Theme, String> {
    let file: ThemeFile = toml::from_str(text).map_err(|e| e.to_string())?;
    let base = Theme {
        accent: None,
        ..Theme::ringmaster()
    };
    base.apply(&file)
}

/// Built-in themes that come as a light and a dark version.
const THEME_PAIRS: &[(&str, &str)] = &[
    ("ringmaster-light", "ringmaster"),
    ("gruvbox-light", "gruvbox-dark"),
    ("catppuccin-latte", "catppuccin-mocha"),
    ("solarized-light", "solarized-dark"),
];

/// The (light, dark) pair a theme name belongs to.
fn theme_pair(name: &str) -> Option<(&'static str, &'static str)> {
    THEME_PAIRS
        .iter()
        .copied()
        .find(|(l, d)| *l == name || *d == name)
}

/// A built-in theme that comes as a light and a dark version.
pub fn has_two_sides(name: &str) -> bool {
    theme_pair(name).is_some()
}

/// The theme to use from a `theme` setting: a name, or Ghostty's
/// `light:<name>,dark:<name>` that follows the macOS appearance (`dark`).
/// A side left out falls back to the other. With `follow`
/// (`theme_follow_system`), a theme that has a light and a dark version
/// (ringmaster, gruvbox, catppuccin, solarized) takes the one that
/// matches the appearance.
pub fn theme_for(spec: &str, dark: bool, follow: bool) -> String {
    let (mut light, mut dark_name) = (None, None);
    for part in spec.split(',') {
        match part.trim().split_once(':') {
            Some(("light", n)) => light = Some(n.trim()),
            Some(("dark", n)) => dark_name = Some(n.trim()),
            _ => {}
        }
    }
    match (light, dark_name) {
        (None, None) => match theme_pair(spec.trim()).filter(|_| follow) {
            Some((l, d)) => (if dark { d } else { l }).to_string(),
            None => spec.trim().to_string(),
        },
        (l, d) => {
            let pick = if dark { d.or(l) } else { l.or(d) };
            pick.unwrap_or_default().to_string()
        }
    }
}

/// Picking theme `name` by hand while `theme_follow_system` is on: true
/// when following would show its other half right now (ringmaster-light
/// picked in Dark Mode), so following has to stop for the pick to show.
pub fn pick_stops_following(name: &str, follow: bool, dark: bool) -> bool {
    follow && theme_pair(name.trim()).is_some() && theme_for(name, dark, true) != name.trim()
}

/// A `theme` setting that follows the macOS appearance.
pub fn theme_follows_system(spec: &str, follow: bool) -> bool {
    spec.contains("light:")
        || spec.contains("dark:")
        || (follow && theme_pair(spec.trim()).is_some())
}

/// Built-in themes plus the user's theme files.
pub fn list_themes(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = BUILTIN_THEMES.iter().map(|s| s.to_string()).collect();
    if let Ok(entries) = fs::read_dir(dir.join("themes")) {
        let mut user: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.strip_suffix(".toml").map(str::to_string)
            })
            .filter(|n| !names.contains(n))
            .collect();
        user.sort();
        names.extend(user);
    }
    names
}

/// Errors in a theme file's text (unknown keys, bad colors), as Ringmaster
/// would report them when loading it.
#[cfg(test)]
pub fn check_theme_file(text: &str) -> Result<Theme, String> {
    let file: ThemeFile = toml::from_str(text).map_err(|e| e.to_string())?;
    Theme::ringmaster().apply(&file)
}

/// Theme `name` with the config's `[colors]` and `split_divider_color`
/// applied on top. Falls back to "ringmaster" (with a message) on errors.
pub fn theme_with_overrides(dir: &Path, config: &Config, name: &str) -> Theme {
    let mut theme = load_theme(dir, name).unwrap_or_else(|e| {
        eprintln!("ring: theme: {e}");
        Theme::ringmaster()
    });
    if let Some(colors) = &config.colors {
        match theme.clone().apply(colors) {
            Ok(t) => theme = t,
            Err(e) => eprintln!("ring: [colors]: {e}"),
        }
    }
    if !config.split_divider_color.is_empty() {
        match parse_hex(&config.split_divider_color) {
            Ok(c) => theme.split_divider = c,
            Err(e) => eprintln!("ring: split_divider_color: {e}"),
        }
    }
    theme
}

/// Everything the user layer defines, loaded together.
pub struct UserLayer {
    pub config: Config,
    pub theme: Theme,
    pub keybinds: Keybinds,
}

impl UserLayer {
    pub fn load() -> UserLayer {
        Self::load_from(&config_dir())
    }

    /// Loads all files. Problems are printed and the default is used for
    /// that part only.
    pub fn load_from(dir: &Path) -> UserLayer {
        let config = match fs::read_to_string(dir.join("config.toml")) {
            Ok(text) => toml::from_str::<Config>(&text).unwrap_or_else(|e| {
                eprintln!("ring: config.toml: {e}");
                Config::default()
            }),
            Err(_) => Config::default(),
        };

        let follow = config.theme_follow_system;
        let dark = theme_follows_system(&config.theme, follow) && crate::os::system_dark();
        let theme = theme_with_overrides(dir, &config, &theme_for(&config.theme, dark, follow));

        let mut keybinds = Keybinds::with_defaults();
        if let Ok(text) = fs::read_to_string(dir.join("keybinds")) {
            for err in keybinds.apply(&text) {
                eprintln!("ring: keybinds {err}");
            }
        }
        // Quick commands' hotkeys, over the user's own keybinds.
        match crate::quickcmd::load_from(&dir.join("commands.toml")) {
            Ok(commands) => {
                for err in keybinds.apply(&crate::quickcmd::keybind_lines(&commands)) {
                    eprintln!("ring: commands.toml hotkey {err}");
                }
            }
            Err(e) => eprintln!("ring: {e}"),
        }

        UserLayer {
            config,
            theme,
            keybinds,
        }
    }
}

/// Writes a file of the person's settings in one step. A link (dotfiles)
/// stays one: what it points to is replaced.
pub fn replace(path: &Path, text: &str) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    let path = &fs::canonicalize(path).unwrap_or(path.to_path_buf());
    let mut tmp = path.clone().into_os_string();
    tmp.push(".tmp");
    fs::write(&tmp, text).map_err(failed)?;
    if let Ok(old) = fs::metadata(path) {
        let _ = fs::set_permissions(&tmp, old.permissions());
    }
    fs::rename(&tmp, path).map_err(failed)
}

/// Creates `~/.config/ringmaster/` with commented starter files, without
/// overwriting anything that already exists.
pub fn ensure_starter_files() -> std::io::Result<PathBuf> {
    let dir = config_dir();
    fs::create_dir_all(dir.join("themes"))?;
    let starters = [
        (dir.join("config.toml"), DEFAULT_CONFIG),
        (dir.join("keybinds"), DEFAULT_KEYBINDS),
        (dir.join("themes").join("example.toml.txt"), THEME_EXAMPLE),
    ];
    for (path, content) in starters {
        if !path.exists() {
            fs::write(path, content)?;
        }
    }
    Ok(dir.join("config.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_setting_decides_the_interface() {
        let mut c = Config::default();
        assert!(c.app_look() && c.opens_chats());
        c.interface = "terminal".into();
        assert!(!c.app_look() && !c.opens_chats());
        // Unless agents have a setting of their own.
        c.agent_view = "chat".into();
        assert!(!c.app_look() && c.opens_chats());
    }

    #[test]
    fn a_theme_file_without_an_accent_follows_the_computer() {
        let theme = theme_from("background = \"#101010\"").unwrap();
        assert_eq!((theme.background, theme.accent), (0x101010, None));
        assert_eq!(theme.foreground, Theme::ringmaster().foreground);
        let own = theme_from("accent = \"#0a84ff\"").unwrap();
        assert_eq!(own.accent, Some(0x0a84ff));
    }

    #[test]
    fn a_theme_can_follow_the_system_appearance() {
        assert_eq!(theme_for("nord", true, true), "nord");
        let spec = "light:ringmaster-light, dark:ringmaster";
        assert!(theme_follows_system(spec, false) && !theme_follows_system("nord", true));
        assert_eq!(theme_for(spec, false, false), "ringmaster-light");
        assert_eq!(theme_for(spec, true, false), "ringmaster");
        assert_eq!(theme_for("dark:dracula", false, true), "dracula");
        // A theme with a light and a dark version follows on its own...
        assert!(theme_follows_system("ringmaster", true));
        assert_eq!(theme_for("ringmaster", false, true), "ringmaster-light");
        assert_eq!(
            theme_for("catppuccin-latte", true, true),
            "catppuccin-mocha"
        );
        assert_eq!(theme_for("gruvbox-dark", true, true), "gruvbox-dark");
        // ...unless theme_follow_system is off.
        assert!(!theme_follows_system("ringmaster", false));
        assert_eq!(theme_for("ringmaster", false, false), "ringmaster");
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ring-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("themes")).unwrap();
        dir
    }

    #[test]
    fn old_font_options_still_load() {
        // Settings wrote these in 1.2.0 betas; the file must still parse.
        let old: Config =
            toml::from_str("title_font = \"Cinzel\"\nui_font = \"terminal\"\nfont_size = 15\n")
                .unwrap();
        assert_eq!(old.font_size, 15.0);
        assert!(!DEFAULT_CONFIG.contains("title_font") && !DEFAULT_CONFIG.contains("ui_font"));
    }

    #[test]
    fn default_config_file_matches_defaults() {
        let parsed: Config = toml::from_str(DEFAULT_CONFIG).unwrap();
        let d = Config::default();
        assert_eq!(parsed.font_family, d.font_family);
        assert_eq!(parsed.font_size, d.font_size);
        assert_eq!(parsed.columns, d.columns);
        assert_eq!(parsed.theme, d.theme);
        assert_eq!(parsed.word_separators, d.word_separators);
        assert_eq!(parsed.unfocused_split_opacity, d.unfocused_split_opacity);
        assert_eq!(parsed.shell_login, d.shell_login);
        assert_eq!(parsed.shell_integration, d.shell_integration);
        assert_eq!(parsed.mouse_reporting, d.mouse_reporting);
        assert_eq!(parsed.tab_inherit_cwd, d.tab_inherit_cwd);
        assert_eq!(parsed.link_url, d.link_url);
        assert_eq!(parsed.editor_autosave, d.editor_autosave);
        assert_eq!(parsed.editor_format_on_save, d.editor_format_on_save);
        assert_eq!(parsed.formatters, d.formatters);
    }

    #[test]
    fn a_picked_theme_stops_following_only_when_it_would_be_hidden() {
        // The bug: ringmaster-light picked in Dark Mode stayed dark.
        assert!(pick_stops_following("ringmaster-light", true, true));
        assert!(pick_stops_following("gruvbox-dark", true, false));
        // The half that already shows: following goes on.
        assert!(!pick_stops_following("ringmaster-light", true, false));
        assert!(!pick_stops_following("ringmaster", true, true));
        // Not following, or a theme without a pair: nothing to stop.
        assert!(!pick_stops_following("ringmaster-light", false, true));
        assert!(!pick_stops_following("dracula", true, false));
    }

    #[test]
    fn theme_example_parses() {
        let file: ThemeFile = toml::from_str(THEME_EXAMPLE).unwrap();
        assert_eq!(
            Theme::ringmaster().apply(&file).unwrap(),
            Theme::ringmaster()
        );
    }

    #[test]
    fn builtin_themes_exist() {
        for name in BUILTIN_THEMES {
            assert!(Theme::builtin(name).is_some(), "{name}");
        }
    }

    #[test]
    fn color_cube() {
        let t = Theme::ringmaster();
        assert_eq!(t.indexed(16), 0x000000);
        assert_eq!(t.indexed(231), 0xffffff);
        assert_eq!(t.indexed(232), 0x080808);
    }

    #[test]
    fn partial_config() {
        let c: Config = toml::from_str("font_size = 18").unwrap();
        assert_eq!(c.font_size, 18.0);
        assert_eq!(c.theme, "ringmaster");
        // An accent from a theme file; the built-in gold one.
        let t = Theme::ringmaster()
            .apply(&toml::from_str::<ThemeFile>("accent = \"#0a84ff\"").unwrap())
            .unwrap();
        assert_eq!(t.accent, Some(0x0a84ff));
        assert_eq!(Theme::ringmaster().accent, Some(0xeab843));
        assert_eq!(
            Theme::builtin("nord").unwrap().accent,
            None,
            "nord follows the system"
        );
        // Old names (from when the app was Silk) still load.
        assert!(Theme::builtin("silk").is_some() && Theme::builtin("silk-light").is_some());
    }

    #[test]
    fn user_theme_colors_override_and_list() {
        let dir = temp_dir("themes");
        fs::write(dir.join("themes/mine.toml"), "background = \"#000000\"").unwrap();
        fs::write(
            dir.join("config.toml"),
            "theme = \"mine\"\nsplit_divider_color = \"#010203\"\n[colors]\ncursor = \"#00ff00\"\n",
        )
        .unwrap();
        let user = UserLayer::load_from(&dir);
        assert_eq!(user.theme.background, 0x000000);
        assert_eq!(user.theme.cursor, 0x00ff00);
        assert_eq!(user.theme.split_divider, 0x010203);
        assert_eq!(user.theme.foreground, Theme::ringmaster().foreground);
        assert!(list_themes(&dir).contains(&"mine".to_string()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn broken_config_falls_back() {
        let dir = temp_dir("broken");
        fs::write(dir.join("config.toml"), "font_size = \"big\"").unwrap();
        fs::write(dir.join("keybinds"), "keybind = super+k=unbind").unwrap();
        let user = UserLayer::load_from(&dir);
        assert_eq!(user.config.font_size, 14.0);
        // The default theme (its light or dark half, as the system is).
        let empty = temp_dir("broken-empty");
        assert_eq!(user.theme, UserLayer::load_from(&empty).theme);
        let _ = fs::remove_dir_all(&empty);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_theme_is_an_error() {
        assert!(load_theme(Path::new("/nonexistent"), "nope").is_err());
    }
}
