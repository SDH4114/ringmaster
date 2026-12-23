//! Worktrees that are cleaned up by rules (`worktree_cleanup`): which ones
//! nobody needs any more, and a log of what was removed. Stricter than what
//! `ring worktrees` offers a person: whatever isn't certain stays.

use super::look::{self, Doomed, Facts, Fate};
use super::view::{Repo, Tree};
use crate::archive;
use crate::config::Config;
use crate::daemon::proto::Info;
use crate::pr::gh::Past;
use crate::projects::{self, Project};
use crate::projectsetup::{Teardown, teardown_of};
use crate::review::repo::git;
use crate::schedules::store;
use crate::taskfolder;
use crate::worktree::{self, Worktree};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What `worktree_cleanup` may say.
pub const MODES: [&str; 3] = ["off", "ask", "auto"];
const DAY: i64 = 24 * 60 * 60;
/// Between two looks, and between two questions.
const EVERY: i64 = 6 * 60 * 60;
/// Entries the log keeps.
const LOGGED: usize = 200;

// ── What is remembered ──────────────────────────────────────────────────

/// A worktree that was removed, or that couldn't be.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub when: i64,
    pub repo: PathBuf,
    pub path: PathBuf,
    /// "" without one.
    pub branch: String,
    pub commit: String,
    /// The branch went too.
    pub branch_went: bool,
    /// Why it could go; for a failure, what stopped it.
    pub why: String,
    pub failed: bool,
}

impl Entry {
    pub fn name(&self) -> String {
        match self.branch.is_empty() {
            true => {
                let folder = self.path.file_name().unwrap_or_default();
                folder.to_string_lossy().into_owned()
            }
            false => self.branch.clone(),
        }
    }

    /// The command that brings its branch back.
    pub fn back(&self) -> Option<String> {
        let short: String = self.commit.chars().take(9).collect();
        self.branch_went
            .then(|| format!("git branch {} {short}", self.branch))
    }
}

/// `worktree-cleanup.json` in the state folder.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Book {
    checked: i64,
    asked: i64,
    /// What the last question was about.
    pub picked: Vec<PathBuf>,
    /// The oldest first.
    pub log: Vec<Entry>,
}

fn book_path(state: &Path) -> PathBuf {
    state.join("worktree-cleanup.json")
}

impl Book {
    /// One that can't be read is an error: it says how to get work back.
    pub fn load(state: &Path) -> Result<Book, String> {
        let path = book_path(state);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Book::default()),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn save(&self, state: &Path) -> Result<(), String> {
        std::fs::create_dir_all(state).map_err(|e| format!("{}: {e}", state.display()))?;
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::config::replace(&book_path(state), &text)
    }

    fn add(&mut self, e: Entry) {
        self.log.push(e);
        let old = self.log.len().saturating_sub(LOGGED);
        self.log.drain(..old);
    }

    /// It couldn't go as it is now: a script isn't run over and over.
    fn failed(&self, t: &Worktree) -> bool {
        let mut l = self.log.iter();
        l.any(|e| e.failed && e.path == t.path && e.commit == t.head)
    }
}

// ── The rules ───────────────────────────────────────────────────────────

pub struct Rules {
    /// Removes them, else only says which.
    pub auto: bool,
    pub days: i64,
    /// `worktree_dir`.
    pub root: PathBuf,
    /// `worktree_teardown`.
    pub teardown: String,
}

impl Rules {
    /// None: nothing is cleaned up.
    pub fn of(cfg: &Config) -> Option<Rules> {
        let auto = match cfg.worktree_cleanup.as_str() {
            "ask" => false,
            "auto" => true,
            _ => return None,
        };
        Some(Rules {
            auto,
            days: cfg.worktree_cleanup_days.max(1).into(),
            root: worktree::expand(&cfg.worktree_dir),
            teardown: cfg.worktree_teardown.clone(),
        })
    }

    /// The script that runs first; Err: it isn't ours to run.
    fn script(&self, repo: &Path) -> Result<Option<Teardown>, String> {
        if self.teardown == "skip" {
            return Ok(None);
        }
        match teardown_of(repo)? {
            Some(_) if self.teardown != "run" => {
                Err("its project's teardown script asks first".into())
            }
            script => Ok(script),
        }
    }
}

/// What Ringmaster knows about folders, beside Git.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Around {
    /// The projects' folders on this computer.
    projects: Vec<PathBuf>,
    pins: Vec<PathBuf>,
    /// Folders somebody still needs, and why.
    busy: Vec<(PathBuf, &'static str)>,
    /// Branches of runs that haven't ended.
    runs: Vec<String>,
}

