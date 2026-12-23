//! Who helps whom, and what is in a helper's checkout. Looking changes
//! nothing.

use crate::daemon::proto::Info;
use crate::review::repo::line;
use crate::trees::look::{self, Held};
use crate::tui::agents::agent_in;
use crate::worktree;
use std::path::{Path, PathBuf};

/// The label with a helper's task (`ring agent start`).
pub const TASK: &str = "task";

/// The label of one that waits for a place (start.rs): `waits`, `starts`,
/// or `failed` when it couldn't.
pub const QUEUED: &str = "queued";

/// The label of a reviewer: the terminal of the helper whose work it looks
/// at (review.rs).
pub const REVIEWS: &str = "reviews";

/// The label with the agent or profile that runs there.
pub const AGENT: &str = "agent";

/// An agent in the tree.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub info: Info,
    /// 0: an agent that started helpers; below it they are.
    pub depth: usize,
    /// The one that started it is gone.
    pub orphan: bool,
}

/// An agent that another terminal started. One that ended counts as long
/// as its checkout waits for a decision.
pub fn is_helper(i: &Info) -> bool {
    let works = || i.state == "live" && agent_in(i).is_some();
    i.parent.is_some() && (i.labels.contains_key("worktree") || works())
}

/// Whether `id` is in the tree.
pub fn has(all: &[Info], id: &str) -> bool {
    let its = |i: &&Info| i.id == id || i.parent.as_deref() == Some(id);
    all.iter().filter(its).any(is_helper)
}

/// Agents with what they started below them, the oldest first; last those
/// whose agent is gone.
pub fn tree(all: &[Info]) -> Vec<Item> {
    let mut all: Vec<&Info> = all.iter().collect();
    all.sort_by_key(|i| (i.created, i.id.len(), i.id.clone()));
    let there = |id: &str| all.iter().any(|i| i.id == id);
    let mut out = Vec::new();
    for i in all.iter().filter(|i| !is_helper(i)) {
        let before = out.len();
        below(&all, i, 0, false, &mut out);
        if out.len() == before + 1 {
            // It has none.
            out.pop();
        }
    }
    for i in all.iter().filter(|i| is_helper(i)) {
        if !i.parent.as_deref().is_some_and(there) {
            below(&all, i, 1, true, &mut out);
        }
    }
    out
}

fn below(all: &[&Info], i: &Info, depth: usize, orphan: bool, out: &mut Vec<Item>) {
    out.push(Item {
        info: i.clone(),
        depth,
        orphan,
    });
    let its = |o: &&&Info| o.parent.as_ref() == Some(&i.id) && is_helper(o);
    for o in all.iter().filter(its) {
        below(all, o, depth + 1, orphan, out);
    }
}

/// What a helper made, as it is in its checkout.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Work {
    /// The commit it is at.
    pub head: String,
    /// The checkout it was started from: there its work is merged.
    pub to: PathBuf,
    /// The branch that has checked out.
    pub into: String,
    /// What `git` calls that: its name, or the commit.
    pub base: String,
    /// Commits which that doesn't have.
    pub commits: usize,
    /// Of this only the files.
    pub held: Held,
}

impl Work {
    /// Whether it is still what a person said yes to.
    pub fn same(&self, then: &Work) -> bool {
        let known = |now: &[String], then: &[String]| now.iter().all(|f| then.contains(f));
        self.head == then.head
            && (&self.to, &self.into) == (&then.to, &then.into)
            && known(&self.held.changed, &then.held.changed)
            && known(&self.held.ignored, &then.held.ignored)
    }
}

/// The checkout a helper was started from.
pub fn origin(i: &Info) -> Result<PathBuf, String> {
    match (i.labels.get("origin"), i.labels.get("worktree")) {
        (Some(o), _) => Ok(o.into()),
        // Started by an older version.
        (None, Some(at)) => worktree::main_checkout(Path::new(at)),
        (None, None) => Err("It works in no worktree of its own".into()),
    }
}

