//! Quick commands: a named command with an optional hotkey, a folder and
//! where it runs (a new tab, a split beside the current pane, the current
//! terminal, or the background). Kept in `~/.config/ringmaster/commands.toml`,
//! made and edited in the Quick Command window, run from the "+" menu, the
//! palette, their hotkey or `ring do run_command:<name>`. Pure apart from
//! reading and writing the file.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::engine::keybind::{self, Keybinds, Trigger};
use crate::palette::Palette;

/// Where a quick command runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Open {
    /// A new tab in the current space (it stays a shell afterwards).
    #[default]
    Tab,
    /// A split beside the focused pane.
    Split,
    /// Typed into the focused terminal.
    Current,
    /// A background terminal in the core (the sidebar lists it).
    Background,
}

impl Open {
    pub const ALL: [Open; 4] = [Open::Tab, Open::Split, Open::Current, Open::Background];

    pub fn label(self) -> &'static str {
        match self {
            Open::Tab => "New tab",
            Open::Split => "Split beside",
            Open::Current => "This terminal",
            Open::Background => "Background",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuickCommand {
    pub name: String,
    /// A shell command line.
    pub command: String,
    /// Hotkey in keybind syntax (`super+shift+t`, `global:ctrl+alt+b`);
    /// empty = none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    /// Folder it runs in (`~/x` works); empty = the current space's.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dir: String,
    #[serde(default)]
    pub open: Open,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default, rename = "command", skip_serializing_if = "Vec::is_empty")]
    commands: Vec<QuickCommand>,
}

pub fn path() -> PathBuf {
    crate::config::config_dir().join("commands.toml")
}

/// The commands in `path` (none if it doesn't exist), or what's wrong with it.
pub fn load_from(path: &Path) -> Result<Vec<QuickCommand>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str::<File>(&text)
            .map(|f| f.commands)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// The user's commands; a broken file is reported and reads as none.
pub fn load() -> Vec<QuickCommand> {
    load_from(&path()).unwrap_or_else(|e| {
        eprintln!("ring: {e}");
        Vec::new()
    })
}

pub fn save_to(path: &Path, commands: &[QuickCommand]) -> Result<(), String> {
    let file = File {
        commands: commands.to_vec(),
    };
    let text = toml::to_string(&file).map_err(|e| e.to_string())?;
    let head = "# Quick commands (Ringmaster): made in the Quick Command window\n\
                # (+ menu > New Command…). key = hotkey in keybind syntax, dir =\n\
                # folder (empty: the current space's), open = tab, split, current\n\
                # or background.\n\n";
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, format!("{head}{text}")).map_err(|e| e.to_string())
}

pub fn find<'a>(commands: &'a [QuickCommand], name: &str) -> Option<&'a QuickCommand> {
    commands.iter().find(|c| c.name == name)
}

/// What's wrong with `cmd` among `others` (the other commands), if anything.
pub fn problem(cmd: &QuickCommand, others: &[QuickCommand]) -> Option<String> {
    let name = cmd.name.trim();
    if name.is_empty() {
        return Some("Give it a name".into());
    }
    // The name goes into `run_command:<name>` keybind lines.
    if name.contains(['=', '\n', '\r', '#']) {
        return Some("A name can't have = or #".into());
    }
    if cmd.command.trim().is_empty() {
        return Some("Type the command".into());
    }
    if others.iter().any(|o| o.name.trim() == name) {
        return Some(format!("There is already a command \u{201c}{name}\u{201d}"));
    }
    if !cmd.key.trim().is_empty() {
        let mut kb = Keybinds::default();
        if let Some(e) = kb.apply(&binding_line(cmd)).into_iter().next() {
            let e = e
                .split_once(": ")
                .map_or(e.as_str(), |(_, m)| m)
                .to_string();
            return Some(format!("Hotkey: {e}"));
        }
    }
    if !cmd.dir.trim().is_empty() && !crate::worktree::expand(cmd.dir.trim()).is_dir() {
        return Some(format!("No folder {}", cmd.dir.trim()));
    }
    None
}

fn binding_line(cmd: &QuickCommand) -> String {
    format!(
        "keybind = {}=run_command:{}\n",
        cmd.key.trim(),
        cmd.name.trim()
    )
}

/// Keybind lines for the commands with a hotkey (applied over the user's
/// keybinds, so a quick command's hotkey wins).
pub fn keybind_lines(commands: &[QuickCommand]) -> String {
    commands
        .iter()
        .filter(|c| !c.key.trim().is_empty())
        .map(binding_line)
        .collect()
}

