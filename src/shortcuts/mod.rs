//! Settings > Shortcuts: every command with its keys, and the changes a
//! person makes to them. They go into the person's own files: `keybinds`
//! (only the lines about the keys in question change; comments and the rest
//! stay) and, for a quick command's hotkey, `commands.toml`. Pure, apart
//! from reading and writing those files.

pub mod view;

use std::collections::HashMap;
use std::path::Path;

use winit::keyboard::Key;

use crate::engine::action::Action;
use crate::engine::keybind::{self, Bound, KeyName, Keybinds, Trigger, mods, written};
use crate::palette::{self, Palette};
use crate::quickcmd::{self, QuickCommand};

/// The section of Settings.
pub const SECTION: &str = "Shortcuts";

/// Where commands are listed: by their name, or (`git_`) by how it begins.
/// The last group takes the rest.
const GROUPS: &[(&str, &[&str])] = &[
    (
        "Tabs and Windows",
        &[
            "new_tab",
            "next_tab",
            "previous_tab",
            "last_tab",
            "goto_tab",
            "move_tab",
            "move_tab_to_new_window",
            "close_tab",
            "close_surface",
            "close_window",
            "close_all_windows",
            "undo",
            "redo",
            "toggle_tab_overview",
            "prompt_",
            "new_window",
            "goto_window",
            "toggle_fullscreen",
            "toggle_maximize",
            "toggle_window_",
            "toggle_visibility",
            "toggle_quick_terminal",
            "reset_window_size",
        ],
    ),
    (
        "Panes",
        &[
            "new_split",
            "goto_split",
            "resize_split",
            "swap_split",
            "equalize_splits",
            "toggle_split_zoom",
            "toggle_floating_pane",
        ],
    ),
    (
        "Agents",
        &[
            "start_agent",
            "start_chat",
            "start_template",
            "agent_",
            "connect_agent",
            "next_agent",
            "previous_agent",
            "toggle_chat",
            "chat_history",
            "fork_agent",
            "hand_off",
            "send_to_agent",
            "unread_activity",
            "needs_attention",
            "working_agents",
            "keep_awake",
            "toggle_dictation",
            "dictation_language",
        ],
    ),
    (
        "Spaces",
        &[
            "new_space",
            "next_space",
            "previous_space",
            "goto_space",
            "open_in",
            "move_",
            "close_space",
            "rename_space",
            "jump_space",
            "save_space_preset",
            "open_space",
            "open_worktree",
            "archive_space",
            "archived_spaces",
            "restore_archive",
            "new_worktree",
            "delete_worktree",
            "clean_worktrees",
            "workspace_",
            "retry_workspace_setup",
            "toggle_space_mute",
            "toggle_space_pin",
            "toggle_space_sleep",
            "add_machine",
        ],
    ),
    (
        "Git and Files",
        &[
            "git_",
            "draft_commit",
            "review_changes",
            "pull_request",
            "review_conflicts",
            "resolve_conflicts",
            "toggle_panel",
            "find_",
            "search_project_text",
            "edit_file",
        ],
    ),
    (
        "Text and Scrolling",
        &[
            "copy_",
            "paste_",
            "select_all",
            "adjust_selection",
            "start_search",
            "search",
            "search_selection",
            "navigate_search",
            "end_search",
            "jump_to_prompt",
            "scroll_",
            "clear_screen",
            "reset",
            "increase_font_size",
            "decrease_font_size",
            "reset_font_size",
            "set_font_size",
            "write_",
        ],
    ),
    (
        "Quick Commands and Plugins",
        &[
            "run_command",
            "new_command",
            "edit_command",
            "plugin",
            "plugin_pane",
        ],
    ),
    ("Sent to Programs", &["text", "csi", "esc"]),
    ("Ringmaster", &[]),
];

fn group_of(action: &str) -> &'static str {
    let name = action.split(':').next().unwrap_or(action);
    let holds = |(_, names): &&(&str, &[&str])| {
        names.iter().any(|n| match n.ends_with('_') {
            true => name.starts_with(n),
            false => name == *n,
        })
    };
    let found = GROUPS.iter().find(holds).or(GROUPS.last());
    found.map_or("", |(group, _)| group)
}

/// A command and its keys.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub title: String,
    /// As written in `keybinds`: `new_split:right`.
    pub action: String,
    pub group: &'static str,
    pub keys: Vec<Bound>,
    /// Its keys aren't the built-in ones.
    pub changed: bool,
    /// Built-in keys of it that do something else now: the key and what.
    pub lost: Vec<(String, String)>,
}

