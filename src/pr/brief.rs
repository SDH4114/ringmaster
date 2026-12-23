//! A pull request in a few words, for the window: the branch's in the row
//! above the changes and the sidebar's `pr`, those of a chat in the card
//! under its answer. GitHub is asked on a thread, and the answer kept for
//! a while.

use super::gh::{self, Decision, Merge, Pr, Run, State};
use super::hub::{self, Hub, Service};
use super::{local, source};
use crate::chat::pulls::Pull;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tone {
    /// Somebody has to do something.
    Bad,
    Busy,
    Good,
    #[default]
    Quiet,
}

#[derive(Clone, Debug, Default, PartialEq, Hash)]
pub struct Brief {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub added: usize,
    pub removed: usize,
    /// "2 failed", "approved", "merged".
    pub word: String,
    pub tone: Tone,
    /// How many checks went wrong, are over, still run. None count for one
    /// that is merged or closed.
    pub failed: usize,
    pub over: usize,
    pub running: usize,
    /// It can't be merged for something an agent can repair: failed
    /// checks, conflicts.
    pub broken: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Hash)]
pub enum Found {
    /// No GitHub here, or nothing to open one for.
    #[default]
    Nothing,
    /// The branch has commits and no pull request.
    CanOpen,
    /// The same on GitLab.
    CanOpenMerge,
    Pr(Brief),
}

impl Brief {
    fn of(pr: &Pr) -> Brief {
        let open = pr.state.is_open();
        let (failed, running) = (pr.count(Run::Failed), pr.count(Run::Pending));
        let (tone, word) = if !open {
            (Tone::Quiet, pr.state.label().to_lowercase())
        } else if failed > 0 {
            (Tone::Bad, format!("{failed} failed"))
        } else if pr.merge == Merge::Conflicts {
            (Tone::Bad, "conflicts".into())
        } else if pr.decision == Decision::Changes {
            (Tone::Bad, "changes asked".into())
        } else if running > 0 {
            (Tone::Busy, format!("{running} running"))
        } else if pr.state == State::Draft {
            (Tone::Quiet, "draft".into())
        } else if pr.decision == Decision::Approved {
            (Tone::Good, "approved".into())
        } else if pr.decision == Decision::Required {
            (Tone::Quiet, "in review".into())
        } else if pr.checks.is_empty() {
            (Tone::Quiet, "open".into())
        } else {
            (Tone::Good, "passed".into())
        };
        Brief {
            number: pr.number,
            title: pr.title.clone(),
            url: pr.url.clone(),
            added: pr.added as usize,
            removed: pr.removed as usize,
            word,
            tone,
            failed: if open { failed } else { 0 },
            over: match open {
                true => failed + pr.count(Run::Passed),
                false => 0,
            },
            running: if open { running } else { 0 },
            broken: open && (failed > 0 || pr.merge == Merge::Conflicts),
        }
    }

    pub fn service(&self) -> Service {
        Service::of_page(&self.url)
    }

    /// "#12", on GitLab "!12".
    pub fn name(&self) -> String {
        self.service().numbered(self.number)
    }

    /// For the sidebar: "#12 ✓".
    pub fn short(&self) -> String {
        let mark = match self.tone {
            Tone::Bad => "✗",
            Tone::Busy => "●",
            Tone::Good => "✓",
            Tone::Quiet => &self.word,
        };
        format!("{} {mark}", self.name())
    }
}

/// Asks GitHub or GitLab about `branch` of the checkout `root`.
fn ask(gh: &dyn Hub, root: &Path, branch: &str) -> Result<Found, String> {
    if local::origin(root).is_empty() {
        return Ok(Found::Nothing);
    }
    if let Some(pr) = gh.brief(source::pull_of(root, branch).as_deref())? {
        return Ok(Found::Pr(Brief::of(&pr)));
    }
    let base = crate::review::repo::base(root).unwrap_or_default();
    let base = base.trim_start_matches("origin/");
    let new = base != branch && local::commits(root, base).is_ok_and(|c| !c.is_empty());
    Ok(match (new, gh.service()) {
        (false, _) => Found::Nothing,
        (_, Service::GitHub) => Found::CanOpen,
        (_, Service::GitLab) => Found::CanOpenMerge,
    })
}

