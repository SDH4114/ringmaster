//! Git worktrees as spaces (like Herdr's): make a checkout of a branch in
//! its own folder, list a repo's checkouts, delete one. Uses the `git`
//! command; checkouts go to `<worktree_dir>/<repo>/<branch-slug>`.

use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Worktree {
    pub path: PathBuf,
    /// None when detached.
    pub branch: Option<String>,
    /// The commit that is checked out.
    pub head: String,
    /// The repo's main checkout (can't be removed).
    pub main: bool,
    /// `git worktree lock`: why, or "".
    pub locked: Option<String>,
    /// Its folder isn't there any more.
    pub gone: bool,
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("git {} failed", args.join(" "))
        } else {
            err
        })
    }
}

/// Before `worktree add` and `checkout`: files are written by all cores. Git
/// uses one by default; 49,000 files took 6.2 s, so 2.1 s. It does few files
/// one by one anyway.
const FAST: [&str; 2] = ["-c", "checkout.workers=0"];

/// The checkout `dir` is in (a worktree's own folder for a worktree).
pub fn toplevel(dir: &Path) -> Result<PathBuf, String> {
    git(dir, &["rev-parse", "--show-toplevel"]).map(PathBuf::from)
}

/// The repo's name: its main checkout's folder name.
pub fn repo_name(dir: &Path) -> Result<String, String> {
    let common = git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let common = PathBuf::from(common);
    // `<repo>/.git` normally; a bare repo is its own folder.
    let repo = if common.file_name().is_some_and(|n| n == ".git") {
        common.parent().map(Path::to_path_buf).unwrap_or(common)
    } else {
        common
    };
    Ok(repo
        .file_name()
        .map(|n| n.to_string_lossy().trim_end_matches(".git").to_string())
        .unwrap_or_else(|| "repo".into()))
}

/// Parses `git worktree list --porcelain`.
pub fn parse_list(text: &str) -> Vec<Worktree> {
    let mut out = Vec::new();
    for block in text.split("\n\n") {
        let mut w = Worktree {
            main: out.is_empty(),
            ..Worktree::default()
        };
        for line in block.lines() {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            match key {
                "worktree" => w.path = PathBuf::from(value),
                "HEAD" => w.head = value.to_string(),
                "branch" => w.branch = Some(value.trim_start_matches("refs/heads/").to_string()),
                "locked" => w.locked = Some(value.to_string()),
                "prunable" => w.gone = true,
                _ => {}
            }
        }
        if !w.path.as_os_str().is_empty() {
            out.push(w);
        }
    }
    out
}

/// The repo's checkouts, main first.
pub fn list(dir: &Path) -> Result<Vec<Worktree>, String> {
    git(dir, &["worktree", "list", "--porcelain"]).map(|t| parse_list(&t))
}

/// A folder name for a branch: `feat/login` -> `feat-login`.
pub fn slug(branch: &str) -> String {
    let s: String = branch
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let s = s.trim_matches(|c| c == '-' || c == '.').to_string();
    if s.is_empty() { "branch".into() } else { s }
}

/// `~/...` expanded.
pub fn expand(dir: &str) -> PathBuf {
    if dir == "~" {
        return dirs::home_dir().unwrap_or_default();
    }
    match dir.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(dir),
    }
}

/// Where `add` puts `branch`'s checkout.
pub fn path_for(dir: &Path, branch: &str, root: &Path) -> Option<PathBuf> {
    Some(root.join(repo_name(dir).ok()?).join(slug(branch.trim())))
}