/// Keys as they are shown: `⌘T`, `⌃A N`.
pub fn label(keys: &[Trigger]) -> String {
    let all: Vec<String> = keys.iter().map(crate::menu::trigger_label).collect();
    all.join(" ")
}

/// Every command there is: those of the palette (`commands`) and whatever
/// else has a key.
pub fn rows(commands: &[(String, Action)], files: &Files) -> Vec<Row> {
    let id = |a: &Action| format!("{a:?}");
    let now = files.binds();
    let built_in = Keybinds::with_defaults();
    let mut keys: HashMap<String, Vec<Bound>> = HashMap::new();
    let mut first: HashMap<String, Vec<Bound>> = HashMap::new();
    let mut listed: Vec<(String, String, String)> = Vec::new();
    for (title, action) in commands {
        if let Some(text) = palette::written(title, action) {
            listed.push((id(action), title.clone(), text));
        }
    }
    let palette = listed.len();
    for (all, to) in [(now.list(), &mut keys), (built_in.list(), &mut first)] {
        for b in all {
            let id = id(&b.action);
            if !listed.iter().any(|(i, ..)| *i == id) {
                listed.push((id.clone(), palette::readable(&b.text), b.text.clone()));
            }
            to.entry(id).or_default().push(b);
        }
    }
    // The palette's commands in its order, the others by name.
    listed[palette..].sort_by(|a, b| a.2.cmp(&b.2));
    let names: HashMap<String, String> = listed
        .iter()
        .map(|(id, title, _)| (id.clone(), title.clone()))
        .collect();
    let hotkeys: Vec<Vec<Trigger>> = files.commands.iter().filter_map(hotkey).collect();
    let mut out: Vec<Row> = listed
        .into_iter()
        .map(|(id, title, action)| {
            let keys = keys.remove(&id).unwrap_or_default();
            let first = first.remove(&id).unwrap_or_default();
            let mine = |b: &&Bound| !hotkeys.contains(&b.keys);
            let changed = keys.iter().filter(mine).ne(first.iter());
            let lost = first
                .iter()
                .filter_map(|b| now.bound(&b.keys))
                .filter(|b| !keys.contains(b))
                .map(|b| (label(&b.keys), name_of(&names, &b)))
                .collect();
            Row {
                group: group_of(&action),
                title,
                action,
                keys,
                changed,
                lost,
            }
        })
        .collect();
    let place = |r: &Row| GROUPS.iter().position(|(g, _)| *g == r.group);
    out.sort_by_key(place);
    out
}

/// What a binding does, in the words of the list.
fn name_of(names: &HashMap<String, String>, b: &Bound) -> String {
    let known = names.get(&format!("{:?}", b.action)).cloned();
    known.unwrap_or_else(|| palette::readable(&b.text))
}

/// A quick command's own hotkey.
fn hotkey(c: &QuickCommand) -> Option<Vec<Trigger>> {
    keybind::parse_keys(c.key.trim().trim_start_matches("global:")).ok()
}

/// Which commands the list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Filter {
    #[default]
    All,
    Changed,
    /// Without a key.
    Unset,
}

impl Filter {
    pub const ALL: [Filter; 3] = [Filter::All, Filter::Changed, Filter::Unset];

    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Changed => "Changed",
            Filter::Unset => "No Key",
        }
    }

    pub fn holds(self, row: &Row) -> bool {
        match self {
            Filter::All => true,
            Filter::Changed => row.changed,
            Filter::Unset => row.keys.is_empty(),
        }
    }
}

/// What happens to a command's key.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// This one takes its place.
    Key(Vec<Trigger>),
    /// It goes.
    NoKey,
    /// Bring the built-in keys back.
    Default,
}

/// A command waits for its new key.
#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    /// The command, as written; None looks up the key instead.
    pub action: Option<String>,
    /// The key it replaces; None adds one.
    pub old: Option<Vec<Trigger>>,
    /// A key that has a use already waits for a yes: what would change, and
    /// what stands against it.
    pub asks: Option<(Change, Clash)>,
}

/// Why a key isn't simply taken.
#[derive(Clone, Debug, PartialEq)]
pub enum Clash {
    /// Another command has it.
    Has { key: String, title: String },
    /// Programs in the terminal get it now (⌃C).
    Programs { key: String },
    /// A sequence begins with it and would always win.
    Begins { key: String, sequence: String },
}