/// Who knows about a pull request of a chat: its address says it.
fn hub_of(root: &Path, pull: &Pull) -> Box<dyn Hub> {
    match pull {
        Pull::Opened(url) => hub::about(root, Some(url)),
        Pull::Pushed { .. } => hub::of(root),
    }
}

/// Asks GitHub about a pull request a chat opened, or about the branch it
/// pushed.
fn ask_about(gh: &dyn Hub, root: &Path, pull: &Pull) -> Result<Found, String> {
    let home = local::home(root, pull);
    if home != root {
        return ask_about(&*hub_of(&home, pull), &home, pull);
    }
    let (to, branch) = match pull {
        Pull::Opened(url) => {
            let pr = gh.brief(Some(url))?;
            return Ok(pr.map_or(Found::Nothing, |pr| Found::Pr(Brief::of(&pr))));
        }
        Pull::Pushed { to, branch } => (to, branch),
    };
    if !local::is_remote(root, to) {
        // It pushed from another folder.
        return Ok(Found::Nothing);
    }
    if local::look(root, None).branch.as_deref() == Some(branch) {
        return ask(gh, root, branch);
    }
    let pr = match gh.brief(Some(branch)) {
        Err(e) if e.starts_with(gh::NONE) => None,
        r => r?,
    };
    Ok(pr.map_or(Found::Nothing, |pr| Found::Pr(Brief::of(&pr))))
}

/// How long an answer is good for.
fn keeps(found: &Result<Found, String>) -> Duration {
    Duration::from_secs(match found {
        Ok(Found::Pr(b)) if b.running > 0 => 45,
        Ok(Found::Pr(b)) if b.word == "merged" || b.word == "closed" => 600,
        Ok(Found::Pr(_)) => 120,
        // A commit makes the difference, and it's a look at Git.
        Ok(_) => 60,
        // No gh, not signed in, no network.
        Err(_) => 300,
    })
}

/// Checks start a few seconds after a push: so often, and so many times,
/// is one looked at that a turn just changed.
const SOON: Duration = Duration::from_secs(15);
const LOOKS: u8 = 4;

struct Entry {
    branch: String,
    found: Found,
    /// Ask again then.
    until: Instant,
    running: bool,
    /// Looks left before it is as it is.
    soon: u8,
}

/// `gh`s at work at the same time.
const AT_ONCE: usize = 3;

/// A folder, and which pull request: one of a chat, or the one of the
/// branch that is checked out there.
type Key = (PathBuf, Option<Pull>);

#[derive(Default)]
struct Known(HashMap<Key, Entry>);

impl Known {
    /// What is known, and whether to ask again now (the caller does).
    fn look(&mut self, key: &Key, branch: &str, now: Instant) -> (Found, bool) {
        let busy = self.0.values().filter(|e| e.running).count() >= AT_ONCE;
        let e = self.0.entry(key.clone()).or_insert_with(|| Entry {
            branch: branch.into(),
            found: Found::Nothing,
            until: now,
            running: false,
            soon: 0,
        });
        if e.branch != branch {
            (e.branch, e.found, e.until) = (branch.into(), Found::Nothing, now);
        }
        let ask = !busy && !e.running && now >= e.until;
        e.running |= ask;
        (e.found.clone(), ask)
    }

    fn answer(&mut self, key: &Key, branch: &str, r: Result<Found, String>, now: Instant) {
        let Some(e) = self.0.get_mut(key) else {
            return;
        };
        e.running = false;
        // Another branch by now: its own question comes with the next look.
        if e.branch != branch {
            return;
        }
        e.until = now + keeps(&r);
        // Offline: the last answer is better than none.
        let Ok(found) = r else {
            e.soon = 0;
            return;
        };
        e.found = found;
        if e.soon > 0 {
            e.soon -= 1;
            e.until = e.until.min(now + SOON);
        }
    }

    /// When there may be news about it; None: it is as it is.
    fn again(&self, key: &Key, now: Instant) -> Option<Instant> {
        let e = self.0.get(key)?;
        if e.running {
            // The answer comes by itself.
            return Some(now + SOON);
        }
        let busy = matches!(&e.found, Found::Pr(b) if b.running > 0);
        // Not asked yet: too many at once.
        (busy || e.soon > 0 || e.until <= now).then_some(e.until.max(now + SOON / 5))
    }