/// The branch checked out in `dir` (None when HEAD is detached).
pub fn current_branch(dir: &Path) -> Result<Option<String>, String> {
    let b = git(dir, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    let b = b.trim();
    Ok((b != "HEAD").then(|| b.to_string()))
}

/// Whether the repo has a local branch `branch`.
pub fn branch_exists(dir: &Path, branch: &str) -> bool {
    git(
        dir,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .is_ok()
}

/// Makes a checkout of `branch` (made from HEAD if it doesn't exist yet)
/// under `root/<repo>/<slug>`. Returns its folder.
pub fn add(dir: &Path, branch: &str, root: &Path) -> Result<PathBuf, String> {
    add_from(dir, branch, root, None, &[])
}

pub fn refs(dir: &Path) -> Result<Vec<String>, String> {
    git(
        dir,
        &[
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/heads",
            "refs/remotes",
        ],
    )
    .map(|s| {
        s.lines()
            .filter(|r| !r.ends_with("/HEAD"))
            .map(String::from)
            .collect()
    })
}

/// The folder of a new checkout of `branch`: nothing is there yet.
fn new_path(dir: &Path, branch: &str, root: &Path) -> Result<PathBuf, String> {
    git(dir, &["check-ref-format", "--branch", branch])
        .map_err(|_| format!("`{branch}` is not a valid branch name"))?;
    let path = root.join(repo_name(dir)?).join(slug(branch));
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

/// A checkout for `branch` that isn't on any branch yet: something else
/// (`gh pr checkout`) makes the branch in it.
pub fn add_detached(
    dir: &Path,
    branch: &str,
    root: &Path,
    only: &[String],
) -> Result<PathBuf, String> {
    all_there(dir, "HEAD", only)?;
    let path = new_path(dir, branch, root)?;
    let p = path.to_string_lossy().into_owned();
    if only.is_empty() {
        git(
            dir,
            &[&FAST[..], &["worktree", "add", "--detach", &p]].concat(),
        )?;
        mark(&path);
        return Ok(path);
    }
    git(dir, &["worktree", "add", "--no-checkout", "--detach", &p])?;
    fill(&path, only).inspect_err(|_| {
        // Made a moment ago, nothing is in it.
        let _ = remove(dir, &path, true);
    })?;
    mark(&path);
    Ok(path)
}

/// Folders of a repository as they are typed: `web, docs/api`.
pub fn folders(text: &str) -> Result<Vec<String>, String> {
    let mut all: Vec<String> = Vec::new();
    for one in text.split(',').map(str::trim).filter(|f| !f.is_empty()) {
        let name = one.trim_end_matches('/');
        let inside = |p: &str| !matches!(p, "" | "." | "..");
        if !name.split('/').all(inside) {
            return Err(format!("Not a folder inside the repository: {one}"));
        }
        if !all.iter().any(|f| f == name) {
            all.push(name.to_string());
        }
    }
    Ok(all)
}

/// Git takes any name for a folder to check out; a mistyped one would
/// just be missing.
fn all_there(dir: &Path, commit: &str, only: &[String]) -> Result<(), String> {
    for f in only {
        let kind = git(dir, &["cat-file", "-t", &format!("{commit}:{f}")]);
        if kind.is_ok_and(|k| k.trim() == "tree") {
            continue;
        }
        return Err(format!("No folder {f} in {commit}"));
    }
    Ok(())
}

/// The files of a checkout made with `--no-checkout`: only those in these
/// folders, and the ones right in the folders above them (Git's cone mode).
fn fill(path: &Path, only: &[String]) -> Result<(), String> {
    git(path, &["sparse-checkout", "init", "--cone"])?;
    let mut set = vec!["sparse-checkout", "set", "--"];
    set.extend(only.iter().map(String::as_str));
    git(path, &set)?;
    git(path, &[&FAST[..], &["checkout", "--quiet"]].concat()).map(|_| ())
}

/// The folders the checkout with this Git folder is limited to. None when
/// everything is checked out; empty when Git's rules are no plain folders.
pub fn only_folders(git_dir: &Path) -> Option<Vec<String>> {
    let config = std::fs::read_to_string(git_dir.join("config.worktree")).ok()?;
    let on = |l: &str| {
        l.split_once('=').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("sparseCheckout") && v.trim() == "true"
        })
    };
    if !config.lines().any(on) {
        return None;
    }
    let rules = std::fs::read_to_string(git_dir.join("info/sparse-checkout")).ok()?;
    Some(cone(&rules))
}

/// `only_folders` of the checkout `dir` is in.
pub fn only_at(dir: &Path) -> Option<Vec<String>> {
    only_folders(&dir.ancestors().find_map(crate::sidebar::git_dir)?)
}

/// The folders in cone rules: `/web/` is one, unless `!/web/*/` says that
/// only the files right in it are meant (it is above another one).
fn cone(rules: &str) -> Vec<String> {
    let lines: Vec<&str> = rules.lines().collect();
    if !lines.starts_with(&["/*", "!/*/"]) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for l in &lines {
        let Some(name) = l.strip_prefix('/').and_then(|n| n.strip_suffix('/')) else {
            continue;
        };
        if !lines.contains(&format!("!{l}*/").as_str()) {
            out.push(name.replace('\\', ""));
        }
    }
    out
}

/// `only`: the folders to check out; none = all of them.
pub fn add_from(
    dir: &Path,
    branch: &str,
    root: &Path,
    start: Option<&str>,
    only: &[String],
) -> Result<PathBuf, String> {
    let branch = branch.trim();
    let from = beginning(dir, branch, start, only)?;
    let path = new_path(dir, branch, root)?;
    put(dir, branch, &path, from, only)?;
    Ok(path)
}

/// The same in this folder, which isn't there yet.
pub fn add_at(dir: &Path, branch: &str, path: &Path, start: Option<&str>) -> Result<(), String> {
    let from = beginning(dir, branch, start, &[])?;
    put(dir, branch, path, from, &[])
}

/// What a checkout of `branch` starts from. None: the branch is there.
fn beginning<'a>(
    dir: &Path,
    branch: &str,
    start: Option<&'a str>,
    only: &[String],
) -> Result<Option<&'a str>, String> {
    if branch.is_empty() || branch.starts_with('-') {
        return Err("no branch name".into());
    }
    let there = branch_exists(dir, branch);
    let start = start.map(str::trim).filter(|s| !s.is_empty());
    if let Some(s) = start {
        if s.starts_with('-') {
            return Err("invalid start ref".into());
        }
        git(dir, &["rev-parse", "--verify", &format!("{s}^{{commit}}")])?;
        if there {
            return Err("An existing branch cannot have a new start ref".into());
        }
    }
    let start = start.unwrap_or("HEAD");
    all_there(dir, if there { branch } else { start }, only)?;
    Ok((!there).then_some(start))
}

