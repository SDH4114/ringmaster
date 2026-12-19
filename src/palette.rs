//! Command palette (Ghostty's toggle_command_palette): every Action with a
//! readable name, filtered by fuzzy typing.

use crate::engine::action::{
    Action, CloseTabMode, SplitTarget, TabTarget, WindowTheme, WriteMode, WriteWhat,
};
use crate::engine::layout::Direction;

/// Open palette state of a window.
pub struct Palette {
    pub caption: Option<&'static str>,
    pub query: String,
    /// Byte index of the text cursor in `query` (on a char boundary).
    pub cursor: usize,
    /// Text cut with Ctrl+W/U/K, for Ctrl+Y.
    pub killed: String,
    /// Index into the filtered list.
    pub selected: usize,
    /// Set when the palette asks for text instead of an action.
    pub ask: Option<Ask>,
    /// Set for the Go To picker: places to jump to instead of actions.
    pub places: Option<Vec<Place>>,
    /// Set for the keyboard shortcuts list: (keys, action text, action).
    pub keys: Option<Vec<(String, String, Action)>>,
    /// Go To list where Enter with no match takes the typed text as an
    /// SSH machine.
    pub typed_machine: bool,
}

/// Editing of the palette's text field (macOS and readline keys).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edit {
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
    Backspace,
    Delete,
    /// Ctrl+W, Alt+Backspace.
    DeleteWordBack,
    /// Alt+D.
    DeleteWordForward,
    /// Ctrl+U, Cmd+Backspace.
    KillToStart,
    /// Ctrl+K.
    KillToEnd,
    /// Ctrl+Y: put back the last cut.
    Yank,
}

/// A Go To destination: a pane (agent or shell) or a background terminal.
pub struct Place {
    pub tab: Option<crate::workspace::TabId>,
    pub title: String,
    /// Where it is and its status, shown on the right.
    pub detail: String,
    pub to: crate::sidebar::Click<winit::window::WindowId, crate::engine::layout::PaneId>,
    /// Logo of the agent or program there.
    pub icon: Option<&'static crate::icons::Icon>,
}

/// A question shown in the palette (Ringmaster's own text input; no system
/// dialogs).
pub struct Ask {
    pub label: String,
    pub then: Answer,
}

/// What the typed text is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    WorkspaceNote(crate::workspace::SpaceId),
    Commit(crate::workspace::SpaceId),
    Files(crate::chrome::FilesAction),
    /// A pane's title (`window = true`: the tab's).
    Title {
        pane: crate::engine::layout::PaneId,
        window: bool,
    },
    /// The name of the current space.
    SpaceName,
    /// The name to save the current space as a preset under.
    PresetName,
}

impl Palette {
    pub fn new() -> Palette {
        Palette {
            caption: None,
            query: String::new(),
            cursor: 0,
            killed: String::new(),
            selected: 0,
            ask: None,
            places: None,
            keys: None,
            typed_machine: false,
        }
    }

    /// The keyboard shortcuts list.
    pub fn keybinds(list: Vec<(String, String, Action)>) -> Palette {
        Palette {
            keys: Some(list),
            ..Palette::new()
        }
    }

    /// Indices of the shortcuts matching the query (keys or action).
    pub fn key_hits(&self) -> Vec<usize> {
        let Some(keys) = &self.keys else {
            return Vec::new();
        };
        let texts: Vec<(String, ())> = keys
            .iter()
            .map(|(k, a, _)| (format!("{a} {k}"), ()))
            .collect();
        filter_by(&texts, &self.query)
    }

    /// Types `text` at the cursor.
    pub fn insert(&mut self, text: &str) {
        self.query.insert_str(self.cursor, text);
        self.cursor += text.len();
        self.selected = 0;
    }