fn real(dir: &str) -> PathBuf {
    let dir = worktree::expand(dir);
    dir.canonicalize().unwrap_or(dir)
}

/// The folders of pinned spaces.
pub fn pins(projects: &[Project]) -> Vec<PathBuf> {
    let pinned = projects.iter().filter(|p| p.pinned && p.machine.is_none());
    pinned.map(|p| real(&p.dir)).collect()
}

/// Whether a pinned space is in this checkout, or in the folder of the task
/// it belongs to.
pub fn is_pinned(tree: &Path, pins: &[PathBuf]) -> bool {
    let tree = tree.canonicalize().unwrap_or(tree.into());
    let task = taskfolder::around(&tree).map(|(folder, _)| folder);
    pins.iter()
        .any(|p| p.starts_with(&tree) || task.as_ref() == Some(p))
}

impl Around {
    /// What can't be read is an error: a pin may be in it. `shown`: the
    /// folders somebody looks at now.
    pub fn read(state: &Path, terminals: &[Info], shown: &[PathBuf]) -> Result<Around, String> {
        let spaces = projects::read(&state.join("spaces.toml"))?;
        let mut out = Around {
            pins: pins(&spaces),
            ..Around::default()
        };
        for p in spaces.iter().filter(|p| p.machine.is_none()) {
            let dir = real(&p.dir);
            if p.asleep.is_some() {
                out.busy.push((dir.clone(), "its space is asleep"));
            }
            out.projects.push(dir);
        }
        for (folder, why) in [
            (archive::ARCHIVED, "its space is archived"),
            (archive::SLEEPING, "its space is asleep"),
        ] {
            let (records, broken) = archive::list_in(&state.join(folder))?;
            if let Some(e) = broken.into_iter().next() {
                return Err(e);
            }
            let local = records.iter().filter(|r| r.preset.machine.is_none());
            out.busy.extend(local.map(|r| (real(&r.preset.dir), why)));
        }
        let book = store::Book::read(&store::book_path(state))?;
        for run in book.runs.iter().filter(|r| r.ended.is_none()) {
            out.busy.push((run.folder.clone(), "a schedule runs in it"));
            if !run.branch.is_empty() {
                out.runs.push(run.branch.clone());
            }
        }
        // Until `ring agent finish` its agent may still come for it.
        for at in terminals.iter().filter_map(|i| i.labels.get("worktree")) {
            out.busy.push((real(at), "a helper agent's"));
        }
        let shown = shown.iter().map(|d| (d.clone(), "you are in it"));
        out.busy.extend(shown);
        Ok(out)
    }

    fn needs(&self, t: &Worktree) -> Option<&'static str> {
        if is_pinned(&t.path, &self.pins) {
            return Some("its space is pinned");
        }
        let mut busy = self.busy.iter();
        if let Some((_, why)) = busy.find(|(dir, _)| dir.starts_with(&t.path)) {
            return Some(why);
        }
        let run = t.branch.as_ref().is_some_and(|b| self.runs.contains(b));
        run.then_some("a schedule runs in it")
    }
}

/// Why it stays whatever is in it.
fn kept(t: &Worktree, repo: &Path, r: &Rules, a: &Around) -> Result<(), String> {
    let no = |why: &str| Err(why.to_string());
    let root = r.root.canonicalize().unwrap_or(r.root.clone());
    // As the folders of spaces are written.
    let t = &Worktree {
        path: t.path.canonicalize().unwrap_or(t.path.clone()),
        ..t.clone()
    };
    if t.main {
        return no("the main checkout");
    }
    if t.locked.is_some() {
        return no("locked");
    }
    if t.gone {
        return no("its folder isn't there");
    }
    if t.path == root || !t.path.starts_with(&root) {
        return no("not in worktree_dir");
    }
    if !worktree::is_ours(&t.path) {
        return no("not made by Ringmaster");
    }
    if taskfolder::around(&t.path).is_some() {
        return no("part of a task over several repositories");
    }
    if let Some(why) = a.needs(t) {
        return no(why);
    }
    r.script(repo).map(|_| ())
}

/// The last sign of work in it, also a build and its making.
fn touched(f: &Facts) -> i64 {
    use std::os::unix::fs::MetadataExt;
    let mtime = |p: PathBuf| std::fs::symlink_metadata(p).map_or(0, |m| m.mtime());
    let path = &f.tree.path;
    let built = f.held.remade.iter().take(200).map(|p| mtime(path.join(p)));
    built
        .chain([
            f.held.touched,
            mtime(path.clone()),
            worktree::mark_of(path).map_or(0, mtime),
        ])
        .max()
        .unwrap_or(0)
}