fn put(
    dir: &Path,
    branch: &str,
    path: &Path,
    start: Option<&str>,
    only: &[String],
) -> Result<(), String> {
    let p = path.to_string_lossy().into_owned();
    let mut add = [&FAST[..], &["worktree", "add"]].concat();
    if !only.is_empty() {
        add.push("--no-checkout");
    }
    match start {
        None => add.extend([p.as_str(), branch]),
        Some(start) => {
            // By default Git makes it follow a remote's branch it starts
            // from, whatever its name; `git push` then offers to push into
            // that one.
            let same = start.split_once('/').is_some_and(|(_, b)| b == branch);
            let track = if same { "--track" } else { "--no-track" };
            add.extend([track, "-b", branch, &p, start]);
        }
    }
    git(dir, &add)?;
    if !only.is_empty()
        && let Err(e) = fill(path, only)
    {
        // Made a moment ago, nothing is in it.
        let _ = remove(dir, path, true);
        if start.is_some() {
            let _ = delete_branch(dir, branch, true);
        }
        return Err(e);
    }
    mark(path);
    Ok(())
}

/// A file in Git's own folder of a checkout: Ringmaster made it. It goes
/// with the checkout.
pub fn mark_of(path: &Path) -> Option<PathBuf> {
    let dir = git(path, &["rev-parse", "--absolute-git-dir"]).ok()?;
    let dir = PathBuf::from(dir.trim_end_matches('\n'));
    // Not the folder of the repository itself.
    let own = dir.parent().and_then(Path::file_name);
    (own? == "worktrees").then(|| dir.join("ringmaster"))
}

pub fn is_ours(path: &Path) -> bool {
    mark_of(path).is_some_and(|m| m.is_file())
}

/// Without the mark it is only never cleaned up by itself.
fn mark(path: &Path) {
    if let Some(m) = mark_of(path) {
        let _ = std::fs::write(m, "made by Ringmaster\n");
    }
}

