//! What a chat's turns do to the files: a snapshot before and after each
//! one (`snapshots.rs`), changes that are undone and done again. A thread
//! does it, so the chat never waits for the disk; only the message that
//! starts a turn waits a moment, until the files are kept as they were.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use super::host::now_ms;
use super::model::Changes;
use super::tools;
use crate::snapshots::{self, Folder, Snap, Step};

/// The first snapshot of a big folder reads all of it.
const FIRST: Duration = Duration::from_secs(60);
const LIMIT: Duration = Duration::from_secs(5);
/// Files of many turns may go back at once.
const BACK: Duration = Duration::from_secs(30);
/// Where snapshots fail twice in a row they are left alone for a while.
const REST: Duration = Duration::from_secs(300);
/// The chat lists so many files of a turn.
const LISTED: usize = 300;

/// What the chat wants done.
#[derive(Clone, Debug, PartialEq)]
pub enum Job {
    /// Get ready.
    Warm,
    /// This turn starts.
    Before(String),
    /// It is over.
    After {
        turn: String,
        /// The item it ended with, and the agent's name for this point.
        end: String,
        point: String,
        /// The files its tools say they changed.
        own: Vec<String>,
    },
    /// Undoes what the item `id` says, or does it again when it is undone.
    Undo {
        id: String,
        point: String,
        changes: Box<Changes>,
    },
    /// Undoes several turns, the newest first.
    Back(Vec<Step>),
    /// Writes down how the turn that ended at this point is now.
    Write(String, Box<Changes>),
    /// Looks up what was written down about turns.
    Recall(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Done {
    /// The files are kept as they were before the turn, or can't be.
    Before(String, bool),
    After(String, Box<Changes>),
    Undo(String, Result<Box<Changes>, String>),
    Back(Result<Box<Changes>, String>),
    Recall(Vec<(String, Changes)>),
    /// The thread is gone, there won't be snapshots.
    Gone,
}

/// The chat's side: what it asked for and still waits for.
#[derive(Debug, Default)]
pub struct Files {
    /// For the thread.
    pub jobs: Vec<Job>,
    pub turn: Option<Turn>,
    /// What was written for the agent waits until the files are kept.
    pub held: bool,
    /// The conversation goes back, and its files first.
    pub going_back: bool,
    /// Something is being undone.
    pub busy: bool,
    pub gone: bool,
}

/// The running turn.
#[derive(Debug, PartialEq)]
pub struct Turn {
    pub id: String,
    /// How many items the chat had before it.
    pub from: usize,
    /// The files are kept as they were before it.
    pub kept: bool,
}

/// How the thread learns what is going on around it.
#[derive(Clone, Copy)]
pub struct Around {
    /// The person wants snapshots.
    pub wanted: fn() -> bool,
    /// Another agent worked in this checkout since then (Unix seconds).
    pub company: fn(&Path, u64) -> bool,
}

impl Around {
    pub fn real() -> Around {
        Around {
            wanted: || crate::config::UserLayer::load().config.chat_snapshots,
            company,
        }
    }
}

/// Another agent works in this checkout, or did since `since`: what changed
/// meanwhile isn't all this chat's.
fn company(top: &Path, since: u64) -> bool {
    let me = std::env::var("RING_TERMINAL_ID").unwrap_or_default();
    let list = crate::tui::agents::core().and_then(|c| {
        let all = c.call(crate::daemon::proto::Op::Ls { all: false });
        all.map_err(|e| e.message)
    });
    let Ok(all) = list else { return false };
    let all: Vec<crate::daemon::proto::Info> = serde_json::from_value(all).unwrap_or_default();
    all.iter().any(|i| {
        let works = |s: &crate::engine::status::Report| {
            s.state == "working" || s.state == "blocked" || i.status_at >= since
        };
        i.id != me
            && i.state == "live"
            && i.status.as_ref().is_some_and(works)
            && Path::new(i.where_.as_ref().unwrap_or(&i.cwd)).starts_with(top)
    })
}

/// A line about a turn, beside the snapshots.
#[derive(Serialize)]
struct Note<'a> {
    point: &'a str,
    changes: &'a Changes,
}

/// The files before a turn.
struct Start {
    turn: String,
    top: PathBuf,
    snap: Snap,
    /// Unix seconds.
    at: u64,
}

struct Keeper {
    state: PathBuf,
    cwd: PathBuf,
    around: Around,
    start: Option<Start>,
    failed: u32,
    rest: Option<Instant>,
}

/// Tells the chat when the thread ends, however it does.
struct Leaving<F: Fn(Done)>(F);

impl<F: Fn(Done)> Drop for Leaving<F> {
    fn drop(&mut self) {
        (self.0)(Done::Gone);
    }
}

/// Starts the thread for a chat in `cwd`. It ends with the sender.
pub fn start(
    state: PathBuf,
    cwd: &str,
    around: Around,
    say: impl Fn(Done) + Send + 'static,
) -> Sender<Job> {
    let (tx, jobs) = channel();
    let cwd = PathBuf::from(cwd);
    let mut k = Keeper {
        state,
        cwd: cwd.canonicalize().unwrap_or(cwd),
        around,
        start: None,
        failed: 0,
        rest: None,
    };
    std::thread::spawn(move || {
        let say = Leaving(say);
        k.work(jobs, &say.0);
    });
    tx
}

impl Keeper {
    fn work(&mut self, jobs: Receiver<Job>, say: &impl Fn(Done)) {
        for job in jobs {
            match job {
                Job::Warm => self.warm(),
                Job::Before(turn) => {
                    let kept = self.before(&turn);
                    say(Done::Before(turn, kept));
                }
                Job::After {
                    turn,
                    end,
                    point,
                    own,
                } => {
                    if let Some(c) = self.after(&turn, &point, &own) {
                        say(Done::After(end, Box::new(c)));
                    }
                }
                Job::Undo { id, point, changes } => {
                    let result = self.undo(&point, *changes);
                    say(Done::Undo(id, result.map(Box::new)));
                }
                Job::Back(steps) => say(Done::Back(self.back(&steps).map(Box::new))),
                Job::Write(point, changes) => {
                    if let Ok(f) = self.folder() {
                        write(&f, &point, &changes);
                    }
                }
                Job::Recall(points) => say(Done::Recall(self.recall(points))),
            }
        }
    }

