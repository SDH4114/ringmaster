//! Git views shown in a terminal peek and commits of the current index.

use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Review {
    History,
    Branches,
    Stashes,
    Staged,
    Unstaged,
    Summary,
    FileHistory,
    /// Everything changed in one file since the last commit.
    File,
    FileStaged,
    FileUnstaged,
    Blame,
}

pub fn command(review: Review, path: Option<&Path>) -> Result<String, String> {
    let args = match review {
        Review::History => "log --graph --oneline --decorate --all",
        Review::Branches => "branch --all --verbose --verbose --sort=-committerdate",
        Review::Stashes => "stash list --date=relative",
        Review::File => "diff HEAD",
        Review::Staged | Review::FileStaged => "diff --cached",
        Review::Unstaged | Review::FileUnstaged => "diff",
        Review::Summary => "status --short --branch",
        Review::FileHistory => "log --follow --oneline --decorate",
        Review::Blame => "blame --date=short --color-lines",
    };
    let mut cmd = format!("git --no-pager --literal-pathspecs -c color.ui=always {args}");
    if matches!(
        review,
        Review::FileHistory
            | Review::File
            | Review::FileStaged
            | Review::FileUnstaged
            | Review::Blame
    ) {
        let file = path
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or("Select a file")?;
        let name = file.to_str().ok_or("File name is not UTF-8")?;
        cmd.push_str(" -- ");
        cmd.push_str(&crate::panels::shell_quote(name));
    }
    Ok(format!("{cmd} | less -R"))
}

pub fn commit(root: &Path, message: &str) -> Result<String, String> {
    if message.trim().is_empty() {
        return Err("Enter a commit message".into());
    }
    let out = Command::new("git")
        .current_dir(root)
        .args(["commit", "-m", message])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let reason = [stderr.trim(), stdout.trim(), "Git commit failed"]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap();
        return Err(reason.to_owned());
    }
    let head = Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .map_err(|e| format!("Committed, but could not read HEAD: {e}"))?;
    if !head.status.success() {
        return Err("Committed, but could not read HEAD".into());
    }
    Ok(String::from_utf8_lossy(&head.stdout).trim().to_owned())
}

/// A commit with one message in several repositories.
#[derive(Clone, Debug, PartialEq)]
pub struct Batch {
    /// The folder they are in, for their names.
    pub dir: PathBuf,
    pub roots: Vec<PathBuf>,
    /// Nothing is staged anywhere: everything that changed is taken.
    pub all: bool,
}

/// What a repository is called in the folder `dir`.
fn called<'a>(dir: &Path, root: &'a Path) -> std::path::Display<'a> {
    root.strip_prefix(dir).unwrap_or(root).display()
}

impl Batch {
    /// What is staged in the one repository `root`.
    pub fn staged(root: PathBuf) -> Batch {
        Batch {
            dir: root.clone(),
            roots: vec![root],
            all: false,
        }
    }

