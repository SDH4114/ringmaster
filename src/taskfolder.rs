//! A task over several repositories: a folder with a worktree of each, all
//! on one branch, and links to what else lies in the folder they are from.
//! An agent that works there sees them side by side, as in the original.

use crate::worktree;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The file that says a folder is one, and where it is from.
pub const MARK: &str = ".ring-task.toml";
/// Repositories looked at together, at most.
pub const MOST: usize = 12;
/// Entries looked through for repositories, and in a folder to link.
const LOOK: usize = 5000;
/// How far down a repository may be: `apps/mobile/ios`.
const DEEP: usize = 3;
/// Folders that are made again by a tool, never linked.
const MADE: [&str; 5] = ["node_modules", "target", "build", "dist", "__pycache__"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Task {
    /// The folder with the original repositories.
    pub from: PathBuf,
    /// Those that take part.
    #[serde(default)]
    pub repos: Vec<PathBuf>,
}

/// What `dir` says about itself, if it is the folder of a task.
pub fn read(dir: &Path) -> Option<Task> {
    let task: Task = toml::from_str(&std::fs::read_to_string(dir.join(MARK)).ok()?).ok()?;
    // The originals are never taken for a task of themselves.
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    (real(dir) != real(&task.from)).then_some(task)
}

/// The task's folder that `path` is in.
pub fn around(path: &Path) -> Option<(PathBuf, Task)> {
    path.ancestors()
        .find_map(|d| Some((d.to_path_buf(), read(d)?)))
}

/// The repositories in a folder that is in none itself, from there. None
/// for the home folder and those above it: nobody means all of that.
pub fn repos(dir: &Path) -> Vec<PathBuf> {
    let home = dirs::home_dir().is_some_and(|h| h.starts_with(dir));
    if home || read(dir).is_none() && worktree::toplevel(dir).is_ok() {
        return Vec::new();
    }
    let all = crate::projects::nested_within(dir, LOOK, DEEP).unwrap_or_default();
    let from_here = |p: &PathBuf| p.strip_prefix(dir).map(PathBuf::from).ok();
    all.0.iter().filter_map(from_here).collect()
}

pub struct New<'a> {
    pub from: &'a Path,
    pub branch: &'a str,
    /// `worktree_dir`.
    pub root: &'a Path,
    /// What every repository starts from. None: what `starts` says about
    /// it (by its place in the folder), else what it has checked out.
    pub start: Option<&'a str>,
    pub starts: &'a BTreeMap<String, String>,
    pub repos: &'a [PathBuf],
    /// Comes into the folder in another way (ringmaster.toml).
    pub skip: &'a [String],
}

/// Makes the folder. When one repository can't take part, nothing stays.
pub fn make(n: &New) -> Result<PathBuf, String> {
    let from = n.from.canonicalize().map_err(|e| e.to_string())?;
    let (branch, name) = (n.branch.trim(), from.file_name());
    let name = name.ok_or("This folder has no name")?;
    if n.repos.is_empty() {
        return Err("Pick a repository".into());
    }
    let path = n.root.join(name).join(worktree::slug(branch));
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    let mut made: Vec<(PathBuf, PathBuf, bool)> = Vec::new();
    let result = (|| {
        for repo in n.repos {
            let (dir, at) = (from.join(repo), path.join(repo));
            let there = worktree::branch_exists(&dir, branch);
            let own = n.starts.get(&*repo.to_string_lossy()).map(String::as_str);
            let start = n.start.or(own.filter(|_| !there));
            let called = |e: String| format!("{}: {e}", repo.display());
            if let Some(up) = at.parent() {
                std::fs::create_dir_all(up).map_err(|e| e.to_string())?;
            }
            worktree::add_at(&dir, branch, &at, start).map_err(called)?;
            made.push((dir, at, there));
        }
        let task = Task {
            from: from.clone(),
            repos: n.repos.to_vec(),
        };
        let text = toml::to_string(&task).map_err(|e| e.to_string())?;
        std::fs::write(path.join(MARK), text).map_err(|e| e.to_string())
    })();
    if let Err(e) = result {
        // Made a moment ago, nothing is in them.
        for (dir, at, there) in made.iter().rev() {
            let _ = worktree::remove(dir, at, true);
            if !there {
                let _ = worktree::delete_branch(dir, branch, true);
            }
        }
        let _ = std::fs::remove_file(path.join(MARK));
        remove_empty(&path);
        return Err(e);
    }
    let skip: Vec<PathBuf> = n.skip.iter().map(PathBuf::from).collect();
    link(&from, &path, &skip);
    Ok(path)
}