    /// Applies an editing key. False if nothing changed.
    pub fn edit(&mut self, e: Edit) -> bool {
        let q = &self.query;
        let c = self.cursor;
        let prev = |i: usize| q[..i].char_indices().last().map_or(0, |(j, _)| j);
        let next = |i: usize| q[i..].chars().next().map_or(i, |ch| i + ch.len_utf8());
        let word_left = || {
            let mut i = c;
            while i > 0 && !is_word(q[prev(i)..].chars().next().unwrap_or(' ')) {
                i = prev(i);
            }
            while i > 0 && is_word(q[prev(i)..].chars().next().unwrap_or(' ')) {
                i = prev(i);
            }
            i
        };
        let word_right = || {
            let mut i = c;
            while i < q.len() && !is_word(q[i..].chars().next().unwrap_or(' ')) {
                i = next(i);
            }
            while i < q.len() && is_word(q[i..].chars().next().unwrap_or(' ')) {
                i = next(i);
            }
            i
        };
        let (cursor, cut): (usize, Option<(usize, usize)>) = match e {
            Edit::Left => (prev(c), None),
            Edit::Right => (next(c), None),
            Edit::WordLeft => (word_left(), None),
            Edit::WordRight => (word_right(), None),
            Edit::Home => (0, None),
            Edit::End => (q.len(), None),
            Edit::Backspace => (prev(c), Some((prev(c), c))),
            Edit::Delete => (c, Some((c, next(c)))),
            Edit::DeleteWordBack => (word_left(), Some((word_left(), c))),
            Edit::DeleteWordForward => (c, Some((c, word_right()))),
            Edit::KillToStart => (0, Some((0, c))),
            Edit::KillToEnd => (c, Some((c, q.len()))),
            Edit::Yank => {
                let text = self.killed.clone();
                if text.is_empty() {
                    return false;
                }
                self.insert(&text);
                return true;
            }
        };
        let before = (self.query.clone(), self.cursor);
        if let Some((a, b)) = cut.filter(|(a, b)| a < b) {
            let removed: String = self.query.drain(a..b).collect();
            // Word and line cuts can be put back; single characters not.
            if !matches!(e, Edit::Backspace | Edit::Delete) {
                self.killed = removed;
            }
            self.selected = 0;
        }
        self.cursor = cursor.min(self.query.len());
        (self.query.clone(), self.cursor) != before
    }

    pub fn goto(places: Vec<Place>) -> Palette {
        Palette {
            places: Some(places),
            ..Palette::new()
        }
    }

    /// Indices of the places matching the query, best first.
    pub fn place_hits(&self) -> Vec<usize> {
        let Some(places) = &self.places else {
            return Vec::new();
        };
        let texts: Vec<(String, ())> = places
            .iter()
            .map(|p| (format!("{} {}", p.title, p.detail), ()))
            .collect();
        filter_by(&texts, &self.query)
    }

    pub fn asking(label: String, current: String, then: Answer) -> Palette {
        Palette {
            cursor: current.len(),
            query: current,
            ask: Some(Ask { label, then }),
            ..Palette::new()
        }
    }
}

/// Palette entries plus every plugin's actions and panes.
/// A keybind action as words, for actions the palette has no title for:
/// `goto_split:down` -> "Go to split: down", `esc:b` -> "Send Esc b",
/// `text:\x15` -> "Type \x15".
pub fn readable(action: &str) -> String {
    let (name, param) = match action.split_once(':') {
        Some((n, p)) => (n, Some(p)),
        None => (action, None),
    };
    let sent = match name {
        "esc" => Some("Send Esc"),
        "csi" => Some("Send CSI"),
        "text" => Some("Type"),
        _ => None,
    };
    if let (Some(s), Some(p)) = (sent, param) {
        return format!("{s} {p}");
    }
    let mut words = name.replace('_', " ");
    if let Some(first) = words.get(0..1) {
        words = first.to_uppercase() + &words[1..];
    }
    let words = words.replace("Goto ", "Go to ");
    match param {
        Some(p) if !p.is_empty() => format!("{words}: {}", p.replace(',', ", ")),
        _ => words,
    }
}