/// Files Git was told not to look at: a change in one doesn't show.
fn unseen(at: &Path) -> Result<Option<String>, String> {
    let out = git(at, &["ls-files", "-v", "-z"], None)?;
    let mut all = out.split(|b| *b == 0).filter(|e| e.len() > 2);
    let found = all.find(|e| {
        let off = e[0] == b'S' || e[0].is_ascii_lowercase();
        // A sparse checkout leaves files out: those aren't there.
        off && std::fs::symlink_metadata(at.join(&*String::from_utf8_lossy(&e[2..]))).is_ok()
    });
    Ok(found.map(|e| String::from_utf8_lossy(&e[2..]).into_owned()))
}

/// Why it stays for what is in it, whatever became of its pull request.
fn quiet(f: &Facts, r: &Rules) -> Result<(), String> {
    let no = |why: &str| Err(why.to_string());
    if f.at_risk() || f.held.paused.is_some() {
        return no("something is only there");
    }
    if !f.programs.is_empty() {
        return no("a program runs in it");
    }
    if (f.now - touched(f)) / DAY < r.days {
        return no("touched not long ago");
    }
    match unseen(&f.tree.path)? {
        Some(file) => Err(format!("Git doesn't look at {file} in it")),
        None => Ok(()),
    }
}

/// Why its work is safe elsewhere. `asked`: whether its pull request, or
/// that there is none, is known.
fn over(f: &Facts, asked: bool) -> Result<String, String> {
    let why = match f.fate() {
        Fate::Done(why) => why,
        Fate::Look(why) | Fate::Stays(why) => return Err(why),
    };
    match f.finished() {
        Some(why) => Ok(why),
        // Not by what became of the request: by where the commits are.
        None if f.held.unpushed != Some(0) => Err("not all of it is pushed".into()),
        None if !asked => Err("nobody knows whether its pull request is open".into()),
        None => Ok(why),
    }
}

// ── A look ──────────────────────────────────────────────────────────────

type Pulls = Result<Vec<(PathBuf, Past)>, String>;

/// One look at all projects, with what it needs of the rest of the world.
pub struct Round<'a> {
    pub rules: Rules,
    /// Ringmaster's state folder.
    pub state: PathBuf,
    pub now: i64,
    pub around: &'a dyn Fn() -> Result<Around, String>,
    pub pulls: &'a dyn Fn(&Repo) -> Pulls,
    /// PATH for the teardown scripts.
    pub path: &'a dyn Fn() -> Option<String>,
}

/// What came of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    /// Seconds until the next look.
    pub next: u64,
    /// So many could go, and it is time to say so.
    pub ask: usize,
    pub removed: Vec<Entry>,
    pub failed: Vec<Entry>,
}

impl Outcome {
    /// The title and the text of the question.
    pub fn question(&self) -> Option<(String, String)> {
        let title = format!("{} can go", look::many(self.ask, "worktree"));
        (self.ask > 0).then(|| (title, "Merged or pushed, and long untouched".into()))
    }

    /// The same of what was done.
    pub fn news(&self) -> Option<(String, String)> {
        let why = |e: &Entry| match e.back() {
            Some(back) => format!("{back} brings its branch back"),
            None => "Its branch is still there".into(),
        };
        Some(match (&self.removed[..], &self.failed[..]) {
            ([], []) => return None,
            ([], [one]) => (format!("{} stays", one.name()), one.why.clone()),
            ([], l) => (format!("{} worktrees stay", l.len()), l[0].why.clone()),
            ([one], _) => (format!("Worktree removed: {}", one.name()), why(one)),
            (l, _) => {
                let names: Vec<String> = l.iter().map(Entry::name).collect();
                let title = format!("{} worktrees removed", l.len());
                let back = "Show says how to bring a branch back";
                (title, format!("{}. {back}", look::names(&names, 2)))
            }
        })
    }
}

struct Found {
    repo: PathBuf,
    tree: Worktree,
    pull: Option<Past>,
    asked: bool,
}

/// The main checkouts of the projects.
pub fn roots(projects: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for p in projects {
        if let Ok(root) = worktree::main_checkout(p)
            && !out.contains(&root)
        {
            out.push(root);
        }
    }
    out
}