    /// What is staged, or everything if nothing is, in those of `repos`
    /// that have something.
    pub fn plan(dir: &Path, repos: &[PathBuf]) -> Result<Batch, String> {
        let (mut staged, mut changed) = (Vec::new(), Vec::new());
        for r in repos {
            let out = Command::new("git")
                .arg("-C")
                .arg(r)
                .args(["--no-optional-locks", "status", "--porcelain=v1"])
                .output()
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                let why = String::from_utf8_lossy(&out.stderr);
                return Err(format!("{}: {}", called(dir, r), why.trim()));
            }
            let text = String::from_utf8_lossy(&out.stdout);
            let is = |l: &&str| matches!(l.get(..2), Some("DD" | "AA")) || l[..2].contains('U');
            if text.lines().filter(|l| l.len() > 2).any(|l| is(&l)) {
                return Err(format!("{} has conflicts", called(dir, r)));
            }
            if !text.is_empty() {
                changed.push(r.clone());
            }
            if text.lines().any(|l| !l.starts_with([' ', '?'])) {
                staged.push(r.clone());
            }
        }
        if changed.is_empty() {
            return Err("Nothing changed".into());
        }
        let all = staged.is_empty();
        Ok(Batch {
            dir: dir.into(),
            roots: if all { changed } else { staged },
            all,
        })
    }

    pub fn names(&self) -> String {
        let names = self.roots.iter().map(|r| called(&self.dir, r).to_string());
        names.collect::<Vec<_>>().join(", ")
    }

    /// What the commit takes, for an agent that writes its message: the
    /// summary and the diff, paths with their repository in front.
    pub fn diff(&self) -> Result<(String, String), String> {
        let (mut stat, mut diff) = (String::new(), String::new());
        for r in &self.roots {
            let git = |args: &[&str]| -> Result<String, String> {
                let out = Command::new("git")
                    .arg("-C")
                    .arg(r)
                    .args(["--no-pager", "-c", "color.ui=never"])
                    .args(args)
                    .output()
                    .map_err(|e| e.to_string())?;
                if !out.status.success() {
                    return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
                }
                Ok(String::from_utf8_lossy(&out.stdout).into_owned())
            };
            let of = if self.all { "HEAD" } else { "--cached" };
            let name = called(&self.dir, r).to_string();
            let mut own = git(&["diff", of, "--stat"])?;
            if self.all {
                for new in git(&["ls-files", "--others", "--exclude-standard"])?.lines() {
                    own.push_str(&format!(" {new} (new file)\n"));
                }
            }
            let mut args = vec!["diff", of, "--no-ext-diff"];
            let prefix = [
                format!("--src-prefix=a/{name}/"),
                format!("--dst-prefix=b/{name}/"),
            ];
            if !name.is_empty() {
                stat.push_str(&format!("{name}:\n"));
                args.extend(prefix.iter().map(String::as_str));
            }
            stat.push_str(&own);
            diff.push_str(&git(&args)?);
        }
        Ok((stat, diff))
    }

    /// Commits in one after the other; says which are done when one can't.
    pub fn commit(&self, message: &str) -> Result<String, String> {
        if let ([root], false) = (&self.roots[..], self.all) {
            return commit(root, message);
        }
        let mut done: Vec<String> = Vec::new();
        for r in &self.roots {
            let added = match self.all {
                true => Command::new("git")
                    .arg("-C")
                    .arg(r)
                    .args(["add", "-A"])
                    .output()
                    .map_err(|e| e.to_string())
                    .and_then(|o| match o.status.success() {
                        true => Ok(()),
                        false => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
                    }),
                false => Ok(()),
            };
            let name = called(&self.dir, r);
            match added.and_then(|()| commit(r, message)) {
                Ok(id) => done.push(format!("{name} {id}")),
                Err(e) if done.is_empty() => return Err(format!("{name}: {e}")),
                Err(e) => return Err(format!("{name}: {e} (committed: {})", done.join(", "))),
            }
        }
        Ok(done.join(", "))
    }
}