    fn forget(&mut self, root: &Path, now: Instant) {
        let here = self.0.iter_mut().filter(|((r, _), _)| r.starts_with(root));
        here.for_each(|(_, e)| e.until = now);
    }
}

static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Default::default);

/// What is known about the branch checked out in `root`. Asks when that is
/// old and calls `done` with the answer in.
pub fn cached(root: &Path, branch: &str, done: impl FnOnce() + Send + 'static) -> Found {
    look((root.into(), None), branch, done).0
}

/// What is known about a pull request of a chat in `root`, and when there
/// may be news (None: when somebody does something).
pub fn about(
    root: &Path,
    pull: &Pull,
    done: impl FnOnce() + Send + 'static,
) -> (Found, Option<Instant>) {
    look((root.into(), Some(pull.clone())), "", done)
}

/// A turn just opened it or pushed to it: its checks start any moment.
pub fn touched(root: &Path, pull: &Pull) {
    let now = Instant::now();
    if let Ok(mut known) = KNOWN.lock() {
        let key = (root.into(), Some(pull.clone()));
        known.look(&key, "", now);
        if let Some(e) = known.0.get_mut(&key) {
            (e.until, e.soon, e.running) = (now, LOOKS, false);
        }
    }
}

fn look(key: Key, branch: &str, done: impl FnOnce() + Send + 'static) -> (Found, Option<Instant>) {
    let Ok(mut known) = KNOWN.lock() else {
        return Default::default();
    };
    let now = Instant::now();
    let (found, wanted) = known.look(&key, branch, now);
    let again = known.again(&key, now);
    drop(known);
    if wanted {
        let branch = branch.to_string();
        std::thread::spawn(move || {
            let (root, pull) = &key;
            let r = match pull {
                Some(p) => ask_about(&*hub_of(root, p), root, p),
                None => ask(&*hub::of(root), root, &branch),
            };
            if let Ok(mut known) = KNOWN.lock() {
                known.answer(&key, &branch, r, Instant::now());
            }
            done();
        });
    }
    (found, again)
}