impl Clash {
    pub fn words(&self) -> String {
        match self {
            Clash::Has { key, title } => format!("{key} is used by {title}"),
            Clash::Programs { key } => format!("Programs in the terminal use {key}"),
            Clash::Begins { key, sequence } => format!("{key} begins {sequence}"),
        }
    }

    /// Whether the person can take the key anyway.
    pub fn can_take(&self) -> bool {
        !matches!(self, Clash::Begins { .. })
    }
}

/// What stands against `keys` doing `action`.
pub fn clash(rows: &[Row], binds: &Keybinds, action: &str, keys: &[Trigger]) -> Option<Clash> {
    let key = label(keys);
    if let Some(longer) = binds.starting(keys) {
        return Some(Clash::Begins {
            key,
            sequence: label(&longer.keys),
        });
    }
    if let Some(b) = binds.bound(keys) {
        let owner = rows.iter().find(|r| r.keys.contains(&b));
        if owner.is_some_and(|r| r.action == action) {
            return None;
        }
        let title = owner.map_or_else(|| palette::readable(&b.text), |r| r.title.clone());
        return Some(Clash::Has { key, title });
    }
    let program = match keys {
        [t] => match &t.key {
            KeyName::Char(_) => t.mods == mods::CTRL || t.mods == mods::ALT,
            KeyName::Named(n) => t.mods == 0 && is_function_key(n),
        },
        _ => false,
    };
    program.then_some(Clash::Programs { key })
}

fn is_function_key(name: &str) -> bool {
    let number = name.strip_prefix('f');
    number.is_some_and(|n| n.parse::<u8>().is_ok())
}

/// A key press as a shortcut: like a quick command's hotkey, and function
/// keys on their own. None for keys that type.
pub fn record(key: &Key, physical: Option<char>, mods: u8) -> Option<Vec<Trigger>> {
    if let Some(text) = quickcmd::record(key, physical, mods) {
        return keybind::parse_keys(&text).ok();
    }
    let t = crate::engine::input::trigger_for(key, mods)?;
    let alone = matches!(&t.key, KeyName::Named(n) if is_function_key(n));
    alone.then(|| vec![t])
}

/// The section while it is open.
pub struct Page {
    pub query: Palette,
    /// Shows the command of this key instead of searching for words.
    pub key: Option<Vec<Trigger>>,
    pub filter: Filter,
    /// The first line shown, and how many fitted when it was last drawn.
    pub scroll: usize,
    pub room: usize,
    pub recording: Option<Recording>,
}

impl Default for Page {
    fn default() -> Page {
        Page {
            query: Palette::new(),
            key: None,
            filter: Filter::All,
            scroll: 0,
            room: 1,
            recording: None,
        }
    }
}

/// A line of the list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Line {
    Group(&'static str),
    /// Which of the shown rows.
    Row(usize),
}

impl Page {
    fn finds(&self, row: &Row) -> bool {
        match &self.key {
            Some(k) => row.keys.iter().any(|b| b.keys == *k),
            None => matches(row, &self.query.query),
        }
    }

    /// The rows to show, as indices.
    pub fn shown(&self, rows: &[Row]) -> Vec<usize> {
        let fits = |i: &usize| self.finds(&rows[*i]) && self.filter.holds(&rows[*i]);
        (0..rows.len()).filter(fits).collect()
    }

    /// How many rows each filter would show.
    pub fn counts(&self, rows: &[Row]) -> [usize; 3] {
        let found: Vec<&Row> = rows.iter().filter(|r| self.finds(r)).collect();
        Filter::ALL.map(|f| found.iter().filter(|r| f.holds(r)).count())
    }

    /// Scrolls so that shown row `at` can be seen, with its group's name
    /// when it is the first there.
    pub fn show(&mut self, lines: &[Line], at: usize) {
        let Some(line) = lines.iter().position(|l| *l == Line::Row(at)) else {
            self.scroll = 0;
            return;
        };
        let headed = line > 0 && matches!(lines[line - 1], Line::Group(_));
        let first = line - usize::from(headed);
        let last = (line + 1).saturating_sub(self.room);
        self.scroll = self.scroll.clamp(last.min(first), first);
    }

    pub fn wheel(&mut self, lines: usize, by: isize) {
        let most = lines.saturating_sub(self.room);
        self.scroll = self.scroll.saturating_add_signed(by).min(most);
    }
}