/// Pull or Push for several repositories: those with something to do, and
/// why others can't.
pub fn sync_all(
    dir: &Path,
    repos: &[PathBuf],
    action: Sync,
) -> Result<(Vec<SyncPlan>, Vec<String>), String> {
    let count = |r: &Path, args: &[&str]| {
        let out = Command::new("git").arg("-C").arg(r).args(args).output();
        let text = out.ok().filter(|o| o.status.success());
        text.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let (mut plans, mut not) = (Vec::new(), Vec::new());
    for r in repos {
        let idle = match action {
            Sync::Fetch => false,
            // Its commits are on some remote already.
            Sync::Push => {
                let args = ["rev-list", "--count", "HEAD", "--not", "--remotes"];
                count(r, &args).as_deref() == Some("0")
            }
            // Never pushed: there is nothing to bring in.
            Sync::Pull => {
                let branch = count(r, &["symbolic-ref", "--short", "HEAD"]).unwrap_or_default();
                let there = format!("refs/remotes/origin/{branch}");
                let own = crate::pr::local::elsewhere(r).is_some();
                !own && count(r, &["rev-parse", "--verify", "-q", &there]).is_none()
            }
        };
        if idle {
            continue;
        }
        match crate::pr::local::sync(r, action) {
            Ok(p) => plans.push(p),
            Err(e) => {
                let first = e.lines().next().unwrap_or_default();
                not.push(format!("{}: {first}", called(dir, r)));
            }
        }
    }
    if plans.is_empty() {
        return Err(match not.first() {
            Some(e) => e.clone(),
            None if action == Sync::Push => "Everything is pushed".into(),
            None => "No branch here has been pushed yet".into(),
        });
    }
    Ok((plans, not))
}

/// Runs them side by side.
pub fn run_all(plans: &[SyncPlan]) -> Result<String, String> {
    if let [one] = plans {
        return one.run();
    }
    let done: Vec<(String, Result<String, String>)> = std::thread::scope(|s| {
        let all: Vec<_> = plans.iter().map(|p| s.spawn(|| p.run())).collect();
        let failed = |_| Err("Git stopped unexpectedly".to_string());
        let done = all.into_iter().map(|t| t.join().unwrap_or_else(failed));
        plans.iter().map(SyncPlan::name).zip(done).collect()
    });
    let (good, bad): (Vec<_>, Vec<_>) = done.into_iter().partition(|(_, r)| r.is_ok());
    let good: Vec<String> = good.into_iter().map(|g| g.0).collect();
    if bad.is_empty() {
        return Ok(good.join(", "));
    }
    let why = |(name, r): &(String, Result<String, String>)| {
        format!("{name}: {}", r.as_ref().err().cloned().unwrap_or_default())
    };
    let mut says = bad.iter().map(why).collect::<Vec<_>>().join("; ");
    if !good.is_empty() {
        says.push_str(&format!(" (done: {})", good.join(", ")));
    }
    Err(says)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sync {
    Fetch,
    Pull,
    Push,
}

impl Sync {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fetch => "Fetch",
            Self::Pull => "Pull",
            Self::Push => "Push",
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct SyncPlan {
    root: std::path::PathBuf,
    pub action: Sync,
    /// A remote's name or an address, and the ref there.
    place: (String, String),
    remote: String,
    branch: String,
    head: String,
}

impl SyncPlan {
    pub fn prepare(root: &Path, action: Sync) -> Result<Self, String> {
        Self::prepare_at(root, action, None)
    }

    /// The same for a branch that isn't origin's branch of this name:
    /// `place` is a remote (its name or its address) and the ref there.
    pub fn prepare_at(
        root: &Path,
        action: Sync,
        place: Option<(&str, &str)>,
    ) -> Result<Self, String> {
        let read = |args: &[&str]| -> Result<String, String> {
            let out = Command::new("git")
                .current_dir(root)
                .args(args)
                .output()
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).trim().into());
            }
            String::from_utf8(out.stdout)
                .map(|s| s.trim_end().to_owned())
                .map_err(|e| e.to_string())
        };
        let name = place.map_or("origin", |(r, _)| r);
        if name.starts_with('-') {
            return Err(format!("{name} is not a remote"));
        }
        let remote = if place.is_some() && !read(&["remote"])?.lines().any(|r| r == name) {
            name.to_string()
        } else if action == Sync::Push {
            read(&["remote", "get-url", "--push", "--all", name])?
        } else {
            read(&["remote", "get-url", name])?
        };
        if remote.is_empty() || remote.lines().count() != 1 {
            return Err(format!("Expected one {name} URL"));
        }
        let (branch, head) = if action == Sync::Fetch {
            (String::new(), String::new())
        } else {
            (
                read(&["symbolic-ref", "--short", "HEAD"])
                    .map_err(|_| "Check out a branch first")?,
                read(&["rev-parse", "--verify", "HEAD"])?,
            )
        };
        let there = match place {
            Some((_, there)) => there.to_string(),
            None => format!("refs/heads/{branch}"),
        };
        Ok(Self {
            root: root.into(),
            action,
            place: (name.into(), there),
            remote,
            branch,
            head,
        })
    }

    /// "origin", or whose repository it is. Never the whole address: it may
    /// hold a password.
    fn whose(&self) -> String {
        match (
            self.place.0.as_str(),
            crate::pr::local::repo_of(&self.remote),
        ) {
            ("origin", _) => "origin".into(),
            (_, Some((owner, name))) => format!("{owner}/{name}"),
            _ => "the pull request's repository".into(),
        }
    }

    /// Its folder's name.
    pub fn name(&self) -> String {
        let name = self.root.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }

    pub fn question(&self) -> String {
        format!("{} with {}?", self.action.label(), self.whose())
    }

    pub fn description(&self) -> String {
        let whose = self.whose();
        let there = self.place.1.trim_start_matches("refs/heads/");
        let what = match self.action {
            Sync::Fetch => "Fetch changes from origin without updating working files.".into(),
            Sync::Pull => format!("Update {} from {whose} by fast-forward only.", self.branch),
            Sync::Push if whose == "origin" => format!(
                "Publish {} to origin/{there} without force.",
                &self.head[..8]
            ),
            Sync::Push => format!(
                "Publish {} to {there} of {whose} without force.",
                &self.head[..8]
            ),
        };
        format!("{}\n\n{}", self.root.display(), what)
    }

    pub fn run(&self) -> Result<String, String> {
        let (name, there) = (&self.place.0, &self.place.1);
        if Self::prepare_at(&self.root, self.action, Some((name, there)))? != *self {
            return Err("Branch, commit or origin changed. Review and retry.".into());
        }
        let mut git = Command::new("git");
        git.current_dir(&self.root).env("GIT_TERMINAL_PROMPT", "0");
        match self.action {
            Sync::Fetch => {
                git.args(["fetch", "--no-prune", "origin"]);
            }
            Sync::Pull => {
                git.args(["pull", "--ff-only", "--no-rebase", "--no-autostash"])
                    .args([name, there]);
            }
            Sync::Push => {
                git.arg("-c")
                    .arg(format!("remote.{name}.mirror=false"))
                    .args(["push", "--no-force", "--no-follow-tags"])
                    .arg(name)
                    .arg(format!("{}:{there}", self.head));
            }
        }
        let out = git.output().map_err(|e| e.to_string())?;
        if out.status.success() {
            return Ok(self.root.display().to_string());
        }
        // Transport diagnostics can contain embedded URL credentials.
        Err(format!(
            "{} failed. Check {}, authentication and branch history in the terminal.",
            self.action.label(),
            if name == "origin" {
                "origin"
            } else {
                "the remote"
            }
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn one_commit_and_push_for_several_repositories() {
        use crate::taskfolder::tests::{acme, git, put};
        let (t, a) = acme("batch");
        let repos = ["api", "packages/web", "tools"].map(|r| a.join(r));
        for r in &repos {
            for (k, v) in [
                ("user.name", "t"),
                ("user.email", "t@t"),
                ("commit.gpgsign", "false"),
            ] {
                git(r, &["config", k, v]);
            }
        }
        assert_eq!(Batch::plan(&a, &repos).unwrap_err(), "Nothing changed");
        put(&a, "api/new.rs", "");
        put(&a, "tools/new.rs", "");
        // Nothing staged: all of it.
        let b = Batch::plan(&a, &repos).unwrap();
        assert_eq!((b.names().as_str(), b.all), ("api, tools", true));
        put(&a, "api/src/main.rs", "fn main() { }\n");
        let (stat, diff) = b.diff().unwrap();
        assert!(stat.starts_with("api:\n src/main.rs | "), "{stat}");
        assert!(stat.contains(" new.rs (new file)\ntools:\n new.rs (new file)\n"));
        assert!(diff.starts_with("diff --git a/api/src/main.rs b/api/src/main.rs"));
        let said = b.commit("Both").unwrap();
        assert!(
            said.starts_with("api ") && said.contains(", tools "),
            "{said}"
        );
        assert_eq!(git(&repos[2], &["log", "-1", "--format=%s"]), "Both");
        assert_eq!(git(&repos[2], &["status", "--porcelain"]), "");
        // Staged somewhere: only that.
        put(&a, "api/a.rs", "");
        put(&a, "api/b.rs", "");
        put(&a, "tools/a.rs", "");
        git(&repos[0], &["add", "a.rs"]);
        let b = Batch::plan(&a, &repos).unwrap();
        assert_eq!((b.names().as_str(), b.all), ("api", false));
        assert_eq!(b.diff().unwrap().0.lines().count(), 3);
        let one = Batch::staged(repos[0].clone()).diff().unwrap();
        assert!(one.1.starts_with("diff --git a/a.rs b/a.rs"), "{}", one.1);
        b.commit("One").unwrap();
        assert_eq!(git(&repos[0], &["status", "--porcelain"]), "?? b.rs");
        // One that can't names those that are done.
        put(
            &a,
            "tools/.git/hooks/pre-commit",
            "#!/bin/sh\necho no >&2; exit 1\n",
        );
        let hook = repos[2].join(".git/hooks/pre-commit");
        git(&repos[2], &["config", "core.hooksPath", ".git/hooks"]);
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(hook, fs::Permissions::from_mode(0o755)).unwrap();
        put(&a, "api/b.rs", "2");
        let e = Batch::plan(&a, &repos).unwrap().commit("Two").unwrap_err();
        assert!(e.starts_with("tools: no (committed: api "), "{e}");

        // Pushed: those with commits no remote has.
        assert!(
            sync_all(&a, &repos, Sync::Push)
                .err()
                .unwrap()
                .contains("origin")
        );
        for (r, bare) in repos[..2].iter().zip(["api.git", "web.git"]) {
            let to = t.0.join(bare);
            git(&t.0, &["init", "-q", "--bare", &to.to_string_lossy()]);
            git(r, &["remote", "add", "origin", &to.to_string_lossy()]);
        }
        let (plans, not) = sync_all(&a, &repos, Sync::Push).unwrap();
        assert_eq!((plans.len(), not.len()), (2, 1), "{not:?}");
        assert!(not[0].starts_with("tools: "));
        assert_eq!(run_all(&plans).unwrap(), "api, web");
        let left = sync_all(&a, &repos[..2], Sync::Push).err().unwrap();
        assert_eq!(left, "Everything is pushed");
        assert!(sync_all(&a, &repos[2..], Sync::Pull).is_err());
        assert_eq!(sync_all(&a, &repos, Sync::Pull).unwrap().0.len(), 2);
        // A conflict stops it before anything is committed.
        for (branch, text) in [("x", "1"), ("y", "2")] {
            git(&repos[1], &["checkout", "-q", "-B", branch, "main"]);
            put(&repos[1], "c.txt", text);
            git(&repos[1], &["add", "-A"]);
            git(&repos[1], &["commit", "-qm", branch]);
        }
        let _ = Command::new("git")
            .arg("-C")
            .arg(&repos[1])
            .args(["merge", "x"])
            .output();
        put(&a, "api/z.rs", "");
        let e = Batch::plan(&a, &repos).unwrap_err();
        assert_eq!(e, "packages/web has conflicts");
    }

    #[test]
    fn file_views_require_a_path() {
        for view in [
            Review::FileHistory,
            Review::FileStaged,
            Review::FileUnstaged,
            Review::Blame,
        ] {
            assert!(command(view, None).is_err());
            assert!(command(view, Some(Path::new(""))).is_err());
        }
    }

    #[test]
    fn review_and_commit_only_the_index() {
        let root = std::env::temp_dir().join(format!("ring-review-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(&root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };
        git(&["init", "-q"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.invalid"]);
        git(&["config", "commit.gpgsign", "false"]);
        git(&["config", "core.hooksPath", ".git/hooks"]);
        let name = "-it's*.rs";
        let file = root.join(name);
        fs::write(&file, "first\n").unwrap();
        fs::write(root.join("-it's2.rs"), "unrelated\n").unwrap();
        git(&["add", "."]);
        assert!(commit(&root, "  ").is_err());
        let message = "-a $(echo hello)";
        let id = commit(&root, message).unwrap();
        assert_eq!(id, git(&["rev-parse", "--short", "HEAD"]).trim());
        assert_eq!(git(&["log", "-1", "--format=%s"]).trim(), message);
        fs::write(&file, "staged\n").unwrap();
        fs::write(root.join("-it's2.rs"), "unrelated edit\n").unwrap();
        git(&["add", "."]);
        fs::write(&file, "working\n").unwrap();
        let view = |review, path| {
            let cmd = command(review, path).unwrap();
            let out = Command::new("sh")
                .current_dir(&root)
                .args(["-c", cmd.strip_suffix(" | less -R").unwrap()])
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{cmd} {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };
        for review in [
            Review::History,
            Review::Branches,
            Review::Stashes,
            Review::Staged,
            Review::Unstaged,
            Review::Summary,
        ] {
            view(review, None);
        }
        let staged = view(Review::FileStaged, Some(&file));
        // Git may color the diff marker and its content separately.
        assert!(staged.contains("staged") && staged.contains("first"));
        assert!(!staged.contains("working") && !staged.contains("unrelated"));
        let unstaged = view(Review::FileUnstaged, Some(&file));
        assert!(unstaged.contains("working") && unstaged.contains("staged"));
        assert!(view(Review::FileHistory, Some(&file)).contains(message));
        assert!(view(Review::Blame, Some(&file)).contains("working"));
        commit(&root, "second").unwrap();
        assert_eq!(git(&["show", &format!("HEAD:{name}")]), "staged\n");
        assert_eq!(fs::read_to_string(file).unwrap(), "working\n");
        assert!(!commit(&root, "nothing staged").unwrap_err().is_empty());
        use std::os::unix::fs::PermissionsExt;
        git(&["add", "."]);
        let hook = root.join(".git/hooks/pre-commit");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\necho blocked >&2\nexit 1\n").unwrap();
        fs::set_permissions(hook, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(commit(&root, "third").unwrap_err().contains("blocked"));
        assert_eq!(git(&["log", "-1", "--format=%s"]).trim(), "second");
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod sync_tests {
    use super::*;

    #[test]
    fn sync_local_origin_and_refuse_stale_push() {
        let root = std::env::temp_dir().join(format!("ring-sync-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let result = Command::new("git")
                .current_dir(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(result.status.success(), "{:?}", result);
        };
        git(&root, &["init", "--bare", "-q", "-b", "main", "origin.git"]);
        git(&root, &["clone", "-q", "origin.git", "a"]);
        let a = root.join("a");
        let b = root.join("b");
        let save = |dir: &Path, content: &str| {
            std::fs::write(dir.join("note"), content).unwrap();
            git(dir, &["add", "note"]);
            git(
                dir,
                &[
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgSign=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                    "commit",
                    "-qm",
                    content,
                ],
            );
        };
        save(&a, "one");
        SyncPlan::prepare(&a, Sync::Push).unwrap().run().unwrap();
        git(&root, &["clone", "-q", "origin.git", "b"]);
        let stale = SyncPlan::prepare(&a, Sync::Push).unwrap();
        save(&a, "two");
        assert!(stale.run().is_err());
        SyncPlan::prepare(&a, Sync::Push).unwrap().run().unwrap();
        SyncPlan::prepare(&b, Sync::Fetch).unwrap().run().unwrap();
        assert_eq!(std::fs::read_to_string(b.join("note")).unwrap(), "one");
        SyncPlan::prepare(&b, Sync::Pull).unwrap().run().unwrap();
        assert_eq!(std::fs::read_to_string(b.join("note")).unwrap(), "two");
        save(&a, "three");
        save(&b, "other");
        SyncPlan::prepare(&a, Sync::Push).unwrap().run().unwrap();
        assert!(SyncPlan::prepare(&b, Sync::Pull).unwrap().run().is_err());
        assert!(SyncPlan::prepare(&b, Sync::Push).unwrap().run().is_err());
        assert_eq!(std::fs::read_to_string(b.join("note")).unwrap(), "other");
        std::fs::remove_dir_all(root).unwrap();
    }
}