/// Links to the files beside the repositories. Folders are made anew with
/// links in them, so that what is deleted or added in the task stays there.
/// It's a convenience: what can't be linked is left out.
fn link(from: &Path, to: &Path, skip: &[PathBuf]) {
    let all = crate::projects::nested_within(from, LOOK, DEEP).unwrap_or_default();
    let repos: Vec<&Path> = all
        .0
        .iter()
        .filter_map(|p| p.strip_prefix(from).ok())
        .collect();
    let mut pending = vec![PathBuf::new()];
    while let Some(dir) = pending.pop() {
        for (name, kind) in entries(&from.join(&dir)) {
            let rel = dir.join(&name);
            let own = name == MARK || name == ".DS_Store" || name == "ringmaster.toml";
            if own
                || skip
                    .iter()
                    .any(|s| s.starts_with(&rel) || rel.starts_with(s))
            {
                continue;
            }
            let mut files = Vec::new();
            if kind.is_file() {
                files.push(rel);
            } else if !kind.is_dir() || repos.contains(&rel.as_path()) {
                continue;
            } else if repos.iter().any(|r| r.starts_with(&rel)) {
                pending.push(rel);
                continue;
            } else if !to.starts_with(from.join(&rel)) {
                files = files_in(from, &rel);
            }
            for f in files {
                let at = to.join(&f);
                let up = at.parent().map(std::fs::create_dir_all);
                if up.is_some_and(|r| r.is_ok()) {
                    let _ = std::os::unix::fs::symlink(from.join(&f), at);
                }
            }
        }
    }
}

fn entries(dir: &Path) -> Vec<(std::ffi::OsString, std::fs::FileType)> {
    let read = std::fs::read_dir(dir).into_iter().flatten().flatten();
    read.filter_map(|e| Some((e.file_name(), e.file_type().ok()?)))
        .collect()
}

/// The files in an ordinary folder. None of them if it is a big one, a
/// repository, or another task.
fn files_in(from: &Path, folder: &Path) -> Vec<PathBuf> {
    let (mut files, mut seen) = (Vec::new(), 0);
    let mut pending = vec![folder.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let made = dir
            .file_name()
            .is_some_and(|n| MADE.iter().any(|m| n == *m));
        let all = entries(&from.join(&dir));
        seen += all.len() + 1;
        if seen > LOOK {
            return Vec::new();
        }
        if made || all.iter().any(|(n, _)| n == ".git" || n == MARK) {
            continue;
        }
        for (name, kind) in all {
            if kind.is_dir() {
                pending.push(dir.join(name));
            } else if kind.is_file() && name != ".DS_Store" {
                files.push(dir.join(name));
            }
        }
    }
    files
}

/// What in the task's folder is only there: neither in one of its
/// repositories, nor a link to an original, nor the same as one.
pub fn own_files(dir: &Path, task: &Task) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(at) = pending.pop() {
        for (name, kind) in entries(&dir.join(&at)) {
            let rel = at.join(&name);
            let (here, there) = (dir.join(&rel), task.from.join(&rel));
            let link = std::fs::read_link(&here).is_ok_and(|t| t.starts_with(&task.from));
            if link || name == MARK && at.as_os_str().is_empty() || name == ".DS_Store" {
                continue;
            }
            if kind.is_dir() {
                if here.join(".git").symlink_metadata().is_err() {
                    pending.push(rel);
                }
                continue;
            }
            if !kind.is_file() || !same(&here, &there) {
                out.push(rel);
            }
        }
    }
    out.sort();
    out
}

