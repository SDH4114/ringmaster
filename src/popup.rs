//! A small menu Silk draws itself (the "+" menu): rows with a logo, a
//! label and keys, headings and separators. Drawn rather than a native
//! menu so agent logos and number keys show the same everywhere.

use crate::engine::action::Action;
use crate::icons::Icon;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Item,
    Heading,
    Separator,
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

    pub fn by_digit(&self, d: char) -> Option<Action> {
        self.entries
            .iter()
            .find(|e| e.digit == Some(d) && e.pickable())
            .and_then(|e| e.action.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
