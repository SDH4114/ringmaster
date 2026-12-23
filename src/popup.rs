//! A small menu Ringmaster draws itself (the "+" menu): rows with a logo, a
//! label and keys, headings and separators. Drawn rather than a native
//! menu so agent logos and number keys show the same everywhere.

use crate::engine::action::Action;
use crate::icons::Icon;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Item,
    Heading,
    Separator,
    /// A dim line that explains (what's empty, which keys do what).
    Hint,
}

#[derive(Clone)]
pub struct Entry {
    pub kind: Kind,
    pub label: String,
    /// Shortcut shown at the right ("1", "⌘T").
    pub keys: String,
    pub icon: Option<&'static Icon>,
    pub enabled: bool,
    pub action: Option<Action>,
    /// Typing this digit picks it.
    pub digit: Option<char>,
    /// Dim text at the right that says more (a saved space's folder).
    pub detail: String,
    /// A × on the row runs this (Backspace too, when highlighted).
    pub remove: Option<Action>,
    /// A pencil on the row runs this (a quick command's Edit…).
    pub edit: Option<Action>,
    /// What that button shows instead of the pencil.
    pub edit_symbol: &'static str,
    /// An SF Symbol before the label (when there is no logo).
    pub symbol: Option<&'static str>,
}

impl Entry {
    pub fn item(label: impl Into<String>, action: Action) -> Entry {
        Entry {
            kind: Kind::Item,
            label: label.into(),
            keys: String::new(),
            icon: None,
            enabled: true,
            action: Some(action),
            digit: None,
            detail: String::new(),
            remove: None,
            edit: None,
            edit_symbol: "pencil",
            symbol: None,
        }
    }

    pub fn heading(label: impl Into<String>) -> Entry {
        Entry {
            kind: Kind::Heading,
            enabled: false,
            action: None,
            ..Entry::item(label, Action::Ignore)
        }
    }

    pub fn separator() -> Entry {
        Entry {
            kind: Kind::Separator,
            ..Entry::heading("")
        }
    }

    pub fn hint(label: impl Into<String>) -> Entry {
        Entry {
            kind: Kind::Hint,
            ..Entry::heading(label)
        }
    }

    fn pickable(&self) -> bool {
        self.kind == Kind::Item && self.enabled && self.action.is_some()
    }
}

pub struct Popup {
    pub entries: Vec<Entry>,
    /// The highlighted row (keyboard), if any.
    pub selected: Option<usize>,
    /// Where it hangs from, in pixels: its top right corner (top left
    /// when `from_left`).
    pub anchor: (usize, usize),
    pub from_left: bool,
}

impl Popup {
    /// Numbers 1–9 go to the first pickable items with an icon (agents).
    pub fn new(mut entries: Vec<Entry>, anchor: (usize, usize)) -> Popup {
        let mut n = 0;
        for e in entries.iter_mut() {
            if e.pickable() && e.icon.is_some() && n < 9 {
                n += 1;
                let d = char::from(b'0' + n);
                e.digit = Some(d);
                if e.keys.is_empty() {
                    e.keys = d.to_string();
                }
            }
        }
        Popup {
            entries,
            selected: None,
            anchor,
            from_left: false,
        }
    }

    /// Moves the highlight `delta` pickable rows (wrapping).
    pub fn step(&mut self, delta: i32) {
        let rows: Vec<usize> = (0..self.entries.len())
            .filter(|&i| self.entries[i].pickable())
            .collect();
        if rows.is_empty() {
            return;
        }
        let at = self
            .selected
            .and_then(|s| rows.iter().position(|&r| r == s));
        let n = rows.len() as i32;
        let next = match at {
            Some(i) => (i as i32 + delta).rem_euclid(n),
            None if delta < 0 => n - 1,
            None => 0,
        };
        self.selected = Some(rows[next as usize]);
    }

    /// What row `i` runs, if it can be picked.
    pub fn action_at(&self, i: usize) -> Option<Action> {
        self.entries
            .get(i)
            .filter(|e| e.pickable())
            .and_then(|e| e.action.clone())
    }

    pub fn chosen(&self) -> Option<Action> {
        self.action_at(self.selected?)
    }

    /// What row `i`'s × runs (deleting a saved space).
    pub fn removal_at(&self, i: usize) -> Option<Action> {
        self.entries
            .get(i)
            .filter(|e| e.pickable())
            .and_then(|e| e.remove.clone())
    }

    /// What row `i`'s pencil runs (editing a quick command).
    pub fn edit_at(&self, i: usize) -> Option<Action> {
        self.entries
            .get(i)
            .filter(|e| e.pickable())
            .and_then(|e| e.edit.clone())
    }

    pub fn chosen_removal(&self) -> Option<Action> {
        self.removal_at(self.selected?)
    }

    pub fn by_digit(&self, d: char) -> Option<Action> {
        self.entries
            .iter()
            .find(|e| e.digit == Some(d) && e.pickable())
            .and_then(|e| e.action.clone())
    }
}