impl Round<'_> {
    pub fn run(&self) -> Result<Outcome, String> {
        let mut book = Book::load(&self.state)?;
        let since = self.now - book.checked;
        // A clock that was set back is no reason to wait for years.
        if (0..EVERY).contains(&since) {
            return Ok(Outcome {
                next: (EVERY - since) as u64,
                ..Outcome::default()
            });
        }
        book.checked = self.now;
        // First of all: what can't be written down isn't done either.
        book.save(&self.state)?;
        let mut out = Outcome {
            next: EVERY as u64,
            ..Outcome::default()
        };
        let found = self.find(&book)?;
        if !self.rules.auto {
            if !found.is_empty() && !(0..DAY).contains(&(self.now - book.asked)) {
                book.asked = self.now;
                book.picked = found.iter().map(|f| f.tree.path.clone()).collect();
                book.save(&self.state)?;
                out.ask = found.len();
            }
            return Ok(out);
        }
        for f in found {
            let Some(entry) = self.remove(&f) else {
                continue;
            };
            book.add(entry.clone());
            let list = match entry.failed {
                true => &mut out.failed,
                false => &mut out.removed,
            };
            list.push(entry);
            if let Err(e) = book.save(&self.state) {
                out.failed.push(Entry {
                    why: format!("the log of removed worktrees: {e}"),
                    failed: true,
                    ..Entry::default()
                });
                break;
            }
        }
        Ok(out)
    }

    /// The ones that can go.
    fn find(&self, book: &Book) -> Result<Vec<Found>, String> {
        let around = (self.around)()?;
        let mut out = Vec::new();
        for repo in roots(&around.projects) {
            // A project that was deleted says nothing about the others.
            let Ok(list) = worktree::list(&repo) else {
                continue;
            };
            let mut trees = Vec::new();
            for t in list {
                if kept(&t, &repo, &self.rules, &around).is_err() || book.failed(&t) {
                    continue;
                }
                let mut tree = Tree::new(t);
                tree.programs = look::programs(&tree.tree.path);
                tree.held = Some(look::read(&repo, &tree.tree));
                let facts = tree.facts(self.now);
                if facts.is_some_and(|f| quiet(&f, &self.rules).is_ok()) {
                    trees.push(tree);
                }
            }
            if trees.is_empty() {
                continue;
            }
            let mut r = Repo {
                root: repo.clone(),
                trees,
                note: None,
                teardown: None,
            };
            let pulls = (self.pulls)(&r);
            let asked = pulls.is_ok();
            let pulls = pulls.unwrap_or_default();
            for mut tree in std::mem::take(&mut r.trees) {
                let its = pulls.iter().find(|(path, _)| *path == tree.tree.path);
                tree.pull = its.map(|(_, p)| p.clone());
                if tree
                    .facts(self.now)
                    .is_some_and(|f| over(&f, asked).is_ok())
                {
                    out.push(Found {
                        repo: repo.clone(),
                        tree: tree.tree,
                        pull: tree.pull,
                        asked,
                    });
                }
            }
        }
        Ok(out)
    }

    /// Looks at it once more, by all the rules.
    fn again(&self, f: &Found) -> Result<(Doomed, String), String> {
        let list = worktree::list(&f.repo)?;
        let t = list.into_iter().find(|t| *t == f.tree);
        let t = t.ok_or("it changed meanwhile")?;
        kept(&t, &f.repo, &self.rules, &(self.around)()?)?;
        let held = look::read(&f.repo, &t)?;
        let facts = Facts {
            tree: &t,
            held: &held,
            programs: &look::programs(&t.path),
            pull: f.pull.as_ref(),
            pinned: false,
            here: false,
            now: self.now,
        };
        quiet(&facts, &self.rules)?;
        let why = over(&facts, f.asked)?;
        let with_branch = facts.branch_goes();
        let doomed = Doomed {
            repo: f.repo.clone(),
            teardown: self.rules.script(&f.repo)?,
            with_branch,
            pull: f.pull.clone(),
            tree: t,
            held,
        };
        Ok((doomed, why))
    }

    /// None: it stays after all, and that is nothing to tell.
    fn remove(&self, f: &Found) -> Option<Entry> {
        let (mut doomed, why) = self.again(f).ok()?;
        let path = doomed.teardown.as_ref().and_then(|_| (self.path)());
        let done = look::tear_down(&mut doomed, path.as_deref())
            .map_err(|e| format!("its teardown script failed: {}", e.trim()))
            .and_then(|()| look::remove(&doomed, never));
        let entry = Entry {
            when: self.now,
            repo: f.repo.clone(),
            path: f.tree.path.clone(),
            branch: f.tree.branch.clone().unwrap_or_default(),
            commit: f.tree.head.clone(),
            why,
            ..Entry::default()
        };
        Some(match done {
            Ok(r) => Entry {
                branch_went: r.branch.is_some(),
                ..entry
            },
            Err(why) => Entry {
                failed: true,
                why,
                ..entry
            },
        })
    }
}