/// Takes the folder of a task away once the last of its worktrees is gone
/// (`tree` was one). It stays when something is only there.
pub fn tidy(tree: &Path) {
    let Some((dir, task)) = around(tree) else {
        return;
    };
    let left = crate::projects::nested_within(&dir, LOOK, DEEP);
    if left.is_ok_and(|(r, all)| r.is_empty() && all) && own_files(&dir, &task).is_empty() {
        clear(&dir, &task.from);
    }
}

/// Another file with the same content.
fn same(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let is = |p: &Path| p.metadata().map(|m| (m.dev(), m.ino(), m.len())).ok();
    let (Some(x), Some(y)) = (is(a), is(b)) else {
        return false;
    };
    (x.0, x.1) != (y.0, y.1)
        && x.2 == y.2
        && std::fs::read(a).is_ok_and(|a| std::fs::read(b).is_ok_and(|b| a == b))
}

/// Removes the links to `from` and the copies of its files one by one, and
/// the folders this leaves empty: what appears meanwhile stays.
fn clear(dir: &Path, from: &Path) {
    for (name, kind) in entries(dir) {
        let here = dir.join(&name);
        if kind.is_dir() {
            clear(&here, &from.join(&name));
            continue;
        }
        let ours = kind.is_symlink() || name == MARK || name == ".DS_Store";
        if ours || same(&here, &from.join(&name)) {
            let _ = std::fs::remove_file(&here);
        }
    }
    let _ = std::fs::remove_dir(dir);
}