pub fn with_plugins() -> Vec<(String, Action)> {
    let mut all: Vec<(String, Action)> = entries()
        .into_iter()
        .map(|(t, a)| (t.to_string(), a))
        .collect();
    for p in crate::presets::list().0 {
        all.push((format!("Open Space: {}", p.name), Action::OpenSpace(p.name)));
    }
    for c in crate::quickcmd::load() {
        all.push((
            format!("Run: {}", c.name),
            Action::RunCommand(c.name.clone()),
        ));
        all.push((
            format!("Edit Command: {}", c.name),
            Action::EditCommand(c.name),
        ));
    }
    for (name, cmd) in crate::agents::KNOWN {
        all.push((
            format!("Start Agent: {name}"),
            Action::StartAgent(cmd.to_string()),
        ));
    }
    let (plugins, _) = crate::daemon::plugins::discover();
    for p in plugins {
        let m = &p.manifest;
        for a in &m.actions {
            all.push((
                format!("{}: {}", m.name, a.title),
                Action::Plugin(format!("{}.{}", m.id, a.id)),
            ));
        }
        for e in &m.panes {
            all.push((
                format!("{}: {}", m.name, e.title),
                Action::PluginPane(format!("{}.{}", m.id, e.id)),
            ));
        }
    }
    all
}