/// In place of the Trash: with files that are only there it doesn't go.
fn never(_: &Path) -> Result<(), String> {
    Err("files that are only there are left in it".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pr::gh::State;
    use crate::review::repo::tests::{Temp, commit, repo, write};
    use crate::trees::look::tests::run as git;
    use std::cell::{Cell, RefCell};

    /// A repository, Ringmaster's folders in it, and what is known.
    struct Bench {
        t: Temp,
        auto: bool,
        teardown: &'static str,
        /// Days from now on: files can't be made old.
        days: Cell<i64>,
        terminals: Vec<Info>,
        shown: Vec<PathBuf>,
        pulls: RefCell<Pulls>,
        asked: Cell<usize>,
        /// Done when the rules are looked at for the second time.
        meanwhile: RefCell<Option<Box<dyn Fn()>>>,
        looks: Cell<usize>,
    }

    impl Bench {
        fn new(name: &str) -> Bench {
            let t = repo(&format!("clean-{name}"));
            write(&t, "a.txt", "1\n2\n3\n");
            write(&t, ".gitignore", "*.local\ntarget/\nout/\nstate/\ntrees/\n");
            write(&t, "Cargo.toml", "");
            commit(&t);
            let b = Bench {
                t,
                auto: true,
                teardown: "ask",
                days: Cell::new(20),
                terminals: Vec::new(),
                shown: Vec::new(),
                pulls: RefCell::new(Ok(Vec::new())),
                asked: Cell::new(0),
                meanwhile: RefCell::new(None),
                looks: Cell::new(0),
            };
            b.spaces(&[], &[]);
            b
        }

        fn state(&self) -> PathBuf {
            self.t.0.join("state")
        }

        /// The projects: the repository, and these folders.
        fn spaces(&self, pinned: &[&Path], asleep: &[&Path]) {
            let project = |dir: &Path, pin: bool, asleep: bool| Project {
                env: Default::default(),
                name: None,
                dir: dir.to_string_lossy().into_owned(),
                machine: None,
                preset: None,
                asleep: asleep.then(|| "x-1".into()),
                pinned: pin,
            };
            let mut all = vec![project(&self.t.0, false, false)];
            all.extend(pinned.iter().map(|d| project(d, true, false)));
            all.extend(asleep.iter().map(|d| project(d, false, true)));
            projects::save(&self.state().join("spaces.toml"), &all).unwrap();
        }

        /// A checkout Ringmaster made, with nothing in it.
        fn empty(&self, name: &str) -> PathBuf {
            worktree::add(&self.t.0, name, &self.t.0.join("trees")).unwrap()
        }

        /// One with a commit that is in main, squashed.
        fn landed(&self, name: &str) -> PathBuf {
            let at = self.work(name);
            git(&self.t.0, &["merge", "-q", "--squash", name]);
            // With the same words and in the same second it would be the
            // very same commit.
            git(&self.t.0, &["commit", "-q", "-m", &format!("land {name}")]);
            at
        }

        /// One with a commit that is only there.
        fn work(&self, name: &str) -> PathBuf {
            let at = self.empty(name);
            std::fs::write(at.join(format!("{name}.txt")), name).unwrap();
            git(&at, &["add", "-A"]);
            git(&at, &["commit", "-q", "-m", name]);
            at
        }

        fn round(&self) -> Result<Outcome, String> {
            let state = self.state();
            Round {
                rules: Rules {
                    auto: self.auto,
                    days: 14,
                    root: self.t.0.join("trees"),
                    teardown: self.teardown.into(),
                },
                state: state.clone(),
                now: crate::pr::unix_now() + self.days.get() * DAY,
                around: &|| {
                    self.looks.set(self.looks.get() + 1);
                    if self.looks.get() == 2
                        && let Some(f) = self.meanwhile.take()
                    {
                        f();
                    }
                    Around::read(&state, &self.terminals, &self.shown)
                },
                pulls: &|_| {
                    self.asked.set(self.asked.get() + 1);
                    self.pulls.borrow().clone()
                },
                path: &|| None,
            }
            .run()
        }

        /// Looks later than the last time; what went, by name.
        fn gone(&self) -> Vec<String> {
            self.days.set(self.days.get() + 1);
            let out = self.round().unwrap();
            assert_eq!(out.failed, []);
            out.removed.iter().map(Entry::name).collect()
        }

        fn stays(&self, at: &Path) {
            assert_eq!(self.gone(), [""; 0], "{}", at.display());
            assert!(at.is_dir(), "{}", at.display());
        }

        fn script(&self, command: &str) {
            let text = format!("[workspace]\nteardown = \"{command}\"\n");
            std::fs::write(self.t.0.join("ringmaster.toml"), text).unwrap();
        }
    }

    fn head(at: &Path) -> String {
        let l = worktree::list(at).unwrap();
        let t = l.into_iter().find(|t| t.path == at);
        t.unwrap().head
    }

    #[test]
    fn what_landed_goes_and_can_come_back() {
        let b = Bench::new("landed");
        let at = b.landed("fold");
        let commit = head(&at);
        let out = b.round().unwrap();
        assert_eq!((out.next, out.ask), (EVERY as u64, 0));
        let e = &out.removed[0];
        assert_eq!((e.name(), &*e.why), ("fold".into(), "merged into main"));
        assert!(!at.exists() && !worktree::branch_exists(&b.t.0, "fold"));
        let back = format!("git branch fold {}", &commit[..9]);
        assert_eq!(e.back(), Some(back.clone()));
        let says = format!("{back} brings its branch back");
        assert_eq!(out.news(), Some(("Worktree removed: fold".into(), says)));
        // The log has it, and the way back works.
        assert_eq!(Book::load(&b.state()).unwrap().log, out.removed);
        git(&b.t.0, &["branch", "fold", &commit[..9]]);
        // An empty one that was left behind goes too.
        let at = b.empty("nothing");
        assert_eq!(b.gone(), ["nothing"]);
        assert!(!at.exists());
        // GitHub is asked only when something could go.
        let asked = b.asked.get();
        let at = b.landed("fresh");
        std::fs::remove_file(book_path(&b.state())).unwrap();
        b.days.set(-1);
        b.stays(&at);
        assert_eq!(b.asked.get(), asked);
    }

    #[test]
    fn files_that_are_only_there_keep_it() {
        for (n, (file, text)) in [
            ("a.txt", "changed\n"),
            ("new.txt", "x"),
            ("settings.local", "x"),
            ("out/model.bin", "x"),
        ]
        .into_iter()
        .enumerate()
        {
            let b = Bench::new(&format!("files{n}"));
            let at = b.landed("fold");
            let path = at.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            b.stays(&at);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        // A build is made again, and goes with it.
        let b = Bench::new("files-build");
        let at = b.landed("fold");
        std::fs::create_dir_all(at.join("target/debug")).unwrap();
        std::fs::write(at.join("target/debug/ring"), "x").unwrap();
        assert_eq!(b.gone(), ["fold"]);
    }

    #[test]
    fn a_change_git_was_told_to_ignore_keeps_it() {
        for (n, flag) in ["--skip-worktree", "--assume-unchanged"].iter().enumerate() {
            let b = Bench::new(&format!("unseen{n}"));
            let at = b.landed("fold");
            git(&at, &["update-index", flag, "a.txt"]);
            std::fs::write(at.join("a.txt"), "my own\n").unwrap();
            b.stays(&at);
        }
        // A sparse checkout only leaves files out.
        let b = Bench::new("sparse");
        write(&b.t, "web/x", "x");
        write(&b.t, "docs/y", "y");
        git(&b.t.0, &["add", "-A"]);
        git(&b.t.0, &["commit", "-q", "-m", "more"]);
        let root = b.t.0.join("trees");
        let only = ["web".to_string()];
        worktree::add_from(&b.t.0, "web", &root, None, &only).unwrap();
        assert_eq!(b.gone(), ["web"]);
    }

    #[test]
    fn work_that_is_nowhere_else_keeps_it() {
        let b = Bench::new("unpushed");
        let at = b.work("mine");
        b.days.set(400);
        b.stays(&at);
        // On a remote it is safe; its branch stays then.
        let far = b.t.0.join("state/far.git");
        git(&b.t.0, &["init", "-q", "--bare", &far.to_string_lossy()]);
        git(&b.t.0, &["remote", "add", "origin", &far.to_string_lossy()]);
        git(&b.t.0, &["push", "-q", "origin", "main"]);
        b.stays(&at);
        // Closed, not merged, and only GitHub had its commit.
        let commit = head(&at);
        let pull = |state| Past {
            service: Default::default(),
            number: 7,
            state,
            head: "mine".into(),
            commit: commit.clone(),
            fork: false,
        };
        *b.pulls.borrow_mut() = Ok(vec![(at.clone(), pull(State::Closed))]);
        b.stays(&at);
        git(&at, &["push", "-q", "origin", "mine"]);
        // Its pull request is open, or nobody knows.
        *b.pulls.borrow_mut() = Ok(vec![(at.clone(), pull(State::Open))]);
        b.stays(&at);
        *b.pulls.borrow_mut() = Err("no network".into());
        b.stays(&at);
        *b.pulls.borrow_mut() = Ok(Vec::new());
        assert_eq!(b.gone(), ["mine"]);
        assert!(worktree::branch_exists(&b.t.0, "mine"));
        let log = Book::load(&b.state()).unwrap().log;
        assert_eq!((log[0].branch_went, log[0].back()), (false, None));
    }

    #[test]
    fn recent_work_keeps_it() {
        let b = Bench::new("recent");
        let at = b.landed("fold");
        b.days.set(12);
        b.stays(&at);
        assert_eq!(b.gone(), ["fold"], "after two weeks");
    }

    #[test]
    fn pins_sleep_and_archives_keep_it() {
        let b = Bench::new("pinned");
        let at = b.landed("fold");
        for dir in [at.clone(), at.join("web")] {
            std::fs::create_dir_all(&dir).unwrap();
            b.spaces(&[&dir], &[]);
            b.stays(&at);
            b.spaces(&[], &[&dir]);
            b.stays(&at);
        }
        // Pinned between the look and the removal.
        b.spaces(&[], &[]);
        b.looks.set(0);
        let (spaces, there) = (b.state().join("spaces.toml"), at.clone());
        *b.meanwhile.borrow_mut() = Some(Box::new(move || {
            let mut l = projects::load(&spaces);
            l.push(Project {
                dir: there.to_string_lossy().into_owned(),
                pinned: true,
                ..l[0].clone()
            });
            projects::save(&spaces, &l).unwrap();
        }));
        b.stays(&at);
        assert_eq!(b.looks.get(), 2);
        // A file that can't be read may have a pin in it.
        std::fs::write(b.state().join("spaces.toml"), "[[space").unwrap();
        b.days.set(b.days.get() + 1);
        assert!(b.round().unwrap_err().contains("spaces.toml"));
        b.spaces(&[], &[]);
        let preset = crate::presets::Preset {
            dir: at.to_string_lossy().into_owned(),
            ..toml::from_str("dir = \"\"").unwrap()
        };
        let folder = b.state().join(archive::ARCHIVED);
        let id = archive::save_in(&folder, &preset, false).unwrap().id;
        b.stays(&at);
        archive::remove_in(&folder, &id).unwrap();
        assert_eq!(b.gone(), ["fold"]);
    }

    #[test]
    fn who_is_at_work_keeps_it() {
        let mut b = Bench::new("busy");
        let at = b.landed("fold");
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(&at)
            .spawn()
            .unwrap();
        b.days.set(b.days.get() + 1);
        let out = b.round();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(out.unwrap().removed, []);
        assert!(at.is_dir());
        // A space in front, a helper that isn't finished with, a schedule.
        b.shown = vec![at.clone()];
        b.stays(&at);
        b.shown.clear();
        let mut helper: Info = serde_json::from_value(serde_json::json!({
            "id": "t5", "command": "claude", "cwd": "/", "pid": 1,
            "state": "finished", "cols": 80, "rows": 24, "created": 0,
        }))
        .unwrap();
        let path = at.to_string_lossy().into_owned();
        helper.labels.insert("worktree".into(), path);
        b.terminals = vec![helper];
        b.stays(&at);
        b.terminals.clear();
        let mut book = store::Book::default();
        for (folder, branch) in [(at.clone(), ""), (b.t.0.clone(), "fold")] {
            book.runs = vec![store::Run {
                folder,
                branch: branch.into(),
                ..store::Run::default()
            }];
            book.save(&store::book_path(&b.state())).unwrap();
            b.stays(&at);
        }
        book.runs[0].ended = Some(1);
        book.save(&store::book_path(&b.state())).unwrap();
        assert_eq!(b.gone(), ["fold"]);
    }

    #[test]
    fn locks_and_other_peoples_worktrees_stay() {
        let b = Bench::new("others");
        let at = b.landed("fold");
        for why in ["", look::KEPT] {
            worktree::lock(&b.t.0, &at, Some(why)).unwrap();
            b.stays(&at);
            worktree::lock(&b.t.0, &at, None).unwrap();
        }
        // Made by hand, in the same folder.
        let hand = b.t.0.join("trees/by-hand");
        let path = hand.to_string_lossy().into_owned();
        git(&b.t.0, &["worktree", "add", "-q", "-b", "hand", &path]);
        // Ringmaster's, but `worktree_dir` was another one then.
        let far = b.t.0.join("state/elsewhere");
        worktree::add(&b.t.0, "far", &far).unwrap();
        assert_eq!(b.gone(), ["fold"]);
        assert!(hand.is_dir() && b.t.0.join("a.txt").is_file());
        assert_eq!(worktree::list(&b.t.0).unwrap().len(), 3);
    }

    #[test]
    fn a_task_over_several_repositories_stays() {
        use crate::taskfolder::tests::{acme, new};
        let b = Bench::new("task");
        let (_t, a) = acme("clean");
        let two = ["api", "packages/web"].map(PathBuf::from);
        let p = crate::taskfolder::make(&new(&a, &b.t.0.join("trees"), &two)).unwrap();
        let spaces = b.state().join("spaces.toml");
        let project = Project {
            dir: a.join("api").to_string_lossy().into_owned(),
            ..projects::load(&spaces)[0].clone()
        };
        projects::save(&spaces, &[project]).unwrap();
        assert!(worktree::is_ours(&p.join("api")));
        b.stays(&p.join("api"));
    }

    #[test]
    fn teardown_scripts_follow_their_setting() {
        let mut b = Bench::new("down");
        b.script("touch $RING_ROOT_PATH/state/ran");
        let at = b.landed("fold");
        // It would have to ask: with nobody there it stays.
        b.stays(&at);
        assert!(!b.state().join("ran").exists());
        b.teardown = "run";
        assert_eq!(b.gone(), ["fold"]);
        assert!(b.state().join("ran").is_file());
        // One that fails, or leaves files, isn't run every few hours.
        let count = "echo x >> $RING_ROOT_PATH/state/n";
        for (name, then, why) in [
            ("one", "exit 1", "script failed"),
            ("two", "echo y > dump", "only there"),
        ] {
            let _ = std::fs::remove_file(b.state().join("n"));
            b.script(&format!("{count}; {then}"));
            let at = b.landed(name);
            b.days.set(b.days.get() + 1);
            let out = b.round().unwrap();
            assert_eq!(out.removed, []);
            assert!(out.failed[0].why.contains(why), "{out:?}");
            assert_eq!(out.news().unwrap().0, format!("{name} stays"));
            b.stays(&at);
            let ran = std::fs::read_to_string(b.state().join("n")).unwrap();
            assert_eq!(ran, "x\n", "{name}");
        }
        // Never run, by the setting.
        b.teardown = "skip";
        let at = b.landed("three");
        assert_eq!(b.gone(), ["three"]);
        assert!(!at.exists());
    }

    #[test]
    fn asking_removes_nothing_and_comes_once_a_day() {
        let mut b = Bench::new("ask");
        b.auto = false;
        let (one, two) = (b.landed("one"), b.landed("two"));
        b.work("mine");
        let out = b.round().unwrap();
        assert_eq!((out.ask, out.removed.len()), (2, 0));
        assert_eq!(out.question().unwrap().0, "2 worktrees can go");
        let book = Book::load(&b.state()).unwrap();
        assert_eq!(book.picked, [one.clone(), two]);
        assert!(one.is_dir() && book.log.is_empty());
        // Just looked: nothing is looked at again.
        let out = b.round().unwrap();
        assert!(out.ask == 0 && out.next > 0 && out.next <= EVERY as u64);
        let later = |hours: i64| {
            let mut book = Book::load(&b.state()).unwrap();
            book.checked -= hours * 3600;
            book.asked -= hours * 3600;
            book.save(&b.state()).unwrap();
            b.round().unwrap().ask
        };
        assert_eq!(later(7), 0, "the same day");
        assert_eq!(later(18), 2, "the next one");
    }

    #[test]
    fn it_is_off_until_somebody_turns_it_on() {
        let mut cfg = Config::default();
        assert!(Rules::of(&cfg).is_none());
        for wrong in ["", "on", "yes"] {
            cfg.worktree_cleanup = wrong.into();
            assert!(Rules::of(&cfg).is_none());
        }
        cfg.worktree_cleanup = "auto".into();
        cfg.worktree_cleanup_days = 0;
        let r = Rules::of(&cfg).unwrap();
        assert!(r.auto && r.days == 1);
        // A log that can't be read stops it.
        let b = Bench::new("log");
        let at = b.landed("fold");
        std::fs::write(book_path(&b.state()), "{").unwrap();
        assert!(b.round().is_err() && at.is_dir());
        let mut book = Book::default();
        for n in 0..LOGGED + 5 {
            book.add(Entry {
                when: n as i64,
                ..Entry::default()
            });
        }
        assert_eq!((book.log.len(), book.log[0].when), (LOGGED, 5));
    }
}