/// What is in the checkout of `i` now.
pub fn work(i: &Info) -> Result<Work, String> {
    let to = origin(i)?;
    let at = i.labels.get("worktree").map(PathBuf::from);
    let at = at.ok_or("It works in no worktree of its own")?;
    let real = at.canonicalize().map_err(|_| "Its worktree is gone")?;
    let all = worktree::list(&to)?;
    let main = all.iter().find(|w| w.main).ok_or("No main checkout")?;
    let is = |w: &&worktree::Worktree| w.path.canonicalize().is_ok_and(|p| p == real);
    let tree = all.iter().find(is).ok_or("Its worktree is gone")?;
    let onto = line(&to, &["rev-parse", "HEAD"]).ok_or("Nothing is checked out")?;
    let ahead = format!("{onto}..{}", tree.head);
    let commits = line(&to, &["rev-list", "--count", &ahead]);
    let mut held = Held::default();
    look::files(&main.path, tree, &mut held)?;
    let branch = worktree::current_branch(&to)?;
    Ok(Work {
        head: tree.head.clone(),
        base: branch.clone().unwrap_or(onto),
        into: branch.unwrap_or_else(|| "a detached HEAD".into()),
        commits: commits.and_then(|n| n.parse().ok()).unwrap_or(0),
        held,
        to,
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::engine::status::Report;
    use crate::review::repo::tests::{Temp, write};
    use crate::trees::look::tests::{run, with_tree};

    pub fn info(id: &str, parent: Option<&str>, state: &str) -> Info {
        Info {
            id: id.into(),
            command: "ring chat claude".into(),
            cwd: "/home/me/app".into(),
            state: "live".into(),
            parent: parent.map(String::from),
            created: id[1..].parse().unwrap(),
            status: Some(Report {
                state: state.into(),
                app: "claude".into(),
                ..Report::default()
            }),
            ..Info::default()
        }
    }

    pub fn label(i: &mut Info, key: &str, value: &str) {
        i.labels.insert(key.into(), value.into());
    }

    fn ids(all: &[Info]) -> Vec<(String, usize, bool)> {
        let one = |i: Item| (i.info.id, i.depth, i.orphan);
        tree(all).into_iter().map(one).collect()
    }

    #[test]
    fn helpers_stand_under_their_agent() {
        let mut shell = info("t1", None, "");
        (shell.status, shell.command) = (None, "zsh".into());
        // A command an agent runs in the background is no helper.
        let mut tests = info("t5", Some("t2"), "");
        (tests.status, tests.command) = (None, "cargo test".into());
        // It ended: only one with a checkout still matters.
        let mut ended = info("t6", Some("t2"), "done");
        ended.state = "finished".into();
        let mut left = info("t7", Some("t2"), "done");
        left.state = "finished".into();
        label(&mut left, "worktree", "/w/left");
        let all = [
            info("t10", Some("t3"), "working"),
            info("t9", Some("t99"), "idle"),
            info("t3", Some("t2"), "working"),
            info("t2", None, "working"),
            info("t4", None, "idle"),
            shell,
            tests,
            ended,
            left,
        ];
        let want = [
            ("t2", 0, false),
            ("t3", 1, false),
            ("t10", 2, false),
            ("t7", 1, false),
            ("t9", 1, true),
        ];
        assert_eq!(ids(&all), want.map(|(i, d, o)| (i.to_string(), d, o)));
        assert!(has(&all, "t2") && has(&all, "t10") && has(&all, "t3"));
        assert!(!has(&all, "t4") && !has(&all, "t5") && !has(&all, "t1"));
        assert!(tree(&[]).is_empty());
    }

    /// A repository, and a helper whose checkout is on `name`.
    pub fn helper(name: &str) -> (Temp, Info) {
        let (t, w) = with_tree(name);
        // The checkouts of the tests are in the repository's own folder.
        std::fs::write(t.0.join(".git/info/exclude"), "/trees/\n").unwrap();
        let mut i = info("t5", Some("t2"), "done");
        i.name = Some("tests".into());
        label(&mut i, "worktree", &w.path.to_string_lossy());
        label(&mut i, "branch", name);
        label(&mut i, "origin", &t.0.to_string_lossy());
        (t, i)
    }

    pub fn commit_in(i: &Info, file: &str) {
        let at = PathBuf::from(&i.labels["worktree"]);
        std::fs::write(at.join(file), "more\n").unwrap();
        run(&at, &["add", "-A"]);
        run(&at, &["commit", "-q", "-m", file]);
    }

    #[test]
    fn sees_what_a_helper_made() {
        let (t, i) = helper("helper-work");
        let first = work(&i).unwrap();
        assert_eq!((first.commits, first.into.as_str()), (0, "main"));
        commit_in(&i, "b.txt");
        commit_in(&i, "c.txt");
        std::fs::write(format!("{}/d.txt", i.labels["worktree"]), "x").unwrap();
        let w = work(&i).unwrap();
        assert_eq!((w.commits, w.held.changed.len()), (2, 1));
        assert!(!w.same(&first) && w.same(&w));
        // What it was started from counts, not the main branch.
        run(&t.0, &["switch", "-q", "-c", "feat"]);
        write(&t, "e.txt", "e\n");
        run(&t.0, &["add", "-A"]);
        run(&t.0, &["commit", "-q", "-m", "e"]);
        let w = work(&i).unwrap();
        assert_eq!((w.commits, w.into.as_str()), (2, "feat"));
        std::fs::remove_dir_all(&i.labels["worktree"]).unwrap();
        assert_eq!(work(&i).unwrap_err(), "Its worktree is gone");
        assert!(work(&info("t6", Some("t2"), "idle")).is_err());
    }
}