/// The list with the names of its groups.
pub fn lines(rows: &[Row], shown: &[usize]) -> Vec<Line> {
    let mut out = Vec::new();
    let mut group = "";
    for (n, i) in shown.iter().enumerate() {
        if rows[*i].group != group {
            group = rows[*i].group;
            out.push(Line::Group(group));
        }
        out.push(Line::Row(n));
    }
    out
}

/// Every word of `query` is in the command's name, or is one of its keys
/// (`cmd+t`, `⌘T`).
fn matches(row: &Row, query: &str) -> bool {
    let named = format!("{} {} {}", row.title, row.action, row.group).to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| {
        if word.contains('+') || word.contains(['⌘', '⌃', '⌥', '⇧']) {
            let mut keys = row.keys.iter().flat_map(|b| &b.keys);
            keys.any(|t| key_matches(word, t))
        } else {
            named.contains(word)
        }
    })
}

/// Whether `t` has everything that `word` names: `cmd+shift`, `⌥⌘f`, `opt+up`.
fn key_matches(word: &str, t: &Trigger) -> bool {
    let spelled: String = word
        .chars()
        .map(|c| match c {
            '⌘' => "super+".to_string(),
            '⌃' => "ctrl+".to_string(),
            '⌥' => "alt+".to_string(),
            '⇧' => "shift+".to_string(),
            c => c.to_string(),
        })
        .collect();
    spelled.split('+').filter(|p| !p.is_empty()).all(|part| {
        let bit = match part {
            "cmd" | "command" | "super" => mods::SUPER,
            "ctrl" | "control" => mods::CTRL,
            "alt" | "opt" | "option" => mods::ALT,
            "shift" => mods::SHIFT,
            _ => 0,
        };
        match &t.key {
            _ if bit != 0 => t.mods & bit != 0,
            KeyName::Char(c) => part.chars().eq([*c]) || (*c == ' ' && part == "space"),
            KeyName::Named(n) => n.contains(part),
        }
    })
}

/// What a person's keys are made of.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Files {
    /// The text of `keybinds`.
    pub keybinds: String,
    pub commands: Vec<QuickCommand>,
}

impl Files {
    pub fn read(dir: &Path) -> Result<Files, String> {
        let path = dir.join("keybinds");
        let keybinds = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Ok(Files {
            keybinds,
            commands: quickcmd::load_from(&dir.join("commands.toml"))?,
        })
    }

    /// Writes what differs from `before`.
    pub fn write(&self, dir: &Path, before: &Files) -> Result<(), String> {
        if self.keybinds != before.keybinds {
            crate::config::replace(&dir.join("keybinds"), &self.keybinds)?;
        }
        if self.commands != before.commands {
            quickcmd::save_to(&dir.join("commands.toml"), &self.commands)?;
        }
        Ok(())
    }

    /// All keys there are, as Ringmaster reads them.
    pub fn binds(&self) -> Keybinds {
        let mut all = Keybinds::with_defaults();
        all.apply(&self.keybinds);
        all.apply(&quickcmd::keybind_lines(&self.commands));
        all
    }

    /// What is wrong in `keybinds`, by line.
    pub fn problems(&self) -> Vec<String> {
        Keybinds::default().apply(&self.keybinds)
    }

    /// Gives `action` the key `new` in place of `old`. Without `old` it is
    /// one more key, without `new` one less. Whatever had `new` loses it.
    pub fn change(&mut self, action: &str, old: Option<&[Trigger]>, new: Option<&[Trigger]>) {
        let Ok(wanted) = Action::parse(action) else {
            return;
        };
        if old == new {
            return;
        }
        // `global:` and the like stay with the command.
        let prefix = old
            .and_then(|k| self.binds().bound(k))
            .map(|b| b.prefix)
            .unwrap_or_default();
        let key = new.map(|k| format!("{prefix}{}", written(k)));
        for c in &mut self.commands {
            let held = hotkey(c);
            let own = Action::RunCommand(c.name.trim().to_string()) == wanted;
            if own && held.as_deref() == old {
                // Its own hotkey is kept with the quick command.
                c.key = key.clone().unwrap_or_default();
            } else if held.is_some() && held.as_deref() == new {
                c.key.clear();
            }
        }
        // The old key's line gets the new key; other lines about either go.
        let line = key.map(|k| format!("keybind = {k}={action}"));
        let hotkeys: Vec<Vec<Trigger>> = self.commands.iter().filter_map(hotkey).collect();
        let mut line = line.filter(|_| !new.is_some_and(|k| hotkeys.iter().any(|h| h == k)));
        let mut out: Vec<String> = Vec::new();
        for l in self.keybinds.lines() {
            let bound = keybind::line_keys(l);
            let on = |k: Option<&[Trigger]>| k.is_some() && bound.as_ref().map(|b| &b.0[..]) == k;
            let own = bound
                .as_ref()
                .is_some_and(|(_, a)| Action::parse(a).as_ref() == Ok(&wanted));
            if on(old) && own && line.is_some() {
                out.extend(line.take());
            } else if !on(old) && !on(new) {
                out.push(l.to_string());
            }
        }
        self.keybinds = joined(out);
        // What that didn't settle is said at the end, where it wins.
        if let Some(k) = new {
            let does = self.binds().bound(k);
            if does.is_none_or(|b| b.action != wanted || b.prefix != prefix) {
                self.say(&format!("{prefix}{}={action}", written(k)));
            }
        }
        if let Some(k) = old
            && self.binds().bound(k).is_some_and(|b| b.action == wanted)
        {
            self.say(&format!("{}=unbind", written(k)));
        }
    }

