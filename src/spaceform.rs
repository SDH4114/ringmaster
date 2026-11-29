//! The New Space window (the sidebar's SPACES "+"): a name, a folder, an
//! agent and how many panes, optionally saved as a preset; or an empty
//! space like before. Pure: the window draws it and feeds it keys.

use std::path::{Path, PathBuf};

use crate::palette::Palette;
use crate::presets::{Preset, Tab};

/// (label, panes, split).
pub const LAYOUTS: &[(&str, usize, &str)] = &[
    ("One pane", 1, "right"),
    ("Two, side by side", 2, "right"),
    ("Two, stacked", 2, "down"),
    ("Three, side by side", 3, "right"),
    ("Four, side by side", 4, "right"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Name,
    Folder,
    Agent,
    Layout,
    Every,
    Save,
    Empty,
    Cancel,
    Create,
}

/// Focus order (Tab).
const ORDER: &[Field] = &[
    Field::Name,
    Field::Folder,
    Field::Agent,
    Field::Layout,
    Field::Every,
    Field::Save,
    Field::Empty,
    Field::Cancel,
    Field::Create,
];

pub struct SpaceForm {
    /// Text fields reuse the palette's editing (`query`, `cursor`).
    pub name: Palette,
    pub folder: Palette,
    /// (name, command); the first is "None" with an empty command.
    pub agents: Vec<(String, String)>,
    pub agent: usize,
    pub layout: usize,
    /// The agent in every pane, not only the first.
    pub every: bool,
    pub save: bool,
    pub focus: Field,
}

fn field(text: &str) -> Palette {
    let mut p = Palette::new();
    p.query = text.to_string();
    p.cursor = p.query.len();
    p
}

/// `~/x` for a folder under home.
pub fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

impl SpaceForm {
    /// `agents`: (name, command) of the installed ones.
    pub fn new(folder: &str, agents: Vec<(String, String)>) -> SpaceForm {
        let mut all = vec![("None".to_string(), String::new())];
        all.extend(agents);
        SpaceForm {
            name: field(""),
            folder: field(folder),
            agents: all,
            agent: 0,
            layout: 0,
            every: false,
            save: false,
            focus: Field::Folder,
        }
    }

    /// Rows shown now ("Agent in" only with an agent and several panes).
    pub fn shows(&self, f: Field) -> bool {
        match f {
            Field::Every => self.agent > 0 && LAYOUTS[self.layout].1 > 1,
            _ => true,
        }
    }

    pub fn move_focus(&mut self, delta: i32) {
        let shown: Vec<Field> = ORDER.iter().copied().filter(|f| self.shows(*f)).collect();
        let at = shown.iter().position(|f| *f == self.focus).unwrap_or(0) as i32;
        let n = shown.len() as i32;
        self.focus = shown[(at + delta).rem_euclid(n) as usize];
    }

    /// The text field with the focus, if any.
    pub fn text_mut(&mut self) -> Option<&mut Palette> {
        match self.focus {
            Field::Name => Some(&mut self.name),
            Field::Folder => Some(&mut self.folder),
            _ => None,
        }
    }

    /// ←/→ (or a click on ‹ ›) on a choice or switch.
    pub fn step(&mut self, f: Field, delta: i32) {
        let wrap = |i: usize, n: usize| (i as i32 + delta).rem_euclid(n as i32) as usize;
        match f {
            Field::Agent => self.agent = wrap(self.agent, self.agents.len()),
            Field::Layout => self.layout = wrap(self.layout, LAYOUTS.len()),
            Field::Every => self.every = !self.every,
            Field::Save => self.save = !self.save,
            _ => {}
        }
    }

    pub fn folder_path(&self) -> PathBuf {
        crate::worktree::expand(self.folder.query.trim())
    }

    /// Why Create can't work yet, if it can't.
    pub fn problem(&self) -> Option<String> {
        let dir = self.folder_path();
        if self.folder.query.trim().is_empty() {
            Some("Pick a folder".into())
        } else if !dir.is_dir() {
            Some(format!("No folder {}", self.folder.query.trim()))
        } else if self.save && self.name().is_empty() {
            Some("A preset needs a name".into())
        } else {
            None
        }
    }

    /// The space's name: typed, else the folder's name.
    pub fn name(&self) -> String {
        let typed = self.name.query.trim();
        if !typed.is_empty() {
            return typed.to_string();
        }
        self.folder_path()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// The space as a preset (also what gets saved).
    pub fn to_preset(&self) -> Result<Preset, String> {
        if let Some(p) = self.problem() {
            return Err(p);
        }
        let (_, n, split) = LAYOUTS[self.layout];
        let cmd = &self.agents[self.agent].1;
        let panes = (0..n)
            .map(|i| {
                if i == 0 || self.every {
                    cmd.clone()
                } else {
                    String::new()
                }
            })
            .collect();
        Ok(Preset {
            name: self.name(),
            dir: self.folder.query.trim().to_string(),
            open_on_launch: false,
            tabs: vec![Tab {
                title: None,
                split: split.to_string(),
                panes,
            }],
            file: PathBuf::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> SpaceForm {
        SpaceForm::new(
            "/tmp",
            vec![
                ("Claude Code".into(), "claude".into()),
                ("Codex".into(), "codex".into()),
            ],
        )
    }

    #[test]
    fn builds_a_preset() {
        let mut f = form();
        f.step(Field::Agent, 1);
        f.step(Field::Layout, 1);
        let p = f.to_preset().unwrap();
        assert_eq!(p.name, "tmp", "folder name when no name");
        assert_eq!(p.tabs[0].panes, ["claude", ""]);
        assert_eq!(p.tabs[0].split, "right");
        f.step(Field::Every, 1);
        f.step(Field::Layout, 1);
        let p = f.to_preset().unwrap();
        assert_eq!(p.tabs[0].panes, ["claude", "claude"]);
        assert_eq!(p.tabs[0].split, "down");
        f.name.query = "work".into();
        assert_eq!(f.to_preset().unwrap().name, "work");
    }

    #[test]
    fn says_what_is_missing() {
        let mut f = form();
        f.folder.query = "/no/such/folder/x".into();
        assert!(f.problem().unwrap().starts_with("No folder"));
        f.folder.query = String::new();
        assert_eq!(f.problem().as_deref(), Some("Pick a folder"));
        f.folder.query = "/".into();
        f.save = true;
        assert_eq!(f.problem().as_deref(), Some("A preset needs a name"));
        f.name.query = "root".into();
        assert!(f.to_preset().is_ok());
    }

    #[test]
    fn focus_skips_hidden_rows_and_wraps() {
        let mut f = form();
        assert_eq!(f.focus, Field::Folder);
        f.move_focus(1);
        assert_eq!(f.focus, Field::Agent);
        f.move_focus(2);
        assert_eq!(f.focus, Field::Save, "Agent in is hidden without an agent");
        f.focus = Field::Create;
        f.move_focus(1);
        assert_eq!(f.focus, Field::Name, "wraps");
        f.step(Field::Agent, -1);
        assert_eq!(f.agent, 2, "choices wrap");
        assert_eq!(tilde(Path::new("/Users/a/x"), Path::new("/Users/a")), "~/x");
    }
}
