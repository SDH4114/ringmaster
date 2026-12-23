//! Everything the user layer (keybinds, later mods) can ask the core to do.
//! Names and parameters follow Ghostty's action names.

use super::layout::Direction;

/// Target of `goto_split`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SplitTarget {
    Previous,
    Next,
    Dir(Direction),
}

/// Target of `goto_tab` / `next_tab` / `previous_tab` / `last_tab`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TabTarget {
    /// 0-based.
    Index(usize),
    Last,
    /// Relative to the current tab, wrapping around.
    Offset(isize),
}

/// Which tabs `close_tab` closes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CloseTabMode {
    This,
    Other,
    Right,
}

/// What `write_*_file` writes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WriteWhat {
    Screen,
    Scrollback,
    Selection,
}

/// What `write_*_file` does with the file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WriteMode {
    /// Copy the file path to the clipboard.
    Copy,
    /// Paste the file path into the terminal.
    Paste,
    /// Open the file in the default text editor.
    Open,
}

/// Direction of `adjust_selection`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Adjust {
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    BeginningOfLine,
    EndOfLine,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    CopyToClipboard,
    PasteFromClipboard,
    /// Paste the last mouse selection (Ringmaster's own selection clipboard).
    PasteFromSelection,
    SelectAll,
    IncreaseFontSize(f32),
    DecreaseFontSize(f32),
    ResetFontSize,
    SetFontSize(f32),
    ClearScreen,
    Reset,
    ScrollToTop,
    ScrollToBottom,
    ScrollPageUp,
    ScrollPageDown,
    ScrollPageLines(i32),
    NewWindow,
    CloseSurface,
    CloseWindow,
    Quit,
    OpenConfig,
    /// Opens agents.toml: how agents are started.
    OpenAgents,
    /// Takes over the settings of another terminal (asks first).
    ImportSettings(crate::importer::Source),
    ReloadConfig,
    ToggleFullscreen,
    NewSplit(Direction),
    GotoSplit(SplitTarget),
    /// Move a divider: direction and logical pixels.
    ResizeSplit(Direction, u16),
    EqualizeSplits,
    ToggleSplitZoom,
    /// Float the focused pane over its tab, or put it back among the tiles.
    ToggleFloatingPane,
    NewTab,
    GotoTab(TabTarget),
    /// Move the current tab by this many places.
    MoveTab(isize),
    CloseTab(CloseTabMode),
    CloseAllWindows,
    /// Focus the next (+1) or previous (-1) window.
    GotoWindow(isize),
    ToggleTabOverview,
    MoveTabToNewWindow,
    ToggleMaximize,
    ToggleWindowFloatOnTop,
    ToggleWindowDecorations,
    ResetWindowSize,
    ToggleVisibility,
    ToggleReadonly,
    ToggleSecureInput,
    ToggleMouseReporting,
    /// Ask for a title: the pane's (surface) or the tab/window's.
    PromptTitle {
        window: bool,
    },
    /// Set a title; empty = back to the automatic one.
    SetTitle {
        window: bool,
        title: String,
    },
    CopyTitleToClipboard,
    CopyUrlToClipboard,
    /// Jump this many prompts up (negative) or down.
    JumpToPrompt(i32),
    ScrollToSelection,
    /// Scroll by a fraction of a page (negative = up).
    ScrollPageFractional(f32),
    /// Scroll so this row of history (0 = oldest) is at the top.
    ScrollToRow(usize),
    WriteFile(WriteWhat, WriteMode),
    AdjustSelection(Adjust),
    StartSearch,
    /// Search for this text (empty ends the search).
    Search(String),
    /// Next (true) or previous (false) match.
    NavigateSearch(bool),
    EndSearch,
    SearchSelection,
    /// Bring back the last closed split/tab/window (within `undo_timeout`).
    Undo,
    /// Close again what Undo brought back.
    Redo,
    ToggleCommandPalette,
    /// Terminal inspector: Some(true) show, Some(false) hide, None toggle.
    Inspector(Option<bool>),
    ActivateKeyTable(String),
    /// Active until the first binding from it runs.
    ActivateKeyTableOnce(String),
    DeactivateKeyTable,
    DeactivateAllKeyTables,
    /// Send the keys of the sequence so far to the program and stop it.
    EndKeySequence,
    /// Switch between `background_opacity` and fully opaque.
    ToggleBackgroundOpacity,
    /// Show or hide the sidebar (spaces, agents, background terminals).
    ToggleSidebar,
    /// Just the terminal, like Ghostty: no sidebar, tab row, usage bar,
    /// pane headers or lists (again: everything back).
    ToggleTerminalMode,
    /// Jump to any agent or terminal, in any window (Herdr's Go To).
    GotoPicker,
    /// A new space (its own tabs) in this window, after the current one.
    NewSpace,
    /// Every keyboard shortcut in a searchable list (Enter runs one).
    KeybindHelp,
    /// The settings screen, or one section of it: `settings`,
    /// `settings:shortcuts`.
    Settings(String),
    /// A git worktree of a branch as a new space (asks the branch).
    NewWorktree,
    RetryWorkspaceSetup,
    ProjectSearch(bool),
    GitReview(crate::gitreview::Review),
    GitCommit,
    /// An agent tab that finishes a paused merge/rebase/cherry-pick:
    /// `resolve_conflicts[:agent]` (no agent: pick one).
    ResolveConflicts(Option<String>),
    /// The commit message prompt, filled in by an agent from the staged diff.
    DraftCommit,
    /// `review_changes[:options]`: the diff with comments (`ring review`).
    ReviewChanges(String),
    /// The conflicts of a stopped merge or rebase (`ring conflicts`).
    ReviewConflicts,
    /// `pull_request[:number]`: the branch's pull request (`ring pr`).
    PullRequest(String),
    /// A new worktree for something there is already: `workspace_from`
    /// lists the choices, `:issue/12`, `:pull/3`, `:branch/feat/x`, a
    /// number or an address names one. An agent after it (`:issue/12
    /// claude`, or `none`) makes the worktree at once, without the window.
    WorkspaceFrom(String),
    /// Mutes or unmutes agent notifications for the current space.
    ToggleSpaceMute,
    /// Keeps the current space first in the sidebar, or not any more.
    ToggleSpacePin,
    /// Puts the space to sleep (its programs end, its tabs are kept), or
    /// wakes it.
    ToggleSpaceSleep,
    /// The current space with its tabs to another window (`ns_id`), or a
    /// new one (None): `move_space_to_new_window`.
    MoveSpaceToWindow(Option<usize>),
    /// A picker of windows for the current space: `move_space_to_window`.
    MoveSpacePicker,
    /// The agent in a pane (else the focused one) continues in a new
    /// worktree forked from this checkout: `fork_agent`.
    ForkAgent(Option<u64>),
    /// Another agent takes over a pane's agent work in the same folder:
    /// `hand_off[:agent]` (no agent: pick one).
    HandOff(Option<u64>, Option<String>),
    /// A chat at its usage limit goes on with this agent or profile. Only
    /// from the menu a person opened: it has no name to call it by.
    GoOnWith(u64, String),
    /// The selection or the last command's output to an agent, unsent:
    /// `send_to_agent` (pick one), `:t5` (a terminal), `:claude` (a new
    /// one). `.1`: the text the menu was opened for; a program in a pane
    /// brings its own with `offer_to_agent:<name>\n<text>`.
    SendToAgent(Option<String>, Option<Box<crate::chat::said::Piece>>),
    /// The focused pane's last command output to the clipboard (needs
    /// shell integration marks): `copy_last_output`.
    CopyLastOutput,
    /// A picker of spaces (every window) for the focused tab, or for one
    /// pane of it: `move_to_space`.
    MoveToSpace(Option<u64>),
    /// The focused tab (or one pane) to space `.2` of the window whose
    /// `ns_id` is `.1` (the picker's rows; not typed by users).
    MoveTo(Option<u64>, usize, u64),
    /// The focused tab (or one pane) into a new space named after its
    /// folder: `move_to_new_space`.
    MoveToNewSpace(Option<u64>),
    GitSync(crate::gitreview::Sync),
    AgentFeed(crate::activity::View),
    FindRepositories,
    WorkspaceNote,
    WorkspaceStatus,
    SetWorkspaceStatus(u64, String),
    JumpSpace,
    ArchiveSpace,
    ArchivedSpaces,
    RestoreArchive(String),
    /// Pick one of the repo's worktrees to open as a space.
    OpenWorktree,
    /// Delete the current space's worktree checkout, after saying what goes
    /// with it.
    DeleteWorktree,
    /// `ring worktrees` in a tab: which checkouts can go (`clean_worktrees`).
    CleanWorktrees,
    /// The same with what the automatic cleanup asked about (`:picked`) or
    /// removed (`:removed`).
    CleanWorktreesAt(String),
    /// The space of a folder, or a new one: `open_folder:/path`.
    OpenFolder(String),
    /// A folder was removed: its spaces close (`folder_gone:/path`).
    FolderGone(String),
    /// Close every tab of the current space.
    CloseSpace,
    /// Show or hide a right-hand panel: `toggle_panel:changes|files`.
    TogglePanel(String),
    /// Pick or type an SSH machine to add (and open a space on it).
    AddMachine,
    /// End a core terminal's program and remove it: `stop_terminal:t5`.
    StopTerminal(String),
    /// Show a core terminal over the tab (peek): `peek_terminal:t5`.
    PeekTerminal(String),
    /// A core terminal as a tab in the current space (`ring agent start`).
    OpenTerminal(String),
    /// Show a core terminal where it is open, else as a tab in the space of
    /// its folder: `goto_terminal:t5`.
    GotoTerminal(String),
    /// What the terminals use (`ring top`): `resources`; their servers:
    /// `resources:ports`.
    Resources(bool),
    /// Agents that get a prompt at a time (`ring schedules`).
    Schedules,
    /// The same at the form of a new one.
    NewSchedule,
    /// What agents used, day by day (`ring spending`): `spending`.
    Spending,
    /// MCP servers, skills and plugins (`ring extensions`): `extensions`,
    /// at one of them: `extensions:skills`.
    Extensions(crate::extensions::view::Tab),
    /// Agents that other agents started (`ring helpers`): `helpers`, at one
    /// of them: `helpers:t5`.
    Helpers(Option<String>),
    /// Open the space's folder in another app: `open_in:Zed`; without a
    /// name a menu of them, and of the space's pages on the web.
    OpenIn(String),
    /// Open a web address in the browser.
    OpenLink(String),
    /// Open a local server in the browser: `open_port:5173`.
    OpenPort(u16),
    /// Speak instead of typing, into the focused chat or terminal; again to
    /// stop.
    ToggleDictation,
    /// The setting `dictation_language`: `dictation_language:ru-RU`; without
    /// a code a menu.
    DictationLanguage(String),
    /// A browser pane: `open_browser` or `open_browser:localhost:5173`.
    OpenBrowser(String),
    /// When the computer may not fall asleep (the setting `keep_awake`):
    /// `keep_awake:off|agents|on`.
    KeepAwake(String),
    /// Stop every background terminal (asks first).
    StopBackground,
    /// A new tab that starts a program in its shell: `start_agent:claude`.
    StartAgent(String),
    /// A new tab with a chat drawn by Ringmaster (`ring chat`):
    /// `start_chat:claude`, with options as `start_chat:claude --resume ID`.
    StartChat(String),
    /// Like `start_agent`, but always the agent's own interface in a
    /// terminal, whatever `agent_view` says: `agent_terminal:claude`.
    AgentTerminal(String),
    /// The focused agent as a chat instead of its terminal, or back, with
    /// the same session.
    ToggleChat,
    /// Saved sessions of the agents in this folder, to continue one.
    ChatHistory,
    /// A new tab with Ringmaster's editor (`ring edit`) on a file:
    /// `edit_file:src/main.rs` (relative to the focused terminal's
    /// folder); `edit_file` alone opens its file finder.
    EditFile(String),
    /// Puts every Settings option back to its default (asks first; quick
    /// commands, machines, keybinds and spaces stay).
    ResetSettings,
    /// Run a quick command (`~/.config/ringmaster/commands.toml`):
    /// `run_command:Tests`.
    RunCommand(String),
    /// The Quick Command window: a new one, or editing / deleting one.
    NewCommand,
    EditCommand(String),
    DeleteCommand(String),
    /// A new tab with an agent from a template
    /// (`~/.config/ringmaster/templates/<name>.md`): its command, then its
    /// role as the first message once it's ready (`start_template:reviewer`).
    StartTemplate(String),
    /// Show or open a space preset (`~/.config/ringmaster/spaces/<name>.toml`).
    OpenSpace(String),
    /// Stop the core and start the current version (asks first: its
    /// terminals end).
    RestartCore,
    /// Link `~/.local/bin/ring` to this Ringmaster's binary (for other terminals).
    InstallCli,
    /// The New Space window: folder, agent, panes; or an empty space.
    NewSpaceDialog,
    /// The "+" menu (terminal, agents, spaces, worktrees).
    NewMenu,
    /// The welcome sheet (shown on first launch).
    ShowWelcome,
    /// What this version brought (shown once after an update).
    ShowWhatsNew,
    /// The spaces menu (the sidebar's SPACES "+"): make a space, open or
    /// delete a saved one.
    SpaceMenu,
    /// Connect an agent to Ringmaster (`ring integration install`; asks first):
    /// `connect_agent:claude`.
    ConnectAgent(String),
    /// Save the current space (folder, tabs, splits, programs) as a preset.
    SaveSpacePreset,
    /// Turn a preset's `open_on_launch` on/off: `toggle_preset_launch:<name>`.
    TogglePresetLaunch(String),
    /// Delete a preset's file: `delete_space_preset:<name>`.
    DeleteSpacePreset(String),
    /// Forget an SSH machine (`remove_machine:<target>`).
    RemoveMachine(String),
    /// Show another space of this window (`goto_space:3`, next, previous).
    GotoSpace(TabTarget),
    /// Move the current space up or down in the sidebar.
    MoveSpace(isize),
    /// Focus the next (1) or previous (-1) agent that reports status, in
    /// sidebar order (most urgent first), in any window.
    GotoAgent(isize),
    /// Swap the focused pane with its neighbor (focus follows it).
    SwapSplit(Direction),
    /// Vi-style cursor over the screen and scrollback to select and copy.
    CopyMode,
    /// Run a plugin action (`plugin:<plugin id>.<action id>`).
    Plugin(String),
    /// Open a plugin pane (`plugin_pane:<plugin id>.<pane id>`).
    PluginPane(String),
    /// Give the current space (this window's tabs) a name; empty = back to
    /// its folder name.
    RenameSpace,
    /// Dropdown terminal from the top of the screen.
    ToggleQuickTerminal,
    /// Raw bytes for the PTY (`text:`, `csi:`, `esc:`).
    Text(Vec<u8>),
    /// Consume the key and do nothing.
    Ignore,
    /// A row of a right-click menu drawn by Ringmaster (Linux: no native
    /// menus), by its menu item id. Never parsed from config.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    MenuItem(String),
    /// Remove an existing binding (only meaningful while parsing).
    Unbind,
    /// Window appearance (title bar, traffic lights, native menus and
    /// sheets) for this session: `config`/`system` follow macOS, or
    /// `light`/`dark`. The config file is untouched.
    SetWindowTheme(Option<WindowTheme>),
    /// Asks GitHub for a newer release of Ringmaster.
    CheckForUpdates,
    /// Downloads the newer release, puts it in place of Ringmaster.app
    /// and restarts.
    InstallUpdate,
    /// Crash on purpose (`main`, `io`, `render`), to test crash handling.
    /// Ringmaster draws and reads terminals on the main thread, so all three
    /// panic there.
    Crash,
    /// A Ghostty action that exists only on Linux/GTK
    /// (show_on_screen_keyboard, show_gtk_inspector): accepted, does
    /// nothing on macOS, like Ghostty.
    LinuxOnly(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WindowTheme {
    Light,
    Dark,
}

/// Whether `s` (`name` or `name:param`) is action `name`.
fn name_is(s: &str, name: &str) -> bool {
    s.split(':').next().map(str::trim) == Some(name)
}

impl Action {
    /// Parses `name` or `name:param`.
    pub fn parse(s: &str) -> Result<Action, String> {
        let s = s.trim();
        let (name, param) = match s.split_once(':') {
            Some((n, p)) => (n, Some(p)),
            None => (s, None),
        };
        let float = |default: f32| -> Result<f32, String> {
            match param {
                None => Ok(default),
                Some(p) => p.trim().parse().map_err(|_| format!("bad number in `{s}`")),
            }
        };
        let folder = || match param {
            Some(p) if p.starts_with('/') => Ok(p.to_string()),
            _ => Err(format!("{name} needs a folder's whole path")),
        };
        Ok(match name {
            "copy_to_clipboard" => Action::CopyToClipboard,
            "paste_from_clipboard" => Action::PasteFromClipboard,
            "paste_from_selection" => Action::PasteFromSelection,
            "select_all" => Action::SelectAll,
            "increase_font_size" => Action::IncreaseFontSize(float(1.0)?),
            "decrease_font_size" => Action::DecreaseFontSize(float(1.0)?),
            "reset_font_size" => Action::ResetFontSize,
            "set_font_size" => Action::SetFontSize(float(13.0)?),
            "clear_screen" => Action::ClearScreen,
            "reset" => Action::Reset,
            "scroll_to_top" => Action::ScrollToTop,
            "scroll_to_bottom" => Action::ScrollToBottom,
            "scroll_page_up" => Action::ScrollPageUp,
            "scroll_page_down" => Action::ScrollPageDown,
            "scroll_page_lines" => Action::ScrollPageLines(
                param
                    .ok_or("scroll_page_lines needs a number")?
                    .trim()
                    .parse()
                    .map_err(|_| format!("bad number in `{s}`"))?,
            ),
            "new_window" => Action::NewWindow,
            "close_surface" => Action::CloseSurface,
            "close_window" => Action::CloseWindow,
            "quit" => Action::Quit,
            "open_config" => Action::OpenConfig,
            "open_agents" => Action::OpenAgents,
            "import_settings" => param
                .and_then(|p| crate::importer::Source::parse(p.trim()))
                .map(Action::ImportSettings)
                .ok_or("import_settings needs ghostty or kitty")?,
            "reload_config" => Action::ReloadConfig,
            "reset_settings" => Action::ResetSettings,
            "toggle_fullscreen" => Action::ToggleFullscreen,
            "new_split" => {
                let p = param.unwrap_or("auto").trim();
                // "auto" splits along the longer side; Ringmaster picks right.
                let dir = if p == "auto" {
                    Some(Direction::Right)
                } else {
                    Direction::parse(p)
                };
                Action::NewSplit(dir.ok_or_else(|| format!("bad direction in `{s}`"))?)
            }
            "goto_split" => Action::GotoSplit(match param.map(str::trim) {
                Some("previous") => SplitTarget::Previous,
                Some("next") => SplitTarget::Next,
                Some(d) => SplitTarget::Dir(
                    Direction::parse(d).ok_or_else(|| format!("bad target in `{s}`"))?,
                ),
                None => return Err(format!("`{s}` needs a target")),
            }),
            "resize_split" => {
                let p = param.ok_or_else(|| format!("`{s}` needs <direction>,<pixels>"))?;
                let (d, px) = p.split_once(',').unwrap_or((p, "10"));
                let dir =
                    Direction::parse(d.trim()).ok_or_else(|| format!("bad direction in `{s}`"))?;
                let px = px
                    .trim()
                    .parse()
                    .map_err(|_| format!("bad number in `{s}`"))?;
                Action::ResizeSplit(dir, px)
            }
            "equalize_splits" => Action::EqualizeSplits,
            "toggle_split_zoom" => Action::ToggleSplitZoom,
            "toggle_floating_pane" => Action::ToggleFloatingPane,
            "new_tab" => Action::NewTab,
            "next_tab" => Action::GotoTab(TabTarget::Offset(1)),
            "previous_tab" => Action::GotoTab(TabTarget::Offset(-1)),
            "last_tab" => Action::GotoTab(TabTarget::Last),
            "goto_tab" => {
                let n: usize = int(s, param)?;
                Action::GotoTab(TabTarget::Index(n.max(1) - 1))
            }
            "move_tab" => Action::MoveTab(int(s, param)?),
            "close_tab" => Action::CloseTab(match param.map(str::trim) {
                None | Some("this") => CloseTabMode::This,
                Some("other") => CloseTabMode::Other,
                Some("right") => CloseTabMode::Right,
                Some(_) => return Err(format!("bad mode in `{s}`")),
            }),
            "close_all_windows" => Action::CloseAllWindows,
            "goto_window" => Action::GotoWindow(match param.map(str::trim) {
                Some("next") => 1,
                Some("previous") => -1,
                _ => return Err(format!("`{s}` needs next or previous")),
            }),
            "toggle_tab_overview" => Action::ToggleTabOverview,
            "move_tab_to_new_window" => Action::MoveTabToNewWindow,
            "toggle_maximize" => Action::ToggleMaximize,
            "toggle_window_float_on_top" => Action::ToggleWindowFloatOnTop,
            "toggle_window_decorations" => Action::ToggleWindowDecorations,
            "reset_window_size" => Action::ResetWindowSize,
            "toggle_visibility" => Action::ToggleVisibility,
            "toggle_readonly" => Action::ToggleReadonly,
            "toggle_secure_input" => Action::ToggleSecureInput,
            "toggle_mouse_reporting" => Action::ToggleMouseReporting,
            "prompt_surface_title" => Action::PromptTitle { window: false },
            "prompt_tab_title" | "prompt_window_title" => Action::PromptTitle { window: true },
            "set_surface_title" => Action::SetTitle {
                window: false,
                title: param.unwrap_or("").to_string(),
            },
            "set_tab_title" | "set_window_title" => Action::SetTitle {
                window: true,
                title: param.unwrap_or("").to_string(),
            },
            "copy_title_to_clipboard" => Action::CopyTitleToClipboard,
            "copy_url_to_clipboard" => Action::CopyUrlToClipboard,
            "jump_to_prompt" => Action::JumpToPrompt(int(s, param)?),
            "scroll_to_selection" => Action::ScrollToSelection,
            "scroll_page_fractional" => Action::ScrollPageFractional(
                param
                    .ok_or_else(|| format!("`{s}` needs a number"))?
                    .trim()
                    .parse()
                    .map_err(|_| format!("bad number in `{s}`"))?,
            ),
            "scroll_to_row" => Action::ScrollToRow(int(s, param)?),
            "write_screen_file" | "write_scrollback_file" | "write_selection_file" => {
                let what = match name {
                    "write_screen_file" => WriteWhat::Screen,
                    "write_scrollback_file" => WriteWhat::Scrollback,
                    _ => WriteWhat::Selection,
                };
                // `copy`, `paste` or `open`, optionally followed by `,plain`/`,vt`/`,html`.
                let mode = match param.unwrap_or("paste").split(',').next().map(str::trim) {
                    Some("copy") => WriteMode::Copy,
                    Some("open") => WriteMode::Open,
                    Some("paste") | None => WriteMode::Paste,
                    Some(_) => return Err(format!("bad mode in `{s}`")),
                };
                Action::WriteFile(what, mode)
            }
            "adjust_selection" => Action::AdjustSelection(match param.map(str::trim) {
                Some("left") => Adjust::Left,
                Some("right") => Adjust::Right,
                Some("up") => Adjust::Up,
                Some("down") => Adjust::Down,
                Some("page_up") => Adjust::PageUp,
                Some("page_down") => Adjust::PageDown,
                Some("home") => Adjust::Home,
                Some("end") => Adjust::End,
                Some("beginning_of_line") => Adjust::BeginningOfLine,
                Some("end_of_line") => Adjust::EndOfLine,
                _ => return Err(format!("bad direction in `{s}`")),
            }),
            "start_search" => Action::StartSearch,
            "search" => Action::Search(param.unwrap_or("").to_string()),
            "navigate_search" => Action::NavigateSearch(match param.map(str::trim) {
                Some("next") => true,
                Some("previous") => false,
                _ => return Err(format!("`{s}` needs next or previous")),
            }),
            "end_search" => Action::EndSearch,
            "search_selection" => Action::SearchSelection,
            "undo" => Action::Undo,
            "redo" => Action::Redo,
            "toggle_command_palette" => Action::ToggleCommandPalette,
            "activate_key_table" | "activate_key_table_once" => {
                let table = param
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .ok_or_else(|| format!("`{s}` needs a table name"))?
                    .to_string();
                if name == "activate_key_table" {
                    Action::ActivateKeyTable(table)
                } else {
                    Action::ActivateKeyTableOnce(table)
                }
            }
            "deactivate_key_table" => Action::DeactivateKeyTable,
            "deactivate_all_key_tables" => Action::DeactivateAllKeyTables,
            "end_key_sequence" => Action::EndKeySequence,
            "inspector" => Action::Inspector(match param.map(str::trim) {
                None | Some("toggle") => None,
                Some("show") => Some(true),
                Some("hide") => Some(false),
                Some(_) => return Err(format!("bad mode in `{s}`")),
            }),
            "toggle_background_opacity" => Action::ToggleBackgroundOpacity,
            "toggle_sidebar" => Action::ToggleSidebar,
            "toggle_terminal_mode" => Action::ToggleTerminalMode,
            "goto_picker" => Action::GotoPicker,
            "new_space" => Action::NewSpace,
            "keybind_help" => Action::KeybindHelp,
            "settings" => match param.unwrap_or_default().trim() {
                p if p.is_empty() || crate::settings::section_at(p).is_some() => {
                    Action::Settings(p.to_string())
                }
                p => return Err(format!("Settings has no section `{p}`")),
            },
            "new_worktree" => Action::NewWorktree,
            "retry_workspace_setup" => Action::RetryWorkspaceSetup,
            "find_project_files" => Action::ProjectSearch(false),
            "search_project_text" => Action::ProjectSearch(true),
            "find_repositories" => Action::FindRepositories,
            "workspace_note" => Action::WorkspaceNote,
            "workspace_status" => Action::WorkspaceStatus,
            "agent_activity" => Action::AgentFeed(crate::activity::View::History),
            "unread_activity" => Action::AgentFeed(crate::activity::View::Unread),
            "needs_attention" => Action::AgentFeed(crate::activity::View::Attention),
            "working_agents" => Action::AgentFeed(crate::activity::View::Working),
            "jump_space" => Action::JumpSpace,
            "git_fetch" => Action::GitSync(crate::gitreview::Sync::Fetch),
            "git_pull" => Action::GitSync(crate::gitreview::Sync::Pull),
            "git_push" => Action::GitSync(crate::gitreview::Sync::Push),
            "git_commit" => Action::GitCommit,
            "draft_commit" => Action::DraftCommit,
            "review_changes" => Action::ReviewChanges(param.unwrap_or_default().to_string()),
            "review_conflicts" => Action::ReviewConflicts,
            "pull_request" => Action::PullRequest(param.unwrap_or_default().to_string()),
            "workspace_from" => Action::WorkspaceFrom(param.unwrap_or_default().to_string()),
            "toggle_space_mute" => Action::ToggleSpaceMute,
            "toggle_space_pin" => Action::ToggleSpacePin,
            "toggle_space_sleep" => Action::ToggleSpaceSleep,
            "move_to_space" => Action::MoveToSpace(None),
            "offer_to_agent" => match param.and_then(|p| p.split_once('\n')) {
                Some((name, text)) if !text.trim().is_empty() => {
                    let (name, text) = (name.trim().to_string(), text.to_string());
                    let piece = crate::chat::said::Piece { name, text };
                    Action::SendToAgent(None, Some(Box::new(piece)))
                }
                _ => return Err("offer_to_agent: a name, a line break, the text".into()),
            },
            "copy_last_output" => Action::CopyLastOutput,
            "fork_agent" => Action::ForkAgent(None),
            "send_to_agent" => Action::SendToAgent(
                param
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(String::from),
                None,
            ),
            "hand_off" => Action::HandOff(None, param.filter(|p| !p.is_empty()).map(String::from)),
            "move_space_to_window" => Action::MoveSpacePicker,
            "move_space_to_new_window" => Action::MoveSpaceToWindow(None),
            "move_to_new_space" => Action::MoveToNewSpace(None),
            "resolve_conflicts" => Action::ResolveConflicts(
                param
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(String::from),
            ),
            "git_history" => Action::GitReview(crate::gitreview::Review::History),
            "git_staged" => Action::GitReview(crate::gitreview::Review::Staged),
            "git_unstaged" => Action::GitReview(crate::gitreview::Review::Unstaged),
            "git_branches" => Action::GitReview(crate::gitreview::Review::Branches),
            "git_stashes" => Action::GitReview(crate::gitreview::Review::Stashes),
            "git_summary" => Action::GitReview(crate::gitreview::Review::Summary),
            "archive_space" => Action::ArchiveSpace,
            "archived_spaces" => Action::ArchivedSpaces,
            "restore_archive" => Action::RestoreArchive(
                param
                    .filter(|p| !p.is_empty())
                    .ok_or("restore_archive needs an ID")?
                    .to_string(),
            ),
            "open_worktree" => Action::OpenWorktree,
            "delete_worktree" => Action::DeleteWorktree,
            "clean_worktrees" => match param.map(str::trim).unwrap_or_default() {
                "" => Action::CleanWorktrees,
                p @ ("picked" | "removed") => Action::CleanWorktreesAt(p.into()),
                p => return Err(format!("clean_worktrees: {p} isn't picked or removed")),
            },
            "open_folder" => Action::OpenFolder(folder()?),
            "folder_gone" => Action::FolderGone(folder()?),
            "close_space" => Action::CloseSpace,
            "add_machine" => Action::AddMachine,
            "stop_background" => Action::StopBackground,
            "restart_core" => Action::RestartCore,
            "install_cli" => Action::InstallCli,
            "new_space_dialog" => Action::NewSpaceDialog,
            "new_menu" => Action::NewMenu,
            "show_welcome" => Action::ShowWelcome,
            "show_whats_new" => Action::ShowWhatsNew,
            "space_menu" => Action::SpaceMenu,
            "connect_agent" => Action::ConnectAgent(
                param
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .unwrap_or("claude")
                    .to_string(),
            ),
            "save_space_preset" => Action::SaveSpacePreset,
            "toggle_preset_launch" | "delete_space_preset" => {
                let name = param
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| format!("`{s}` needs a preset name"))?
                    .to_string();
                if name_is(s, "toggle_preset_launch") {
                    Action::TogglePresetLaunch(name)
                } else {
                    Action::DeleteSpacePreset(name)
                }
            }
            "open_space" => Action::OpenSpace(
                param
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| format!("`{s}` needs a preset name"))?
                    .to_string(),
            ),
            "start_template" => Action::StartTemplate(
                param
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| format!("`{s}` needs a template name"))?
                    .to_string(),
            ),
            "new_command" => Action::NewCommand,
            "run_command" | "edit_command" | "delete_command" => {
                let p = param
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| format!("`{s}` needs a command name"))?
                    .to_string();
                match name {
                    "run_command" => Action::RunCommand(p),
                    "edit_command" => Action::EditCommand(p),
                    _ => Action::DeleteCommand(p),
                }
            }
            "edit_file" => Action::EditFile(param.map(str::trim).unwrap_or("").to_string()),
            "start_agent" => Action::StartAgent(
                param
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| format!("`{s}` needs a command"))?
                    .to_string(),
            ),
            "start_chat" => Action::StartChat(
                param
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| format!("`{s}` needs an agent"))?
                    .to_string(),
            ),
            "agent_terminal" => Action::AgentTerminal(
                param
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| format!("`{s}` needs a command"))?
                    .to_string(),
            ),
            "toggle_chat" => Action::ToggleChat,
            "chat_history" => Action::ChatHistory,
            "peek_terminal" => Action::PeekTerminal(
                param
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| format!("`{s}` needs a terminal id"))?
                    .to_string(),
            ),
            "open_terminal" => Action::OpenTerminal(
                param
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| format!("`{s}` needs a terminal id"))?
                    .to_string(),
            ),
            "goto_terminal" => Action::GotoTerminal(
                param
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| format!("`{s}` needs a terminal id"))?
                    .to_string(),
            ),
            "schedules" => Action::Schedules,
            "new_schedule" => Action::NewSchedule,
            "spending" => Action::Spending,
            "extensions" => match param.map(str::trim).unwrap_or_default() {
                "" => Action::Extensions(Default::default()),
                p => Action::Extensions(
                    crate::extensions::view::Tab::parse(p)
                        .ok_or_else(|| format!("`{p}` in `{s}` is not mcp, skills or plugins"))?,
                ),
            },
            "helpers" => {
                let at = param.map(str::trim).filter(|p| !p.is_empty());
                Action::Helpers(at.map(String::from))
            }
            "resources" => match param.map(str::trim).unwrap_or_default() {
                "" => Action::Resources(false),
                "ports" => Action::Resources(true),
                p => return Err(format!("`{p}` in `{s}` is not `ports`")),
            },
            "open_in" => Action::OpenIn(param.map(str::trim).unwrap_or_default().to_string()),
            "open_link" => match param.map(str::trim).unwrap_or_default() {
                l if l.starts_with("https://") || l.starts_with("http://") => {
                    Action::OpenLink(l.to_string())
                }
                _ => return Err(format!("`{s}` needs a web address")),
            },
            "open_browser" => Action::OpenBrowser(param.unwrap_or_default().to_string()),
            "open_port" => Action::OpenPort(
                param
                    .and_then(|p| p.trim().parse().ok())
                    .filter(|p| *p > 0)
                    .ok_or_else(|| format!("`{s}` needs a port number"))?,
            ),
            "toggle_dictation" => Action::ToggleDictation,
            "dictation_language" => {
                let code = param.map(str::trim).unwrap_or_default();
                if !code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                    return Err(format!("`{s}` needs a language like ru-RU"));
                }
                Action::DictationLanguage(code.to_string())
            }
            "keep_awake" => match param.map(str::trim).unwrap_or_default() {
                p if crate::config::KEEP_AWAKE.contains(&p) => Action::KeepAwake(p.to_string()),
                _ => return Err(format!("`{s}` needs `off`, `agents` or `on`")),
            },
            "stop_terminal" => Action::StopTerminal(
                param
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| format!("`{s}` needs a terminal id"))?
                    .to_string(),
            ),
            "remove_machine" => Action::RemoveMachine(
                param
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| format!("`{s}` needs a machine"))?
                    .to_string(),
            ),
            "toggle_panel" => match param.map(str::trim) {
                Some(p @ ("changes" | "files")) => Action::TogglePanel(p.to_string()),
                _ => return Err(format!("`{s}` needs changes or files")),
            },
            "next_space" => Action::GotoSpace(TabTarget::Offset(1)),
            "previous_space" => Action::GotoSpace(TabTarget::Offset(-1)),
            "goto_space" => {
                let n: usize = int(s, param)?;
                Action::GotoSpace(TabTarget::Index(n.max(1) - 1))
            }
            "move_space" => Action::MoveSpace(int(s, param)?),
            "next_agent" => Action::GotoAgent(1),
            "previous_agent" => Action::GotoAgent(-1),
            "swap_split" => Action::SwapSplit(
                param
                    .and_then(|p| Direction::parse(p.trim()))
                    .ok_or_else(|| format!("`{s}` needs left, right, up or down"))?,
            ),
            "copy_mode" => Action::CopyMode,
            "plugin" | "plugin_pane" => {
                let id = param.map(str::trim).filter(|p| !p.is_empty());
                let id = id.ok_or(format!("`{s}` needs a plugin id: {name}:<plugin>.<id>"))?;
                if name == "plugin" {
                    Action::Plugin(id.to_string())
                } else {
                    Action::PluginPane(id.to_string())
                }
            }
            "rename_space" => Action::RenameSpace,
            "toggle_quick_terminal" => Action::ToggleQuickTerminal,
            "text" => Action::Text(unescape(param.unwrap_or(""))?),
            "csi" => Action::Text([b"\x1b[", param.unwrap_or("").as_bytes()].concat()),
            "esc" => Action::Text([b"\x1b", param.unwrap_or("").as_bytes()].concat()),
            "ignore" => Action::Ignore,
            "unbind" => Action::Unbind,
            "set_window_theme" => Action::SetWindowTheme(match param.map(str::trim) {
                Some("config") | Some("system") => None,
                Some("light") => Some(WindowTheme::Light),
                Some("dark") => Some(WindowTheme::Dark),
                _ => return Err("set_window_theme needs config, system, light or dark".into()),
            }),
            "check_for_updates" => Action::CheckForUpdates,
            "install_update" => Action::InstallUpdate,
            "crash" => match param.map(str::trim) {
                Some("main") | Some("io") | Some("render") => Action::Crash,
                _ => return Err("crash needs main, io or render".into()),
            },
            "show_on_screen_keyboard" | "show_gtk_inspector" => Action::LinuxOnly(name.to_string()),
            _ => return Err(format!("unknown action `{name}`")),
        })
    }
}