/// Something changed there: the next look asks again.
pub fn forget(root: &Path) {
    if let Ok(mut known) = KNOWN.lock() {
        known.forget(root, Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::super::gh::tests as g;
    use super::*;
    use crate::review::repo::git;
    use crate::review::repo::tests::{commit, repo, write};

    #[test]
    fn the_worst_news_is_the_word() {
        let mut pr = gh::parse(&g::sample());
        let word = |pr: &Pr| Brief::of(pr).word;
        assert_eq!(Brief::of(&pr).short(), "#12 ✗");
        assert_eq!(word(&pr), "1 failed");
        pr.checks.retain(|c| c.run != Run::Failed);
        assert_eq!(word(&pr), "changes asked");
        pr.decision = Decision::Required;
        assert_eq!(Brief::of(&pr).short(), "#12 ●");
        pr.checks.retain(|c| c.run == Run::Passed);
        assert_eq!(Brief::of(&pr).short(), "#12 in review");
        pr.decision = Decision::None;
        assert_eq!(word(&pr), "passed");
        pr.state = State::Draft;
        assert_eq!(word(&pr), "draft");
        // Closed: how its checks went doesn't matter any more.
        let mut old = gh::parse(&g::sample());
        old.state = State::Merged;
        assert_eq!(Brief::of(&old).short(), "#12 merged");
    }

    #[test]
    fn a_branch_with_commits_can_have_one() {
        let hub = repo("brief-hub");
        write(&hub, "a.txt", "one\n");
        commit(&hub);
        let t = repo("brief");
        let d = g::temp("brief");
        let gh = g::fake(&d);
        let run = |args: &[&str]| git(&t.0, args, None).unwrap();
        // No origin: gh isn't even started.
        assert_eq!(ask(&gh, &t.0, "main"), Ok(Found::Nothing));
        assert!(!d.join("calls").exists());
        run(&["remote", "add", "origin", &hub.0.to_string_lossy()]);
        run(&["fetch", "-q", "origin"]);
        run(&["reset", "-q", "--hard", "origin/main"]);
        std::fs::write(d.join("pr-view.err"), "no pull requests found for branch").unwrap();
        assert_eq!(ask(&gh, &t.0, "main"), Ok(Found::Nothing));
        run(&["switch", "-q", "-c", "fold"]);
        assert_eq!(ask(&gh, &t.0, "fold"), Ok(Found::Nothing));
        run(&["commit", "-q", "--allow-empty", "-m", "Fold"]);
        assert_eq!(ask(&gh, &t.0, "fold"), Ok(Found::CanOpen));
        std::fs::remove_file(d.join("pr-view.err")).unwrap();
        std::fs::write(d.join("pr-view"), g::sample().to_string()).unwrap();
        let Ok(Found::Pr(b)) = ask(&gh, &t.0, "fold") else {
            panic!("no pull request");
        };
        assert_eq!((b.number, &*b.word), (12, "1 failed"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn github_is_asked_once_in_a_while() {
        let mut k = Known::default();
        let key = |p: &str| (PathBuf::from(p), None);
        let (a, t) = (&key("/a"), Instant::now());
        let after = |secs| t + Duration::from_secs(secs);
        let pr = |word: &str, tone| {
            Found::Pr(Brief {
                number: 1,
                title: String::new(),
                word: word.into(),
                tone,
                running: usize::from(tone == Tone::Busy),
                ..Brief::default()
            })
        };
        assert_eq!(k.look(a, "x", t), (Found::Nothing, true));
        // Being asked already.
        assert_eq!(k.look(a, "x", t), (Found::Nothing, false));
        let running = pr("1 running", Tone::Busy);
        k.answer(a, "x", Ok(running.clone()), t);
        assert_eq!(k.look(a, "x", after(44)), (running.clone(), false));
        assert_eq!(k.look(a, "x", after(45)), (running.clone(), true));
        // No network: what was known stays.
        k.answer(a, "x", Err("offline".into()), after(46));
        assert_eq!(k.look(a, "x", after(300)), (running.clone(), false));
        k.forget(Path::new("/a"), after(300));
        assert_eq!(k.look(a, "x", after(300)), (running, true));
        // Another branch: nothing is known, and the answer about the old
        // one is not about this one.
        assert_eq!(k.look(a, "y", after(301)), (Found::Nothing, false));
        k.answer(a, "x", Ok(Found::CanOpen), after(302));
        assert_eq!(k.look(a, "y", after(302)), (Found::Nothing, true));
        // Not everything at once.
        for (p, asks) in [("/b", true), ("/c", true), ("/d", false)] {
            assert_eq!(k.look(&key(p), "x", after(303)).1, asks, "{p}");
        }
        k.answer(a, "y", Ok(Found::CanOpen), after(304));
        assert!(k.look(&key("/d"), "x", after(304)).1);
    }

    #[test]
    fn a_pull_request_of_a_chat_is_watched_until_its_checks_are_over() {
        let mut k = Known::default();
        let t = Instant::now();
        let at = |secs| t + Duration::from_secs(secs);
        let pull = Pull::Opened("https://github.com/ana/shop/pull/12".into());
        let key = &(PathBuf::from("/a"), Some(pull));
        assert_eq!(k.again(key, t), None);
        assert!(k.look(key, "", t).1);
        k.0.get_mut(key).unwrap().soon = 3;
        assert!(k.again(key, t).is_some(), "the answer is on its way");
        let found = |running| {
            Found::Pr(Brief {
                running,
                ..Brief::default()
            })
        };
        // No checks yet: they may be about to start.
        k.answer(key, "", Ok(found(0)), t);
        assert_eq!(k.again(key, t), Some(at(15)));
        assert!(!k.look(key, "", at(14)).1 && k.look(key, "", at(15)).1);
        k.answer(key, "", Ok(found(2)), at(16));
        assert_eq!(k.again(key, at(16)), Some(at(31)));
        k.look(key, "", at(31));
        k.answer(key, "", Ok(found(2)), at(31));
        // Now at the usual pace, as long as they run.
        k.look(key, "", at(46));
        k.answer(key, "", Ok(found(1)), at(46));
        assert_eq!(k.again(key, at(46)), Some(at(91)));
        k.look(key, "", at(91));
        k.answer(key, "", Ok(found(0)), at(91));
        assert_eq!(k.again(key, at(91)), None);
        // It isn't the one of the branch there.
        assert_eq!(
            k.look(&(PathBuf::from("/a"), None), "x", at(92)).0,
            Found::Nothing
        );
    }

    #[test]
    fn a_pushed_branch_has_the_pull_request_of_its_name() {
        let hub = repo("brief-push-hub");
        write(&hub, "a.txt", "one\n");
        commit(&hub);
        let t = repo("brief-push");
        let d = g::temp("brief-push");
        let gh = g::fake(&d);
        let run = |args: &[&str]| git(&t.0, args, None).unwrap();
        let to = hub.0.to_string_lossy().into_owned();
        run(&["remote", "add", "origin", &to]);
        run(&["fetch", "-q", "origin"]);
        run(&["reset", "-q", "--hard", "origin/main"]);
        let pushed = |to: &str, branch: &str| Pull::Pushed {
            to: to.into(),
            branch: branch.into(),
        };
        // Somebody else's repository: gh isn't even started.
        let other = pushed("github.com:ana/other.git", "fold");
        assert_eq!(ask_about(&gh, &t.0, &other), Ok(Found::Nothing));
        assert!(!d.join("calls").exists());
        std::fs::write(d.join("pr-view"), g::sample().to_string()).unwrap();
        let calls = |p: &Pull| {
            let _ = std::fs::remove_file(d.join("calls"));
            let Ok(Found::Pr(b)) = ask_about(&gh, &t.0, p) else {
                panic!("no pull request");
            };
            assert_eq!((b.failed, b.over, b.running, b.broken), (1, 2, 2, true));
            assert_eq!((b.added, b.removed), (30, 4));
            std::fs::read_to_string(d.join("calls")).unwrap()
        };
        assert!(calls(&pushed(&to, "fold")).contains("pr view fold --json"));
        assert!(calls(&pushed(&to, "main")).contains("pr view --json"));
        let url = "https://github.com/ana/shop/pull/12";
        let opened = calls(&Pull::Opened(url.into()));
        assert!(opened.contains(&format!("pr view {url} --json")));
        std::fs::write(
            d.join("pr-view.err"),
            "no pull requests found for branch \"x\"",
        )
        .unwrap();
        assert_eq!(ask_about(&gh, &t.0, &pushed(&to, "x")), Ok(Found::Nothing));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_merge_request_has_its_mark() {
        use super::super::glab::tests as lab;
        let hub = repo("brief-lab-hub");
        write(&hub, "a.txt", "one\n");
        commit(&hub);
        let t = repo("brief-lab");
        let d = g::temp("brief-lab");
        let gl = lab::fake(&d);
        lab::project(&d);
        let run = |args: &[&str]| git(&t.0, args, None).unwrap();
        let to = hub.0.to_string_lossy().into_owned();
        run(&["remote", "add", "origin", &to]);
        run(&["fetch", "-q", "origin"]);
        run(&["reset", "-q", "--hard", "origin/main"]);
        let Ok(Found::Pr(b)) = ask_about(
            &gl,
            &t.0,
            &Pull::Pushed {
                to: to.clone(),
                branch: "feat/fold".into(),
            },
        ) else {
            panic!("no merge request");
        };
        assert_eq!((b.short(), b.word.as_str()), ("!12 ✗".into(), "1 failed"));
        assert_eq!((b.added, b.removed, b.over), (30, 4, 2));
        // A branch without one.
        lab::answer(&d, "projects/7/merge_requests", &serde_json::json!([]));
        std::fs::remove_file(d.join("calls")).unwrap();
        git(&d, &["init", "-q", "-b", "fold"], None).unwrap();
        run(&["switch", "-q", "-c", "fold"]);
        write(&t, "b.txt", "x\n");
        commit(&t);
        assert_eq!(ask(&gl, &t.0, "fold"), Ok(Found::CanOpenMerge));
        let _ = std::fs::remove_dir_all(d);
    }
}