    fn folder(&self) -> Result<Folder, String> {
        Folder::open(&self.state, &self.cwd)
    }

    fn warm(&mut self) {
        snapshots::sweep(&self.state, SystemTime::now());
        if (self.around.wanted)() {
            // A failure shows again when a turn starts.
            let _ = self.folder().and_then(|f| f.take(FIRST));
        }
    }

    /// Counts failures: a folder that is too big is slow each time.
    fn tried<T>(&mut self, r: Result<T, String>) -> Option<T> {
        match r {
            Ok(v) => {
                self.failed = 0;
                Some(v)
            }
            Err(_) => {
                self.failed += 1;
                if self.failed >= 2 {
                    self.failed = 0;
                    self.rest = Some(Instant::now() + REST);
                }
                None
            }
        }
    }

    fn before(&mut self, turn: &str) -> bool {
        self.start = None;
        let resting = self.rest.is_some_and(|until| Instant::now() < until);
        if resting || !(self.around.wanted)() {
            return false;
        }
        let at = now_ms() / 1000;
        let kept = self.folder().and_then(|f| Ok((f.take(LIMIT)?, f.top)));
        self.start = self.tried(kept).map(|(snap, top)| Start {
            turn: turn.to_string(),
            top,
            snap,
            at,
        });
        self.start.is_some()
    }

