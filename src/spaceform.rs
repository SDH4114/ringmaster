//! The New Space window (the sidebar's SPACES "+"): a name, a folder (or
//! a recent one), a new git worktree of it, an agent, how many panes and
//! tabs, optionally saved as a preset; or an empty space like before.
//! Pure but for the recent folders file: the window draws it and feeds it
//! keys.

use std::path::{Path, PathBuf};

use crate::branchname::prefixed;
use crate::palette::Palette;
use crate::pr::source::Work;
use crate::presets::{Preset, Tab};
use crate::profiles::{self, Profile};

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
    Branch,
    Start,
    Only,
    Repos,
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
    Field::Branch,
    Field::Start,
    Field::Only,
    Field::Repos,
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
    pub branch: Palette,
    pub start: Palette,
    pub refs: Vec<String>,
    pub start_at: Option<usize>,
    /// The folders to check out (`web, docs/api`), blank for all.
    pub only: Palette,
    /// Those the project's ringmaster.toml offers.
    pub sets: Vec<String>,
    /// The repositories in a folder that is none itself, and which of them
    /// take part; `repo_at` is the one the keys are at.
    pub repos: Vec<(PathBuf, bool)>,
    pub repo_at: usize,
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
    /// The issue, pull request or branch it is about.
    pub work: Option<Work>,
    /// Agents open as chats here, where their first message is seen.
    pub chats: bool,
    /// Put before a branch that is named here, not typed.
    pub prefix: String,
    /// The branches of `repos`.
    pub known: Vec<String>,
    /// What the names in `agents` stand for (agents.toml).
    pub profiles: Vec<Profile>,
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

