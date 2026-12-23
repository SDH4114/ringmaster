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
    /// Key sequences (`ctrl+a>n=...`), two keys or more.
    sequences: HashMap<Vec<Trigger>, Binding>,
    /// `global:` bindings: work even when Ringmaster is in the background.
    globals: Vec<Trigger>,
    /// Key tables (`name/ctrl+a=...`), active only while activated.
    tables: HashMap<String, Keybinds>,
}

/// Result of looking up the keys typed so far.
#[derive(Debug, PartialEq)]
pub enum SeqMatch<'a> {
    /// A full binding.
    Done(&'a Binding),
    /// The start of a longer sequence: wait for the next key.
    Prefix,
    None,
}

/// Ghostty's macOS defaults (from `ghostty +list-keybinds --default`).
pub const GHOSTTY_DEFAULTS: &str = r#"
keybind = super+shift+,=reload_config
keybind = super+,=settings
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
keybind = super+backslash=toggle_sidebar
keybind = super+shift+backslash=toggle_terminal_mode
keybind = super+p=goto_picker
keybind = super+alt+n=new_space
keybind = super+/=keybind_help
keybind = super+alt+g=toggle_panel:changes
keybind = super+shift+e=toggle_panel:files
keybind = super+alt+]=next_space
keybind = super+alt+[=previous_space
keybind = super+ctrl+]=next_agent
keybind = super+ctrl+[=previous_agent
keybind = super+alt+a=agent_activity
keybind = super+alt+m=toggle_space_mute
keybind = super+alt+o=copy_last_output
keybind = super+l=send_to_agent
keybind = super+alt+s=move_to_space
keybind = super+alt+f=fork_agent
keybind = super+alt+y=hand_off
keybind = super+alt+r=archived_spaces
keybind = super+alt+k=jump_space
keybind = super+alt+t=new_worktree
keybind = super+alt+c=draft_commit
keybind = super+alt+v=review_changes
keybind = super+alt+p=pull_request
keybind = super+alt+b=workspace_from
keybind = super+alt+e=resources
keybind = super+shift+o=find_project_files
keybind = super+alt+shift+f=search_project_text
keybind = ctrl+1=goto_space:1
keybind = ctrl+2=goto_space:2
keybind = ctrl+3=goto_space:3
keybind = ctrl+4=goto_space:4
keybind = ctrl+5=goto_space:5
keybind = ctrl+6=goto_space:6
keybind = ctrl+7=goto_space:7
keybind = ctrl+8=goto_space:8
keybind = ctrl+9=goto_space:9
keybind = super+shift+c=copy_mode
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
keybind = super+ctrl+shift+arrow_up=swap_split:up
keybind = super+ctrl+shift+arrow_down=swap_split:down
keybind = super+ctrl+shift+arrow_left=swap_split:left
keybind = super+ctrl+shift+arrow_right=swap_split:right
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

/// Linux defaults, after Ghostty's GTK ones: app keys are ctrl+shift
/// (plain ctrl+letter belongs to the terminal), tabs alt+digit, splits
/// ctrl+shift+o/e, scrolling shift+page keys like other Linux terminals.
pub const LINUX_DEFAULTS: &str = r#"
keybind = ctrl+shift+,=reload_config
keybind = ctrl+,=settings
keybind = ctrl+shift+c=copy_to_clipboard:mixed
keybind = ctrl+shift+v=paste_from_clipboard
keybind = shift+insert=paste_from_selection
keybind = ctrl+==increase_font_size:1
keybind = ctrl++=increase_font_size:1
keybind = ctrl+-=decrease_font_size:1
keybind = ctrl+0=reset_font_size
keybind = ctrl+shift+j=write_screen_file:paste,plain
keybind = ctrl+shift+alt+j=write_screen_file:open,plain
keybind = ctrl+shift+alt+a=agent_activity
keybind = ctrl+shift+alt+m=toggle_space_mute
keybind = ctrl+shift+alt+o=copy_last_output
keybind = ctrl+shift+l=send_to_agent
keybind = ctrl+shift+alt+s=move_to_space
keybind = ctrl+shift+alt+f=fork_agent
keybind = ctrl+shift+alt+y=hand_off
keybind = ctrl+shift+alt+r=archived_spaces
keybind = ctrl+shift+alt+k=jump_space
keybind = ctrl+shift+alt+t=new_worktree
keybind = ctrl+shift+alt+c=draft_commit
keybind = ctrl+shift+alt+v=review_changes
keybind = ctrl+shift+alt+u=pull_request
keybind = ctrl+shift+alt+b=workspace_from
keybind = ctrl+shift+alt+e=resources
keybind = ctrl+shift+alt+p=find_project_files
keybind = ctrl+shift+alt+g=search_project_text
keybind = shift+arrow_left=adjust_selection:left
keybind = shift+arrow_right=adjust_selection:right
keybind = shift+arrow_up=adjust_selection:up
keybind = shift+arrow_down=adjust_selection:down
keybind = ctrl+shift+tab=previous_tab
keybind = ctrl+tab=next_tab
keybind = ctrl+page_up=previous_tab
keybind = ctrl+page_down=next_tab
keybind = alt+1=goto_tab:1
keybind = alt+2=goto_tab:2
keybind = alt+3=goto_tab:3
keybind = alt+4=goto_tab:4
keybind = alt+5=goto_tab:5
keybind = alt+6=goto_tab:6
keybind = alt+7=goto_tab:7
keybind = alt+8=goto_tab:8
keybind = alt+9=last_tab
keybind = ctrl+enter=toggle_fullscreen
keybind = ctrl+shift+enter=toggle_split_zoom
keybind = ctrl+shift+p=toggle_command_palette
keybind = ctrl+shift+backslash=toggle_sidebar
keybind = ctrl+alt+backslash=toggle_terminal_mode
keybind = ctrl+shift+g=goto_picker
keybind = ctrl+shift+alt+n=new_space
keybind = ctrl+shift+/=keybind_help
keybind = ctrl+alt+g=toggle_panel:changes
keybind = ctrl+alt+e=toggle_panel:files
keybind = ctrl+alt+]=next_space
keybind = ctrl+alt+[=previous_space
keybind = ctrl+shift+alt+]=next_agent
keybind = ctrl+shift+alt+[=previous_agent
keybind = ctrl+1=goto_space:1
keybind = ctrl+2=goto_space:2
keybind = ctrl+3=goto_space:3
keybind = ctrl+4=goto_space:4
keybind = ctrl+5=goto_space:5
keybind = ctrl+6=goto_space:6
keybind = ctrl+7=goto_space:7
keybind = ctrl+8=goto_space:8
keybind = ctrl+9=goto_space:9
keybind = ctrl+shift+x=copy_mode
keybind = ctrl+shift+q=quit
keybind = ctrl+shift+k=clear_screen
keybind = ctrl+shift+a=select_all
keybind = ctrl+shift+z=undo
keybind = ctrl+shift+y=redo
keybind = shift+home=scroll_to_top
keybind = shift+end=scroll_to_bottom
keybind = shift+page_up=scroll_page_up
keybind = shift+page_down=scroll_page_down
keybind = ctrl+shift+page_up=jump_to_prompt:-1
keybind = ctrl+shift+page_down=jump_to_prompt:1
keybind = ctrl+shift+n=new_window
keybind = ctrl+shift+w=close_surface
keybind = ctrl+shift+alt+w=close_tab:this
keybind = alt+f4=close_window
keybind = ctrl+shift+t=new_tab
keybind = ctrl+shift+o=new_split:right
keybind = ctrl+shift+e=new_split:down
keybind = ctrl+super+[=goto_split:previous
keybind = ctrl+super+]=goto_split:next
keybind = ctrl+alt+arrow_up=goto_split:up
keybind = ctrl+alt+arrow_down=goto_split:down
keybind = ctrl+alt+arrow_left=goto_split:left
keybind = ctrl+alt+arrow_right=goto_split:right
keybind = ctrl+super+shift+arrow_up=resize_split:up,10
keybind = ctrl+super+shift+arrow_down=resize_split:down,10
keybind = ctrl+super+shift+arrow_left=resize_split:left,10
keybind = ctrl+super+shift+arrow_right=resize_split:right,10
keybind = ctrl+super+shift+==equalize_splits
keybind = ctrl+alt+shift+arrow_up=swap_split:up
keybind = ctrl+alt+shift+arrow_down=swap_split:down
keybind = ctrl+alt+shift+arrow_left=swap_split:left
keybind = ctrl+alt+shift+arrow_right=swap_split:right
keybind = ctrl+shift+f=start_search
keybind = f3=navigate_search:next
keybind = shift+f3=navigate_search:previous
keybind = ctrl+shift+i=inspector:toggle
"#;

/// This platform's built-in keybinds.
pub const DEFAULTS: &str = if cfg!(target_os = "macos") {
    GHOSTTY_DEFAULTS
} else {
    LINUX_DEFAULTS
};

impl Keybinds {
    pub fn with_defaults() -> Keybinds {
        let mut kb = Keybinds::default();
        for err in kb.apply(DEFAULTS) {
            eprintln!("ring: built-in keybind: {err}");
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
            self.sequences.clear();
            self.globals.clear();
            self.tables.clear();
            return Ok(());
        }
        // `name/` (re)defines the table empty.
        if let Some((name, rest)) = table_of(value) {
            let table = self.tables.entry(name.to_string()).or_default();
            if rest.trim().is_empty() {
                *table = Keybinds::default();
                return Ok(());
            }
            return table.apply_one(rest.trim());
        }
        let (prefixes, value) = split_prefixes(value);
        let [performable, unconsumed, global] = prefixes;
        let (mut keys, action) = split_binding(value)?;
        let text = action.trim().to_string();
        let action = Action::parse(action)?;
        if global && keys.len() > 1 {
            return Err(format!("`{value}`: global: can't be a key sequence"));
        }
        if action == Action::Unbind {
            if keys.len() == 1 {
                let t = keys.remove(0);
                self.globals.retain(|g| *g != t);
                self.map.remove(&t);
            } else {
                self.sequences.remove(&keys);
            }
            return Ok(());
        }
        let binding = Binding {
            action,
            performable,
            unconsumed,
            text,
        };
        if keys.len() == 1 {
            let t = keys.remove(0);
            self.globals.retain(|g| *g != t);
            if global {
                self.globals.push(t.clone());
            }
            self.map.insert(t, binding);
        } else {
            self.sequences.insert(keys, binding);
        }
        Ok(())
    }

    pub fn lookup(&self, trigger: &Trigger) -> Option<&Binding> {
        self.map.get(trigger)
    }

    pub fn has_table(&self, name: &str) -> bool {
        self.tables.contains_key(name)
    }

    /// Like [`Self::lookup_seq`], but first in the active key tables,
    /// innermost (last) first, then in the default bindings.
    /// `catch_all`: also try `catch_all` bindings (callers try every
    /// spelling of a key without it first, then once with it).
    pub fn lookup_in(&self, active: &[String], typed: &[Trigger], catch_all: bool) -> SeqMatch<'_> {
        for name in active.iter().rev() {
            if let Some(table) = self.tables.get(name) {
                match table.find(typed, catch_all) {
                    SeqMatch::None => {}
                    found => return found,
                }
            }
        }
        self.find(typed, catch_all)
    }

    /// Looks up the keys typed so far (`typed` has at least one key). A
    /// sequence prefix wins over a single-key binding of the same key.
    /// `catch_all` matches any single key nothing else in this table does.
    #[cfg(test)]
    pub fn lookup_seq(&self, typed: &[Trigger]) -> SeqMatch<'_> {
        self.find(typed, true)
    }

    fn find(&self, typed: &[Trigger], catch_all: bool) -> SeqMatch<'_> {
        if let Some(b) = self.sequences.get(typed) {
            return SeqMatch::Done(b);
        }
        let is_prefix = self
            .sequences
            .keys()
            .any(|k| k.len() > typed.len() && k.starts_with(typed));
        if is_prefix {
            return SeqMatch::Prefix;
        }
        match typed {
            [one] => self
                .map
                .get(one)
                .or_else(|| {
                    if !catch_all {
                        return None;
                    }
                    self.map.get(&Trigger {
                        mods: 0,
                        key: KeyName::Named("catch_all".into()),
                    })
                })
                .map_or(SeqMatch::None, SeqMatch::Done),
            _ => SeqMatch::None,
        }
    }

    /// `global:` triggers with their bindings.
    pub fn globals(&self) -> Vec<(Trigger, Binding)> {
        self.globals
            .iter()
            .filter_map(|t| Some((t.clone(), self.map.get(t)?.clone())))
            .collect()
    }

    /// The bindings whose trigger passes `keep` (sequences, tables and
    /// globals are dropped): the menu bar while a program takes ⌘ keys.
    pub fn only(&self, keep: impl Fn(&Trigger) -> bool) -> Keybinds {
        Keybinds {
            map: self
                .map
                .iter()
                .filter(|(t, _)| keep(t))
                .map(|(t, b)| (t.clone(), b.clone()))
                .collect(),
            ..Keybinds::default()
        }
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

    /// The keys that do something, or begin a sequence, outside key tables.
    pub fn first_keys(&self) -> std::collections::HashSet<Trigger> {
        let begin = self.sequences.keys().filter_map(|k| k.first());
        self.map.keys().chain(begin).cloned().collect()
    }

    /// Every binding outside key tables, the simplest keys first.
    pub fn list(&self) -> Vec<Bound> {
        let single = self.map.keys().map(std::slice::from_ref);
        let all = single.chain(self.sequences.keys().map(Vec::as_slice));
        let mut out: Vec<Bound> = all.filter_map(|keys| self.bound(keys)).collect();
        out.sort_by_key(|b| {
            let mods: u32 = b.keys.iter().map(|t| t.mods.count_ones()).sum();
            (b.keys.len(), mods, written(&b.keys))
        });
        out
    }

    /// What these keys do, outside key tables.
    pub fn bound(&self, keys: &[Trigger]) -> Option<Bound> {
        let b = match keys {
            [one] => self.map.get(one)?,
            _ => self.sequences.get(keys)?,
        };
        let global = matches!(keys, [one] if self.globals.contains(one));
        let on = [b.performable, b.unconsumed, global];
        let prefix = PREFIXES.iter().zip(on).filter(|(_, on)| *on);
        Some(Bound {
            keys: keys.to_vec(),
            prefix: prefix.map(|(p, _)| *p).collect(),
            text: b.text.clone(),
            action: b.action.clone(),
        })
    }

    /// A longer sequence that begins with these keys: they wait for it.
    pub fn starting(&self, keys: &[Trigger]) -> Option<Bound> {
        let longer = |k: &&Vec<Trigger>| k.len() > keys.len() && k.starts_with(keys);
        let first = self.sequences.keys().filter(longer);
        self.bound(first.min_by_key(|k| written(k))?)
    }

    /// Every binding as (`super+shift+d`, `new_split:down`), sorted.
    pub fn entries(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .map
            .iter()
            .map(|(t, b)| {
                let g = if self.globals.contains(t) {
                    "global:"
                } else {
                    ""
                };
                (format!("{g}{t}"), b.text.clone())
            })
            .chain(self.sequences.iter().map(|(keys, b)| {
                let names: Vec<String> = keys.iter().map(Trigger::to_string).collect();
                (names.join(">"), b.text.clone())
            }))
            .chain(self.tables.iter().flat_map(|(name, t)| {
                t.entries()
                    .into_iter()
                    .map(move |(k, a)| (format!("{name}/{k}"), a))
            }))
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
            // A bare space at the end of a line would be trimmed away.
            KeyName::Char(' ') => write!(f, "space"),
            KeyName::Char(c) => write!(f, "{c}"),
            KeyName::Named(n) => write!(f, "{n}"),
        }
    }
}

