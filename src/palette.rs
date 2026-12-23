//! Command palette (Ghostty's toggle_command_palette): every Action with a
//! readable name, filtered by fuzzy typing.

use crate::engine::action::Action;

/// Where a row or typed text of a list of places leads.
pub type To = crate::sidebar::Click<winit::window::WindowId, crate::engine::layout::PaneId>;

/// What a list of places is about.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum List {
    #[default]
    Places,
    /// Saved sessions of agents.
    Sessions,
    /// Issues, pull requests and branches to start work from.
    Sources,
    /// Go To: what is open, files, sessions and new things (`goto::Pool`).
    Anything,
}

/// Open palette state of a window.
pub struct Palette {
    pub caption: Option<String>,
    pub list: List,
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
    /// What Enter does with the typed text when nothing in the list of
    /// places matches it.
    pub typed: Option<fn(&str) -> To>,
    /// What a list of `Anything` is made of; `places` are its rows then.
    pub pool: Option<Box<crate::goto::Pool>>,
    /// The headings over the rows of `places`.
    pub heads: Vec<Option<String>>,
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
#[derive(Clone)]
pub struct Place {
    pub tab: Option<crate::workspace::TabId>,
    pub title: String,
    /// Where it is and its status, shown on the right.
    pub detail: String,
    pub to: To,
    /// Logo of the agent or program there.
    pub icon: Option<&'static crate::icons::Icon>,
}

impl Place {
    /// Its SF Symbol in Go To, where a row can be anything.
    pub fn symbol(&self) -> Option<&'static str> {
        Some(match &self.to {
            To::Act(Action::EditFile(_)) => "doc.text",
            To::Act(Action::NewTab) => "terminal",
            To::Act(_) => crate::chrome::command_symbol(&self.title),
            To::Link(_) => "globe",
            To::Folder(_) => "folder",
            To::Chat(..) => "bubble.left",
            To::From(_) => "arrow.triangle.branch",
            To::Pane(..) | To::Terminal(_) | To::Open(_) => "terminal",
            _ => return None,
        })
    }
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
    /// A setting that is typed (`settings::Kind::Text`).
    Setting(&'static str),
}

impl Palette {
    pub fn new() -> Palette {
        Palette {
            caption: None,
            list: List::Places,
            query: String::new(),
            cursor: 0,
            killed: String::new(),
            selected: 0,
            ask: None,
            places: None,
            keys: None,
            typed: None,
            pool: None,
            heads: Vec::new(),
        }
    }

    /// Go To, over everything there is.
    pub fn anything(pool: crate::goto::Pool) -> Palette {
        let mut p = Palette {
            list: List::Anything,
            pool: Some(Box::new(pool)),
            ..Palette::new()
        };
        p.fill();
        p
    }

    /// Makes the rows for what is typed.
    fn fill(&mut self) {
        if let Some(pool) = &self.pool {
            let (heads, places) = pool.rows(&self.query).into_iter().unzip();
            self.heads = heads;
            self.places = Some(places);
        }
    }

