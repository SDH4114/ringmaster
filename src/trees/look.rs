//! What the checkouts of a repository hold, and what would be lost with
//! one of them. Looking changes nothing; `remove` does what was said yes
//! to, after it looked again.

use crate::agenttask::{GitOp, paused_op};
use crate::pr::gh::{Past, State};
use crate::pr::hub::Service;
use crate::pr::source;
use crate::projectsetup::Teardown;
use crate::review::repo::{self, git, line};
use crate::taskfolder;
use crate::worktree::{self, Worktree};
use serde::Serialize;
use std::path::{Path, PathBuf};

impl Held {
    /// Files that are nowhere else.
    pub fn at_risk(&self) -> bool {
        !self.changed.is_empty() || !self.ignored.is_empty()
    }
}

/// What is in a checkout.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Held {
    /// Changed and new files nobody committed.
    pub changed: Vec<String>,
    /// Files Git ignores that are nowhere else: `.env`, `data/`.
    pub ignored: Vec<String>,
    /// Ignored too, but a build or an install makes them again.
    pub remade: Vec<String>,
    pub paused: Option<GitOp>,
    /// Submodules keep their own commits in here.
    pub modules: bool,
    /// The branch its work goes into, as Git names it.
    pub base: String,
    /// Commits the base doesn't have.
    pub ahead: usize,
    /// They are in the base in another form: squashed or rebased.
    pub landed: bool,
    /// Commits on no remote. None: the repository has no remote.
    pub unpushed: Option<usize>,
    /// Commits on no branch: they'd go with the checkout.
    pub loose: bool,
    /// Another checkout is in its folder.
    pub nested: bool,
    /// Its folder isn't there because its disk isn't.
    pub away: bool,
    /// The last sign of work, Unix seconds.
    pub touched: i64,
}

/// Folders that tools make again, by their names alone.
const REMADE: &[&str] = &[
    "node_modules",
    "bower_components",
    "DerivedData",
    "__pycache__",
    "venv",
    "zig-cache",
    "zig-out",
    ".angular",
    ".build",
    ".cache",
    ".dart_tool",
    ".expo",
    ".gradle",
    ".mypy_cache",
    ".next",
    ".nuxt",
    ".nyc_output",
    ".output",
    ".parcel-cache",
    ".pnpm-store",
    ".pytest_cache",
    ".ruff_cache",
    ".svelte-kit",
    ".terraform",
    ".tox",
    ".turbo",
    ".venv",
    ".vite",
    ".yarn",
    ".zig-cache",
];
/// Folders with names anything can have: a build's only beside the file
/// that says how to build. Else they may be data.
const BUILT: &[(&str, &[&str])] = &[
    ("target", &["Cargo.toml", "pom.xml", "build.sbt"]),
    ("dist", &["package.json", "pyproject.toml", "setup.py"]),
    (
        "build",
        &[
            "package.json",
            "pyproject.toml",
            "setup.py",
            "CMakeLists.txt",
            "Makefile",
            "meson.build",
            "build.gradle",
            "build.gradle.kts",
            "pubspec.yaml",
        ],
    ),
    (
        "out",
        &[
            "package.json",
            "CMakeLists.txt",
            "build.gradle",
            "build.gradle.kts",
        ],
    ),
    ("coverage", &["package.json"]),
    ("vendor", &["composer.json", "go.mod", "Gemfile"]),
    ("Pods", &["Podfile"]),
    ("_build", &["mix.exs", "dune-project", "conf.py"]),
];
const REMADE_FILES: &[&str] = &[".DS_Store", "Thumbs.db", ".eslintcache"];
const REMADE_ENDS: &[&str] = &[".pyc", ".pyo", ".class", ".o", ".tsbuildinfo"];

fn folder_is_remade(parent: &Path, name: &str) -> bool {
    let built = |(folder, by): &(&str, &[&str])| {
        *folder == name && by.iter().any(|f| parent.join(f).is_file())
    };
    REMADE.contains(&name) || BUILT.iter().any(built)
}

fn file_is_remade(name: &str) -> bool {
    REMADE_FILES.contains(&name) || REMADE_ENDS.iter().any(|e| name.ends_with(e))
}

/// `path` as Git writes it: a folder's ends with a slash.
fn is_remade(root: &Path, path: &str) -> bool {
    let (folders, file) = path.rsplit_once('/').unwrap_or(("", path));
    let mut at = root.to_path_buf();
    for name in folders.split('/') {
        if folder_is_remade(&at, name) {
            return true;
        }
        at.push(name);
    }
    file_is_remade(file)
}

/// Files compared with the main checkout's before one counts as different.
const COMPARED: usize = 2000;
const COMPARED_BYTES: u64 = 8 * 1024 * 1024;

/// Whether `here` holds something `there` doesn't: a file with another
/// text, or none there. A link is no content of its own.
fn only_here(here: &Path, there: &Path, left: &mut usize) -> bool {
    if *left == 0 {
        return true;
    }
    *left -= 1;
    let Ok(m) = std::fs::symlink_metadata(here) else {
        return true;
    };
    if m.is_symlink() {
        return false;
    }
    if !m.is_dir() {
        let same = std::fs::symlink_metadata(there).is_ok_and(|t| {
            t.is_file()
                && t.len() == m.len()
                && m.len() <= COMPARED_BYTES
                && std::fs::read(here).ok() == std::fs::read(there).ok()
        });
        return m.is_file() && !same;
    }
    let Ok(dir) = std::fs::read_dir(here) else {
        return true;
    };
    dir.flatten().any(|e| {
        let name = e.file_name();
        let known = name.to_string_lossy();
        let again = match e.file_type().is_ok_and(|t| t.is_dir()) {
            true => folder_is_remade(here, &known),
            false => file_is_remade(&known),
        };
        !again && only_here(&e.path(), &there.join(&name), left)
    })
}

