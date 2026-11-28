//! Keybindings in Ghostty syntax: `keybind = super+shift+,=reload_config`.
//! Ghostty's macOS defaults are built in; the user's `keybinds` file is
//! applied on top (later lines win, `keybind = clear` drops everything).

use std::collections::HashMap;

use super::action::Action;

pub mod mods {
    pub const SHIFT: u8 = 1;
    pub const CTRL: u8 = 1 << 1;
    pub const ALT: u8 = 1 << 2;
    pub const SUPER: u8 = 1 << 3;
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum KeyName {
    /// A printable key, lowercase, as it is without modifiers.
    Char(char),
    /// Named key in Ghostty spelling: `arrow_up`, `page_down`, `f5`...
    Named(String),
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Trigger {
    pub mods: u8,
    pub key: KeyName,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub action: Action,
    /// Only consume the key if the action actually did something.
    pub performable: bool,
    /// Run the action and still send the key to the program.
    pub unconsumed: bool,
    /// The action as written (`increase_font_size:1`), for listings.
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct Keybinds {
    map: HashMap<Trigger, Binding>,
}

/// Ghostty's macOS defaults (from `ghostty +list-keybinds --default`).
pub const GHOSTTY_DEFAULTS: &str = r#"
keybind = super+shift+,=reload_config
keybind = super+,=open_config
keybind = super+c=copy_to_clipboard:mixed
keybind = super+v=paste_from_clipboard
keybind = super+==increase_font_size:1
keybind = super++=increase_font_size:1
keybind = super+-=decrease_font_size:1
keybind = super+0=reset_font_size
keybind = super+ctrl+shift+j=write_screen_file:copy,plain
keybind = super+shift+j=write_screen_file:paste,plain
keybind = super+alt+shift+j=write_screen_file:open,plain
keybind = shift+arrow_left=adjust_selection:left
keybind = shift+arrow_right=adjust_selection:right
keybind = shift+arrow_up=adjust_selection:up
keybind = shift+arrow_down=adjust_selection:down
keybind = shift+page_up=adjust_selection:page_up
keybind = shift+page_down=adjust_selection:page_down
keybind = shift+home=adjust_selection:home
keybind = shift+end=adjust_selection:end
keybind = ctrl+shift+tab=previous_tab
keybind = ctrl+tab=next_tab
keybind = super+1=goto_tab:1
keybind = super+2=goto_tab:2
keybind = super+3=goto_tab:3
keybind = super+4=goto_tab:4
keybind = super+5=goto_tab:5
keybind = super+6=goto_tab:6
keybind = super+7=goto_tab:7
keybind = super+8=goto_tab:8
keybind = super+9=last_tab
keybind = super+enter=toggle_fullscreen
keybind = super+shift+enter=toggle_split_zoom
keybind = super+shift+p=toggle_command_palette
keybind = super+q=quit
keybind = super+k=clear_screen
keybind = super+a=select_all
keybind = super+shift+t=undo
keybind = super+z=undo
keybind = super+shift+z=redo
keybind = super+home=scroll_to_top
keybind = super+end=scroll_to_bottom
keybind = super+page_up=scroll_page_up
keybind = super+page_down=scroll_page_down
keybind = super+j=scroll_to_selection
keybind = super+shift+arrow_up=jump_to_prompt:-1
keybind = super+shift+arrow_down=jump_to_prompt:1
keybind = super+n=new_window
keybind = super+w=close_surface
keybind = super+alt+w=close_tab:this
keybind = super+shift+w=close_window
keybind = super+alt+shift+w=close_all_windows
keybind = super+t=new_tab
keybind = super+shift+[=previous_tab
keybind = super+shift+]=next_tab
keybind = super+d=new_split:right
keybind = super+shift+d=new_split:down
keybind = super+[=goto_split:previous
keybind = super+]=goto_split:next
keybind = super+alt+arrow_up=goto_split:up
keybind = super+alt+arrow_down=goto_split:down
keybind = super+alt+arrow_left=goto_split:left
keybind = super+alt+arrow_right=goto_split:right
keybind = super+ctrl+arrow_up=resize_split:up,10
keybind = super+ctrl+arrow_down=resize_split:down,10
keybind = super+ctrl+arrow_left=resize_split:left,10
keybind = super+ctrl+arrow_right=resize_split:right,10
keybind = super+ctrl+==equalize_splits
keybind = super+arrow_up=jump_to_prompt:-1
keybind = super+arrow_down=jump_to_prompt:1
keybind = super+f=start_search
keybind = super+e=search_selection
keybind = super+shift+f=end_search
keybind = super+g=navigate_search:next
keybind = super+shift+g=navigate_search:previous
keybind = super+alt+i=inspector:toggle
keybind = super+ctrl+f=toggle_fullscreen
keybind = super+shift+v=paste_from_selection
keybind = super+arrow_right=text:\x05
keybind = super+arrow_left=text:\x01
keybind = super+backspace=text:\x15
keybind = alt+arrow_left=esc:b
keybind = alt+arrow_right=esc:f
"#;

impl Keybinds {
    pub fn with_defaults() -> Keybinds {
        let mut kb = Keybinds::default();
        for err in kb.apply(GHOSTTY_DEFAULTS) {
            eprintln!("silk: built-in keybind: {err}");
        }
        kb
    }

    /// Applies config lines on top of the current bindings. Returns errors
    /// (one per bad line) instead of failing, so one typo doesn't kill all
    /// the user's bindings.
    pub fn apply(&mut self, text: &str) -> Vec<String> {
        let mut errors = Vec::new();
        for (n, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some(value) = line.strip_prefix("keybind").map(str::trim_start) else {
                errors.push(format!("line {}: expected `keybind = ...`", n + 1));
                continue;
            };
            let Some(value) = value.strip_prefix('=') else {
                errors.push(format!("line {}: expected `keybind = ...`", n + 1));
                continue;
            };
            if let Err(e) = self.apply_one(value.trim()) {
                errors.push(format!("line {}: {e}", n + 1));
            }
        }
        errors
    }

    fn apply_one(&mut self, value: &str) -> Result<(), String> {
        if value == "clear" {
            self.map.clear();
            return Ok(());
        }
        let mut value = value;
        let mut performable = false;
        let mut unconsumed = false;
        loop {
            if let Some(rest) = value.strip_prefix("performable:") {
                performable = true;
                value = rest;
            } else if let Some(rest) = value.strip_prefix("unconsumed:") {
                unconsumed = true;
                value = rest;
            } else if value.starts_with("global:") || value.starts_with("all:") {
                return Err(format!("`{value}`: global:/all: are not supported yet"));
            } else {
                break;
            }
        }
        let (trigger, action) = split_binding(value)?;
        let text = action.trim().to_string();
        let action = Action::parse(action)?;
        if action == Action::Unbind {
            self.map.remove(&trigger);
        } else {
            self.map.insert(
                trigger,
                Binding {
                    action,
                    performable,
                    unconsumed,
                    text,
                },
            );
        }
        Ok(())
    }

    pub fn lookup(&self, trigger: &Trigger) -> Option<&Binding> {
        self.map.get(trigger)
    }

    /// Keys bound to `action`, fewest modifiers first (stable order), for
    /// showing in menus.
    pub fn triggers_for(&self, action: &Action) -> Vec<Trigger> {
        let mut out: Vec<Trigger> = self
            .map
            .iter()
            .filter(|(_, b)| b.action == *action && !b.performable && !b.unconsumed)
            .map(|(t, _)| t.clone())
            .collect();
        out.sort_by_key(|t| (t.mods.count_ones(), t.to_string()));
        out
    }

    /// Every binding as (`super+shift+d`, `new_split:down`), sorted.
    pub fn entries(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .map
            .iter()
            .map(|(t, b)| (t.to_string(), b.text.clone()))
            .collect();
        out.sort();
        out
    }
}

impl std::fmt::Display for Trigger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (bit, name) in [
            (mods::CTRL, "ctrl"),
            (mods::ALT, "alt"),
            (mods::SHIFT, "shift"),
            (mods::SUPER, "super"),
        ] {
            if self.mods & bit != 0 {
                write!(f, "{name}+")?;
            }
        }
        match &self.key {
            KeyName::Char(c) => write!(f, "{c}"),
            KeyName::Named(n) => write!(f, "{n}"),
        }
    }
}

/// Splits `trigger=action`. The key itself may be `=` or `+`
/// (`super+==...`, `super++=...`), so split at the first `=` that leaves
/// a valid trigger on the left.
fn split_binding(s: &str) -> Result<(Trigger, &str), String> {
    // `a>b` is a key sequence (a trailing `>` would just be the `>` key).
    if let Some(eq) = s.find('=')
        && s[..eq.saturating_sub(1)].contains('>')
    {
        return Err(format!("`{s}`: key sequences are not supported yet"));
    }
    let mut first_err = None;
    for (i, _) in s.match_indices('=') {
        match parse_trigger(&s[..i]) {
            Ok(trigger) => return Ok((trigger, &s[i + 1..])),
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    Err(first_err.unwrap_or_else(|| format!("missing `=` in `{s}`")))
}

fn parse_trigger(s: &str) -> Result<Trigger, String> {
    let mut mods = 0u8;
    let mut rest = s;
    // Peel `mod+` prefixes; whatever remains is the key (which may be `+`).
    while let Some((head, tail)) = rest.split_once('+') {
        if tail.is_empty() {
            break; // the key is '+' itself, e.g. `super++`
        }
        mods |= match head.to_ascii_lowercase().as_str() {
            "shift" => mods::SHIFT,
            "ctrl" | "control" => mods::CTRL,
            "alt" | "opt" | "option" => mods::ALT,
            "super" | "cmd" | "command" => mods::SUPER,
            other => return Err(format!("unknown modifier `{other}` in `{s}`")),
        };
        rest = tail;
    }
    Ok(Trigger {
        mods,
        key: parse_key(rest)?,
    })
}

fn parse_key(s: &str) -> Result<KeyName, String> {
    let mut chars = s.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Ok(KeyName::Char(c.to_lowercase().next().unwrap_or(c)));
    }
    let lower = s.to_ascii_lowercase();
    if let Some(d) = lower.strip_prefix("digit_")
        && let [b @ b'0'..=b'9'] = d.as_bytes()
    {
        return Ok(KeyName::Char(*b as char));
    }
    let named = match lower.as_str() {
        "space" => return Ok(KeyName::Char(' ')),
        "comma" => return Ok(KeyName::Char(',')),
        "period" => return Ok(KeyName::Char('.')),
        "slash" => return Ok(KeyName::Char('/')),
        "semicolon" => return Ok(KeyName::Char(';')),
        "quote" => return Ok(KeyName::Char('\'')),
        "minus" => return Ok(KeyName::Char('-')),
        "equal" => return Ok(KeyName::Char('=')),
        "bracket_left" => return Ok(KeyName::Char('[')),
        "bracket_right" => return Ok(KeyName::Char(']')),
        "backslash" => return Ok(KeyName::Char('\\')),
        "backquote" | "grave" => return Ok(KeyName::Char('`')),
        "return" => "enter",
        "esc" => "escape",
        n => n,
    };
    const KNOWN: &[&str] = &[
        "enter",
        "tab",
        "backspace",
        "escape",
        "delete",
        "insert",
        "home",
        "end",
        "page_up",
        "page_down",
        "arrow_up",
        "arrow_down",
        "arrow_left",
        "arrow_right",
    ];
    let is_fkey = named
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n));
    if KNOWN.contains(&named) || is_fkey {
        Ok(KeyName::Named(named.to_string()))
    } else {
        Err(format!("unknown key `{s}`"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(mods: u8, c: char) -> Trigger {
        Trigger {
            mods,
            key: KeyName::Char(c),
        }
    }

    #[test]
    fn defaults_parse_cleanly() {
        let mut kb = Keybinds::default();
        assert_eq!(kb.apply(GHOSTTY_DEFAULTS), Vec::<String>::new());
    }

    #[test]
    fn tricky_triggers() {
        let kb = Keybinds::with_defaults();
        assert_eq!(
            kb.lookup(&t(mods::SUPER, '=')).unwrap().action,
            Action::IncreaseFontSize(1.0)
        );
        assert_eq!(
            kb.lookup(&t(mods::SUPER, '+')).unwrap().action,
            Action::IncreaseFontSize(1.0)
        );
        assert_eq!(
            kb.lookup(&t(mods::SUPER | mods::SHIFT, ','))
                .unwrap()
                .action,
            Action::ReloadConfig
        );
        let left = Trigger {
            mods: mods::SUPER,
            key: KeyName::Named("arrow_left".into()),
        };
        assert_eq!(kb.lookup(&left).unwrap().action, Action::Text(vec![0x01]));
    }

    #[test]
    fn user_overrides_unbind_and_clear() {
        let mut kb = Keybinds::with_defaults();
        let errors = kb.apply(
            "# comment\nkeybind = super+k=unbind\nkeybind = ctrl+shift+c=copy_to_clipboard\nkeybind = bogus\n",
        );
        assert_eq!(errors.len(), 1);
        assert!(kb.lookup(&t(mods::SUPER, 'k')).is_none());
        assert!(kb.lookup(&t(mods::CTRL | mods::SHIFT, 'c')).is_some());
        kb.apply("keybind = clear");
        assert!(kb.lookup(&t(mods::SUPER, 'c')).is_none());
    }

    #[test]
    fn reverse_lookup_and_listing() {
        let kb = Keybinds::with_defaults();
        let t = kb.triggers_for(&Action::NewSplit(crate::engine::layout::Direction::Down));
        assert_eq!(t[0].to_string(), "shift+super+d");
        let names: Vec<String> = kb
            .triggers_for(&Action::IncreaseFontSize(1.0))
            .iter()
            .map(|t| t.to_string())
            .collect();
        assert_eq!(names, ["super++", "super+="]);
        assert!(kb.triggers_for(&Action::Reset).is_empty());
        let entries = kb.entries();
        assert!(entries.contains(&("super+d".to_string(), "new_split:right".to_string())));
    }

    #[test]
    fn prefixes() {
        let mut kb = Keybinds::default();
        assert!(
            kb.apply("keybind = performable:ctrl+c=copy_to_clipboard")
                .is_empty()
        );
        assert!(kb.lookup(&t(mods::CTRL, 'c')).unwrap().performable);
    }
}