/// Deletes a checkout's folder (`git worktree remove`; the branch stays).
/// Without `force`, git refuses when it has changes: the error says so.
pub fn remove(dir: &Path, path: &Path, force: bool) -> Result<(), String> {
    let p = path.to_string_lossy().into_owned();
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(&p);
    git(dir, &args).map(|_| ())
}

/// Keeps `git worktree remove` and `prune` away from a checkout, with a
/// reason; None takes that back.
pub fn lock(dir: &Path, path: &Path, why: Option<&str>) -> Result<(), String> {
    let p = path.to_string_lossy();
    match why {
        Some(why) => git(dir, &["worktree", "lock", "--reason", why, &p]),
        None => git(dir, &["worktree", "unlock", &p]),
    }
    .map(|_| ())
}

/// The repo's main checkout, from any of its checkouts.
pub fn main_checkout(dir: &Path) -> Result<PathBuf, String> {
    list(dir)?
        .into_iter()
        .find(|w| w.main)
        .map(|w| w.path)
        .ok_or_else(|| "no main checkout".into())
}

/// Whether a checkout has no uncommitted changes (untracked files count).
pub fn is_clean(dir: &Path) -> Result<bool, String> {
    git(dir, &["status", "--porcelain"]).map(|s| s.trim().is_empty())
}