/// The empty folders in it, and itself when nothing else is left.
fn remove_empty(dir: &Path) {
    for (name, kind) in entries(dir) {
        if kind.is_dir() {
            remove_empty(&dir.join(name));
        }
    }
    let _ = std::fs::remove_dir(dir);
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::review::repo::tests::Temp;

    pub fn git(dir: &Path, args: &[&str]) -> String {
        let me = ["-c", "user.name=t", "-c", "user.email=t@t"];
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(me)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    pub fn put(dir: &Path, path: &str, text: &str) {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    /// `acme` with the repositories api, packages/web and tools, and files
    /// beside them.
    pub fn acme(name: &str) -> (Temp, PathBuf) {
        let t = std::env::temp_dir().join(format!("ring-task-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let a = t.join("acme");
        for repo in ["api", "packages/web", "tools"] {
            put(&a, &format!("{repo}/src/main.rs"), "fn main() {}\n");
            let dir = a.join(repo);
            git(&dir, &["init", "-q", "-b", "main"]);
            git(&dir, &["add", "-A"]);
            git(&dir, &["commit", "-qm", "one"]);
        }
        for (f, text) in [
            ("AGENTS.md", "rules"),
            (".env", "A=1"),
            ("docs/plan/a.md", "plan"),
            ("packages/README.md", "all of them"),
            ("node_modules/x/index.js", "x"),
            ("web/node_modules/y.js", "y"),
        ] {
            put(&a, f, text);
        }
        let t = Temp(t.canonicalize().unwrap());
        let a = t.0.join("acme");
        (t, a)
    }

    pub fn new<'a>(from: &'a Path, root: &'a Path, repos: &'a [PathBuf]) -> New<'a> {
        static NONE: BTreeMap<String, String> = BTreeMap::new();
        New {
            from,
            branch: "feat/x",
            root,
            start: None,
            starts: &NONE,
            repos,
            skip: &[],
        }
    }

    #[test]
    fn a_folder_with_a_worktree_of_each_and_links() {
        let (t, a) = acme("make");
        let root = t.0.join("trees");
        assert_eq!(
            repos(&a),
            ["api", "packages/web", "tools"].map(PathBuf::from)
        );
        assert!(repos(&a.join("api")).is_empty(), "one itself");
        let two = ["api", "packages/web"].map(PathBuf::from);
        let skip = [".env".to_string()];
        let p = make(&New {
            skip: &skip,
            ..new(&a, &root, &two)
        })
        .unwrap();
        assert_eq!(p, root.join("acme/feat-x"));
        assert_eq!(repos(&p), two);
        for r in &two {
            let branch = worktree::current_branch(&p.join(r)).unwrap();
            assert_eq!(branch.as_deref(), Some("feat/x"));
            assert!(p.join(r).join("src/main.rs").is_file());
        }
        assert!(!worktree::branch_exists(&a.join("tools"), "feat/x"));
        let link = |f: &str| std::fs::read_link(p.join(f)).ok();
        for f in ["AGENTS.md", "docs/plan/a.md", "packages/README.md"] {
            assert_eq!(link(f), Some(a.join(f)));
        }
        assert!(p.join("docs/plan").symlink_metadata().unwrap().is_dir());
        for f in [".env", "tools", "node_modules", "web"] {
            assert!(p.join(f).symlink_metadata().is_err(), "{f}");
        }
        // A file deleted there stays in the original.
        std::fs::remove_file(p.join("docs/plan/a.md")).unwrap();
        assert!(a.join("docs/plan/a.md").is_file());

        let task = read(&p).unwrap();
        assert_eq!(task.from, a);
        assert_eq!(around(&p.join("api/src")).unwrap().0, p);
        assert!(own_files(&p, &task).is_empty());
        put(&p, ".env", "A=1");
        assert!(own_files(&p, &task).is_empty(), "a copy of the original");
        put(&p, "docs/notes.md", "mine");
        put(&p, ".env", "A=2");
        assert_eq!(
            own_files(&p, &task),
            [".env", "docs/notes.md"].map(PathBuf::from)
        );

        // The folder goes with the last worktree, not with what is its own.
        worktree::remove(&a.join("api"), &p.join("api"), false).unwrap();
        tidy(&p.join("api"));
        assert!(p.is_dir(), "the other one is there");
        let web = p.join("packages/web");
        worktree::remove(&a.join("packages/web"), &web, false).unwrap();
        tidy(&web);
        assert!(p.join("docs/notes.md").is_file());
        std::fs::remove_file(p.join("docs/notes.md")).unwrap();
        put(&p, ".env", "A=1");
        tidy(&web);
        assert!(!p.exists());
        for f in ["AGENTS.md", ".env", "packages/README.md"] {
            assert!(a.join(f).is_file());
        }
        // The originals with a mark of their own are no task.
        put(&a, MARK, &format!("from = {:?}\n", a.display().to_string()));
        assert_eq!(read(&a), None);
        tidy(&a.join("api"));
        assert!(a.join("AGENTS.md").is_file());
    }

    #[test]
    fn nothing_stays_when_one_of_them_fails() {
        let (t, a) = acme("undo");
        let root = t.0.join("trees");
        let two = ["api", "tools"].map(PathBuf::from);
        // Checked out already, Git gives it to no second worktree.
        git(&a.join("tools"), &["checkout", "-qb", "feat/x"]);
        let e = make(&new(&a, &root, &two)).unwrap_err();
        assert!(e.starts_with("tools: "), "{e}");
        assert!(!worktree::branch_exists(&a.join("api"), "feat/x"));
        assert!(worktree::branch_exists(&a.join("tools"), "feat/x"));
        assert!(!root.join("acme/feat-x").exists());
        assert_eq!(worktree::list(&a.join("api")).unwrap().len(), 1);
        assert!(make(&new(&a, &root, &[])).is_err());
    }

    #[test]
    fn each_starts_from_its_own_branch() {
        let (t, a) = acme("starts");
        let root = t.0.join("trees");
        let two = ["api", "packages/web"].map(PathBuf::from);
        let web = a.join("packages/web");
        git(&web, &["checkout", "-qb", "develop"]);
        put(&web, "new.rs", "");
        git(&web, &["add", "-A"]);
        git(&web, &["commit", "-qm", "two"]);
        git(&web, &["checkout", "-q", "main"]);
        let starts = BTreeMap::from([("packages/web".to_string(), "develop".to_string())]);
        let n = New {
            starts: &starts,
            ..new(&a, &root, &two)
        };
        let p = make(&n).unwrap();
        assert!(p.join("packages/web/new.rs").is_file());
        // The same everywhere, when that is what was asked for.
        let all = New {
            branch: "y",
            start: Some("main"),
            ..n
        };
        let p = make(&all).unwrap();
        assert!(!p.join("packages/web/new.rs").exists());
        let e = make(&New {
            branch: "z",
            start: Some("develop"),
            ..all
        });
        assert!(e.unwrap_err().starts_with("api: "));
    }
}
