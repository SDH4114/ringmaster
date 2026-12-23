//! Git views shown in a terminal peek and commits of the current index.

use std::path::Path;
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