/// Merges `branch` into what checkout `dir` has checked out (a merge
/// commit when needed). A conflict aborts the merge and says so: the
/// checkout is left as it was.
pub fn merge(dir: &Path, branch: &str) -> Result<String, String> {
    // Someone's own merge in progress is never touched (an abort below
    // would throw it away).
    if git(dir, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok() {
        return Err(format!(
            "{} is in the middle of a merge: finish it first",
            dir.display()
        ));
    }
    match git(dir, &["merge", "--no-edit", branch]) {
        Ok(out) => Ok(out),
        Err(e) => {
            let _ = git(dir, &["merge", "--abort"]);
            Err(format!("merge of {branch} failed (nothing changed): {e}"))
        }
    }
}

/// Deletes a branch (`force`: even when it isn't merged).
pub fn delete_branch(dir: &Path, branch: &str, force: bool) -> Result<(), String> {
    git(dir, &["branch", if force { "-D" } else { "-d" }, branch]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_list() {
        let text = "worktree /r\nHEAD abc\nbranch refs/heads/main\n\nworktree /w/r/feat-x\nHEAD def\nbranch refs/heads/feat/x\n\nworktree /w/r/det\nHEAD 123\ndetached\nlocked for later\n\nworktree /w/r/no\nHEAD 4\ndetached\nlocked\nprunable gitdir file points to non-existent location\n";
        let l = parse_list(text);
        assert_eq!(l.len(), 4);
        assert!(l[0].main && !l[1].main);
        assert_eq!(
            (&*l[1].head, &l[1].locked, l[1].gone),
            ("def", &None, false)
        );
        assert_eq!(l[2].locked.as_deref(), Some("for later"));
        assert!(l[3].gone && l[3].locked.as_deref() == Some(""));
        assert_eq!(l[1].branch.as_deref(), Some("feat/x"));
        assert_eq!(l[2].branch, None);
    }

    #[test]
    fn only_some_folders_with_real_git() {
        let base = std::env::temp_dir().join(format!("ring-only-{}", std::process::id()));
        let repo = base.join("proj");
        let files = [
            "root.txt",
            "web/a",
            "web/ui/b",
            "docs/c",
            "docs/api/d",
            "docs/old/e",
            "my srv/f",
        ];
        for f in files {
            let f = repo.join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "x").unwrap();
        }
        let run = |args: &[&str]| git(&repo, args).unwrap();
        run(&["init", "-q", "-b", "main"]);
        run(&["add", "-A"]);
        let me = ["-c", "user.name=t", "-c", "user.email=t@t"];
        run(&[&me[..], &["commit", "-qm", "one"]].concat());
        let root = base.join("trees");
        let has = |p: &Path| -> Vec<&str> {
            let there = |f: &&str| p.join(f).is_file();
            files.iter().copied().filter(there).collect()
        };
        let only = folders("web, docs/api/, web").unwrap();
        assert_eq!(only, ["web", "docs/api"]);
        let some = ["root.txt", "web/a", "web/ui/b", "docs/c", "docs/api/d"];

        let p = add_from(&repo, "feat/x", &root, Some("main"), &only).unwrap();
        assert_eq!(has(&p), some);
        assert_eq!(current_branch(&p).unwrap().as_deref(), Some("feat/x"));
        assert!(is_clean(&p).unwrap(), "what isn't there isn't deleted");
        let git_dir = |p: &Path| PathBuf::from(git(p, &["rev-parse", "--git-dir"]).unwrap().trim());
        let mut read = only_folders(&git_dir(&p)).unwrap();
        read.sort();
        assert_eq!(read, ["docs/api", "web"]);
        assert_eq!(only_at(&p.join("web/ui")).map(|o| o.len()), Some(2));
        assert_eq!(only_at(&repo.join("web")), None);

        // A branch that is there, a name with a space.
        run(&["branch", "old"]);
        let p = add_from(&repo, "old", &root, None, &["my srv".into()]).unwrap();
        assert_eq!(has(&p), ["root.txt", "my srv/f"]);
        assert_eq!(only_folders(&git_dir(&p)).unwrap(), ["my srv"]);
        git(&p, &["sparse-checkout", "disable"]).unwrap();
        assert_eq!(only_folders(&git_dir(&p)), None);

        // On no branch yet, for a pull request.
        let p = add_detached(&repo, "pr-7", &root, &only).unwrap();
        assert_eq!(
            (has(&p), current_branch(&p).unwrap()),
            (some.to_vec(), None)
        );
        assert!(is_clean(&p).unwrap());

        // Nothing is made for a folder that isn't there.
        for wrong in ["wbe", "root.txt"] {
            let e = add_from(&repo, "new", &root, None, &[wrong.into()]).unwrap_err();
            assert_eq!(e, format!("No folder {wrong} in HEAD"));
        }
        assert!(add_detached(&repo, "new", &root, &["wbe".into()]).is_err());
        assert!(!branch_exists(&repo, "new") && !root.join("proj/new").exists());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn typed_folders_and_cone_rules() {
        assert!(folders(" , ").unwrap().is_empty());
        for wrong in ["/etc", "../x", "a/../b", ".", "a//b", "/"] {
            assert!(folders(wrong).is_err(), "{wrong}");
        }
        let all = "/*\n!/*/\n/a/\n!/a/*/\n/a/b/\n/we\\*b/\n";
        assert_eq!(cone(all), ["a/b", "we*b"]);
        assert!(cone("/*\n!/*/\n").is_empty());
        assert!(cone("*.rs\n/src/\n").is_empty(), "somebody's own rules");
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("feat/login page"), "feat-login-page");
        assert_eq!(slug("v1.2_x"), "v1.2_x");
        assert_eq!(slug("/"), "branch");
    }

    #[test]
    fn many_files_with_real_git() {
        let base = std::env::temp_dir().join(format!("ring-many-{}", std::process::id()));
        let repo = base.join("proj");
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        // Git writes with several processes from 100 files on.
        for n in 0..250 {
            std::fs::write(repo.join(format!("sub/{n}")), n.to_string()).unwrap();
        }
        let me = ["-c", "user.name=t", "-c", "user.email=t@t"];
        git(&repo, &["init", "-q", "-b", "main"]).unwrap();
        git(&repo, &["add", "-A"]).unwrap();
        git(&repo, &[&me[..], &["commit", "-qm", "one"]].concat()).unwrap();
        let root = base.join("trees");
        let at = [
            add(&repo, "feat/many", &root).unwrap(),
            add_detached(&repo, "pr-1", &root, &[]).unwrap(),
        ];
        for at in at {
            assert!(is_clean(&at).unwrap());
            let text = std::fs::read_to_string(at.join("sub/249")).unwrap();
            assert_eq!(text, "249");
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn add_list_remove_with_real_git() {
        let base = std::env::temp_dir().join(format!("ring-wt-{}", std::process::id()));
        let repo = base.join("proj");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| {
            let ok = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "a").unwrap();
        run(&["add", "."]);
        run(&["commit", "-qm", "first"]);
        let root = base.join("worktrees");
        assert!(!branch_exists(&repo, "feat/x"));
        assert_eq!(
            path_for(&repo, "feat/x", &root),
            Some(root.join("proj").join("feat-x"))
        );
        let wt = add(&repo, "feat/x", &root).unwrap();
        let from = add_from(&wt, "from-main", &root, Some("main"), &[]).unwrap();
        assert_eq!(current_branch(&from).unwrap().as_deref(), Some("from-main"));
        assert!(refs(&repo).unwrap().contains(&"main".to_string()));
        // New work doesn't follow what it starts from (`git push` would
        // offer to push into it), only the remote's branch of its name.
        run(&["remote", "add", "origin", "."]);
        run(&["update-ref", "refs/remotes/origin/main", "main"]);
        run(&["update-ref", "refs/remotes/origin/theirs", "main"]);
        let follows = |name: &str, start: &str| {
            let path = add_from(&repo, name, &root, Some(start), &[]).unwrap();
            let up = git(&path, &["rev-parse", "--abbrev-ref", "@{upstream}"]);
            remove(&repo, &path, false).unwrap();
            up.ok().map(|u| u.trim().to_string())
        };
        assert_eq!(follows("new-work", "origin/main"), None);
        assert_eq!(
            follows("theirs", "origin/theirs").as_deref(),
            Some("origin/theirs")
        );
        run(&["remote", "remove", "origin"]);
        assert!(add_from(&repo, "bad-ref", &root, Some("--help"), &[]).is_err());
        remove(&repo, &from, false).unwrap();
        assert!(add_from(&repo, "from-main", &root, Some("main"), &[]).is_err());
        assert_eq!(wt, root.join("proj").join("feat-x"));
        assert!(branch_exists(&repo, "feat/x"));
        assert_eq!(current_branch(&wt).unwrap().as_deref(), Some("feat/x"));
        assert!(wt.join("a.txt").is_file());
        assert_eq!(
            repo_name(&wt).unwrap(),
            "proj",
            "from inside the worktree too"
        );
        let l = list(&repo).unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(l[1].branch.as_deref(), Some("feat/x"));
        assert!(add(&repo, "feat/x", &root).is_err(), "already there");
        assert!(add(&repo, "bad..name", &root).is_err());
        // A changed checkout needs force.
        std::fs::write(wt.join("new.txt"), "x").unwrap();
        assert!(remove(&repo, &wt, false).is_err());
        remove(&repo, &wt, true).unwrap();
        assert!(!wt.exists());
        // The branch stays: adding it again checks it out.
        let again = add(&repo, "feat/x", &root).unwrap();
        assert!(again.is_dir());
        // A helper's work comes back: commit in the checkout, merge into
        // the main one, then the checkout and branch go.
        assert_eq!(
            main_checkout(&again).unwrap().canonicalize().unwrap(),
            repo.canonicalize().unwrap()
        );
        std::fs::write(again.join("b.txt"), "b").unwrap();
        assert!(!is_clean(&again).unwrap());
        let in_wt = |args: &[&str]| {
            let ok = Command::new("git")
                .arg("-C")
                .arg(&again)
                .args(args)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        in_wt(&["add", "."]);
        in_wt(&["commit", "-qm", "helper"]);
        assert!(is_clean(&again).unwrap());
        let from_main = add_from(&again, "explicit-base", &root, Some("main"), &[]).unwrap();
        assert!(
            !from_main.join("b.txt").exists(),
            "start ref overrides current HEAD"
        );
        remove(&repo, &from_main, false).unwrap();
        // Fast-forward: no merge commit, so no identity needed here.
        merge(&repo, "feat/x").unwrap();
        assert!(repo.join("b.txt").is_file());
        remove(&repo, &again, false).unwrap();
        delete_branch(&repo, "feat/x", false).unwrap();
        assert!(merge(&repo, "feat/x").is_err(), "gone");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn expands_home() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(expand("~"), home);
        assert_eq!(expand("~/x"), home.join("x"));
        assert_eq!(expand("/tmp"), PathBuf::from("/tmp"));
        assert_eq!(expand("~x"), PathBuf::from("~x"));
    }
}