    /// Brings the built-in keys of `action` back.
    pub fn reset(&mut self, action: &str) {
        let Ok(wanted) = Action::parse(action) else {
            return;
        };
        let first = built_in(&wanted);
        for c in &mut self.commands {
            if hotkey(c).is_some_and(|k| first.contains(&k)) {
                c.key.clear();
            }
        }
        let keep = |l: &&str| match keybind::line_keys(l) {
            Some((k, a)) => !first.contains(&k) && Action::parse(a).as_ref() != Ok(&wanted),
            None => true,
        };
        self.keybinds = joined(
            self.keybinds
                .lines()
                .filter(keep)
                .map(String::from)
                .collect(),
        );
        for k in &first {
            // After a `clear` they have to be said again.
            if self.binds().bound(k).is_none_or(|b| b.action != wanted) {
                self.say(&format!("{}={action}", written(k)));
            }
        }
    }

    /// Adds a line at the end.
    fn say(&mut self, binding: &str) {
        self.keybinds.push_str(&format!("keybind = {binding}\n"));
    }
}

/// The keys a command has before anyone changes them.
pub fn built_in(action: &Action) -> Vec<Vec<Trigger>> {
    let all = Keybinds::with_defaults().list();
    let own = all.into_iter().filter(|b| b.action == *action);
    own.map(|b| b.keys).collect()
}