/// Whether `path` is on a disk that isn't connected.
fn away(path: &Path) -> bool {
    // Where disks appear, and how many names below it one is.
    let places = [
        ("/Volumes", 1),
        ("/mnt", 1),
        ("/media", 2),
        ("/run/media", 2),
    ];
    places.iter().any(|(place, names)| {
        path.strip_prefix(place).is_ok_and(|rest| {
            let disk: PathBuf = rest.iter().take(*names).collect();
            !Path::new(place).join(disk).exists()
        })
    })
}

fn mtime(path: &Path) -> i64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).map_or(0, |m| m.mtime())
}

/// The branches work goes into: what origin calls its main branch, the one
/// of that name here (it may be merged there first), and what the main
/// checkout is on.
fn bases(repo: &Path, at: &Path, own: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = repo::base(at).into_iter().collect();
    let twin = out.first().and_then(|b| b.strip_prefix("origin/"));
    let there = worktree::current_branch(repo).ok().flatten();
    for b in twin.map(String::from).into_iter().chain(there) {
        if !out.contains(&b) && worktree::branch_exists(at, &b) {
            out.push(b);
        }
    }
    out.retain(|b| own != Some(b));
    out
}

/// Everything `head` changed is in `base`, whatever the commits there are
/// called: merging it would change nothing.
fn contains(at: &Path, base: &str, head: &str) -> bool {
    let tree = |r: &str| line(at, &["rev-parse", &format!("{r}^{{tree}}")]);
    let Some(from) = line(at, &["merge-base", base, head]) else {
        return false;
    };
    // Commits that took each other back leave nothing to look for.
    tree(&from) != tree(head)
        // Git before 2.38 can't do this: it stays unknown then.
        && line(at, &["merge-tree", "--write-tree", base, head])
            .is_some_and(|t| Some(t) == tree(base))
}

fn commits(repo: &Path, t: &Worktree, h: &mut Held) {
    let at = if t.gone { repo } else { &t.path };
    let count = |args: &[&str]| -> Option<usize> {
        let all: Vec<&str> = ["rev-list", "--count"]
            .iter()
            .chain(args)
            .copied()
            .collect();
        line(at, &all)?.parse().ok()
    };
    for b in bases(repo, at, t.branch.as_deref()) {
        let Some(n) = count(&[&format!("{b}..{}", t.head)]) else {
            continue;
        };
        let landed = n > 0 && contains(at, &b, &t.head);
        if h.base.is_empty() || n < h.ahead || landed {
            (h.base, h.ahead, h.landed) = (b, n, landed);
        }
        if n == 0 || landed {
            break;
        }
    }
    if line(at, &["remote"]).is_some() {
        h.unpushed = count(&[&t.head, "--not", "--remotes"]);
    }
    if t.branch.is_none() {
        let held = ["for-each-ref", "--count=1", "--format=x", "--contains"];
        h.loose = line(at, &[&held[..], &[&t.head]].concat()).is_none();
    }
    h.touched = line(at, &["show", "-s", "--format=%ct", &t.head])
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
}

/// Looks through a checkout of `repo` (the main one's folder).
pub fn read(repo: &Path, t: &Worktree) -> Result<Held, String> {
    let mut h = Held::default();
    commits(repo, t, &mut h);
    h.away = t.gone && away(&t.path);
    if t.gone {
        return Ok(h);
    }
    h.nested = worktree::list(repo)?
        .iter()
        .any(|o| o.path != t.path && o.path.starts_with(&t.path) && !o.gone);
    files(repo, t, &mut h)?;
    let dir = line(&t.path, &["rev-parse", "--absolute-git-dir"]).ok_or("Git doesn't know it")?;
    let dir = PathBuf::from(dir);
    h.paused = paused_op(&dir);
    h.modules = std::fs::read_dir(dir.join("modules")).is_ok_and(|mut d| d.next().is_some());
    let files = h.changed.iter().chain(&h.ignored).take(200);
    h.touched = files
        .map(|f| mtime(&t.path.join(f)))
        .chain([mtime(&dir.join("logs/HEAD")), h.touched])
        .max()
        .unwrap_or(0);
    Ok(h)
}

/// The files in it that no commit has.
pub fn files(repo: &Path, t: &Worktree, h: &mut Held) -> Result<(), String> {
    let args = [
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=normal",
        "--ignored=traditional",
    ];
    let out = git(&t.path, &args, None)?;
    let mut parts = out.split(|b| *b == 0).filter(|p| p.len() > 3);
    let mut left = COMPARED;
    while let Some(p) = parts.next() {
        let path = String::from_utf8_lossy(&p[3..]).into_owned();
        if p[..2].iter().any(|c| matches!(c, b'R' | b'C')) {
            // Its old name.
            parts.next();
        }
        if &p[..2] != b"!!" {
            h.changed.push(path);
        } else if is_remade(&t.path, &path) {
            h.remade.push(path);
        } else if only_here(&t.path.join(&path), &repo.join(&path), &mut left) {
            h.ignored.push(path);
        }
    }
    Ok(())
}

