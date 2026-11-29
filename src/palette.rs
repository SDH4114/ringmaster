//! Command palette (Ghostty's toggle_command_palette): every Action with a
//! readable name, filtered by fuzzy typing.

use crate::engine::action::{Action, CloseTabMode, SplitTarget, TabTarget, WriteMode, WriteWhat};
use crate::engine::layout::Direction;

/// Open palette state of a window.
pub struct Palette {
    pub query: String,
    /// Index into the filtered list.
    pub selected: usize,
    /// Set when the palette asks for text instead of an action.
    pub ask: Option<Ask>,
    /// Set for the Go To picker: places to jump to instead of actions.
    pub places: Option<Vec<Place>>,
}

/// A Go To destination: a pane (agent or shell) or a background terminal.
pub struct Place {
    pub title: String,
    /// Where it is and its status, shown on the right.
    pub detail: String,
    pub to: crate::sidebar::Click<winit::window::WindowId, crate::engine::layout::PaneId>,
}

/// A question shown in the palette (Silk's own text input; no system
/// dialogs).
pub struct Ask {
    pub label: String,
    pub then: Answer,
}

/// What the typed text is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    /// A pane's title (`window = true`: the tab's).
    Title {
        pane: crate::engine::layout::PaneId,
        window: bool,
    },
    /// The name of the current space.
    SpaceName,
}

impl Palette {
    pub fn new() -> Palette {
        Palette {
            query: String::new(),
            selected: 0,
            ask: None,
            places: None,
        }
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
            query: current,
            selected: 0,
            ask: Some(Ask { label, then }),
            places: None,
        }
    }
}

/// Palette entries plus every plugin's actions and panes.
pub fn with_plugins() -> Vec<(String, Action)> {
    let mut all: Vec<(String, Action)> = entries()
        .into_iter()
        .map(|(t, a)| (t.to_string(), a))
        .collect();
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
    use Action::*;
    vec![
        ("New Window", NewWindow),
        ("New Tab", NewTab),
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
        ("Show All Tabs", ToggleTabOverview),
        ("New Space", NewSpace),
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
        ("Go To Agent or Terminal…", GotoPicker),
        ("Copy Mode", CopyMode),
        ("Swap Split Left", SwapSplit(Direction::Left)),
        ("Swap Split Right", SwapSplit(Direction::Right)),
        ("Swap Split Up", SwapSplit(Direction::Up)),
        ("Swap Split Down", SwapSplit(Direction::Down)),
        ("Rename Space…", RenameSpace),
        ("Toggle Window Decorations", ToggleWindowDecorations),
        ("Reset Window Size", ResetWindowSize),
        ("Hide or Show Silk", ToggleVisibility),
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
        ("Quit Silk", Quit),
    ]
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
            assert!(!matches!(action, Action::NotYet(_)), "{title}");
        }
    }
}