/// Keys and what they do.
#[derive(Clone, Debug, PartialEq)]
pub struct Bound {
    /// One, or a sequence of them.
    pub keys: Vec<Trigger>,
    /// What stands before the keys: `global:`, `performable:`...
    pub prefix: String,
    /// The action as written.
    pub text: String,
    pub action: Action,
}

/// Keys as a `keybinds` line has them: `super+t`, `ctrl+a>n`.
pub fn written(keys: &[Trigger]) -> String {
    let all: Vec<String> = keys.iter().map(Trigger::to_string).collect();
    all.join(">")
}

/// The keys a line of `keybinds` binds and the action it gives them; None
/// for comments, `clear`, key tables and lines that don't parse.
pub fn line_keys(line: &str) -> Option<(Vec<Trigger>, &str)> {
    let value = line.trim().strip_prefix("keybind")?.trim_start();
    let value = value.strip_prefix('=')?.trim();
    if table_of(value).is_some() {
        return None;
    }
    let (keys, action) = split_binding(split_prefixes(value).1).ok()?;
    Some((keys, action.trim()))
}

/// `name/binding` is about key table `name`. A `/` after a modifier
/// (`super+/`) is the slash key.
fn table_of(value: &str) -> Option<(&str, &str)> {
    value
        .split_once('/')
        .filter(|(name, _)| !name.is_empty() && !name.contains(['=', '+', '>']))
}