/// The programs that work in a checkout, each once.
pub fn programs(path: &Path) -> Vec<String> {
    called(working(path))
}

/// Their names, each once.
pub fn called(list: Vec<(libc::pid_t, String)>) -> Vec<String> {
    let mut out: Vec<String> = list.into_iter().map(|p| p.1).collect();
    out.sort();
    out.dedup();
    out
}

/// The processes that work in a checkout; a shell that only waits there is
/// none.
pub fn working(path: &Path) -> Vec<(libc::pid_t, String)> {
    const SHELLS: &[&str] = &["zsh", "bash", "sh", "fish", "nu", "elvish", "dash", "login"];
    let path = path.canonicalize().unwrap_or(path.into());
    let me = std::process::id() as libc::pid_t;
    // Who sits in the folder of a task works in all of its repositories.
    let top = taskfolder::around(&path).map_or(path.clone(), |(folder, _)| folder);
    crate::procs::inside(&path, &top)
        .into_iter()
        .filter(|(pid, name)| *pid != me && !SHELLS.contains(&name.trim_start_matches('-')))
        .map(|(pid, name)| match crate::agents::is_agent(&name) {
            true => (pid, crate::agents::display_name(&name)),
            false => (pid, name),
        })
        .collect()
}

/// The pull request a checkout is of, or that was made from it.
pub fn pull_of<'a>(repo: &Path, t: &Worktree, all: &'a [Past]) -> Option<&'a Past> {
    let branch = t.branch.as_deref()?;
    match source::pull_of(repo, branch) {
        Some(n) => all.iter().find(|p| p.number.to_string() == n),
        // The newest comes first.
        None => all.iter().find(|p| p.head == branch && !p.fork),
    }
}

/// Everything that is known about a checkout.
#[derive(Clone, Copy)]
pub struct Facts<'a> {
    pub tree: &'a Worktree,
    pub held: &'a Held,
    pub programs: &'a [String],
    pub pull: Option<&'a Past>,
    /// A pinned space shows it.
    pub pinned: bool,
    /// Whoever asks is in it.
    pub here: bool,
    pub now: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "fate", content = "why", rename_all = "lowercase")]
pub enum Fate {
    /// Its work is done, nothing is lost with it.
    Done(String),
    /// It can go, after a look at what it holds.
    Look(String),
    /// It can't go now.
    Stays(String),
}

/// Branches that aren't one piece of work.
const LASTING: &[&str] = &[
    "main",
    "master",
    "trunk",
    "develop",
    "dev",
    "staging",
    "production",
];
const DAY: i64 = 24 * 60 * 60;
/// Work somebody wrote `ring worktrees` keep on.
pub const KEPT: &str = "kept in Ringmaster";

pub fn many(n: usize, one: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {one}{s}")
}

/// "a, b and 3 more".
pub fn names(list: &[String], max: usize) -> String {
    match list.len() {
        0 => String::new(),
        n if n <= max.max(1) => list.join(", "),
        n => format!("{} and {} more", list[..max].join(", "), n - max),
    }
}

/// "pull request #12", "merge request !12".
pub fn request(p: &Past) -> String {
    format!("{} {}", p.service.request(), p.service.numbered(p.number))
}

/// Why nobody knows what became of the branches.
pub fn not_asked(on: Service, why: &str) -> String {
    format!("{} wasn't asked: {why}", on.name())
}