    /// Puts what came in late into the pool. The chosen row stays chosen.
    pub fn add(&mut self, to: impl FnOnce(&mut crate::goto::Pool)) {
        let Some(pool) = &mut self.pool else { return };
        to(pool);
        let chosen = |p: &Palette| Some(p.places.as_ref()?.get(p.selected)?.to.clone());
        let before = chosen(self);
        self.fill();
        let now = self.places.iter().flatten();
        let same = before.and_then(|b| now.map(|p| &p.to).position(|t| *t == b));
        let last = self.places.as_ref().map_or(0, Vec::len).saturating_sub(1);
        self.selected = same.unwrap_or(self.selected).min(last);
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
        self.fill();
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
            self.fill();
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
        if self.pool.is_some() {
            return (0..places.len()).collect();
        }
        let texts: Vec<(String, ())> = places
            .iter()
            .map(|p| (format!("{} {}", p.title, p.detail), ()))
            .collect();
        let mut hits = filter_by(&texts, &self.query);
        // "12" is #12 before it is #120.
        let number = format!("#{} ", self.query.trim().trim_start_matches('#'));
        hits.sort_by_key(|&i| !texts[i].0.starts_with(&number));
        hits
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
    let (own, _) = crate::profiles::load();
    let known = crate::agents::KNOWN.iter().map(|(_, cmd)| cmd.to_string());
    let more = own.iter().map(|p| p.id.clone());
    let more = more.filter(|id| !crate::agents::KNOWN.iter().any(|(_, c)| c == id));
    for id in known.chain(more) {
        let name = crate::profiles::name_of(&own, &id);
        all.push((format!("Start Agent: {name}"), Action::StartAgent(id)));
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

/// The palette's own commands: the title, and the action as `keybinds` and
/// `ring do` write it.
const COMMANDS: &[(&str, &str)] = &[
    ("New Window", "new_window"),
    ("New Tab", "new_tab"),
    ("New Browser Tab", "open_browser"),
    ("Open File in Editor…", "edit_file"),
    ("Reset Settings to Defaults…", "reset_settings"),
    ("Import Settings From Ghostty…", "import_settings:ghostty"),
    ("Import Settings From Kitty…", "import_settings:kitty"),
    ("Connect Claude Code (agent status)", "connect_agent:claude"),
    ("Connect Codex (agent status)", "connect_agent:codex"),
    (
        "Connect Antigravity (agent status)",
        "connect_agent:antigravity",
    ),
    ("Split Right", "new_split:right"),
    ("Split Down", "new_split:down"),
    ("Split Left", "new_split:left"),
    ("Split Up", "new_split:up"),
    ("Close", "close_surface"),
    ("Close Tab", "close_tab"),
    ("Close Other Tabs", "close_tab:other"),
    ("Close Tabs to the Right", "close_tab:right"),
    ("Close Window", "close_window"),
    ("Close All Windows", "close_all_windows"),
    ("Undo Close", "undo"),
    ("Redo", "redo"),
    ("Next Tab", "next_tab"),
    ("Previous Tab", "previous_tab"),
    ("Last Tab", "last_tab"),
    ("Move Tab Left", "move_tab:-1"),
    ("Move Tab Right", "move_tab:1"),
    ("Move Tab to New Window", "move_tab_to_new_window"),
    ("Move Tab to Space…", "move_to_space"),
    ("Copy Last Command Output", "copy_last_output"),
    ("Send Selection or Output to Agent…", "send_to_agent"),
    ("Fork Agent into New Worktree", "fork_agent"),
    ("Hand Off to Another Agent…", "hand_off"),
    ("Switch Agent Between Chat and Terminal", "toggle_chat"),
    ("Continue an Agent Session…", "chat_history"),
    ("Move Space to Window…", "move_space_to_window"),
    ("Move Space to New Window", "move_space_to_new_window"),
    ("Move Tab to New Space", "move_to_new_space"),
    ("Show All Tabs", "toggle_tab_overview"),
    ("New Space", "new_space"),
    ("Keyboard Shortcuts", "keybind_help"),
    ("Settings", "settings"),
    ("Change Keyboard Shortcuts…", "settings:shortcuts"),
    ("New Worktree…", "new_worktree"),
    (
        "New Worktree From Issue, Pull/Merge Request or Branch…",
        "workspace_from",
    ),
    ("Retry Workspace Setup", "retry_workspace_setup"),
    ("Archive Space…", "archive_space"),
    ("Archived Spaces…", "archived_spaces"),
    ("Open Worktree…", "open_worktree"),
    ("Delete Worktree Checkout…", "delete_worktree"),
    ("Clean Up Worktrees…", "clean_worktrees"),
    ("Helpers of Agents…", "helpers"),
    ("Schedules…", "schedules"),
    ("Schedule a Prompt…", "new_schedule"),
    ("Spending…", "spending"),
    ("MCP, Skills and Plugins…", "extensions"),
    ("Resources: CPU and Memory…", "resources"),
    ("Listening Ports…", "resources:ports"),
    #[cfg(target_os = "macos")]
    ("Start or Stop Dictation", "toggle_dictation"),
    #[cfg(target_os = "macos")]
    ("Dictation Language…", "dictation_language"),
    ("Keep Awake: While Agents Work", "keep_awake:agents"),
    ("Keep Awake: While Ringmaster Is Open", "keep_awake:on"),
    ("Keep Awake: Off", "keep_awake:off"),
    ("Close Space", "close_space"),
    ("Jump to Workspace…", "jump_space"),
    ("Find Nested Repositories…", "find_repositories"),
    ("Open Space In Another App or on the Web…", "open_in"),
    ("Workspace Note…", "workspace_note"),
    ("Workspace Status…", "workspace_status"),
    (
        "Mute or Unmute This Space's Notifications",
        "toggle_space_mute",
    ),
    ("Pin or Unpin This Space", "toggle_space_pin"),
    ("Put This Space to Sleep or Wake It", "toggle_space_sleep"),
    ("Agent Activity", "agent_activity"),
    ("Unread Agent Activity", "unread_activity"),
    ("Agents Needing You", "needs_attention"),
    ("Working Agents", "working_agents"),
    ("Find Files in Project…", "find_project_files"),
    ("Search Text in Project…", "search_project_text"),
    ("Git: Review Changes and Comment…", "review_changes"),
    ("Git: Pull/Merge Request…", "pull_request"),
    ("Git: Commit Staged Changes…", "git_commit"),
    ("Git: Draft Commit Message With Agent…", "draft_commit"),
    ("Git: Review Conflicts…", "review_conflicts"),
    ("Git: Resolve Conflicts With Agent…", "resolve_conflicts"),
    ("Git: Fetch Origin…", "git_fetch"),
    ("Git: Pull Fast-Forward Only…", "git_pull"),
    ("Git: Push Current Branch…", "git_push"),
    ("Git: Commit History", "git_history"),
    ("Git: Branches", "git_branches"),
    ("Git: Stashes", "git_stashes"),
    ("Git: Staged Diff", "git_staged"),
    ("Git: Unstaged Diff", "git_unstaged"),
    ("Git: Working Tree Summary", "git_summary"),
    ("Show Changes", "toggle_panel:changes"),
    ("Show Files", "toggle_panel:files"),
    ("Add SSH Machine…", "add_machine"),
    ("Stop All Background Terminals", "stop_background"),
    (
        "Restart Core (update it; its terminals end)",
        "restart_core",
    ),
    ("Install ring Command (~/.local/bin)", "install_cli"),
    ("What's New", "show_whats_new"),
    ("Welcome", "show_welcome"),
    ("Save Space as Preset…", "save_space_preset"),
    ("Next Space", "next_space"),
    ("Previous Space", "previous_space"),
    ("Move Space Up", "move_space:-1"),
    ("Move Space Down", "move_space:1"),
    ("Next Agent", "next_agent"),
    ("Previous Agent", "previous_agent"),
    ("Next Window", "goto_window:next"),
    ("Previous Window", "goto_window:previous"),
    ("Next Split", "goto_split:next"),
    ("Previous Split", "goto_split:previous"),
    ("Zoom Split", "toggle_split_zoom"),
    ("Toggle Floating Pane", "toggle_floating_pane"),
    ("Equalize Splits", "equalize_splits"),
    ("Copy", "copy_to_clipboard"),
    ("Paste", "paste_from_clipboard"),
    ("Paste Selection", "paste_from_selection"),
    ("Select All", "select_all"),
    ("Copy Link Under Mouse", "copy_url_to_clipboard"),
    ("Copy Title", "copy_title_to_clipboard"),
    ("Find…", "start_search"),
    ("Find Selection", "search_selection"),
    ("Find Next", "navigate_search:next"),
    ("Find Previous", "navigate_search:previous"),
    ("End Find", "end_search"),
    ("Jump to Previous Prompt", "jump_to_prompt:-1"),
    ("Jump to Next Prompt", "jump_to_prompt:1"),
    ("Scroll to Top", "scroll_to_top"),
    ("Scroll to Bottom", "scroll_to_bottom"),
    ("Scroll to Selection", "scroll_to_selection"),
    ("Clear Screen", "clear_screen"),
    ("Reset Terminal", "reset"),
    ("Bigger Text", "increase_font_size"),
    ("Smaller Text", "decrease_font_size"),
    ("Actual Size", "reset_font_size"),
    ("Toggle Full Screen", "toggle_fullscreen"),
    ("Toggle Maximize", "toggle_maximize"),
    ("Float on Top", "toggle_window_float_on_top"),
    ("Toggle Background Opacity", "toggle_background_opacity"),
    ("Toggle Sidebar", "toggle_sidebar"),
    ("Toggle Terminal Mode", "toggle_terminal_mode"),
    ("New Quick Command…", "new_command"),
    ("Go To…", "goto_picker"),
    ("Copy Mode", "copy_mode"),
    ("Swap Split Left", "swap_split:left"),
    ("Swap Split Right", "swap_split:right"),
    ("Swap Split Up", "swap_split:up"),
    ("Swap Split Down", "swap_split:down"),
    ("Rename Space…", "rename_space"),
    ("Toggle Window Decorations", "toggle_window_decorations"),
    ("Reset Window Size", "reset_window_size"),
    ("Hide or Show Ringmaster", "toggle_visibility"),
    ("Quick Terminal", "toggle_quick_terminal"),
    ("Terminal Read-only", "toggle_readonly"),
    ("Secure Keyboard Entry", "toggle_secure_input"),
    ("Mouse Reporting On/Off", "toggle_mouse_reporting"),
    ("Change Terminal Title…", "prompt_surface_title"),
    ("Change Tab Title…", "prompt_tab_title"),
    ("Save Screen to File and Open", "write_screen_file:open"),
    (
        "Save Scrollback to File and Open",
        "write_scrollback_file:open",
    ),
    (
        "Save Selection to File and Open",
        "write_selection_file:open",
    ),
    ("Terminal Inspector", "inspector"),
    ("Open Config", "open_config"),
    ("Open Agents File", "open_agents"),
    ("Reload Config", "reload_config"),
    ("Window Theme: Dark", "set_window_theme:dark"),
    ("Window Theme: Light", "set_window_theme:light"),
    ("Window Theme: System", "set_window_theme:system"),
    ("Check for Updates", "check_for_updates"),
    ("Install Update and Restart", "install_update"),
    ("Quit Ringmaster", "quit"),
];

/// All palette entries: title and the Action it runs.
pub fn entries() -> Vec<(&'static str, Action)> {
    let parsed = |(title, text): &(&'static str, &str)| Some((*title, Action::parse(text).ok()?));
    COMMANDS.iter().filter_map(parsed).collect()
}

/// A palette entry's action as `keybinds` and `ring do` write it.
pub fn written(title: &str, action: &Action) -> Option<String> {
    Some(match action {
        Action::OpenSpace(name) => format!("open_space:{name}"),
        Action::RunCommand(name) => format!("run_command:{name}"),
        Action::EditCommand(name) => format!("edit_command:{name}"),
        Action::StartAgent(cmd) => format!("start_agent:{cmd}"),
        Action::Plugin(id) => format!("plugin:{id}"),
        Action::PluginPane(id) => format!("plugin_pane:{id}"),
        _ => COMMANDS.iter().find(|(t, _)| *t == title)?.1.to_string(),
    })
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Fuzzy score of `title` for `query`: every query character must appear
/// in order (case-insensitive). Higher is better; None = no match.
/// Rewards matches at word starts and runs of consecutive characters.
pub fn score(title: &str, query: &str) -> Option<i32> {
    let query = query.to_lowercase();
    let letters: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).collect();
    score_low(&title.to_lowercase(), &letters)
}

/// `score` of texts that are in lowercase already (many files at once).
pub fn score_low(title: &str, letters: &[char]) -> Option<i32> {
    let mut left = letters.iter();
    let Some(mut want) = left.next() else {
        return Some(0);
    };
    let (mut score, mut gap, mut before, mut run) = (0, 0, None, false);
    for c in title.chars() {
        if c == *want {
            score += 1;
            if before.is_none_or(|b: char| !b.is_alphanumeric()) {
                score += 8;
            }
            if run {
                score += 4;
            }
            // Gaps cost a little, so tighter matches win.
            score -= gap.min(10) / 3;
            match left.next() {
                Some(w) => want = w,
                None => return Some(score),
            }
            (gap, run) = (0, true);
        } else {
            gap += 1;
            run = false;
        }
        before = Some(c);
    }
    None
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
    fn commands_are_written_as_they_are_parsed() {
        let all = entries();
        assert_eq!(all.len(), COMMANDS.len(), "each one parses");
        for (title, action) in all {
            let text = written(title, &action).unwrap();
            assert_eq!(Action::parse(&text), Ok(action), "{title}");
        }
        let run = Action::RunCommand("Tests: fast".into());
        assert_eq!(Action::parse(&written("Run", &run).unwrap()), Ok(run));
        assert_eq!(written("nothing", &Action::NewTab), None);
    }

    #[test]
    fn terminal_mode_is_in_the_palette() {
        let e = entries();
        let i = filter(&e, "terminal mode");
        assert_eq!(e[i[0]].1, Action::ToggleTerminalMode);
        assert!(e.iter().any(|(_, a)| *a == Action::ToggleSidebar));
    }

    /// Files and sessions come in while somebody types and chooses.
    #[test]
    fn what_comes_in_late_moves_no_choice() {
        let place = |title: &str| Place {
            tab: None,
            title: title.into(),
            detail: String::new(),
            to: To::Terminal(title.into()),
            icon: None,
        };
        let open = vec![place("main one"), place("main two")];
        let pool = crate::goto::Pool::new(open, Vec::new(), Some("/p".into()));
        let mut p = Palette::anything(pool);
        let titles = |p: &Palette| -> Vec<String> {
            let rows = p.places.iter().flatten();
            rows.map(|p| p.title.clone()).collect()
        };
        assert_eq!(titles(&p), ["main one", "main two"]);
        p.insert("main.rs");
        assert_eq!(p.place_hits(), [0usize; 0]);
        p.edit(Edit::KillToStart);
        p.insert("main");
        p.selected = 1;
        p.add(|pool| pool.set_files(vec!["src/main".into(), "a.rs".into()]));
        // The file is named exactly so and comes first now.
        assert_eq!(titles(&p), ["main", "main one", "main two"]);
        assert_eq!((p.selected, p.place_hits()), (2, vec![0, 1, 2]));
        assert_eq!(
            p.heads,
            [Some("Files in p".into()), Some("Open".into()), None]
        );
        p.insert(" one");
        assert_eq!((p.selected, titles(&p)), (0, vec!["main one".into()]));
    }

    #[test]
    fn a_number_finds_its_own_row_first() {
        let place = |title: &str| Place {
            tab: None,
            title: title.into(),
            detail: "issue".into(),
            to: To::NewSpace,
            icon: None,
        };
        let mut p = Palette::goto(vec![place("#120  A"), place("#312  B"), place("#12  C")]);
        for typed in ["12", "#12"] {
            p.query = typed.into();
            assert_eq!(p.place_hits()[0], 2, "{typed}");
        }
        p.query = "a".into();
        assert_eq!(p.place_hits(), [0]);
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
