//! The New Space window (the sidebar's SPACES "+"): a name, a folder (or
//! a recent one), a new git worktree of it, an agent, how many panes and
//! tabs, optionally saved as a preset; or an empty space like before.
//! Pure but for the recent folders file: the window draws it and feeds it
//! keys.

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
    Recent,
    Worktree,
    Agent,
    Layout,
    Tabs,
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
    Field::Recent,
    Field::Worktree,
    Field::Agent,
    Field::Layout,
    Field::Tabs,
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
    /// Folders spaces were made in lately (`~/x`, newest first).
    pub recent: Vec<String>,
    /// The recent folder ‹ › shows (None: the typed one isn't recent).
    pub recent_at: Option<usize>,
    /// Make a git worktree of the folder (branch = the name) and open
    /// the space there.
    pub worktree: bool,
    /// How many tabs, each with the panes above.
    pub tabs: usize,
}

/// Most tabs the window makes at once.
pub const MAX_TABS: usize = 6;
/// Recent folders kept.
const RECENT: usize = 12;

/// Recent folders from `path` (one per line, newest first).
pub fn load_recent(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .map(|t| {
            t.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .take(RECENT)
                .collect()
        })
        .unwrap_or_default()
}

/// Puts `folder` first in the recent folders file.
pub fn remember(path: &Path, folder: &str) -> std::io::Result<()> {
    let mut list = load_recent(path);
    list.retain(|f| f != folder);
    list.insert(0, folder.to_string());
    list.truncate(RECENT);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, list.join("\n") + "\n")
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
            recent: Vec::new(),
            recent_at: None,
            worktree: false,
            tabs: 1,
        }
    }

    /// With these recent folders (the current one picked if it's there).
    pub fn with_recent(mut self, recent: Vec<String>) -> SpaceForm {
        self.recent_at = recent.iter().position(|r| *r == self.folder.query);
        self.recent = recent;
        self
    }

    /// Rows shown now ("Agent in" only with an agent and several panes).
    pub fn shows(&self, f: Field) -> bool {
        match f {
            Field::Every => self.agent > 0 && LAYOUTS[self.layout].1 > 1,
            Field::Recent => !self.recent.is_empty(),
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
            Field::Worktree => self.worktree = !self.worktree,
            Field::Tabs => {
                self.tabs = (self.tabs as i32 + delta).clamp(1, MAX_TABS as i32) as usize
            }
            Field::Recent if !self.recent.is_empty() => {
                let n = self.recent.len();
                let i = match self.recent_at {
                    Some(i) => wrap(i, n),
                    None if delta < 0 => n - 1,
                    None => 0,
                };
                self.recent_at = Some(i);
                self.folder.query = self.recent[i].clone();
                self.folder.cursor = self.folder.query.len();
            }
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
        } else if self.worktree && self.name.query.trim().is_empty() {
            Some("Name the worktree's branch (Name)".into())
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
        let tab = Tab {
            title: None,
            split: split.to_string(),
            panes,
        };
        Ok(Preset {
            name: self.name(),
            dir: self.folder.query.trim().to_string(),
            open_on_launch: false,
            tabs: vec![tab; self.tabs],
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
    fn tabs_recent_folders_and_worktrees() {
        let mut f = form().with_recent(vec!["/tmp".into(), "/".into()]);
        assert_eq!(f.recent_at, Some(0), "the typed folder is recent");
        f.step(Field::Recent, 1);
        assert_eq!(f.folder.query, "/");
        f.step(Field::Recent, 1);
        assert_eq!(f.folder.query, "/tmp", "wraps");
        f.step(Field::Tabs, 1);
        f.step(Field::Tabs, 1);
        assert_eq!(f.to_preset().unwrap().tabs.len(), 3);
        f.step(Field::Tabs, -10);
        assert_eq!(f.tabs, 1);
        f.step(Field::Tabs, 100);
        assert_eq!(f.tabs, MAX_TABS);
        f.step(Field::Worktree, 1);
        assert!(f.problem().unwrap().contains("branch"));
        f.name.query = "feat/x".into();
        assert!(f.problem().is_none());
        assert!(!form().shows(Field::Recent), "no recent folders, no row");

        let file = std::env::temp_dir().join(format!("ring-recent-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        assert!(load_recent(&file).is_empty());
        remember(&file, "~/a").unwrap();
        remember(&file, "~/b").unwrap();
        remember(&file, "~/a").unwrap();
        assert_eq!(load_recent(&file), ["~/a", "~/b"]);
        let _ = std::fs::remove_file(file);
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
        assert_eq!(f.focus, Field::Worktree, "Recent is hidden without folders");
        f.move_focus(1);
        assert_eq!(f.focus, Field::Agent);
        f.move_focus(3);
        assert_eq!(f.focus, Field::Save, "Agent in is hidden without an agent");
        f.focus = Field::Create;
        f.move_focus(1);
        assert_eq!(f.focus, Field::Name, "wraps");
        f.step(Field::Agent, -1);
        assert_eq!(f.agent, 2, "choices wrap");
        assert_eq!(tilde(Path::new("/Users/a/x"), Path::new("/Users/a")), "~/x");
    }
}