impl Facts<'_> {
    /// Why its commits are safe without its branch.
    pub fn finished(&self) -> Option<String> {
        let h = self.held;
        let base = h.base.trim_start_matches("origin/");
        // A pull request of a branch with this name may be an older one:
        // the commit tells.
        let merged = |p: &&Past| p.state == State::Merged && p.commit == self.tree.head;
        if let Some(p) = self.pull.filter(merged) {
            Some(format!("{} is merged", request(p)))
        } else if h.landed {
            Some(format!("merged into {base}"))
        } else if h.ahead == 0 && !base.is_empty() {
            Some(format!("{base} has every commit of it"))
        } else {
            None
        }
    }

    /// Commits that are nowhere but here. None: nobody can tell, the
    /// repository has no remote.
    pub fn unpushed(&self) -> Option<usize> {
        let there = self.pull.is_some_and(|p| p.commit == self.tree.head);
        if there { Some(0) } else { self.held.unpushed }
    }

    /// Files that are lost with it.
    pub fn at_risk(&self) -> bool {
        self.held.at_risk()
    }

    /// Its branch isn't needed any more either.
    pub fn branch_goes(&self) -> bool {
        let lasting = |b: &str| LASTING.contains(&b) || b.starts_with("release");
        self.tree.branch.as_deref().is_some_and(|b| !lasting(b)) && self.finished().is_some()
    }

    pub fn fate(&self) -> Fate {
        let (t, h) = (self.tree, self.held);
        if t.main {
            return Fate::Stays("the main checkout".into());
        }
        match t.locked.as_deref() {
            Some(KEPT) => return Fate::Stays("kept".into()),
            Some("") => return Fate::Stays("locked".into()),
            Some(why) => return Fate::Stays(format!("locked: {why}")),
            None => {}
        }
        if self.pinned {
            return Fate::Stays("kept: its space is pinned".into());
        }
        if self.here {
            return Fate::Stays("you are in it".into());
        }
        if let Some(first) = self.programs.first() {
            let more = self.programs.len() - 1;
            return Fate::Stays(match more {
                0 => format!("{first} runs in it"),
                n => format!("{first} and {n} more run in it"),
            });
        }
        let stays = [
            (h.away, "its disk isn't connected"),
            (h.nested, "another worktree is in it"),
            (h.modules, "submodules with their own commits"),
            (
                h.loose && h.paused.is_none(),
                "its commits are on no branch",
            ),
        ];
        if let Some((_, why)) = stays.iter().find(|s| s.0) {
            return Fate::Stays((*why).into());
        }
        if let Some(op) = h.paused.filter(|_| h.loose) {
            return Fate::Stays(format!("a {} is paused in it", op.name()));
        }
        if t.gone {
            return Fate::Done("its folder is gone".into());
        }
        let mut held = Vec::new();
        if let Some(op) = h.paused {
            held.push(format!("a {} is paused", op.name()));
        }
        if !h.changed.is_empty() {
            held.push(format!("{} not committed", many(h.changed.len(), "change")));
        }
        if !h.ignored.is_empty() {
            held.push(format!("{} only here", names(&h.ignored, 1)));
        }
        if !held.is_empty() {
            return Fate::Look(held.join(", "));
        }
        let days = (self.now - h.touched) / DAY;
        // Its own pull request, not one of an older branch with its name.
        let its = self
            .pull
            .filter(|p| p.state.is_open() || p.commit == t.head);
        if let Some(p) = its.filter(|p| p.state.is_open()) {
            return Fate::Look(format!("{} is open", request(p)));
        }
        if h.ahead == 0 && days < 2 && its.is_none() {
            return Fate::Look("nothing in it yet".into());
        }
        if let Some(why) = self.finished() {
            return Fate::Done(why);
        }
        if let Some(p) = its {
            return Fate::Done(format!("{} was closed", request(p)));
        }
        let commits = many(h.ahead, "commit");
        match self.unpushed() {
            Some(0) if days >= 30 => Fate::Done(format!("pushed, untouched for {days} days")),
            Some(0) => Fate::Look(format!("{commits}, pushed")),
            Some(n) if n < h.ahead => Fate::Look(format!("{commits}, {n} not pushed")),
            Some(_) => Fate::Look(format!("{commits}, not pushed")),
            None => Fate::Look(format!("{commits} of its own")),
        }
    }

    /// What happens when it goes, as part of the question.
    pub fn after(&self) -> Vec<String> {
        let h = self.held;
        let mut out = Vec::new();
        if self.at_risk() {
            let mut what = Vec::new();
            if !h.changed.is_empty() {
                what.push(many(h.changed.len(), "change"));
            }
            if !h.ignored.is_empty() {
                what.push(names(&h.ignored, 2));
            }
            out.push(format!(
                "its folder goes to the Trash with {}",
                what.join(", ")
            ));
        }
        if h.paused.is_some() {
            out.push("what is paused in it ends".into());
        }
        match (&self.tree.branch, self.finished()) {
            (None, _) => {}
            (Some(_), Some(why)) if self.branch_goes() => {
                out.push(format!("its branch goes too: {why}"));
            }
            (Some(_), None) if h.ahead > 0 => {
                out.push(format!(
                    "the branch stays with its {}",
                    many(h.ahead, "commit")
                ));
            }
            _ => out.push("the branch stays".into()),
        }
        out
    }
}

/// A checkout that was said yes to, as it was then.
#[derive(Clone, Debug, PartialEq)]
pub struct Doomed {
    pub repo: PathBuf,
    pub tree: Worktree,
    pub held: Held,
    pub pull: Option<Past>,
    pub with_branch: bool,
    /// The project's script that runs in it first.
    pub teardown: Option<Teardown>,
}

/// Runs its teardown script, if it has one. What that left behind is no
/// news to `remove`.
pub fn tear_down(d: &mut Doomed, path: Option<&str>) -> Result<(), String> {
    let Some(script) = d.teardown.take().filter(|_| !d.tree.gone) else {
        return Ok(());
    };
    let done = script.run(&d.repo, &d.tree.path, path);
    if let Ok(held) = read(&d.repo, &d.tree) {
        d.held = held;
    }
    done
}

/// What became of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Removed {
    /// Its folder is in the Trash.
    pub trashed: bool,
    /// The branch that went too, and the commit it was at.
    pub branch: Option<(String, String)>,
    /// Why the branch stayed though it was to go.
    pub stayed: Option<String>,
}

impl Removed {
    pub fn text(&self) -> String {
        let folder = if self.trashed {
            "in the Trash"
        } else {
            "removed"
        };
        format!("{folder}, {}", self.branch_text())
    }

    pub fn branch_text(&self) -> String {
        match (&self.branch, &self.stayed) {
            (Some((name, commit)), _) => {
                let short: String = commit.chars().take(9).collect();
                format!("its branch too: git branch {name} {short} brings it back")
            }
            (_, Some(why)) => format!("its branch stays: {why}"),
            _ => "its branch stays".into(),
        }
    }
}