fn joined(lines: Vec<String>) -> String {
    lines.into_iter().map(|l| l + "\n").collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quickcmd::Open;

    fn keys(s: &str) -> Vec<Trigger> {
        keybind::parse_keys(s).unwrap()
    }

    fn files(keybinds: &str) -> Files {
        Files {
            keybinds: keybinds.into(),
            commands: Vec::new(),
        }
    }

    fn command(name: &str, key: &str) -> QuickCommand {
        QuickCommand {
            name: name.into(),
            command: "true".into(),
            key: key.into(),
            dir: String::new(),
            open: Open::Tab,
        }
    }

    fn all(files: &Files) -> Vec<Row> {
        let mut commands: Vec<(String, Action)> = palette::entries()
            .into_iter()
            .map(|(t, a)| (t.to_string(), a))
            .collect();
        for c in &files.commands {
            let run = Action::RunCommand(c.name.clone());
            commands.push((format!("Run: {}", c.name), run));
        }
        rows(&commands, files)
    }

    fn row(files: &Files, action: &str) -> Row {
        let all = all(files);
        let found = all.iter().find(|r| r.action == action);
        found.unwrap_or_else(|| panic!("{action}")).clone()
    }

    /// The keys of a command as they are shown.
    fn shown(files: &Files, action: &str) -> Vec<String> {
        row(files, action)
            .keys
            .iter()
            .map(|b| label(&b.keys))
            .collect()
    }

    fn what(files: &Files, key: &str) -> Option<String> {
        files.binds().bound(&keys(key)).map(|b| b.text)
    }

    #[test]
    fn every_command_is_listed_once_in_its_group() {
        let all = all(&files(""));
        let mut seen = std::collections::HashSet::new();
        for r in &all {
            assert!(
                seen.insert(format!("{:?}", Action::parse(&r.action))),
                "{}",
                r.action
            );
            assert!(!r.changed && r.lost.is_empty(), "{r:?}");
        }
        let group = |a: &str| all.iter().find(|r| r.action == a).map(|r| r.group);
        assert_eq!(group("new_tab"), Some("Tabs and Windows"));
        assert_eq!(group("goto_tab:3"), Some("Tabs and Windows"));
        assert_eq!(group("move_tab:1"), Some("Tabs and Windows"));
        assert_eq!(group("move_tab_to_new_window"), Some("Tabs and Windows"));
        assert_eq!(group("move_to_space"), Some("Spaces"));
        assert_eq!(group("resize_split:up,10"), Some("Panes"));
        assert_eq!(group("agent_activity"), Some("Agents"));
        assert_eq!(group("reset"), Some("Text and Scrolling"));
        assert_eq!(group("search_project_text"), Some("Git and Files"));
        if cfg!(target_os = "macos") {
            assert_eq!(group("esc:b"), Some("Sent to Programs"));
        }
        assert_eq!(group("settings"), Some("Ringmaster"));
        assert_eq!(group("reset_settings"), Some("Ringmaster"));
        // The groups follow each other, none comes twice.
        let mut order: Vec<&str> = all.iter().map(|r| r.group).collect();
        order.dedup();
        let mut listed: Vec<&str> = GROUPS.iter().map(|(g, _)| *g).collect();
        // No built-in key on Linux sends text to a program.
        listed.retain(|g| cfg!(target_os = "macos") || *g != "Sent to Programs");
        assert_eq!(order, listed);
        // Whole names in the table are names of commands.
        for name in GROUPS.iter().flat_map(|(_, names)| *names) {
            let known = Action::parse(name);
            let known = known.err().is_none_or(|e| !e.starts_with("unknown"));
            assert!(known || name.ends_with('_'), "{name}");
        }
    }

    #[test]
    fn a_new_key_replaces_the_old_one() {
        let mut f = files("# mine\nkeybind = super+k=clear_screen\n\n# the end\n");
        let mac = cfg!(target_os = "macos");
        let old = keys(if mac { "super+t" } else { "ctrl+shift+t" });
        f.change("new_tab", Some(&old), Some(&keys("ctrl+alt+n")));
        assert_eq!(what(&f, "ctrl+alt+n").as_deref(), Some("new_tab"));
        assert_eq!(what(&f, &written(&old)), None);
        let r = row(&f, "new_tab");
        assert_eq!((r.keys.len(), r.changed), (1, true));
        assert!(
            f.keybinds
                .starts_with("# mine\nkeybind = super+k=clear_screen\n\n# the end\n")
        );
        // Changing it again rewrites its line, wherever it stands.
        f.keybinds.push_str("# after\n");
        let lines = f.keybinds.lines().count();
        f.change(
            "new_tab",
            Some(&keys("ctrl+alt+n")),
            Some(&keys("ctrl+alt+m")),
        );
        assert_eq!(f.keybinds.lines().count(), lines, "{}", f.keybinds);
        assert!(f.keybinds.contains("keybind = ctrl+alt+m=new_tab\n"));
        assert!(f.keybinds.ends_with("# after\n"));
        // Back to what is built in: nothing of it stays in the file.
        f.reset("new_tab");
        assert_eq!(what(&f, &written(&old)).as_deref(), Some("new_tab"));
        assert!(!row(&f, "new_tab").changed);
        assert_eq!(
            f.keybinds,
            "# mine\nkeybind = super+k=clear_screen\n\n# the end\n# after\n"
        );
    }

    #[test]
    fn a_command_can_have_more_keys_or_none() {
        let mut f = files("");
        f.change("clear_screen", None, Some(&keys("f5")));
        assert_eq!(what(&f, "f5").as_deref(), Some("clear_screen"));
        assert_eq!(shown(&f, "clear_screen").len(), 2);
        for k in row(&f, "clear_screen").keys {
            f.change("clear_screen", Some(&k.keys), None);
        }
        let r = row(&f, "clear_screen");
        assert!(r.keys.is_empty() && r.changed && Filter::Unset.holds(&r));
        assert_eq!(f.keybinds.lines().count(), 1, "{}", f.keybinds);
        assert!(f.keybinds.ends_with("=unbind\n"));
        f.reset("clear_screen");
        assert_eq!(f.keybinds, "");
    }

    #[test]
    fn a_taken_key_moves_and_its_old_command_says_so() {
        let mut f = files("");
        let k = row(&f, "new_window").keys[0].keys.clone();
        let rows = all(&f);
        let found = clash(&rows, &f.binds(), "clear_screen", &k).unwrap();
        assert_eq!(
            found.words(),
            format!("{} is used by New Window", label(&k))
        );
        assert!(found.can_take());
        assert_eq!(clash(&rows, &f.binds(), "new_window", &k), None);
        f.change("clear_screen", None, Some(&k));
        assert_eq!(what(&f, &written(&k)).as_deref(), Some("clear_screen"));
        let lost = row(&f, "new_window");
        assert!(lost.keys.is_empty() && lost.changed);
        assert_eq!(lost.lost, [(label(&k), "Clear Screen".to_string())]);
        // Taken away again: the key does what is built in.
        f.change("clear_screen", Some(&k), None);
        assert_eq!(f.keybinds, "");
        assert_eq!(what(&f, &written(&k)).as_deref(), Some("new_window"));
    }

    #[test]
    fn keys_of_programs_and_beginnings_of_sequences_are_named() {
        let f = files("keybind = ctrl+a>n=new_tab\n");
        let rows = all(&f);
        let clash = |k: &str| clash(&rows, &f.binds(), "undo", &keys(k));
        assert_eq!(
            clash("ctrl+c").unwrap().words(),
            "Programs in the terminal use ⌃C"
        );
        assert!(clash("f7").unwrap().can_take());
        let begins = clash("ctrl+a").unwrap();
        assert_eq!(begins.words(), "⌃A begins ⌃A N");
        assert!(!begins.can_take());
        assert_eq!(clash("ctrl+alt+super+9"), None);
    }

    #[test]
    fn prefixes_sequences_and_tables_survive() {
        let mut f = files(
            "keybind = global:ctrl+alt+grave=toggle_quick_terminal\nkeybind = vi/n=new_tab\n",
        );
        let old = keys("ctrl+alt+grave");
        f.change(
            "toggle_quick_terminal",
            Some(&old),
            Some(&keys("ctrl+alt+space")),
        );
        assert_eq!(
            f.keybinds,
            "keybind = global:ctrl+alt+space=toggle_quick_terminal\nkeybind = vi/n=new_tab\n"
        );
        assert!(f.problems().is_empty());
        f.change("undo", None, Some(&keys("ctrl+b>u")));
        assert_eq!(what(&f, "ctrl+b>u").as_deref(), Some("undo"));
        f.change("undo", Some(&keys("ctrl+b>u")), None);
        assert_eq!(what(&f, "ctrl+b>u"), None);
    }

    #[test]
    fn a_cleared_file_gets_its_built_in_keys_back_in_words() {
        let mut f = files("keybind = clear\nkeybind = super+k=clear_screen\n");
        assert!(row(&f, "new_tab").keys.is_empty());
        f.reset("new_tab");
        assert!(!row(&f, "new_tab").changed);
        assert!(
            f.keybinds
                .starts_with("keybind = clear\nkeybind = super+k=clear_screen\nkeybind = ")
        );
        assert!(row(&f, "undo").keys.is_empty(), "only what was asked for");
    }

    #[test]
    fn quick_commands_keep_their_hotkey_with_them() {
        let mut f = files("");
        f.commands = vec![
            command("Tests", "global:super+shift+y"),
            command("Logs", ""),
        ];
        let r = row(&f, "run_command:Tests");
        assert!(!r.changed && r.keys[0].prefix == "global:", "{r:?}");
        f.change(
            "run_command:Tests",
            Some(&keys("super+shift+y")),
            Some(&keys("super+shift+u")),
        );
        assert_eq!(f.commands[0].key, "global:shift+super+u");
        f.change("run_command:Logs", None, Some(&keys("super+shift+l")));
        assert_eq!(f.commands[1].key, "shift+super+l");
        assert_eq!(f.keybinds, "");
        // A second key has no place there.
        f.change("run_command:Logs", None, Some(&keys("super+shift+i")));
        assert_eq!(f.commands[1].key, "shift+super+l");
        assert_eq!(f.keybinds, "keybind = shift+super+i=run_command:Logs\n");
        // Another command takes the hotkey; nothing is left behind.
        f.change("undo", None, Some(&keys("super+shift+l")));
        assert_eq!(f.commands[1].key, "");
        assert_eq!(what(&f, "super+shift+l").as_deref(), Some("undo"));
        f.change("run_command:Tests", Some(&keys("super+shift+u")), None);
        assert_eq!(f.commands[0].key, "");
        assert!(row(&f, "run_command:Tests").keys.is_empty());
    }

    #[test]
    fn finds_commands_by_name_and_by_key() {
        let f = files("keybind = ctrl+alt+super+j=undo\n");
        let rows = all(&f);
        let found = |q: &str| -> Vec<&str> {
            let mut p = Page::default();
            p.query.insert(q);
            p.shown(&rows)
                .iter()
                .map(|i| &rows[*i].action[..])
                .collect()
        };
        assert_eq!(found("").len(), rows.len());
        assert_eq!(found("full screen"), ["toggle_fullscreen"]);
        assert_eq!(found("toggle_full"), ["toggle_fullscreen"]);
        assert_eq!(found("zoom panes"), ["toggle_split_zoom"]);
        for q in ["cmd+opt+ctrl+j", "⌃⌥⌘j", "super+alt+control+J", "undo ⌘j"] {
            assert_eq!(found(q), ["undo"], "{q}");
        }
        assert!(found("ctrl+up").iter().all(|a| !a.starts_with("new_")));
        assert!(found("nothing like it").is_empty());
        // A pressed key finds exactly its command.
        let mut p = Page {
            key: Some(keys("super+ctrl+alt+j")),
            ..Page::default()
        };
        assert_eq!(p.shown(&rows).len(), 1);
        assert_eq!(p.counts(&rows), [1, 1, 0]);
        p.key = None;
        p.filter = Filter::Changed;
        assert_eq!(p.shown(&rows).len(), 1);
        assert_eq!(p.counts(&rows)[0], rows.len());
    }

    #[test]
    fn the_list_scrolls_to_the_selected_row() {
        let rows = all(&files(""));
        let mut p = Page {
            room: 5,
            ..Page::default()
        };
        let list = lines(&rows, &p.shown(&rows));
        assert_eq!(list[..2], [Line::Group("Tabs and Windows"), Line::Row(0)]);
        p.show(&list, 0);
        assert_eq!(p.scroll, 0, "with the name of its group");
        p.show(&list, 7);
        assert_eq!(p.scroll, 4);
        p.show(&list, 6);
        assert_eq!(p.scroll, 4, "it is there already");
        p.wheel(list.len(), -100);
        assert_eq!(p.scroll, 0);
        p.wheel(list.len(), isize::MAX);
        assert_eq!(p.scroll, list.len() - 5);
        p.show(&[], 0);
        assert_eq!(p.scroll, 0);
        // Less room than a name and a row need.
        p.room = 1;
        p.show(&list, 0);
        assert!(p.scroll <= 1);
    }

    #[test]
    fn records_shortcuts_but_not_typing() {
        use winit::keyboard::NamedKey;
        let k = |c: &str| Key::Character(c.into());
        assert_eq!(record(&k("t"), Some('t'), 0), None);
        assert_eq!(record(&k("T"), Some('t'), mods::SHIFT), None);
        // The key's place counts, not the layout.
        assert_eq!(
            record(&k("е"), Some('t'), mods::SUPER),
            Some(keys("super+t"))
        );
        assert_eq!(
            record(&Key::Named(NamedKey::Space), Some(' '), mods::CTRL),
            Some(keys("ctrl+space"))
        );
        assert_eq!(record(&Key::Named(NamedKey::F5), None, 0), Some(keys("f5")));
        assert_eq!(record(&Key::Named(NamedKey::Enter), None, 0), None);
        assert_eq!(
            record(&Key::Named(NamedKey::Super), None, mods::SUPER),
            None
        );
    }

    #[test]
    fn writes_only_what_changed_and_keeps_links() {
        let dir = std::env::temp_dir().join(format!("ring-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("dots")).unwrap();
        let before = Files::read(&dir).unwrap();
        assert_eq!(before, Files::default(), "no files yet");
        std::fs::write(dir.join("dots/keys"), "# dotfiles\n").unwrap();
        std::os::unix::fs::symlink("dots/keys", dir.join("keybinds")).unwrap();
        let before = Files::read(&dir).unwrap();
        let mut after = before.clone();
        after.change("undo", None, Some(&keys("f9")));
        after.write(&dir, &before).unwrap();
        assert!(dir.join("keybinds").is_symlink());
        let text = std::fs::read_to_string(dir.join("dots/keys")).unwrap();
        assert_eq!(text, "# dotfiles\nkeybind = f9=undo\n");
        assert!(!dir.join("commands.toml").exists());
        assert_eq!(Files::read(&dir), Ok(after));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