/// A pane header's "…" menu; the agent entries only for a pane running a
/// coding agent.
/// `chat`: whether it shows as a chat (None: it can't be one).
pub fn pane_menu(id: u64, floating: bool, agent: bool, chat: Option<bool>) -> Vec<Entry> {
    let mut entries = vec![
        Entry::item("Copy Last Command Output", Action::CopyLastOutput),
        Entry::item("Send to Agent…", Action::SendToAgent(None, None)),
        Entry::item("Move to Space…", Action::MoveToSpace(Some(id))),
        Entry::item("Move to New Space", Action::MoveToNewSpace(Some(id))),
        Entry::item(
            if floating { "Dock Pane" } else { "Float Pane" },
            Action::ToggleFloatingPane,
        ),
    ];
    if let Some(shown) = chat {
        let label = if shown {
            "Show as Terminal"
        } else {
            "Show as Chat"
        };
        entries.insert(
            0,
            Entry {
                symbol: Some(if shown { "terminal" } else { "bubble.left" }),
                ..Entry::item(label, Action::ToggleChat)
            },
        );
        entries.insert(1, Entry::separator());
    }
    if agent {
        entries.push(Entry::item(
            "Fork Agent into New Worktree",
            Action::ForkAgent(Some(id)),
        ));
        entries.push(Entry::item(
            "Hand Off to Another Agent…",
            Action::HandOff(Some(id), None),
        ));
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_menu_targets_clicked_pane_and_limits_agent_actions() {
        let shell = pane_menu(7, false, false, None);
        assert_eq!(shell.len(), 5);
        assert_eq!(shell[0].action, Some(Action::CopyLastOutput));
        assert_eq!(shell[1].action, Some(Action::SendToAgent(None, None)));
        assert_eq!(shell[2].action, Some(Action::MoveToSpace(Some(7))));
        assert_eq!(shell[3].action, Some(Action::MoveToNewSpace(Some(7))));
        assert_eq!(shell[4].label, "Float Pane");
        let agent = pane_menu(8, true, true, None);
        assert_eq!(agent[4].label, "Dock Pane");
        assert_eq!(agent[4].action, Some(Action::ToggleFloatingPane));
        assert_eq!(agent[5].action, Some(Action::ForkAgent(Some(8))));
        assert_eq!(agent[6].action, Some(Action::HandOff(Some(8), None)));
        let chat = pane_menu(8, false, true, Some(true));
        assert_eq!(chat[0].label, "Show as Terminal");
        assert_eq!(chat[0].action, Some(Action::ToggleChat));
        assert_eq!(chat[2].action, Some(Action::CopyLastOutput));
    }

    fn menu() -> Popup {
        let claude = crate::icons::find("claude");
        let mut off = Entry::item("Pi — not installed", Action::StartAgent("pi".into()));
        off.enabled = false;
        off.icon = crate::icons::find("pi");
        Popup::new(
            vec![
                Entry::item("Terminal", Action::NewTab),
                Entry::separator(),
                Entry::heading("Start an agent"),
                Entry {
                    icon: claude,
                    ..Entry::item("Claude Code", Action::StartAgent("claude".into()))
                },
                off,
                Entry {
                    icon: crate::icons::find("codex"),
                    ..Entry::item("Codex", Action::StartAgent("codex".into()))
                },
            ],
            (100, 20),
        )
    }

    #[test]
    fn digits_pick_enabled_agents() {
        let m = menu();
        assert_eq!(m.entries[3].keys, "1");
        assert_eq!(m.entries[4].digit, None, "not installed: no number");
        assert_eq!(m.by_digit('2'), Some(Action::StartAgent("codex".into())));
        assert_eq!(m.by_digit('3'), None);
    }

    #[test]
    fn arrows_skip_headings_and_disabled_rows() {
        let mut m = menu();
        m.step(1);
        assert_eq!(m.chosen(), Some(Action::NewTab));
        m.step(1);
        assert_eq!(m.selected, Some(3));
        m.step(1);
        assert_eq!(m.selected, Some(5), "skips the disabled row");
        m.step(1);
        assert_eq!(m.selected, Some(0), "wraps");
        m.step(-1);
        assert_eq!(m.selected, Some(5));
        assert_eq!(m.action_at(2), None, "a heading does nothing");
        assert_eq!(m.action_at(4), None, "nor a disabled row");
    }

    #[test]
    fn rows_with_a_remove_button() {
        let mut m = Popup::new(
            vec![
                Entry::heading("Saved spaces"),
                Entry {
                    detail: "~/web".into(),
                    remove: Some(Action::DeleteSpacePreset("web".into())),
                    ..Entry::item("web", Action::OpenSpace("web".into()))
                },
                Entry::hint("↵ open"),
            ],
            (0, 0),
        );
        assert_eq!(m.chosen_removal(), None, "nothing highlighted");
        m.step(1);
        assert_eq!(m.selected, Some(1), "skips heading and hint");
        assert_eq!(
            m.chosen_removal(),
            Some(Action::DeleteSpacePreset("web".into()))
        );
        assert_eq!(m.removal_at(2), None, "a hint has no button");
        m.step(1);
        assert_eq!(m.selected, Some(1), "the only row");
    }
}