/// Whether it can still go as it was agreed to: what is there now.
pub(super) fn still(d: &Doomed) -> Result<(Worktree, Held), String> {
    let changed = "It changed meanwhile: look again";
    let list = worktree::list(&d.repo)?;
    let t = list.into_iter().find(|w| w.path == d.tree.path);
    let t = t.ok_or("It is gone already")?;
    let held = read(&d.repo, &t)?;
    let now = Facts {
        tree: &t,
        held: &held,
        programs: &programs(&t.path),
        pull: d.pull.as_ref(),
        // Who asks for it looked at that.
        pinned: false,
        here: false,
        now: 0,
    };
    if let Fate::Stays(why) = now.fate() {
        return Err(format!("It stays: {why}"));
    }
    // What is gone since then is no loss: an editor closed its files.
    let known = |now: &[String], then: &[String]| now.iter().all(|f| then.contains(f));
    let same = t == d.tree
        && known(&held.changed, &d.held.changed)
        && known(&held.ignored, &d.held.ignored)
        && (held.paused.is_none() || held.paused == d.held.paused);
    if !same || d.with_branch && !now.branch_goes() {
        return Err(changed.into());
    }
    Ok((t, held))
}

/// Runs its teardown and removes it, unless something in it changed since.
/// When the script fails, it stays.
pub fn finish(mut d: Doomed, trash: fn(&Path) -> Result<(), String>) -> Result<Removed, String> {
    if d.teardown.is_some() {
        still(&d)?;
        tear_down(&mut d, None)?;
    }
    remove(&d, trash)
}

/// Removes it, unless something in it changed since. With files that are
/// nowhere else its folder goes to the Trash, not away.
pub fn remove(d: &Doomed, trash: fn(&Path) -> Result<(), String>) -> Result<Removed, String> {
    let (t, held) = still(d)?;
    let trashed = held.at_risk();
    if trashed {
        trash(&t.path)?;
    }
    let removed = take_out(d, &t, &held, trashed)?;
    taskfolder::tidy(&t.path);
    Ok(removed)
}