    fn after(&mut self, turn: &str, point: &str, own: &[String]) -> Option<Changes> {
        let start = self.start.take().filter(|s| s.turn == turn)?;
        let made = self.changed(&start, point, own);
        self.tried(made)?
    }

    /// What the turn did; None when that can't be told.
    fn changed(
        &self,
        start: &Start,
        point: &str,
        own: &[String],
    ) -> Result<Option<Changes>, String> {
        let f = self.folder()?;
        if f.top != start.top {
            return Ok(None);
        }
        let to = f.take(LIMIT)?;
        if f.switched(&start.snap, &to) {
            return Ok(None);
        }
        let mut step = Step {
            from: start.snap.clone(),
            to,
            only: None,
        };
        // The agent's own files: from the project's top, or outside of it.
        let own: Vec<(PathBuf, Option<String>)> = own
            .iter()
            .map(|p| {
                let full = self.full(p);
                let inside = full.strip_prefix(&f.top).ok().and_then(Path::to_str);
                let inside = inside.map(String::from);
                (full, inside)
            })
            .collect();
        let inside: Vec<String> = own.iter().filter_map(|(_, p)| p.clone()).collect();
        let kept = f.has(&inside)?;
        let beside = own.iter().filter(|(full, p)| {
            let kept = p.as_ref().is_some_and(|p| kept.contains(p));
            !kept && full.symlink_metadata().is_ok()
        });
        let beside = beside.map(|(full, _)| self.shown(full)).collect();
        if (self.around.company)(&f.top, start.at) {
            step.only = Some(inside);
        }
        let c = Changes {
            beside,
            ..self.about(&f, step)?
        };
        write(&f, point, &c);
        Ok(Some(c))
    }

    /// The changed files of a step, for people.
    fn about(&self, f: &Folder, step: Step) -> Result<Changes, String> {
        let mut files = f.changes(&step)?;
        let more = files.len().saturating_sub(LISTED);
        files.truncate(LISTED);
        for d in &mut files {
            d.path = self.shown(&f.top.join(&d.path));
        }
        Ok(Changes {
            step,
            files,
            more,
            beside: Vec::new(),
            undone: None,
            told: false,
            left: Vec::new(),
        })
    }

    /// A file by the name the chat has for it.
    fn full(&self, path: &str) -> PathBuf {
        let full = match (path.strip_prefix("~/"), dirs::home_dir()) {
            (Some(rest), Some(home)) => home.join(rest),
            _ => self.cwd.join(path),
        };
        // Its folder may be somewhere else than it looks.
        let dir = full.parent().and_then(|d| d.canonicalize().ok());
        match (dir, full.file_name()) {
            (Some(dir), Some(name)) => dir.join(name),
            _ => full,
        }
    }

    fn shown(&self, full: &Path) -> String {
        tools::short_path(&full.to_string_lossy(), &self.cwd.to_string_lossy())
    }

    fn left(&self, f: &Folder, left: &[(String, &str)]) -> Vec<(String, String)> {
        let name = |p: &String| self.shown(&f.top.join(p));
        left.iter()
            .map(|(p, why)| (name(p), why.to_string()))
            .collect()
    }

    fn undo(&mut self, point: &str, c: Changes) -> Result<Changes, String> {
        let f = self.folder()?;
        let undoing = c.undone.is_none();
        let back = f.take_back(std::slice::from_ref(c.other_way()), BACK)?;
        let same = back.step.from.same_files(&back.step.to);
        if same && back.left.is_empty() {
            return Err(match undoing {
                true => "the files are already as they were before it".into(),
                false => "the files already have these changes".into(),
            });
        }
        let mut left = self.left(&f, &back.left);
        if undoing {
            let why = "there is no snapshot of it";
            left.extend(c.beside.iter().map(|p| (p.clone(), why.to_string())));
        }
        let mut c = Changes { left, ..c };
        if !same {
            c.undone = undoing.then_some(back.step);
        }
        write(&f, point, &c);
        Ok(c)
    }