/// The sets of folders the project of `dir` offers.
fn folder_sets(dir: &Path) -> Vec<String> {
    let config = crate::worktree::toplevel(dir)
        .and_then(|top| crate::projectsetup::load(&top))
        .ok()
        .flatten()
        .unwrap_or_default();
    let sets = config.folder_sets.iter().map(|s| s.join(", "));
    sets.filter(|s| !s.is_empty()).collect()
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
            branch: field(""),
            start: field("HEAD"),
            refs: Vec::new(),
            start_at: None,
            only: field(""),
            sets: Vec::new(),
            repos: Vec::new(),
            repo_at: 0,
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
            work: None,
            chats: false,
            prefix: String::new(),
            known: Vec::new(),
            profiles: Vec::new(),
        }
    }

    /// Filled in for work on something in the repository `folder`.
    pub fn for_work(mut self, folder: &str, work: Work) -> SpaceForm {
        self.folder = field(folder);
        self.name = field(&work.name);
        // An issue's new branch gets its name from Ringmaster; others are
        // there already.
        let branch = match work.issue.is_some() && !work.start.is_empty() {
            true => prefixed(&self.prefix, &work.branch),
            false => work.branch.clone(),
        };
        self.branch = field(&branch);
        self.start = field(&work.start);
        self.worktree = true;
        self.agent = usize::from(self.agents.len() > 1);
        self.focus = Field::Create;
        self.work = Some(work);
        self.refresh_refs();
        self
    }

    /// With this agent, or another command; "none" is a plain shell.
    pub fn with_agent(mut self, cmd: &str) -> SpaceForm {
        let there = |(_, c): &(String, String)| c == cmd || cmd == "none" && c.is_empty();
        self.agent = self.agents.iter().position(there).unwrap_or_else(|| {
            self.agents.push((cmd.to_string(), cmd.to_string()));
            self.agents.len() - 1
        });
        self
    }

    /// The folder is another one now: its branches are, too.
    pub fn moved(&mut self) {
        self.refs.clear();
        self.sets.clear();
        self.repos.clear();
        self.known.clear();
        self.start_at = None;
        if self.work.take().is_some() && self.start.query.is_empty() {
            self.start = field("HEAD");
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
            Field::Branch => self.worktree,
            Field::Only => self.worktree && self.repos.is_empty(),
            Field::Repos => self.worktree && !self.repos.is_empty(),
            // A pull request, or a branch that is there already.
            Field::Start => self.worktree && self.work.as_ref().is_none_or(|w| !w.start.is_empty()),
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
            Field::Branch => Some(&mut self.branch),
            Field::Start => Some(&mut self.start),
            Field::Only => Some(&mut self.only),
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
            Field::Worktree => {
                self.worktree = !self.worktree;
                self.refresh_refs();
            }
            Field::Start if !self.refs.is_empty() => {
                let i = match self.start_at {
                    Some(i) => wrap(i, self.refs.len()),
                    None if delta < 0 => self.refs.len() - 1,
                    None => 0,
                };
                self.start_at = Some(i);
                self.start.query = self.refs[i].clone();
                self.start.cursor = self.start.query.len();
            }
            Field::Only if !self.sets.is_empty() => {
                // All of them (blank) is one of the choices.
                let n = self.sets.len() + 1;
                let at = self.sets.iter().position(|s| *s == self.only.query);
                let i = wrap(at.map_or(0, |i| i + 1), n);
                self.only = field(i.checked_sub(1).map_or("", |i| self.sets[i].as_str()));
            }
            Field::Repos if !self.repos.is_empty() => {
                self.repo_at = wrap(self.repo_at, self.repos.len());
            }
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
                self.moved();
            }
            _ => {}
        }
    }

    /// The repository takes part, or not any more.
    pub fn toggle_repo(&mut self, i: usize) {
        if let Some(r) = self.repos.get_mut(i) {
            r.1 = !r.1;
            self.repo_at = i;
        }
    }

    /// Those of a task folder; none for a worktree of one repository.
    pub fn picked_repos(&self) -> Vec<PathBuf> {
        let picked = self.repos.iter().filter(|r| r.1 && self.worktree);
        picked.map(|r| r.0.clone()).collect()
    }

    pub fn folder_path(&self) -> PathBuf {
        crate::worktree::expand(self.folder.query.trim())
    }

    /// The typed branch, else one named like the space: with the prefix,
    /// unless there is a branch of that name.
    pub fn branch_name(&self) -> String {
        let (branch, name) = (self.branch.query.trim(), self.name.query.trim());
        let there = || self.refs.iter().chain(&self.known).any(|r| r == name);
        match branch.is_empty() {
            true if name.is_empty() || there() => name.to_string(),
            true => prefixed(&self.prefix, name),
            false => branch.to_string(),
        }
    }

    /// What the empty Branch field says: the name the branch gets.
    pub fn branch_hint(&self) -> String {
        match self.branch_name() {
            b if !b.is_empty() => format!("{b} (from Name)"),
            _ if self.names_itself() && !self.prefix.is_empty() => {
                format!("blank: {}… from your first message", self.prefix)
            }
            _ if self.names_itself() => "blank: named after your first message".into(),
            _ => "branch name (defaults to Name)".into(),
        }
    }

    /// The branch can get its name from the first message to the agent.
    pub fn names_itself(&self) -> bool {
        let id = &self.agents[self.agent].1;
        self.repos.is_empty()
            && self.chats
            && crate::chat::supports(&profiles::agent_of(&self.profiles, id))
    }

    pub fn refresh_refs(&mut self) {
        self.refs = if self.worktree {
            crate::worktree::refs(&self.folder_path()).unwrap_or_default()
        } else {
            Vec::new()
        };
        self.start_at = self.refs.iter().position(|r| r == &self.start.query);
        self.sets = match self.worktree {
            true => folder_sets(&self.folder_path()),
            false => Vec::new(),
        };
        let repos = match self.worktree {
            true => crate::taskfolder::repos(&self.folder_path()),
            false => Vec::new(),
        };
        let folder = self.folder_path();
        let refs = |r: &PathBuf| crate::worktree::refs(&folder.join(r)).unwrap_or_default();
        self.known = repos.iter().flat_map(refs).collect();
        self.repos = repos.into_iter().map(|r| (r, true)).collect();
        self.repo_at = 0;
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
        } else if self.worktree && self.branch_name().is_empty() && !self.names_itself() {
            Some(
                match self.chats && self.agent == 0 && self.repos.is_empty() {
                    true => "Enter a branch name, or pick an agent that names it".into(),
                    false => "Enter a branch name".into(),
                },
            )
        } else if self.shows(Field::Repos) {
            let none = self.picked_repos().is_empty();
            none.then(|| "Pick a repository".into())
        } else {
            self.only_folders().err()
        }
    }

    /// The folders a new worktree is limited to.
    pub fn only_folders(&self) -> Result<Vec<String>, String> {
        match self.shows(Field::Only) {
            true => crate::worktree::folders(&self.only.query),
            false => Ok(Vec::new()),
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
        if self.worktree && self.repos.is_empty() {
            crate::worktree::toplevel(&self.folder_path())
                .map_err(|_| "Choose a Git repository for the worktree".to_string())?;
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
            ..Tab::default()
        };
        Ok(Preset {
            name: self.name(),
            dir: self.folder.query.trim().to_string(),
            machine: None,
            env: Default::default(),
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
    fn worktree_branch_is_independent_of_workspace_name() {
        let mut f = form();
        f.name.query = "Readable task name".into();
        f.branch.query = "feat/task".into();
        assert_eq!(f.branch_name(), "feat/task");
        f.branch.query.clear();
        assert_eq!(f.branch_name(), "Readable task name");
        assert!(!f.shows(Field::Branch));
        f.worktree = true;
        assert!(f.shows(Field::Branch));
        assert!(f.shows(Field::Start));
        assert_eq!(f.start.query, "HEAD");
        f.refs = vec!["main".into(), "origin/main".into()];
        f.step(Field::Start, 1);
        assert_eq!(f.start.query, "main");
        f.step(Field::Start, 1);
        assert_eq!(f.start.query, "origin/main");
    }

    #[test]
    fn a_prefix_goes_before_names_nobody_typed() {
        let mut f = form();
        (f.worktree, f.prefix, f.chats) = (true, "haos/".into(), true);
        f.agent = 1;
        assert!(f.branch_hint().starts_with("blank: haos/…"));
        assert_eq!(f.branch_name(), "", "it is named later");
        f.name.query = "fix-login".into();
        assert_eq!(f.branch_name(), "haos/fix-login");
        assert_eq!(f.branch_hint(), "haos/fix-login (from Name)");
        f.branch.query = "typed".into();
        assert_eq!(f.branch_name(), "typed");
        f.branch.query.clear();
        f.refs = vec!["fix-login".into()];
        assert_eq!(f.branch_name(), "fix-login", "it is there already");
        (f.refs, f.known) = (Vec::new(), vec!["fix-login".into()]);
        assert_eq!(f.branch_name(), "fix-login", "in one of the repositories");
        // Work on something: only an issue's new branch is ours to name.
        let work = |issue, pull, start: &str| Work {
            branch: "12-x".into(),
            start: start.into(),
            issue,
            pull,
            ..Work::default()
        };
        for (w, branch) in [
            (work(Some(12), None, "main"), "haos/12-x"),
            (work(Some(12), None, ""), "12-x"),
            (work(None, Some(3), ""), "12-x"),
            (work(None, None, "origin/12-x"), "12-x"),
        ] {
            let mut f = form();
            f.prefix = "haos/".into();
            assert_eq!(f.for_work("/tmp", w).branch_name(), branch);
        }
    }

    #[test]
    fn a_worktree_with_only_some_folders() {
        let mut f = form();
        assert!(!f.shows(Field::Only));
        f.worktree = true;
        f.name.query = "x".into();
        assert!(f.shows(Field::Only) && f.only_folders().unwrap().is_empty());
        f.step(Field::Only, 1);
        assert_eq!(f.only.query, "", "nothing to choose from");
        f.sets = vec!["web, docs".into(), "server".into()];
        f.step(Field::Only, 1);
        assert_eq!(f.only_folders().unwrap(), ["web", "docs"]);
        f.step(Field::Only, 1);
        assert_eq!(f.only.query, "server");
        f.step(Field::Only, 1);
        assert_eq!(f.only.query, "", "all of them");
        f.step(Field::Only, -1);
        assert_eq!(f.only.query, "server");
        f.focus = Field::Only;
        f.text_mut().unwrap().insert("/../..");
        assert!(f.problem().unwrap().contains("inside the repository"));
        // An ordinary space takes the folder as it is.
        f.worktree = false;
        assert!(f.problem().is_none() && f.only_folders().unwrap().is_empty());
    }

    #[test]
    fn a_folder_with_several_repositories() {
        let (_t, a) = crate::taskfolder::tests::acme("form");
        let mut f = SpaceForm::new(&a.to_string_lossy(), Vec::new());
        f.chats = true;
        assert!(!f.shows(Field::Repos));
        f.step(Field::Worktree, 1);
        assert!(f.shows(Field::Repos) && !f.shows(Field::Only));
        let all = ["api", "packages/web", "tools"].map(PathBuf::from);
        assert_eq!(f.picked_repos(), all);
        assert_eq!(f.problem().as_deref(), Some("Enter a branch name"));
        f.branch.insert("feat/x");
        f.step(Field::Repos, -1);
        assert_eq!(f.repo_at, 2);
        f.toggle_repo(2);
        assert_eq!(f.picked_repos(), all[..2]);
        assert!(f.to_preset().is_ok(), "the folder needn't be a repository");
        f.toggle_repo(0);
        f.toggle_repo(1);
        assert_eq!(f.problem().as_deref(), Some("Pick a repository"));
        // Without a worktree it's a space in the folder.
        f.step(Field::Worktree, 1);
        assert!(f.problem().is_none() && f.picked_repos().is_empty());
        f.step(Field::Worktree, 1);
        f.moved();
        assert!(!f.shows(Field::Repos) && f.shows(Field::Only));
    }

    #[test]
    fn work_on_something_fills_the_window_in() {
        let work = |start: &str| Work {
            label: "Issue #12  Fold it".into(),
            name: "#12 Fold it".into(),
            branch: "12-fold-it".into(),
            start: start.into(),
            issue: Some(12),
            pull: None,
        };
        let f = form().for_work("/tmp", work("origin/main"));
        assert_eq!(
            (f.name(), f.branch_name().as_str()),
            ("#12 Fold it".into(), "12-fold-it")
        );
        assert_eq!((f.agent, f.focus), (1, Field::Create));
        assert!(f.shows(Field::Start) && f.problem().is_none());
        assert_eq!(f.with_agent("codex").agent, 2);
        let mine = form().with_agent("mine --fast");
        assert_eq!(mine.to_preset().unwrap().tabs[0].panes, ["mine --fast"]);
        assert_eq!(
            mine.with_agent("none").to_preset().unwrap().tabs[0].panes,
            [""]
        );
        // Its branch is there: nothing to start from.
        let mut f = SpaceForm::new("/x", Vec::new()).for_work("/tmp", work(""));
        assert!(f.shows(Field::Branch) && !f.shows(Field::Start));
        assert_eq!(f.agent, 0, "none installed");
        // Another repository has no such issue.
        f.moved();
        assert!(f.work.is_none() && f.shows(Field::Start));
        assert_eq!(f.start.query, "HEAD");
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
        // Whatever lies in the /tmp of this computer.
        f.repos.clear();
        assert!(f.problem().unwrap().contains("branch"));
        f.name.query = "feat/x".into();
        assert!(f.problem().is_none());
        assert!(!form().shows(Field::Recent), "no recent folders, no row");
        // An agent whose first message is seen names the branch.
        f.name.query.clear();
        f.step(Field::Agent, 1);
        assert!(f.problem().unwrap().contains("branch"));
        f.chats = true;
        assert!(f.problem().is_none() && f.branch_name().is_empty());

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