/// Can stand before the keys, in any order.
const PREFIXES: [&str; 3] = ["performable:", "unconsumed:", "global:"];

/// Which of `PREFIXES` `value` starts with, and what follows them.
fn split_prefixes(mut value: &str) -> ([bool; 3], &str) {
    let mut found = [false; 3];
    'more: loop {
        for (i, prefix) in PREFIXES.iter().enumerate() {
            if let Some(rest) = value.strip_prefix(prefix) {
                found[i] = true;
                value = rest;
                continue 'more;
            }
        }
        // Ringmaster has one app per user: `all:` is the same as plain.
        match value.strip_prefix("all:") {
            Some(rest) => value = rest,
            None => return (found, value),
        }
    }
}

/// Splits `keys=action`, where keys is one trigger or a sequence
/// `a>b>c`. The key itself may be `=` or `+` (`super+==...`,
/// `super++=...`), so split at the first `=` that leaves valid keys.
fn split_binding(s: &str) -> Result<(Vec<Trigger>, &str), String> {
    let mut first_err = None;
    for (i, _) in s.match_indices('=') {
        match parse_keys(&s[..i]) {
            Ok(keys) => return Ok((keys, &s[i + 1..])),
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    Err(first_err.unwrap_or_else(|| format!("missing `=` in `{s}`")))
}

/// `a>b>c` → three triggers. A `>` that ends a trigger with nothing
/// after it is the `>` key itself (`shift+>`).
pub fn parse_keys(s: &str) -> Result<Vec<Trigger>, String> {
    let mut parts: Vec<String> = Vec::new();
    for piece in s.split('>') {
        match parts.last_mut() {
            // An empty piece means the previous trigger ended in `>`.
            Some(last) if piece.is_empty() && !last.ends_with('>') => last.push('>'),
            _ => parts.push(piece.to_string()),
        }
    }
    parts.iter().map(|p| parse_trigger(p)).collect()
}

/// ⌘ keys Ringmaster keeps while a program asked for ⌘ keys (mode
/// ?7502, `ring edit`): quitting, windows, tabs, spaces, settings, the
/// palette, the sidebar and its ⌥⌘ screens (review, pull request...).
/// Every other ⌘ key goes to the program.
pub fn kept_from_programs(t: &Trigger) -> bool {
    if t.mods & mods::SUPER == 0 {
        return false;
    }
    if t.mods & mods::CTRL != 0 {
        return true; // ⌃⌘: full screen and Ringmaster's own.
    }
    let shift = t.mods & mods::SHIFT != 0;
    let alt = t.mods & mods::ALT != 0;
    match &t.key {
        KeyName::Char(c) => match c {
            'q' | 'w' | 't' | 'n' | 'h' | 'm' | ',' | '`' | '\\' => true,
            // ⌥⌘F is Find and Replace in the editor.
            _ if alt => *c != 'f',
            '1'..='9' => !shift,
            '[' | ']' => shift,
            'p' => shift,
            _ => false,
        },
        // ⌥⌘ arrows move between splits.
        KeyName::Named(n) => alt && n.starts_with("arrow_"),
    }
}

pub fn parse_trigger(s: &str) -> Result<Trigger, String> {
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
        "catch_all",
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

    #[test]
    fn no_built_in_key_is_bound_twice() {
        for defaults in [GHOSTTY_DEFAULTS, LINUX_DEFAULTS] {
            let mut seen = std::collections::HashSet::new();
            for line in defaults.lines().filter(|l| !l.is_empty()) {
                let (keys, _) = line_keys(line).unwrap_or_else(|| panic!("{line}"));
                assert!(seen.insert(keys), "{line}");
            }
        }
    }

    #[test]
    fn a_space_reads_back_as_it_is_written() {
        let t = parse_trigger("ctrl+space").unwrap();
        assert_eq!(t.to_string(), "ctrl+space");
        assert_eq!(parse_trigger(t.to_string().trim()), Ok(t));
    }

    #[test]
    fn lines_say_which_keys_they_bind() {
        let keys = |l: &str| line_keys(l).map(|(k, a)| (written(&k), a.to_string()));
        let some = |k: &str, a: &str| Some((k.to_string(), a.to_string()));
        assert_eq!(
            keys("keybind = cmd+shift+t=undo"),
            some("shift+super+t", "undo")
        );
        assert_eq!(keys("  keybind=super+==x:a=b"), some("super+=", "x:a=b"));
        assert_eq!(
            keys("keybind = global:ctrl+a>n=new_tab"),
            some("ctrl+a>n", "new_tab")
        );
        assert_eq!(
            keys("keybind = super+/=keybind_help"),
            some("super+/", "keybind_help")
        );
        for other in [
            "",
            "# keybind = super+k=undo",
            "keybind = clear",
            "keybind = vi/k=undo",
            "keybind = nope+k=undo",
        ] {
            assert_eq!(keys(other), None, "{other}");
        }
    }

    #[test]
    fn lists_what_is_bound_with_its_prefixes() {
        let mut kb = Keybinds::default();
        let errors = kb.apply("keybind = global:unconsumed:super+k=clear_screen\nkeybind = ctrl+a>n=new_tab\nkeybind = vi/k=undo");
        assert!(errors.is_empty(), "{errors:?}");
        let all: Vec<String> = kb
            .list()
            .iter()
            .map(|b| format!("{}{}={}", b.prefix, written(&b.keys), b.text))
            .collect();
        assert_eq!(
            all,
            ["unconsumed:global:super+k=clear_screen", "ctrl+a>n=new_tab"]
        );
        let first = parse_trigger("ctrl+a").unwrap();
        assert_eq!(kb.bound(std::slice::from_ref(&first)), None);
        assert_eq!(
            kb.starting(std::slice::from_ref(&first)).unwrap().text,
            "new_tab"
        );
    }

    #[test]
    fn programs_get_editing_keys_but_not_window_keys() {
        let t = |s: &str| parse_trigger(s).unwrap();
        for kept in [
            "super+q",
            "super+w",
            "super+t",
            "super+n",
            "super+1",
            "super+comma",
            "super+shift+bracket_left",
            "super+shift+p",
            "super+alt+arrow_left",
            "super+ctrl+f",
            "super+backslash",
            // Ringmaster's screens: a pull request, a review...
            "super+alt+p",
            "super+alt+v",
        ] {
            assert!(kept_from_programs(&t(kept)), "{kept}");
        }
        for given in [
            "super+s",
            "super+z",
            "super+shift+z",
            "super+d",
            "super+f",
            "super+c",
            "super+v",
            "super+a",
            "super+slash",
            "super+l",
            "super+shift+k",
            "super+arrow_left",
            "super+enter",
            "super+bracket_left",
            // Find and Replace of `ring edit`.
            "super+alt+f",
            "ctrl+g",
            "alt+arrow_up",
        ] {
            assert!(!kept_from_programs(&t(given)), "{given}");
        }
    }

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
        assert_eq!(kb.apply(LINUX_DEFAULTS), Vec::<String>::new());
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn linux_defaults_use_ctrl_shift() {
        let kb = Keybinds::with_defaults();
        let key = |a: &Action| kb.triggers_for(a).first().map(|t| t.to_string());
        assert_eq!(
            key(&Action::NewSplit(crate::engine::layout::Direction::Right)).as_deref(),
            Some("ctrl+shift+o")
        );
        assert_eq!(key(&Action::NewTab).as_deref(), Some("ctrl+shift+t"));
        assert_eq!(
            key(&Action::PasteFromClipboard).as_deref(),
            Some("ctrl+shift+v")
        );
        // Nothing on plain ctrl+letter: those belong to the shell.
        for c in 'a'..='z' {
            let t = parse_trigger(&format!("ctrl+{c}")).unwrap();
            assert!(kb.lookup(&t).is_none(), "ctrl+{c} is bound");
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn terminal_mode_and_sidebar_keys() {
        let kb = Keybinds::with_defaults();
        assert_eq!(
            kb.lookup(&t(mods::SUPER | mods::SHIFT, '\\'))
                .unwrap()
                .action,
            Action::ToggleTerminalMode
        );
        assert_eq!(
            kb.lookup(&t(mods::SUPER, '\\')).unwrap().action,
            Action::ToggleSidebar
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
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
    #[cfg(target_os = "macos")]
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

    #[test]
    fn key_sequences() {
        let mut kb = Keybinds::default();
        assert!(
            kb.apply("keybind = ctrl+a>n=new_tab\nkeybind = ctrl+a>ctrl+a>c=clear_screen")
                .is_empty()
        );
        let ctrl_a = Trigger {
            mods: mods::CTRL,
            key: KeyName::Char('a'),
        };
        let n = Trigger {
            mods: 0,
            key: KeyName::Char('n'),
        };
        let c = Trigger {
            mods: 0,
            key: KeyName::Char('c'),
        };
        assert_eq!(
            kb.lookup_seq(std::slice::from_ref(&ctrl_a)),
            SeqMatch::Prefix
        );
        assert!(matches!(
            kb.lookup_seq(&[ctrl_a.clone(), n.clone()]),
            SeqMatch::Done(b) if b.action == Action::NewTab
        ));
        assert_eq!(
            kb.lookup_seq(&[ctrl_a.clone(), ctrl_a.clone()]),
            SeqMatch::Prefix
        );
        assert!(matches!(
            kb.lookup_seq(&[ctrl_a.clone(), ctrl_a.clone(), c]),
            SeqMatch::Done(_)
        ));
        assert_eq!(
            kb.lookup_seq(&[ctrl_a.clone(), ctrl_a.clone(), n.clone()]),
            SeqMatch::None
        );
        assert!(kb.apply("keybind = ctrl+a>n=unbind").is_empty());
        assert_eq!(kb.lookup_seq(&[ctrl_a, n]), SeqMatch::None);
    }

    #[test]
    fn greater_than_key_is_not_a_sequence() {
        let mut kb = Keybinds::default();
        assert!(kb.apply("keybind = shift+>=new_tab").is_empty());
        let t = Trigger {
            mods: mods::SHIFT,
            key: KeyName::Char('>'),
        };
        assert!(kb.lookup(&t).is_some());
    }

    #[test]
    fn global_bindings() {
        let mut kb = Keybinds::default();
        assert!(
            kb.apply("keybind = global:super+grave=toggle_quick_terminal")
                .is_empty()
        );
        let g = kb.globals();
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].1.action, Action::ToggleQuickTerminal);
        // Also a normal binding while Ringmaster is focused.
        assert!(kb.lookup(&g[0].0).is_some());
        assert!(!kb.apply("keybind = global:a>b=new_tab").is_empty());
        assert!(kb.apply("keybind = all:super+t=new_tab").is_empty());
    }

    #[test]
    fn key_tables() {
        let mut kb = Keybinds::with_defaults();
        let errs = kb.apply(
            "keybind = resize/h=resize_split:left,10\n\
             keybind = resize/escape=deactivate_key_table\n\
             keybind = resize/catch_all=ignore\n\
             keybind = super+r=activate_key_table:resize",
        );
        assert!(errs.is_empty(), "{errs:?}");
        assert!(kb.has_table("resize"));
        let h = Trigger {
            mods: 0,
            key: KeyName::Char('h'),
        };
        let x = Trigger {
            mods: 0,
            key: KeyName::Char('x'),
        };
        let table = vec!["resize".to_string()];
        assert!(matches!(
            kb.lookup_in(&table, std::slice::from_ref(&h), true),
            SeqMatch::Done(b) if b.action == Action::ResizeSplit(crate::engine::layout::Direction::Left, 10)
        ));
        // catch_all swallows other keys inside the table...
        assert!(matches!(
            kb.lookup_in(&table, std::slice::from_ref(&x), true),
            SeqMatch::Done(b) if b.action == Action::Ignore
        ));
        // ...and outside it, `h` is just a key.
        assert_eq!(kb.lookup_in(&[], &[h], true), SeqMatch::None);
        // Default bindings still work while a table is active.
        let super_k = Trigger {
            mods: mods::SUPER,
            key: KeyName::Char('k'),
        };
        assert!(matches!(
            kb.lookup_in(&table, &[super_k], true),
            SeqMatch::Done(_)
        ));
        // `name/` clears it; the slash key still binds normally.
        assert!(
            kb.apply("keybind = resize/\nkeybind = super+/=new_tab")
                .is_empty()
        );
        assert_eq!(kb.lookup_in(&table, &[x], true), SeqMatch::None);
    }
}