    fn back(&mut self, steps: &[Step]) -> Result<Changes, String> {
        let f = self.folder()?;
        let back = f.take_back(steps, BACK)?;
        let c = Changes {
            left: self.left(&f, &back.left),
            ..self.about(&f, back.step)?
        };
        write(&f, "", &c);
        Ok(c)
    }

    fn recall(&self, points: Vec<String>) -> Vec<(String, Changes)> {
        #[derive(Deserialize)]
        struct Head {
            point: String,
        }
        #[derive(Deserialize)]
        struct Whole {
            changes: Changes,
        }
        let notes = self.folder().map(|f| f.notes()).unwrap_or_default();
        let mut open: HashSet<String> = points.into_iter().collect();
        let mut found = Vec::new();
        // The last word about each.
        for line in notes.iter().rev() {
            if open.is_empty() {
                break;
            }
            let head = serde_json::from_str::<Head>(line);
            let Some(point) = head.ok().and_then(|h| open.take(&h.point)) else {
                continue;
            };
            if let Ok(w) = serde_json::from_str::<Whole>(line) {
                found.push((point, w.changes));
            }
        }
        found
    }
}

/// A step of the chats in this folder by its name (`Step::name`), with
/// what is known about it besides.
pub fn step(f: &Folder, name: &str) -> Option<Step> {
    #[derive(Deserialize)]
    struct Whole {
        changes: Part,
    }
    #[derive(Deserialize)]
    struct Part {
        step: Step,
    }
    let tree = name.split("..").next().filter(|t| !t.is_empty())?;
    let notes = f.notes();
    let lines = notes.iter().rev().filter(|l| l.contains(tree));
    let steps = lines.filter_map(|l| serde_json::from_str::<Whole>(l).ok());
    steps.map(|w| w.changes.step).find(|s| s.name() == name)
}

/// Writes down what a turn did. Without a name for its point nobody asks
/// for that; which files are meant is needed all the same (`step`).
fn write(f: &Folder, point: &str, changes: &Changes) {
    let mut short;
    let mut changes = changes;
    if point.is_empty() {
        if changes.step.only.is_none() {
            return;
        }
        short = changes.clone();
        short.files.clear();
        changes = &short;
    }
    if let Ok(line) = serde_json::to_string(&Note { point, changes }) {
        // Then the chat just doesn't know it after a relaunch.
        let _ = f.note(&line);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::chat::model::Diff;
    use crate::review::repo::tests::{Temp, commit, repo, write};
    use crate::snapshots::tests::state;

    /// A turn that changed these files.
    pub fn changes(paths: &[&str]) -> Changes {
        let snap = |tree: &str| serde_json::from_value(serde_json::json!({ "tree": tree }));
        Changes {
            step: Step {
                from: snap("before").unwrap(),
                to: snap("after").unwrap(),
                only: None,
            },
            files: paths
                .iter()
                .map(|p| Diff::new(*p, vec!["@@ -1,1 +1,1 @@".into(), "-a".into(), "+b".into()]))
                .collect(),
            more: 0,
            beside: Vec::new(),
            undone: None,
            told: false,
            left: Vec::new(),
        }
    }

    struct Bench {
        jobs: Sender<Job>,
        done: Receiver<Done>,
        state: Temp,
        files: Temp,
    }

    const ALONE: Around = Around {
        wanted: || true,
        company: |_, _| false,
    };

    fn bench(name: &str, around: Around, cwd: &str) -> Bench {
        let files = repo(&format!("chat-{name}"));
        write(&files, "src/a.rs", "a\n");
        write(&files, "b.rs", "b\n");
        write(&files, ".gitignore", ".env\n");
        write(&files, ".env", "x\n");
        commit(&files);
        let state = state(&format!("chat-{name}"));
        let (tx, done) = channel();
        let cwd = files.0.join(cwd);
        let jobs = start(state.0.clone(), &cwd.to_string_lossy(), around, move |d| {
            drop(tx.send(d));
        });
        Bench {
            jobs,
            done,
            state,
            files,
        }
    }

    impl Bench {
        fn ask(&self, job: Job) -> Done {
            self.jobs.send(job).unwrap();
            self.done.recv_timeout(Duration::from_secs(60)).unwrap()
        }

        /// A turn in which `work` happens.
        fn turn(&self, id: &str, own: &[&str], work: impl FnOnce(&Temp)) -> Done {
            let kept = self.ask(Job::Before(id.into()));
            assert_eq!(kept, Done::Before(id.into(), true));
            work(&self.files);
            self.ask(Job::After {
                turn: id.into(),
                end: format!("end of {id}"),
                point: format!("p{id}"),
                own: own.iter().map(|p| p.to_string()).collect(),
            })
        }
    }

    fn after(d: Done) -> Changes {
        match d {
            Done::After(_, c) | Done::Undo(_, Ok(c)) | Done::Back(Ok(c)) => *c,
            d => panic!("{d:?}"),
        }
    }

    fn paths(c: &Changes) -> Vec<&str> {
        c.files.iter().map(|d| d.path.as_str()).collect()
    }

    #[test]
    fn a_turn_is_undone_and_done_again() {
        // The chat is in a folder of the project.
        let b = bench("undo", ALONE, "src");
        b.jobs.send(Job::Warm).unwrap();
        let read = |p: &str| std::fs::read_to_string(b.files.0.join(p)).unwrap_or_default();
        let top = b.files.0.to_string_lossy().into_owned();
        let outside = b.state.0.join("outside.txt");
        std::fs::write(&outside, "x\n").unwrap();
        let beside = outside.to_string_lossy().into_owned();
        let own = ["a.rs", "../.env", beside.as_str(), "../never.rs"];
        let c = after(b.turn("1", &own, |t| {
            write(t, "src/a.rs", "a2\n");
            write(t, ".env", "y\n");
            write(t, "made/by a command.txt", "m\n");
        }));
        let made = format!("{top}/made/by a command.txt");
        assert_eq!(paths(&c), [made.as_str(), "a.rs"]);
        assert_eq!(c.beside, [format!("{top}/.env"), beside.clone()]);
        let undo = |c: &Changes| {
            let changes = Box::new(c.clone());
            b.ask(Job::Undo {
                id: "e".into(),
                point: "p1".into(),
                changes,
            })
        };
        let undone = after(undo(&c));
        assert!(undone.undone.is_some());
        assert_eq!(undone.left.len(), 2, "the two without a snapshot");
        assert_eq!(
            (read("src/a.rs").as_str(), read(".env").as_str()),
            ("a\n", "y\n")
        );
        assert_eq!(read("made/by a command.txt"), "");
        // Another run of the chat finds it as it is.
        let Done::Recall(all) = b.ask(Job::Recall(vec!["p1".into(), "p9".into()])) else {
            panic!()
        };
        assert_eq!(all, [("p1".to_string(), undone.clone())]);
        // Done again, although the person went on elsewhere.
        write(&b.files, "b.rs", "mine\n");
        let again = after(undo(&undone));
        assert_eq!(
            (again.undone.is_some(), read("src/a.rs").as_str()),
            (false, "a2\n")
        );
        assert_eq!(read("b.rs"), "mine\n");
        // Somebody undid it by hand.
        write(&b.files, "src/a.rs", "a\n");
        std::fs::remove_dir_all(b.files.0.join("made")).unwrap();
        let Done::Undo(_, Err(why)) = undo(&again) else {
            panic!()
        };
        assert!(why.contains("already"), "{why}");
        write(&b.files, "src/a.rs", "something else\n");
        let c = after(undo(&again));
        assert_eq!((c.undone.is_some(), c.left[0].0.as_str()), (false, "a.rs"));
        assert_eq!(read("src/a.rs"), "something else\n");
        drop(b.jobs);
        assert_eq!(b.done.recv(), Ok(Done::Gone));
    }

    #[test]
    fn several_turns_go_back_at_once() {
        let b = bench("back", ALONE, "");
        let edit = |id: &str, text: &str| {
            let done = b.turn(id, &[], |t| write(t, "b.rs", text));
            after(done).step
        };
        let steps = vec![edit("1", "1\n"), edit("2", "2\n")];
        let back = after(b.ask(Job::Back(steps.into_iter().rev().collect())));
        let f = Folder::open(&b.state.0, &b.files.0).unwrap();
        assert_eq!(step(&f, &back.step.name()), Some(back.step.clone()));
        assert_eq!((paths(&back), back.files[0].added), (vec!["b.rs"], 1));
        let read = || std::fs::read_to_string(b.files.0.join("b.rs")).unwrap();
        assert_eq!(read(), "b\n");
        after(b.ask(Job::Undo {
            id: "b".into(),
            point: String::new(),
            changes: Box::new(back),
        }));
        assert_eq!(read(), "2\n");
    }

    #[test]
    fn a_turn_that_did_nothing_says_so() {
        let b = bench("nothing", ALONE, "");
        // It wrote a file and took it back.
        let c = after(b.turn("1", &["b.rs"], |_| {}));
        assert!(c.is_empty());
        // Another branch: what differs isn't what the turn did.
        assert_eq!(
            b.ask(Job::Before("2".into())),
            Done::Before("2".into(), true)
        );
        crate::review::repo::git(&b.files.0, &["checkout", "-q", "-b", "x"], None).unwrap();
        write(&b.files, "b.rs", "x\n");
        commit(&b.files);
        crate::review::repo::git(&b.files.0, &["checkout", "-q", "main"], None).unwrap();
        crate::review::repo::git(&b.files.0, &["merge", "-q", "x"], None).unwrap();
        let after = Job::After {
            turn: "2".into(),
            end: "e".into(),
            point: "p".into(),
            own: Vec::new(),
        };
        b.jobs.send(after).unwrap();
        // No word about it: the next answer is the next job's.
        assert_eq!(
            b.ask(Job::Before("3".into())),
            Done::Before("3".into(), true)
        );
    }

    #[test]
    fn with_another_agent_there_only_its_own_files_count() {
        let around = Around {
            company: |_, _| true,
            ..ALONE
        };
        let b = bench("company", around, "");
        let c = after(b.turn("1", &["b.rs"], |t| {
            write(t, "b.rs", "b2\n");
            write(t, "src/a.rs", "somebody else's\n");
        }));
        assert_eq!(paths(&c), ["b.rs"]);
        // A review of it knows that, too, also without a name for its end.
        let f = Folder::open(&b.state.0, &b.files.0).unwrap();
        let known = step(&f, &c.step.name()).unwrap();
        assert_eq!(known.only, Some(vec!["b.rs".into()]));
        assert_eq!(step(&f, "x..y"), None);
        let changes = Box::new(c);
        after(b.ask(Job::Undo {
            id: "e".into(),
            point: "p".into(),
            changes,
        }));
        let read = |p: &str| std::fs::read_to_string(b.files.0.join(p)).unwrap();
        assert_eq!(
            (read("b.rs"), read("src/a.rs")),
            ("b\n".into(), "somebody else's\n".into())
        );
    }

    #[test]
    fn nothing_is_kept_when_the_person_does_not_want_it() {
        let around = Around {
            wanted: || false,
            ..ALONE
        };
        let b = bench("unwanted", around, "");
        b.jobs.send(Job::Warm).unwrap();
        assert_eq!(
            b.ask(Job::Before("1".into())),
            Done::Before("1".into(), false)
        );
        assert_eq!(std::fs::read_dir(&b.state.0).unwrap().count(), 0);
    }
}