/// Tells Git that it is gone, with its folder unless that is in the Trash.
pub(super) fn take_out(
    d: &Doomed,
    t: &Worktree,
    held: &Held,
    trashed: bool,
) -> Result<Removed, String> {
    // Where nothing was to be lost Git looks once more itself.
    worktree::remove(&d.repo, &t.path, trashed || held.paused.is_some())?;
    let mut out = Removed {
        trashed,
        ..Removed::default()
    };
    if let Some(branch) = t.branch.as_deref().filter(|_| d.with_branch) {
        let at = line(&d.repo, &["rev-parse", &format!("refs/heads/{branch}")]);
        let gone = match at.as_ref() == Some(&t.head) {
            true => worktree::delete_branch(&d.repo, branch, true),
            false => Err("it moved".into()),
        };
        match gone {
            Ok(()) => out.branch = Some((branch.into(), t.head.clone())),
            Err(e) => out.stayed = Some(e),
        }
    }
    Ok(out)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::review::repo::tests::{Temp, commit, repo, write};

    pub fn run(at: &Path, args: &[&str]) {
        git(at, args, None).unwrap_or_else(|e| panic!("git {args:?}: {e}"));
    }

    /// A repository on main and a checkout of the new branch `name`.
    pub fn with_tree(name: &str) -> (Temp, Worktree) {
        let t = repo(name);
        write(&t, "a.txt", "1\n2\n3\n");
        write(&t, ".gitignore", ".env*\ntarget/\ndata/\nlinked\n");
        commit(&t);
        let w = tree(&t, name);
        (t, w)
    }

    pub fn tree(t: &Temp, name: &str) -> Worktree {
        let at = t.0.join("trees").join(name);
        run(
            &t.0,
            &["worktree", "add", "-q", "-b", name, &at.to_string_lossy()],
        );
        again(t, &at)
    }

    pub fn again(t: &Temp, at: &Path) -> Worktree {
        let l = worktree::list(&t.0).unwrap();
        l.into_iter().find(|w| w.path == at).unwrap()
    }

    /// Commits everything there is in the checkout.
    fn save(t: &Temp, w: &mut Worktree) {
        run(&w.path, &["add", "-A"]);
        run(&w.path, &["commit", "-q", "-m", "work"]);
        *w = again(t, &w.path);
    }

    #[test]
    fn tells_what_is_only_in_a_checkout() {
        let (t, mut w) = with_tree("look-files");
        std::fs::write(w.path.join("Cargo.toml"), "").unwrap();
        save(&t, &mut w);
        let at = |p: &str| w.path.join(p);
        assert_eq!(read(&t.0, &w).unwrap().changed, [""; 0]);
        std::fs::write(at("a.txt"), "1\ntwo\n3\n").unwrap();
        std::fs::write(at("new ü.txt"), "x").unwrap();
        run(&w.path, &["mv", ".gitignore", ".gitignore2"]);
        run(&w.path, &["mv", ".gitignore2", ".gitignore"]);
        // The same file as in the main checkout is no loss.
        std::fs::write(t.0.join(".env"), "KEY=1").unwrap();
        std::fs::write(at(".env"), "KEY=1").unwrap();
        std::fs::write(at(".env.local"), "KEY=2").unwrap();
        for (dir, file) in [("target/debug", "ring"), ("data", "set.csv")] {
            std::fs::create_dir_all(at(dir)).unwrap();
            std::fs::write(at(dir).join(file), "x").unwrap();
        }
        std::os::unix::fs::symlink(&t.0, at("linked")).unwrap();
        let h = read(&t.0, &w).unwrap();
        assert_eq!(h.changed, ["a.txt", "new ü.txt"]);
        assert_eq!(h.ignored, [".env.local", "data/"]);
        assert_eq!(h.remade, ["target/"]);
        // Another key there, and the same data here and there.
        std::fs::write(at(".env"), "KEY=3").unwrap();
        std::fs::create_dir_all(t.0.join("data")).unwrap();
        std::fs::write(t.0.join("data/set.csv"), "x").unwrap();
        let h = read(&t.0, &w).unwrap();
        assert_eq!(h.ignored, [".env", ".env.local"]);
        assert!(h.touched > 0 && h.paused.is_none() && !h.modules);
    }

    #[test]
    fn a_folder_named_like_a_build_may_be_data() {
        let (t, w) = with_tree("look-data");
        let put = |p: &str| {
            let p = w.path.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        };
        write(&t, ".git/info/exclude", "out/\ndist/\nnode_modules/\n");
        // Results of a run, and the ones of a build beside its manifest.
        put("out/model.bin");
        put("web/dist/app.js");
        put("web/package.json");
        put("lib/node_modules/x/index.js");
        put("target/labels.csv");
        let h = read(&t.0, &w).unwrap();
        // Git names `lib/`, where there is nothing else.
        assert_eq!(h.ignored, ["out/", "target/"]);
        assert_eq!(h.remade, ["web/dist/"]);
        put("Cargo.toml");
        let h = read(&t.0, &w).unwrap();
        assert_eq!(h.ignored, ["out/"]);
        assert_eq!(h.remade, ["target/", "web/dist/"]);
    }

    #[test]
    fn compares_with_the_branch_of_the_main_checkout_when_there_is_no_main() {
        let (t, _) = with_tree("look-trunk");
        run(&t.0, &["branch", "-m", "main", "trunk"]);
        let mut w = tree(&t, "piece");
        std::fs::write(w.path.join("b.txt"), "b\n").unwrap();
        save(&t, &mut w);
        let h = read(&t.0, &w).unwrap();
        assert_eq!((h.base.as_str(), h.ahead), ("trunk", 1));
        run(&t.0, &["merge", "-q", "piece"]);
        let h = read(&t.0, &w).unwrap();
        assert_eq!((h.base.as_str(), h.ahead), ("trunk", 0));
    }

    #[test]
    fn a_checkout_in_a_checkout_keeps_it() {
        let (t, w) = with_tree("look-nest");
        let inner = w.path.join("inner");
        run(
            &t.0,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "inner",
                &inner.to_string_lossy(),
            ],
        );
        let h = read(&t.0, &w).unwrap();
        assert!(h.nested);
        assert_eq!(
            fate(&w, &h),
            Fate::Stays("another worktree is in it".into())
        );
        assert!(!read(&t.0, &again(&t, &inner)).unwrap().nested);
        let d = Doomed {
            held: Held { nested: false, ..h },
            ..doomed(&t, &w)
        };
        assert!(remove(&d, no_trash).is_err());
        assert!(inner.join("a.txt").exists());
    }

    #[test]
    fn a_disk_that_is_not_connected_is_not_a_deleted_folder() {
        let (t, w) = with_tree("look-disk");
        assert!(away(Path::new("/Volumes/ring-no-such-disk/w/fold")));
        assert!(away(Path::new("/media/me/ring-no-such-disk/fold")));
        assert!(!away(Path::new("/ring-no-such-folder/fold")));
        assert!(!away(&std::env::temp_dir().join("ring-gone")));
        let w = Worktree {
            path: "/Volumes/ring-no-such-disk/fold".into(),
            gone: true,
            ..w
        };
        let stays = Fate::Stays("its disk isn't connected".into());
        assert_eq!(fate(&w, &read(&t.0, &w).unwrap()), stays);
    }

    #[test]
    fn knows_when_work_has_landed() {
        let (t, _) = with_tree("look-landed");
        let state = |w: &Worktree| {
            let h = read(&t.0, w).unwrap();
            (h.ahead, h.landed)
        };
        let mut squashed = tree(&t, "squashed");
        for (f, text) in [("b.txt", "b\n"), ("c.txt", "c\n")] {
            std::fs::write(squashed.path.join(f), text).unwrap();
            save(&t, &mut squashed);
        }
        let mut undone = tree(&t, "undone");
        std::fs::write(undone.path.join("d.txt"), "d\n").unwrap();
        save(&t, &mut undone);
        run(&undone.path, &["revert", "--no-edit", "HEAD"]);
        undone = again(&t, &undone.path);
        assert_eq!(state(&squashed), (2, false));
        run(&t.0, &["merge", "-q", "--squash", "squashed"]);
        run(&t.0, &["commit", "-q", "-m", "one"]);
        write(&t, "later.txt", "x\n");
        run(&t.0, &["add", "later.txt"]);
        run(&t.0, &["commit", "-q", "-m", "two"]);
        assert_eq!(state(&squashed), (2, true));
        // What was tried and taken back is nowhere else.
        assert_eq!(state(&undone), (2, false));
        run(&t.0, &["revert", "--no-edit", "HEAD~1"]);
        assert_eq!(state(&squashed), (2, false));
        run(&t.0, &["merge", "-q", "--no-edit", "undone"]);
        assert_eq!(state(&undone), (0, false));
    }

    #[test]
    fn commits_on_no_branch_are_seen() {
        let (t, w) = with_tree("look-loose");
        run(&w.path, &["checkout", "-q", "--detach"]);
        let mut w = again(&t, &w.path);
        assert!(!read(&t.0, &w).unwrap().loose);
        std::fs::write(w.path.join("b.txt"), "b\n").unwrap();
        save(&t, &mut w);
        let h = read(&t.0, &w).unwrap();
        assert!(h.loose && h.unpushed.is_none());
        assert_eq!(
            fate(&w, &h),
            Fate::Stays("its commits are on no branch".into())
        );
    }

    fn fate(tree: &Worktree, held: &Held) -> Fate {
        facts(tree, held).fate()
    }

    pub fn facts<'a>(tree: &'a Worktree, held: &'a Held) -> Facts<'a> {
        Facts {
            tree,
            held,
            programs: &[],
            pull: None,
            pinned: false,
            here: false,
            now: held.touched + 5 * DAY,
        }
    }

    #[test]
    fn says_what_can_go_and_what_happens_then() {
        let w = Worktree {
            path: "/w/fold".into(),
            branch: Some("fold".into()),
            head: "abc".into(),
            ..Worktree::default()
        };
        let h = Held {
            base: "origin/main".into(),
            ahead: 2,
            unpushed: Some(1),
            ..Held::default()
        };
        let f = facts(&w, &h);
        let look = |s: &str| Fate::Look(s.into());
        let done = |s: &str| Fate::Done(s.into());
        let stays = |s: &str| Fate::Stays(s.into());
        assert_eq!(f.fate(), look("2 commits, 1 not pushed"));
        assert_eq!(f.after(), ["the branch stays with its 2 commits"]);
        let landed = Held {
            landed: true,
            ..h.clone()
        };
        let l = facts(&w, &landed);
        assert_eq!(l.fate(), done("merged into main"));
        assert_eq!(l.after(), ["its branch goes too: merged into main"]);
        // GitHub knows of merges that weren't fetched, commit by commit.
        let mut pull = Past {
            service: Default::default(),
            number: 12,
            state: State::Merged,
            head: "fold".into(),
            commit: "abc".into(),
            fork: false,
        };
        let with = |p: &Past, h: &Held| {
            let f = Facts {
                pull: Some(p),
                ..facts(&w, h)
            };
            (f.fate(), f.branch_goes())
        };
        assert_eq!(with(&pull, &h), (done("pull request #12 is merged"), true));
        pull.commit = "older".into();
        assert_eq!(with(&pull, &h), (look("2 commits, 1 not pushed"), false));
        // An old one of that name says nothing about a branch made today.
        let new = Held {
            base: "main".into(),
            touched: 4 * DAY,
            ..Held::default()
        };
        let f = Facts {
            pull: Some(&pull),
            now: 5 * DAY,
            ..facts(&w, &new)
        };
        assert_eq!(f.fate(), look("nothing in it yet"));
        pull.state = State::Open;
        assert_eq!(with(&pull, &landed).0, look("pull request #12 is open"));
        (pull.state, pull.commit) = (State::Closed, "abc".into());
        assert_eq!(
            with(&pull, &h),
            (done("pull request #12 was closed"), false)
        );
        // A fork's branch: no remote here has its commits, GitHub does.
        pull.state = State::Open;
        let f = Facts {
            pull: Some(&pull),
            ..facts(&w, &h)
        };
        assert_eq!(f.unpushed(), Some(0));
        pull.commit = "older".into();
        let f = Facts {
            pull: Some(&pull),
            ..facts(&w, &h)
        };
        assert_eq!(f.unpushed(), Some(1));
        // Files come before everything else.
        let files = Held {
            changed: vec!["a".into()],
            ignored: [".env", "data/", "x"].map(String::from).to_vec(),
            ..landed.clone()
        };
        let f = facts(&w, &files);
        assert_eq!(
            f.fate(),
            look("1 change not committed, .env and 2 more only here")
        );
        assert_eq!(
            f.after().join("; "),
            "its folder goes to the Trash with 1 change, .env, data/ and 1 more; \
             its branch goes too: merged into main"
        );
        // Nothing in it: new today, or left behind.
        let empty = Held {
            base: "main".into(),
            ..Held::default()
        };
        assert_eq!(
            facts(&w, &empty).fate(),
            done("main has every commit of it")
        );
        let new = Facts {
            now: DAY,
            ..facts(&w, &empty)
        };
        assert_eq!(new.fate(), look("nothing in it yet"));
        // What must not go.
        let busy = ["Claude Code".to_string(), "node".to_string()];
        let f = Facts {
            programs: &busy,
            ..facts(&w, &landed)
        };
        assert_eq!(f.fate(), stays("Claude Code and 1 more run in it"));
        let f = Facts {
            here: true,
            ..facts(&w, &landed)
        };
        assert_eq!(f.fate(), stays("you are in it"));
        let f = Facts {
            pinned: true,
            ..facts(&w, &landed)
        };
        assert_eq!(f.fate(), stays("kept: its space is pinned"));
        for (why, says) in [(KEPT, "kept"), ("", "locked"), ("usb", "locked: usb")] {
            let w = Worktree {
                locked: Some(why.into()),
                ..w.clone()
            };
            assert_eq!(fate(&w, &landed), stays(says));
        }
        // A branch many things go into is no piece of work.
        let w = Worktree {
            branch: Some("develop".into()),
            ..w.clone()
        };
        assert_eq!(facts(&w, &landed).after(), ["the branch stays"]);
    }

    fn doomed(t: &Temp, w: &Worktree) -> Doomed {
        let held = read(&t.0, w).unwrap();
        let with_branch = facts(w, &held).branch_goes();
        Doomed {
            repo: t.0.clone(),
            tree: w.clone(),
            held,
            pull: None,
            with_branch,
            teardown: None,
        }
    }

    #[test]
    fn a_teardown_runs_first_and_can_say_no() {
        let (t, w) = with_tree("teardown");
        let script = |command: &str| {
            Some(Teardown {
                command: command.into(),
                env: Default::default(),
            })
        };
        let with = |command: &str| Doomed {
            teardown: script(command),
            ..doomed(&t, &w)
        };
        let e = finish(with("echo no database; exit 1"), no_trash).unwrap_err();
        assert!(e.contains("no database") && w.path.is_dir(), "{e}");
        // Something new in it: the script isn't even started.
        let d = with("touch ../ran");
        std::fs::write(w.path.join("mine.txt"), "1\n").unwrap();
        assert!(finish(d, no_trash).is_err() && !w.path.with_file_name("ran").exists());
        std::fs::remove_file(w.path.join("mine.txt")).unwrap();
        // A folder that is gone has nothing to run in.
        let mut d = with("exit 1");
        d.tree.gone = true;
        assert_eq!(tear_down(&mut d, None), Ok(()));
        // What the script leaves behind doesn't stop it, and isn't lost.
        let r = finish(with("echo dump > dump.sql"), to_trash).unwrap();
        assert!(r.trashed && !w.path.exists());
        assert!(w.path.with_extension("trash").join("dump.sql").is_file());
    }

    fn to_trash(p: &Path) -> Result<(), String> {
        std::fs::rename(p, p.with_extension("trash")).map_err(|e| e.to_string())
    }

    fn no_trash(_: &Path) -> Result<(), String> {
        Err("no Trash here".into())
    }

    #[test]
    fn removes_what_was_seen_and_nothing_else() {
        let (t, w) = with_tree("look-remove");
        let d = doomed(&t, &w);
        // Something new since the look: it stays.
        std::fs::write(w.path.join("new.txt"), "x").unwrap();
        let e = "It changed meanwhile: look again".to_string();
        assert_eq!(remove(&d, no_trash), Err(e.clone()));
        std::fs::remove_file(w.path.join("new.txt")).unwrap();
        std::fs::write(w.path.join(".env"), "x").unwrap();
        assert_eq!(remove(&d, no_trash), Err(e.clone()));
        // With a yes to that too it goes to the Trash, or not at all.
        let d = doomed(&t, &w);
        assert_eq!(remove(&d, no_trash), Err("no Trash here".into()));
        assert!(w.path.join(".env").exists());
        let r = remove(&d, to_trash).unwrap();
        let name = "look-remove".to_string();
        assert_eq!(
            (r.trashed, &r.branch),
            (true, &Some((name, w.head.clone())))
        );
        let back = format!("git branch look-remove {} brings it back", &w.head[..9]);
        assert_eq!(r.text(), format!("in the Trash, its branch too: {back}"));
        assert!(w.path.with_extension("trash").join(".env").exists());
        assert!(!worktree::branch_exists(&t.0, "look-remove"));
        assert_eq!(worktree::list(&t.0).unwrap().len(), 1);
        assert_eq!(remove(&d, no_trash), Err("It is gone already".into()));
        // An editor's file that is gone with the editor is no change.
        let w = tree(&t, "swap");
        std::fs::write(w.path.join(".a.swp"), "x").unwrap();
        let d = doomed(&t, &w);
        std::fs::remove_file(w.path.join(".a.swp")).unwrap();
        assert!(!remove(&d, no_trash).unwrap().trashed);
        // Work that is nowhere else keeps its branch.
        let mut w = tree(&t, "work");
        std::fs::write(w.path.join("b.txt"), "b\n").unwrap();
        save(&t, &mut w);
        let d = doomed(&t, &w);
        assert!(!d.with_branch);
        let r = remove(&d, no_trash).unwrap();
        assert_eq!(r.text(), "removed, its branch stays");
        assert!(!w.path.exists() && worktree::branch_exists(&t.0, "work"));
        // Its folder was deleted by hand.
        let w = tree(&t, "byhand");
        std::fs::remove_dir_all(&w.path).unwrap();
        let w = again(&t, &w.path);
        assert!(w.gone);
        let d = doomed(&t, &w);
        assert_eq!(fate(&w, &d.held), Fate::Done("its folder is gone".into()));
        remove(&d, no_trash).unwrap();
        assert_eq!(worktree::list(&t.0).unwrap().len(), 1);
    }

    #[test]
    fn who_works_in_it_keeps_it() {
        let (t, w) = with_tree("look-busy");
        let d = doomed(&t, &w);
        assert_eq!(programs(&w.path), [""; 0]);
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(&w.path)
            .spawn()
            .unwrap();
        let (who, r) = (programs(&w.path), remove(&d, no_trash));
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(who, ["sleep"]);
        assert_eq!(r, Err("It stays: sleep runs in it".into()));
        assert!(w.path.exists());
    }
}