/// `s` quoted for a POSIX shell.
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The line typed into the current terminal: first into the folder, when
/// the command has one.
pub fn current_line(cmd: &QuickCommand) -> String {
    let dir = cmd.dir.trim();
    if dir.is_empty() {
        return cmd.command.trim().to_string();
    }
    let path = crate::worktree::expand(dir);
    format!(
        "cd {} && {}",
        quote(&path.to_string_lossy()),
        cmd.command.trim()
    )
}

/// The folder it runs in: its own, else `fallback` (the space's).
pub fn folder(cmd: &QuickCommand, fallback: PathBuf) -> PathBuf {
    let dir = cmd.dir.trim();
    if dir.is_empty() {
        fallback
    } else {
        crate::worktree::expand(dir)
    }
}

/// A key press as a hotkey: modifiers plus the key (the physical key's
/// US character when there is one, so it works on any layout). None for a
/// key without a modifier other than Shift (it would type in terminals),
/// or a bare modifier.
pub fn record(key: &winit::keyboard::Key, physical: Option<char>, mods: u8) -> Option<String> {
    use keybind::mods as m;
    if mods & (m::SUPER | m::CTRL | m::ALT) == 0 {
        return None;
    }
    let trigger: Trigger = match physical {
        Some(c) => Trigger {
            mods,
            key: keybind::KeyName::Char(c),
        },
        None => crate::engine::input::trigger_for(key, mods)?,
    };
    if matches!(&trigger.key, keybind::KeyName::Named(n) if is_modifier(n)) {
        return None;
    }
    Some(trigger.to_string())
}

fn is_modifier(name: &str) -> bool {
    matches!(
        name,
        "shift" | "control" | "alt" | "super" | "meta" | "caps_lock" | "fn"
    )
}