/// All palette entries: title and the Action it runs.
pub fn entries() -> Vec<(&'static str, Action)> {
    use crate::gitreview::Review;
    use Action::*;
    vec![
        ("New Window", NewWindow),
        ("New Tab", NewTab),
        ("Open File in Editor…", EditFile(String::new())),
        ("Reset Settings to Defaults…", ResetSettings),
        (
            "Connect Claude Code (agent status)",
            ConnectAgent("claude".into()),
        ),
        ("Connect Codex (agent status)", ConnectAgent("codex".into())),
        (
            "Connect Antigravity (agent status)",
            ConnectAgent("antigravity".into()),
        ),
        ("Split Right", NewSplit(Direction::Right)),
        ("Split Down", NewSplit(Direction::Down)),
        ("Split Left", NewSplit(Direction::Left)),
        ("Split Up", NewSplit(Direction::Up)),
        ("Close", CloseSurface),
        ("Close Tab", CloseTab(CloseTabMode::This)),
        ("Close Other Tabs", CloseTab(CloseTabMode::Other)),
        ("Close Tabs to the Right", CloseTab(CloseTabMode::Right)),
        ("Close Window", CloseWindow),
        ("Close All Windows", CloseAllWindows),
        ("Undo Close", Undo),
        ("Redo", Redo),
        ("Next Tab", GotoTab(TabTarget::Offset(1))),
        ("Previous Tab", GotoTab(TabTarget::Offset(-1))),
        ("Last Tab", GotoTab(TabTarget::Last)),
        ("Move Tab Left", MoveTab(-1)),
        ("Move Tab Right", MoveTab(1)),
        ("Move Tab to New Window", MoveTabToNewWindow),
        ("Move Tab to Space…", MoveToSpace(None)),
        ("Copy Last Command Output", CopyLastOutput),
        ("Fork Agent into New Worktree", ForkAgent(None)),
        ("Hand Off to Another Agent…", HandOff(None, None)),
        ("Move Space to Window…", MoveSpacePicker),
        ("Move Space to New Window", MoveSpaceToWindow(None)),
        ("Move Tab to New Space", MoveToNewSpace(None)),
        ("Show All Tabs", ToggleTabOverview),
        ("New Space", NewSpace),
        ("Keyboard Shortcuts", KeybindHelp),
        ("Settings", Settings),
        ("New Worktree…", NewWorktree),
        ("Retry Workspace Setup", RetryWorkspaceSetup),
        ("Archive Space…", ArchiveSpace),
        ("Archived Spaces…", ArchivedSpaces),
        ("Open Worktree…", OpenWorktree),
        ("Delete Worktree Checkout…", DeleteWorktree),
        ("Close Space", CloseSpace),
        ("Jump to Workspace…", JumpSpace),
        ("Find Nested Repositories…", FindRepositories),
        ("Workspace Note…", WorkspaceNote),
        ("Workspace Status…", WorkspaceStatus),
        ("Mute or Unmute This Space's Notifications", ToggleSpaceMute),
        ("Agent Activity", AgentFeed(crate::activity::View::History)),
        (
            "Unread Agent Activity",
            AgentFeed(crate::activity::View::Unread),
        ),
        (
            "Agents Needing You",
            AgentFeed(crate::activity::View::Attention),
        ),
        ("Working Agents", AgentFeed(crate::activity::View::Working)),
        ("Find Files in Project…", ProjectSearch(false)),
        ("Search Text in Project…", ProjectSearch(true)),
        ("Git: Commit Staged Changes…", GitCommit),
        ("Git: Draft Commit Message With Agent…", DraftCommit),
        ("Git: Resolve Conflicts With Agent…", ResolveConflicts(None)),
        ("Git: Fetch Origin…", GitSync(crate::gitreview::Sync::Fetch)),
        (
            "Git: Pull Fast-Forward Only…",
            GitSync(crate::gitreview::Sync::Pull),
        ),
        (
            "Git: Push Current Branch…",
            GitSync(crate::gitreview::Sync::Push),
        ),
        ("Git: Commit History", GitReview(Review::History)),
        ("Git: Branches", GitReview(Review::Branches)),
        ("Git: Stashes", GitReview(Review::Stashes)),
        ("Git: Staged Diff", GitReview(Review::Staged)),
        ("Git: Unstaged Diff", GitReview(Review::Unstaged)),
        ("Git: Working Tree Summary", GitReview(Review::Summary)),
        ("Show Changes", TogglePanel("changes".into())),
        ("Show Files", TogglePanel("files".into())),
        ("Add SSH Machine…", AddMachine),
        ("Stop All Background Terminals", StopBackground),
        ("Restart Core (update it; its terminals end)", RestartCore),
        ("Install ring Command (~/.local/bin)", InstallCli),
        ("What's New", ShowWhatsNew),
        ("Welcome", ShowWelcome),
        ("Save Space as Preset…", SaveSpacePreset),
        ("Next Space", GotoSpace(TabTarget::Offset(1))),
        ("Previous Space", GotoSpace(TabTarget::Offset(-1))),
        ("Move Space Up", MoveSpace(-1)),
        ("Move Space Down", MoveSpace(1)),
        ("Next Agent", GotoAgent(1)),
        ("Previous Agent", GotoAgent(-1)),
        ("Next Window", GotoWindow(1)),
        ("Previous Window", GotoWindow(-1)),
        ("Next Split", GotoSplit(SplitTarget::Next)),
        ("Previous Split", GotoSplit(SplitTarget::Previous)),
        ("Zoom Split", ToggleSplitZoom),
        ("Toggle Floating Pane", ToggleFloatingPane),
        ("Equalize Splits", EqualizeSplits),
        ("Copy", CopyToClipboard),
        ("Paste", PasteFromClipboard),
        ("Paste Selection", PasteFromSelection),
        ("Select All", SelectAll),
        ("Copy Link Under Mouse", CopyUrlToClipboard),
        ("Copy Title", CopyTitleToClipboard),
        ("Find…", StartSearch),
        ("Find Selection", SearchSelection),
        ("Find Next", NavigateSearch(true)),
        ("Find Previous", NavigateSearch(false)),
        ("End Find", EndSearch),
        ("Jump to Previous Prompt", JumpToPrompt(-1)),
        ("Jump to Next Prompt", JumpToPrompt(1)),
        ("Scroll to Top", ScrollToTop),
        ("Scroll to Bottom", ScrollToBottom),
        ("Scroll to Selection", ScrollToSelection),
        ("Clear Screen", ClearScreen),
        ("Reset Terminal", Reset),
        ("Bigger Text", IncreaseFontSize(1.0)),
        ("Smaller Text", DecreaseFontSize(1.0)),
        ("Actual Size", ResetFontSize),
        ("Toggle Full Screen", ToggleFullscreen),
        ("Toggle Maximize", ToggleMaximize),
        ("Float on Top", ToggleWindowFloatOnTop),
        ("Toggle Background Opacity", ToggleBackgroundOpacity),
        ("Toggle Sidebar", ToggleSidebar),
        ("Toggle Terminal Mode", ToggleTerminalMode),
        ("New Quick Command…", NewCommand),
        ("Go To Agent or Terminal…", GotoPicker),
        ("Copy Mode", CopyMode),
        ("Swap Split Left", SwapSplit(Direction::Left)),
        ("Swap Split Right", SwapSplit(Direction::Right)),
        ("Swap Split Up", SwapSplit(Direction::Up)),
        ("Swap Split Down", SwapSplit(Direction::Down)),
        ("Rename Space…", RenameSpace),
        ("Toggle Window Decorations", ToggleWindowDecorations),
        ("Reset Window Size", ResetWindowSize),
        ("Hide or Show Ringmaster", ToggleVisibility),
        ("Quick Terminal", ToggleQuickTerminal),
        ("Terminal Read-only", ToggleReadonly),
        ("Secure Keyboard Entry", ToggleSecureInput),
        ("Mouse Reporting On/Off", ToggleMouseReporting),
        ("Change Terminal Title…", PromptTitle { window: false }),
        ("Change Tab Title…", PromptTitle { window: true }),
        (
            "Save Screen to File and Open",
            WriteFile(WriteWhat::Screen, WriteMode::Open),
        ),
        (
            "Save Scrollback to File and Open",
            WriteFile(WriteWhat::Scrollback, WriteMode::Open),
        ),
        (
            "Save Selection to File and Open",
            WriteFile(WriteWhat::Selection, WriteMode::Open),
        ),
        ("Terminal Inspector", Inspector(None)),
        ("Open Config", OpenConfig),
        ("Reload Config", ReloadConfig),
        (
            "Window Theme: Dark",
            SetWindowTheme(Some(WindowTheme::Dark)),
        ),
        (
            "Window Theme: Light",
            SetWindowTheme(Some(WindowTheme::Light)),
        ),
        ("Window Theme: System", SetWindowTheme(None)),
        ("Check for Updates", CheckForUpdates),
        ("Install Update and Restart", InstallUpdate),
        ("Quit Ringmaster", Quit),
    ]
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Fuzzy score of `title` for `query`: every query character must appear
/// in order (case-insensitive). Higher is better; None = no match.
/// Rewards matches at word starts and runs of consecutive characters.
pub fn score(title: &str, query: &str) -> Option<i32> {
    let t: Vec<char> = title.to_lowercase().chars().collect();
    let mut score = 0;
    let mut ti = 0;
    let mut prev: Option<usize> = None;
    for qc in query.to_lowercase().chars().filter(|c| !c.is_whitespace()) {
        let found = (ti..t.len()).find(|&i| t[i] == qc)?;
        score += 1;
        if found == 0 || !t[found - 1].is_alphanumeric() {
            score += 8;
        }
        if prev.is_some_and(|p| p + 1 == found) {
            score += 4;
        }
        // Gaps cost a little, so tighter matches win.
        score -= (found - ti).min(10) as i32 / 3;
        prev = Some(found);
        ti = found + 1;
    }
    Some(score)
}

/// Indexes into `entries` matching `query`, best first (stable for ties).
pub fn filter<T: AsRef<str>>(entries: &[(T, Action)], query: &str) -> Vec<usize> {
    filter_by(entries, query)
}

/// Fuzzy filter over the first item of each pair.
pub fn filter_by<T: AsRef<str>, U>(entries: &[(T, U)], query: &str) -> Vec<usize> {
    let mut hits: Vec<(i32, usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, (title, _))| score(title.as_ref(), query).map(|s| (s, i)))
        .collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    hits.into_iter().map(|(_, i)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> Palette {
        let mut p = Palette::new();
        p.insert(text);
        p
    }

    #[test]
    fn terminal_mode_is_in_the_palette() {
        let e = entries();
        let i = filter(&e, "terminal mode");
        assert_eq!(e[i[0]].1, Action::ToggleTerminalMode);
        assert!(e.iter().any(|(_, a)| *a == Action::ToggleSidebar));
    }

    #[test]
    fn text_field_moves_and_cuts() {
        let mut p = typed("git worktree add");
        assert_eq!(p.cursor, p.query.len());
        assert!(p.edit(Edit::WordLeft));
        assert_eq!(&p.query[p.cursor..], "add");
        p.edit(Edit::WordLeft);
        assert_eq!(&p.query[p.cursor..], "worktree add");
        p.insert("new ");
        assert_eq!(p.query, "git new worktree add");
        p.edit(Edit::DeleteWordBack);
        assert_eq!(p.query, "git worktree add");
        assert_eq!(p.killed, "new ");
        p.edit(Edit::KillToEnd);
        assert_eq!(p.query, "git ");
        assert_eq!(p.killed, "worktree add");
        p.edit(Edit::Yank);
        assert_eq!(p.query, "git worktree add");
        p.edit(Edit::Home);
        assert_eq!(p.cursor, 0);
        assert!(!p.edit(Edit::Left), "nothing left of the start");
        assert!(!p.edit(Edit::Backspace));
        p.edit(Edit::Delete);
        assert_eq!(p.query, "it worktree add");
        p.edit(Edit::WordRight);
        p.edit(Edit::KillToStart);
        assert_eq!(p.query, " worktree add");
        p.edit(Edit::End);
        p.edit(Edit::Backspace);
        assert_eq!(p.query, " worktree ad");
    }

    #[test]
    fn text_field_handles_wide_chars() {
        let mut p = typed("ключ ✓");
        p.edit(Edit::Left);
        p.edit(Edit::Backspace);
        assert_eq!(p.query, "ключ✓");
        p.edit(Edit::WordLeft);
        assert_eq!(p.cursor, 0);
        p.edit(Edit::DeleteWordForward);
        assert_eq!(p.query, "✓");
    }

    #[test]
    fn empty_query_lists_everything_in_order() {
        let e = entries();
        let f = filter(&e, "");
        assert_eq!(f.len(), e.len());
        assert_eq!(f[0], 0);
    }

    #[test]
    fn fuzzy_finds_and_ranks_word_starts() {
        let e = entries();
        let f = filter(&e, "nt");
        assert_eq!(e[f[0]].0, "New Tab");
        let f = filter(&e, "split down");
        assert_eq!(e[f[0]].0, "Split Down");
        assert!(filter(&e, "zzzz").is_empty());
    }

    #[test]
    fn score_requires_order() {
        assert!(score("New Tab", "tn").is_none());
        assert!(score("New Tab", "nwt").is_some());
    }

    #[test]
    fn every_entry_is_a_real_action() {
        for (title, action) in entries() {
            assert!(!matches!(action, Action::LinuxOnly(_)), "{title}");
        }
    }

    #[test]
    fn readable_action_names() {
        assert_eq!(readable("goto_split:down"), "Go to split: down");
        assert_eq!(readable("esc:b"), "Send Esc b");
        assert_eq!(readable("goto_space:1"), "Go to space: 1");
        assert_eq!(readable("resize_split:up,10"), "Resize split: up, 10");
        assert_eq!(readable("clear_screen"), "Clear screen");
        assert_eq!(readable(""), "");
    }
}