/// A required integer parameter.
fn int<T: std::str::FromStr>(s: &str, param: Option<&str>) -> Result<T, String> {
    param
        .ok_or_else(|| format!("`{s}` needs a number"))?
        .trim()
        .parse()
        .map_err(|_| format!("bad number in `{s}`"))
}

/// Zig-style string escapes used by Ghostty's `text:` action.
fn unescape(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut buf = [0; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            continue;
        }
        match chars.next() {
            Some('n') => out.push(b'\n'),
            Some('r') => out.push(b'\r'),
            Some('t') => out.push(b'\t'),
            Some('\\') => out.push(b'\\'),
            Some('\'') => out.push(b'\''),
            Some('"') => out.push(b'"'),
            Some('x') => {
                let hex: String = chars.by_ref().take(2).collect();
                let byte =
                    u8::from_str_radix(&hex, 16).map_err(|_| format!("bad \\x escape in `{s}`"))?;
                out.push(byte);
            }
            other => return Err(format!("bad escape `\\{}` in `{s}`", other.unwrap_or(' '))),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_workspace_actions_parse() {
        assert_eq!(
            Action::parse("move_to_space"),
            Ok(Action::MoveToSpace(None))
        );
        assert_eq!(
            Action::parse("move_to_new_space"),
            Ok(Action::MoveToNewSpace(None))
        );
        assert_eq!(
            Action::parse("settings"),
            Ok(Action::Settings(String::new()))
        );
        assert_eq!(
            Action::parse("settings:status_bar"),
            Ok(Action::Settings("status_bar".into()))
        );
        assert!(Action::parse("settings:nowhere").is_err());
        assert_eq!(
            Action::parse("copy_last_output"),
            Ok(Action::CopyLastOutput)
        );
        assert_eq!(
            Action::parse("move_space_to_window"),
            Ok(Action::MoveSpacePicker)
        );
        assert_eq!(
            Action::parse("move_space_to_new_window"),
            Ok(Action::MoveSpaceToWindow(None))
        );
        assert_eq!(Action::parse("fork_agent"), Ok(Action::ForkAgent(None)));
        assert_eq!(
            Action::parse("send_to_agent"),
            Ok(Action::SendToAgent(None, None))
        );
        assert_eq!(
            Action::parse("send_to_agent:t5"),
            Ok(Action::SendToAgent(Some("t5".into()), None))
        );
        let piece = crate::chat::said::Piece {
            name: "a.rs:2-3".into(),
            text: "x: 1,\ny: 2".into(),
        };
        assert_eq!(
            Action::parse("offer_to_agent:a.rs:2-3\nx: 1,\ny: 2"),
            Ok(Action::SendToAgent(None, Some(Box::new(piece))))
        );
        assert!(Action::parse("offer_to_agent:a.rs").is_err());
        assert_eq!(Action::parse("hand_off"), Ok(Action::HandOff(None, None)));
        assert_eq!(
            Action::parse("hand_off:codex"),
            Ok(Action::HandOff(None, Some("codex".into())))
        );
        assert_eq!(
            Action::parse("toggle_space_mute"),
            Ok(Action::ToggleSpaceMute)
        );
        assert_eq!(
            Action::parse("toggle_space_pin"),
            Ok(Action::ToggleSpacePin)
        );
        assert_eq!(Action::parse("draft_commit"), Ok(Action::DraftCommit));
        assert_eq!(
            Action::parse("review_changes:--staged"),
            Ok(Action::ReviewChanges("--staged".into()))
        );
        assert_eq!(
            Action::parse("pull_request:12"),
            Ok(Action::PullRequest("12".into()))
        );
        assert_eq!(
            Action::parse("workspace_from:https://github.com/o/r/pull/3"),
            Ok(Action::WorkspaceFrom(
                "https://github.com/o/r/pull/3".into()
            ))
        );
        assert_eq!(
            Action::parse("review_conflicts"),
            Ok(Action::ReviewConflicts)
        );
        assert_eq!(
            Action::parse("resolve_conflicts"),
            Ok(Action::ResolveConflicts(None))
        );
        assert_eq!(Action::parse("clean_worktrees"), Ok(Action::CleanWorktrees));
        assert_eq!(
            Action::parse("clean_worktrees:picked"),
            Ok(Action::CleanWorktreesAt("picked".into()))
        );
        assert!(Action::parse("clean_worktrees:all").is_err());
        assert_eq!(Action::parse("resources"), Ok(Action::Resources(false)));
        assert_eq!(Action::parse("schedules"), Ok(Action::Schedules));
        assert_eq!(Action::parse("new_schedule"), Ok(Action::NewSchedule));
        assert_eq!(Action::parse("spending"), Ok(Action::Spending));
        use crate::extensions::view::Tab;
        assert_eq!(
            Action::parse("extensions"),
            Ok(Action::Extensions(Tab::Mcp))
        );
        assert_eq!(
            Action::parse("extensions:plugins"),
            Ok(Action::Extensions(Tab::Plugins))
        );
        assert!(Action::parse("extensions:x").is_err());
        assert_eq!(Action::parse("helpers"), Ok(Action::Helpers(None)));
        assert_eq!(
            Action::parse("helpers:t5"),
            Ok(Action::Helpers(Some("t5".into())))
        );
        assert_eq!(
            Action::parse("resources:ports"),
            Ok(Action::Resources(true))
        );
        assert!(Action::parse("resources:disk").is_err());
        assert_eq!(Action::parse("open_port:5173"), Ok(Action::OpenPort(5173)));
        assert!(Action::parse("open_port").is_err() && Action::parse("open_port:0").is_err());
        let open = |s: &str| Ok(Action::OpenBrowser(s.into()));
        assert_eq!(Action::parse("open_browser"), open(""));
        assert_eq!(
            Action::parse("open_browser:localhost:5173"),
            open("localhost:5173")
        );
        assert_eq!(Action::parse("open_in"), Ok(Action::OpenIn("".into())));
        let zed = Action::OpenIn("VS Code".into());
        assert_eq!(Action::parse("open_in:VS Code"), Ok(zed));
        let link = Action::OpenLink("https://example.com/a:b".into());
        assert_eq!(Action::parse("open_link:https://example.com/a:b"), Ok(link));
        assert!(Action::parse("open_link:file:///etc").is_err());
        assert_eq!(
            Action::parse("goto_terminal:t5"),
            Ok(Action::GotoTerminal("t5".into()))
        );
        assert!(Action::parse("goto_terminal:").is_err());
        assert_eq!(
            Action::parse("keep_awake:agents"),
            Ok(Action::KeepAwake("agents".into()))
        );
        assert!(Action::parse("keep_awake").is_err());
        assert_eq!(
            Action::parse("toggle_dictation"),
            Ok(Action::ToggleDictation)
        );
        assert_eq!(
            Action::parse("dictation_language:ru-RU"),
            Ok(Action::DictationLanguage("ru-RU".into()))
        );
        assert!(Action::parse("dictation_language:\"x").is_err());
        // A folder's name may hold a colon.
        assert_eq!(
            Action::parse("open_folder:/w/a: b"),
            Ok(Action::OpenFolder("/w/a: b".into()))
        );
        assert!(Action::parse("folder_gone").is_err());
        assert!(Action::parse("folder_gone:trees").is_err());
        assert_eq!(
            Action::parse("resolve_conflicts:claude"),
            Ok(Action::ResolveConflicts(Some("claude".into())))
        );
    }

    #[test]
    fn parses_quick_commands() {
        assert_eq!(
            Action::parse("run_command:Run tests"),
            Ok(Action::RunCommand("Run tests".into()))
        );
        assert_eq!(Action::parse("new_command"), Ok(Action::NewCommand));
        assert_eq!(
            Action::parse("edit_command: x "),
            Ok(Action::EditCommand("x".into()))
        );
        assert_eq!(
            Action::parse("delete_command:x"),
            Ok(Action::DeleteCommand("x".into()))
        );
        assert!(Action::parse("run_command").is_err());
        assert!(Action::parse("run_command: ").is_err());
    }

    #[test]
    fn parses_terminal_mode() {
        assert_eq!(
            Action::parse("toggle_terminal_mode"),
            Ok(Action::ToggleTerminalMode)
        );
        assert_eq!(Action::parse("toggle_sidebar"), Ok(Action::ToggleSidebar));
    }

    #[test]
    fn parses_params() {
        assert_eq!(
            Action::parse("increase_font_size:1.5"),
            Ok(Action::IncreaseFontSize(1.5))
        );
        assert_eq!(
            Action::parse("copy_to_clipboard:mixed"),
            Ok(Action::CopyToClipboard)
        );
        assert_eq!(Action::parse("text:\\x15"), Ok(Action::Text(vec![0x15])));
        assert_eq!(Action::parse("esc:b"), Ok(Action::Text(b"\x1bb".to_vec())));
        assert_eq!(
            Action::parse("new_split:right"),
            Ok(Action::NewSplit(Direction::Right))
        );
        assert_eq!(
            Action::parse("goto_split:previous"),
            Ok(Action::GotoSplit(SplitTarget::Previous))
        );
        assert_eq!(
            Action::parse("goto_split:up"),
            Ok(Action::GotoSplit(SplitTarget::Dir(Direction::Up)))
        );
        assert_eq!(
            Action::parse("resize_split:left,10"),
            Ok(Action::ResizeSplit(Direction::Left, 10))
        );
        assert_eq!(Action::parse("new_tab"), Ok(Action::NewTab));
        assert_eq!(
            Action::parse("goto_tab:1"),
            Ok(Action::GotoTab(TabTarget::Index(0)))
        );
        assert_eq!(
            Action::parse("previous_tab"),
            Ok(Action::GotoTab(TabTarget::Offset(-1)))
        );
        assert_eq!(Action::parse("move_tab:-1"), Ok(Action::MoveTab(-1)));
        assert_eq!(
            Action::parse("close_tab:other"),
            Ok(Action::CloseTab(CloseTabMode::Other))
        );
        assert_eq!(
            Action::parse("jump_to_prompt:-1"),
            Ok(Action::JumpToPrompt(-1))
        );
        assert_eq!(
            Action::parse("write_screen_file:copy,plain"),
            Ok(Action::WriteFile(WriteWhat::Screen, WriteMode::Copy))
        );
        assert_eq!(
            Action::parse("navigate_search:previous"),
            Ok(Action::NavigateSearch(false))
        );
        assert_eq!(
            Action::parse("adjust_selection:page_up"),
            Ok(Action::AdjustSelection(Adjust::PageUp))
        );
        assert_eq!(Action::parse("undo"), Ok(Action::Undo));
        assert_eq!(
            Action::parse("inspector:toggle"),
            Ok(Action::Inspector(None))
        );
        assert_eq!(
            Action::parse("import_settings:kitty"),
            Ok(Action::ImportSettings(crate::importer::Source::Kitty))
        );
        assert!(Action::parse("import_settings").is_err());
        assert!(Action::parse("import_settings:xterm").is_err());
        assert_eq!(
            Action::parse("check_for_updates"),
            Ok(Action::CheckForUpdates)
        );
        assert_eq!(
            Action::parse("set_window_theme:dark"),
            Ok(Action::SetWindowTheme(Some(WindowTheme::Dark)))
        );
        assert_eq!(
            Action::parse("set_window_theme:system"),
            Ok(Action::SetWindowTheme(None))
        );
        assert!(Action::parse("set_window_theme").is_err());
        assert_eq!(Action::parse("crash:io"), Ok(Action::Crash));
        assert!(Action::parse("crash").is_err());
        assert_eq!(
            Action::parse("show_gtk_inspector"),
            Ok(Action::LinuxOnly("show_gtk_inspector".into()))
        );
        assert!(Action::parse("goto_tab").is_err());
        assert!(Action::parse("new_split:sideways").is_err());
        assert!(Action::parse("nope").is_err());
    }
}