/// How a hotkey looks in the interface (⌘⇧T); the text itself if it
/// doesn't parse.
pub fn key_label(key: &str) -> String {
    let key = key.trim();
    let bare = key.strip_prefix("global:").unwrap_or(key);
    match keybind::parse_trigger(bare) {
        Ok(t) => {
            let label = crate::menu::trigger_label(&t);
            if bare.len() != key.len() {
                format!("{label} (global)")
            } else {
                label
            }
        }
        Err(_) => key.to_string(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Name,
    Command,
    Key,
    Folder,
    Open,
    Delete,
    Cancel,
    Save,
}

const ORDER: &[Field] = &[
    Field::Name,
    Field::Command,
    Field::Key,
    Field::Folder,
    Field::Open,
    Field::Delete,
    Field::Cancel,
    Field::Save,
];

/// The Quick Command window: new, or editing `editing`.
pub struct CommandForm {
    pub name: Palette,
    pub command: Palette,
    /// Hotkey in keybind syntax ("" = none): recorded from a key press
    /// while the field has the focus.
    pub key: String,
    pub folder: Palette,
    pub open: Open,
    pub focus: Field,
    /// The name of the command being edited (None = a new one).
    pub editing: Option<String>,
    /// What the recorded hotkey does today, if it's taken.
    pub key_taken: Option<String>,
}

fn field(text: &str) -> Palette {
    let mut p = Palette::new();
    p.query = text.to_string();
    p.cursor = p.query.len();
    p
}

impl CommandForm {
    pub fn new() -> CommandForm {
        CommandForm {
            name: field(""),
            command: field(""),
            key: String::new(),
            folder: field(""),
            open: Open::Tab,
            focus: Field::Name,
            editing: None,
            key_taken: None,
        }
    }

    pub fn edit(cmd: &QuickCommand) -> CommandForm {
        CommandForm {
            name: field(&cmd.name),
            command: field(&cmd.command),
            key: cmd.key.clone(),
            folder: field(&cmd.dir),
            open: cmd.open,
            focus: Field::Command,
            editing: Some(cmd.name.clone()),
            key_taken: None,
        }
    }

    pub fn shows(&self, f: Field) -> bool {
        f != Field::Delete || self.editing.is_some()
    }

    pub fn move_focus(&mut self, delta: i32) {
        let shown: Vec<Field> = ORDER.iter().copied().filter(|f| self.shows(*f)).collect();
        let at = shown.iter().position(|f| *f == self.focus).unwrap_or(0) as i32;
        let n = shown.len() as i32;
        self.focus = shown[(at + delta).rem_euclid(n) as usize];
    }

    pub fn text_mut(&mut self) -> Option<&mut Palette> {
        match self.focus {
            Field::Name => Some(&mut self.name),
            Field::Command => Some(&mut self.command),
            Field::Folder => Some(&mut self.folder),
            _ => None,
        }
    }

    /// ←/→ on Where; Backspace-like clearing of the hotkey is `clear_key`.
    pub fn step(&mut self, f: Field, delta: i32) {
        if f == Field::Open {
            let i = Open::ALL.iter().position(|o| *o == self.open).unwrap_or(0) as i32;
            self.open = Open::ALL[(i + delta).rem_euclid(Open::ALL.len() as i32) as usize];
        }
    }

    pub fn set_key(&mut self, key: String, taken: Option<String>) {
        self.key = key;
        self.key_taken = taken;
    }

    pub fn clear_key(&mut self) {
        self.key.clear();
        self.key_taken = None;
    }

    pub fn to_command(&self) -> QuickCommand {
        QuickCommand {
            name: self.name.query.trim().to_string(),
            command: self.command.query.trim().to_string(),
            key: self.key.trim().to_string(),
            dir: self.folder.query.trim().to_string(),
            open: self.open,
        }
    }

    /// Why Save can't work yet; `all`: every saved command.
    pub fn problem(&self, all: &[QuickCommand]) -> Option<String> {
        let others: Vec<QuickCommand> = all
            .iter()
            .filter(|c| Some(&c.name) != self.editing.as_ref())
            .cloned()
            .collect();
        problem(&self.to_command(), &others)
    }

    /// `all` with this form's command saved in (in place when editing).
    pub fn apply(&self, all: &[QuickCommand]) -> Result<Vec<QuickCommand>, String> {
        if let Some(p) = self.problem(all) {
            return Err(p);
        }
        let cmd = self.to_command();
        let mut out = all.to_vec();
        match self
            .editing
            .as_ref()
            .and_then(|n| out.iter().position(|c| &c.name == n))
        {
            Some(i) => out[i] = cmd,
            None => out.push(cmd),
        }
        Ok(out)
    }
}

impl Default for CommandForm {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::action::Action;
    use crate::engine::keybind::mods;
    use winit::keyboard::Key;

    fn cmd(name: &str, command: &str) -> QuickCommand {
        QuickCommand {
            name: name.into(),
            command: command.into(),
            key: String::new(),
            dir: String::new(),
            open: Open::Tab,
        }
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ring-qc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("commands.toml")
    }

    #[test]
    fn saves_and_loads_the_file() {
        let path = temp("file");
        assert_eq!(load_from(&path), Ok(vec![]), "no file = none");
        let mut a = cmd("Tests", "cargo test");
        a.key = "super+shift+t".into();
        a.dir = "~/giti/spidey".into();
        a.open = Open::Split;
        let b = cmd("Logs", "tail -f log.txt");
        save_to(&path, &[a.clone(), b.clone()]).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# Quick commands"), "{text}");
        assert!(text.contains("[[command]]") && text.contains("open = \"split\""));
        // Empty key/dir aren't written.
        assert_eq!(text.matches("\nkey = ").count(), 1, "{text}");
        assert_eq!(load_from(&path), Ok(vec![a, b]));
        // Hand-written: only name and command needed.
        std::fs::write(&path, "[[command]]\nname = \"x\"\ncommand = \"ls\"\n").unwrap();
        assert_eq!(load_from(&path), Ok(vec![cmd("x", "ls")]));
        std::fs::write(&path, "[[command]]\nname = 3\n").unwrap();
        assert!(load_from(&path).is_err());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn finds_problems() {
        let others = [cmd("Tests", "cargo test")];
        assert_eq!(problem(&cmd(" ", "ls"), &others).unwrap(), "Give it a name");
        assert!(problem(&cmd("a=b", "ls"), &others).is_some());
        assert_eq!(
            problem(&cmd("x", " "), &others).unwrap(),
            "Type the command"
        );
        assert!(
            problem(&cmd("Tests", "ls"), &others)
                .unwrap()
                .contains("already")
        );
        let mut k = cmd("x", "ls");
        k.key = "super+nosuchkey".into();
        assert!(problem(&k, &others).unwrap().starts_with("Hotkey"));
        k.key = "super+shift+t".into();
        assert_eq!(problem(&k, &others), None);
        k.key = "global:ctrl+alt+b".into();
        assert_eq!(problem(&k, &others), None);
        let mut d = cmd("x", "ls");
        d.dir = "/no/such/folder/ring".into();
        assert!(problem(&d, &others).unwrap().starts_with("No folder"));
        d.dir = "~".into();
        assert_eq!(problem(&d, &others), None);
    }

    #[test]
    fn hotkeys_become_keybinds() {
        let mut a = cmd("Run tests", "cargo test");
        a.key = "super+shift+t".into();
        let b = cmd("No key", "ls");
        let lines = keybind_lines(&[a, b]);
        assert_eq!(lines, "keybind = super+shift+t=run_command:Run tests\n");
        let mut kb = Keybinds::with_defaults();
        assert!(kb.apply(&lines).is_empty());
        let t = keybind::parse_trigger("super+shift+t").unwrap();
        assert_eq!(
            kb.lookup(&t).unwrap().action,
            Action::RunCommand("Run tests".into())
        );
    }

    #[test]
    fn records_key_presses() {
        let k = Key::Character("t".into());
        assert_eq!(
            record(&k, Some('t'), mods::SUPER | mods::SHIFT).as_deref(),
            Some("shift+super+t")
        );
        // A Russian layout: the physical key's US letter.
        let ru = Key::Character("е".into());
        assert_eq!(
            record(&ru, Some('t'), mods::CTRL).as_deref(),
            Some("ctrl+t")
        );
        // Plain keys and Shift alone would type: not hotkeys.
        assert_eq!(record(&k, Some('t'), 0), None);
        assert_eq!(record(&k, Some('t'), mods::SHIFT), None);
        let f5 = Key::Named(winit::keyboard::NamedKey::F5);
        assert_eq!(record(&f5, None, mods::ALT).as_deref(), Some("alt+f5"));
        // What it records parses back as the same key.
        for s in ["shift+super+t", "ctrl+t", "alt+f5", "super+\\"] {
            let t = keybind::parse_trigger(s).unwrap();
            assert_eq!(t.to_string(), s);
        }
        assert_eq!(key_label("super+shift+t"), "⇧⌘T");
        assert_eq!(key_label("global:ctrl+alt+b"), "⌃⌥B (global)");
    }

    #[test]
    fn lines_for_the_current_terminal() {
        let mut c = cmd("x", " npm run dev ");
        assert_eq!(current_line(&c), "npm run dev");
        c.dir = "/tmp/it's here".into();
        assert_eq!(current_line(&c), "cd '/tmp/it'\\''s here' && npm run dev");
        assert_eq!(
            folder(&c, PathBuf::from("/a")),
            PathBuf::from("/tmp/it's here")
        );
        c.dir.clear();
        assert_eq!(folder(&c, PathBuf::from("/a")), PathBuf::from("/a"));
    }

    #[test]
    fn the_form_adds_and_edits() {
        let saved = vec![cmd("Tests", "cargo test"), cmd("Logs", "tail -f x")];
        let mut f = CommandForm::new();
        assert!(!f.shows(Field::Delete), "nothing to delete yet");
        assert_eq!(f.problem(&saved).unwrap(), "Give it a name");
        f.name.insert("Build");
        f.command.insert("cargo build --release");
        f.set_key("super+b".into(), Some("toggle_sidebar".into()));
        f.step(Field::Open, 1);
        assert_eq!(f.open, Open::Split);
        f.step(Field::Open, -2);
        assert_eq!(f.open, Open::Background, "wraps");
        let all = f.apply(&saved).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[2].key, "super+b");
        // Editing keeps its place and may keep its own name.
        let mut e = CommandForm::edit(&all[0]);
        assert!(e.shows(Field::Delete));
        assert_eq!(e.problem(&all), None);
        e.command.query = "cargo nextest run".into();
        let after = e.apply(&all).unwrap();
        assert_eq!(after.len(), 3);
        assert_eq!(after[0].command, "cargo nextest run");
        // ...but not take another's.
        e.name.query = "Logs".into();
        assert!(e.apply(&all).is_err());
        e.clear_key();
        assert!(e.key.is_empty() && e.key_taken.is_none());
        // Tab walks every shown field and wraps.
        let mut f = CommandForm::new();
        f.move_focus(-1);
        assert_eq!(f.focus, Field::Save);
        f.move_focus(-2);
        assert_eq!(f.focus, Field::Open, "Delete is skipped for a new one");
    }
}
