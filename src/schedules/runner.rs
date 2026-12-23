//! Starts what is due and follows it to its end: a thread of the core, so
//! it works without a window too.

use super::store::{self, Book, How, Run, Schedule};
use super::when::{When, Zone};
use crate::config::UserLayer;
use crate::daemon::proto::{self, Info};
use crate::profiles;
use crate::projectsetup;
use crate::worktree;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, SystemTime};

/// The longest sleep while a schedule is on: time that the computer slept
/// isn't counted by a timer.
const LOOK: Duration = Duration::from_secs(60);
/// While an agent that says nothing about itself is at it.
const LOOK_SOON: Duration = Duration::from_secs(5);
/// How long an agent may take to its first word about the work.
const FIRST_WORD: i64 = 3 * 60;
const CHECK: Duration = Duration::from_secs(60);
/// Runs of a schedule whose terminals stay open.
const OPEN: usize = 3;

pub enum Msg {
    /// A terminal did something, or a file changed.
    Look,
    /// The person wants this one now.
    Run(String),
    Renamed(String, String),
    /// It is under way, or it didn't come to that.
    Began(Box<Run>),
}

/// The core, as far as it is needed here.
pub trait Host: Send + Sync + 'static {
    /// The terminals; whether each is busy.
    fn terminals(&self) -> Vec<(Info, bool)>;
    fn start(&self, run: proto::Run) -> Result<String, String>;
    fn end(&self, terminal: &str);
    /// Gives it a tab in the space of `folder`, if there is a window.
    fn show(&self, terminal: &str, folder: &Path);
    fn launch(&self, s: &Schedule, run: &mut Run) -> Result<(), (How, String)> {
        let (user, agents) = (UserLayer::load(), profiles::load());
        launch(self, &user, agents, s, run)
    }
}

pub struct Runner {
    host: Arc<dyn Host>,
    tx: Sender<Msg>,
    file: PathBuf,
    state: PathBuf,
    zone: Zone,
    /// Held while this core is the one that runs schedules.
    lock: Option<std::fs::File>,
    stamp: Option<(SystemTime, u64)>,
    all: Vec<Schedule>,
    wanted: Vec<String>,
    renamed: Vec<(String, String)>,
    book: Book,
    /// As it is in its file.
    saved: Book,
}

impl Runner {
    pub fn new(host: Arc<dyn Host>, tx: Sender<Msg>, file: PathBuf, state: PathBuf) -> Runner {
        Runner {
            host,
            tx,
            file,
            state,
            zone: Zone::Local,
            lock: None,
            stamp: None,
            all: Vec::new(),
            wanted: Vec::new(),
            renamed: Vec::new(),
            book: Book::default(),
            saved: Book::default(),
        }
    }

    /// Works until the core ends.
    pub fn serve(mut self, rx: &Receiver<Msg>) {
        loop {
            let first = match self.step(now()) {
                Some(wait) => rx.recv_timeout(wait),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match first {
                Ok(m) => self.take(m),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            while let Ok(m) = rx.try_recv() {
                self.take(m);
            }
        }
    }

    fn take(&mut self, m: Msg) {
        match m {
            Msg::Look => {}
            Msg::Run(name) => self.wanted.push(name),
            Msg::Renamed(old, new) => self.renamed.push((old, new)),
            Msg::Began(run) => {
                if let Some(r) = self.book.run(run.id) {
                    *r = *run;
                }
            }
        }
    }

    /// Does what there is to do; how long there is nothing (None: until
    /// somebody calls).
    fn step(&mut self, now: i64) -> Option<Duration> {
        self.read_file();
        if self.lock.is_none() {
            let asked = !self.wanted.is_empty() || !self.renamed.is_empty();
            if !asked && !self.all.iter().any(|s| s.on) {
                return None;
            }
            // Another core still has them.
            self.lock = lock(&self.state);
            if self.lock.is_none() {
                return Some(LOOK_SOON);
            }
            self.open_book(now);
        }
        for (old, new) in std::mem::take(&mut self.renamed) {
            self.book.rename(&old, &new);
        }
        // First how the others ended: the next one waits for that.
        let soon = self.follow(now);
        for name in std::mem::take(&mut self.wanted) {
            if let Some(s) = self.all.iter().find(|s| s.name == name).cloned() {
                self.begin(s, None, now);
            }
        }
        for d in self.book.due(&self.all, now, self.zone) {
            if d.missed {
                let mut run = started(&d.schedule, Some(d.at), now);
                run.how = How::Missed;
                run.ended = Some(now);
                run.says = "The computer or Ringmaster was off".into();
                self.book.add(run);
            } else {
                self.begin(d.schedule, Some(d.at), now);
            }
        }
        self.save();
        let on = self.all.iter().filter(|s| s.on);
        let next = on
            .filter_map(|s| When::parse(&s.when).ok()?.next(now, self.zone))
            .map(|t| Duration::from_secs(t.abs_diff(now)).min(LOOK));
        next.chain(soon.then_some(LOOK_SOON)).min()
    }

    fn read_file(&mut self) {
        let meta = std::fs::metadata(&self.file).ok();
        let stamp = meta.and_then(|m| Some((m.modified().ok()?, m.len())));
        if stamp != self.stamp {
            self.stamp = stamp;
            let (all, bad) = store::load(&self.file);
            for b in bad {
                eprintln!("ring core: schedules.toml: {b}");
            }
            self.all = all;
        }
    }

    /// The history from before this core. Its terminals are gone, and the
    /// new ones count from 1 again.
    fn open_book(&mut self, now: i64) {
        self.book = Book::load(&store::book_path(&self.state));
        self.saved = self.book.clone();
        for r in &mut self.book.runs {
            r.terminal.clear();
            if r.how.active() {
                end(r, How::Stopped, "Ringmaster's core ended", now);
            }
        }
    }

    fn save(&mut self) {
        if self.book == self.saved {
            return;
        }
        match self.book.save(&store::book_path(&self.state)) {
            Ok(()) => self.saved = self.book.clone(),
            Err(e) => eprintln!("ring core: {e}"),
        }
    }

    fn begin(&mut self, s: Schedule, due: Option<i64>, now: i64) {
        let mut run = started(&s, due, now);
        let before = self.book.of(&s.name).rfind(|r| r.how.active());
        if let Some(how) = before.map(|r| r.how) {
            let why = match how {
                How::Waiting => "The run before waits for your answer",
                _ => "The run before is still at work",
            };
            end(&mut run, How::Skipped, why, now);
            self.book.add(run);
            return;
        }
        self.tidy(&s.name);
        run.id = self.book.add(run.clone());
        let (host, tx) = (self.host.clone(), self.tx.clone());
        std::thread::spawn(move || {
            if let Err((how, why)) = host.launch(&s, &mut run) {
                end(&mut run, how, &why, self::now());
            }
            let _ = tx.send(Msg::Began(Box::new(run)));
        });
    }

    /// Ends the terminals of older runs that are over, unless somebody went
    /// on in them. Their conversations can be opened again.
    fn tidy(&mut self, name: &str) {
        let open = |r: &&mut Run| r.schedule == name && !r.terminal.is_empty();
        let runs = self.book.runs.iter_mut().rev().filter(open);
        let old: Vec<&mut Run> = runs.skip(OPEN - 1).collect();
        if old.is_empty() {
            return;
        }
        let there = self.host.terminals();
        for r in old {
            match there.iter().find(|(i, _)| i.id == r.terminal) {
                None => r.terminal.clear(),
                Some((i, _)) if r.ended.is_some() && i.status_at == r.status_at => {
                    self.host.end(&r.terminal);
                    r.terminal.clear();
                }
                Some(_) => {}
            }
        }
    }

    /// Writes down how the runs get on. Whether to look again soon: an
    /// agent that doesn't report ends without a word.
    fn follow(&mut self, now: i64) -> bool {
        let ours =
            |r: &&mut Run| !r.terminal.is_empty() && (r.how.active() || r.how == How::Started);
        let mut runs = self.book.runs.iter_mut().filter(ours).peekable();
        if runs.peek().is_none() {
            return false;
        }
        let there = self.host.terminals();
        let mut soon = false;
        for r in runs {
            match there.iter().find(|(i, _)| i.id == r.terminal) {
                Some((i, busy)) => {
                    look(r, i, *busy, now);
                    let quiet = i.status.as_ref().is_none_or(|s| s.state == "idle");
                    soon |= r.how.active() && quiet;
                }
                None => {
                    r.terminal.clear();
                    if r.how.active() {
                        end(r, How::Stopped, "Its terminal was closed", now);
                    }
                }
            }
        }
        soon
    }
}

/// What the terminal of a run says about it.
fn look(r: &mut Run, i: &Info, busy: bool, now: i64) {
    let report = i.status.as_ref();
    if let Some(s) = report.filter(|s| !s.session.is_empty()) {
        r.session = s.session.clone();
    }
    let says = report.map_or("", |s| &s.msg);
    let at_it = matches!(r.how, How::Working | How::Waiting);
    if i.state != "live" {
        return match i.exit_code {
            _ if r.how == How::Started => {}
            _ if at_it => end(r, How::Stopped, "Its terminal was closed", now),
            Some(0) => end(r, How::Done, "", now),
            Some(n) => end(r, How::Failed, &format!("It ended with code {n}"), now),
            None => end(r, How::Failed, "It ended", now),
        };
    }
    let how = match report.map(|s| s.state.as_str()) {
        Some("working") => How::Working,
        Some("blocked") => How::Waiting,
        Some("done") => How::Done,
        Some("error") => How::Failed,
        Some(_) if at_it => return end(r, How::Stopped, "It was stopped", now),
        _ if at_it || busy || now - r.started < FIRST_WORD => return,
        _ => How::Started,
    };
    if how.active() || how == How::Started {
        r.how = how;
        r.says = short(says);
    } else {
        r.status_at = i.status_at;
        end(r, how, says, now);
    }
}

fn end(r: &mut Run, how: How, says: &str, now: i64) {
    (r.how, r.says, r.ended) = (how, short(says), Some(now));
}

fn short(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    crate::tui::head(&line, 240)
}

fn started(s: &Schedule, due: Option<i64>, now: i64) -> Run {
    Run {
        schedule: s.name.clone(),
        due,
        started: now,
        agent: s.agent.clone(),
        folder: s.dir(),
        ..Run::default()
    }
}

fn now() -> i64 {
    (crate::chat::host::now_ms() / 1000) as i64
}

/// The lock of the state folder; None: somebody else has it.
fn lock(state: &Path) -> Option<std::fs::File> {
    use std::os::fd::AsRawFd;
    std::fs::create_dir_all(state).ok()?;
    let mut how = std::fs::OpenOptions::new();
    let path = state.join("schedule-runs.lock");
    let file = how.create(true).append(true).open(path).ok()?;
    // SAFETY: a call on a descriptor we hold; std opens it close-on-exec,
    // so no terminal keeps the lock.
    let got = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    (got == 0).then_some(file)
}

/// A name for the branch of a run: "morning-review-1223-0900".
fn branch_of(name: &str, stamp: &str) -> String {
    let plain = |c: char| if c.is_alphanumeric() { c } else { ' ' };
    let words: String = name.to_lowercase().chars().map(plain).collect();
    let mut all: Vec<&str> = words.split_whitespace().take(6).collect();
    if all.is_empty() {
        all.push("schedule");
    }
    all.push(stamp);
    all.join("-")
}

/// The check, the worktree, the agent. `run` keeps what was made even when
/// it goes no further.
fn launch(
    host: &(impl Host + ?Sized),
    user: &UserLayer,
    agents: (Vec<profiles::Profile>, Vec<String>),
    s: &Schedule,
    run: &mut Run,
) -> Result<(), (How, String)> {
    let failed = |e: String| (How::Failed, e);
    let cfg = &user.config;
    let shell = crate::engine::shell::script_shell(&cfg.shell);
    let dir = s.dir();
    if !dir.is_dir() {
        return Err(failed(format!("{} isn't there", dir.display())));
    }
    let check = s.check.trim();
    if run.due.is_some() && !check.is_empty() {
        let said = crate::agenttask::run_in_login_shell(&shell, check, "", &dir, CHECK);
        said.map_err(|e| {
            let e = e.trim_end_matches([':', ' ']);
            (How::Skipped, format!("The check said no: {e}"))
        })?;
    }
    // The PATH of the person's own shell, which knows where agents are; the
    // core's is a short one when the app was started from the Dock.
    let path = crate::agenttask::login_path(&shell);
    let mut env: Vec<(String, String)> = Vec::new();
    env.extend(path.clone().map(|p| ("PATH".into(), p)));
    if s.worktree {
        let top = worktree::toplevel(&dir).map_err(failed)?;
        let start = Some(s.start.trim()).filter(|t| !t.is_empty());
        if let Some(start) = start {
            crate::pr::source::refresh(&top, start);
        }
        let root = worktree::expand(&cfg.worktree_dir);
        let stamp = crate::tabstatus::strftime("%m%d-%H%M", run.started);
        let first = branch_of(&s.name, &stamp);
        let first = crate::branchname::prefixed(&cfg.branch_prefix, &first);
        let free = |b: &String| {
            let at = worktree::path_for(&top, b, &root);
            !worktree::branch_exists(&top, b) && !at.is_some_and(|p| p.exists())
        };
        let more = (2..100).map(|n| format!("{first}-{n}"));
        let branch = std::iter::once(first.clone()).chain(more).find(free);
        let branch = branch.ok_or_else(|| failed(format!("{first} is there already")))?;
        let tree = worktree::add_from(&top, &branch, &root, start, &[]).map_err(failed)?;
        run.branch = branch;
        // The same folder inside of it.
        let inner = dir.canonicalize().ok();
        let inner = inner.and_then(|d| Some(tree.join(d.strip_prefix(&top).ok()?)));
        // Joined with nothing it would end in a slash.
        let inner = inner.map(|d| d.components().collect::<PathBuf>());
        run.folder = inner.filter(|d| d.is_dir()).unwrap_or(tree.clone());
        match projectsetup::to_approve(&top) {
            Ok(None) => {}
            Ok(Some((hash, setup))) if hash == s.setup => {
                let ready = projectsetup::prepare(&top, &tree, &setup).and_then(|_| {
                    projectsetup::run_setup(&top, &tree, &s.name, &setup, path.as_deref())
                });
                ready.map_err(|e| failed(format!("The worktree's setup: {e}")))?;
                env.retain(|(k, _)| !setup.env.contains_key(k));
                env.extend(setup.env);
            }
            Ok(Some(_)) => {
                run.note = "Without the setup in ringmaster.toml: you didn't approve it \
                    as it is now. Turn the schedule off and on"
                    .into();
            }
            Err(e) => run.note = format!("Without a setup: {e}"),
        }
    }
    let agent = s.agent.trim();
    let own = agents.0.iter().any(|p| p.id == agent);
    let profile = profiles::pick(agents, agent).map_err(failed)?;
    let chat = cfg.agent_view == "chat" && crate::chat::supports(&profile.agent);
    let argv = if chat {
        let words = ["chat", agent, "--", s.prompt.trim()];
        crate::tui::window::ring(&words).map_err(failed)?
    } else if own {
        profiles::exec_words(agent)
    } else {
        vec![agent.to_string()]
    };
    let mut spec = crate::daemon::server::default_spec(user, &argv, run.folder.clone());
    if chat {
        spec.program = argv[0].clone().into();
        spec.argv = argv.clone();
    }
    spec.env
        .retain(|(k, _)| !env.iter().any(|(own, _)| own == k));
    spec.env.extend(env);
    let id = host.start(proto::Run {
        spec: Some(spec),
        argv,
        cwd: Some(run.folder.to_string_lossy().into_owned()),
        name: Some(s.name.clone()),
        window: true,
        notify: false,
        ready_quiet: true,
        answer_now: true,
        task: (!chat).then(|| s.prompt.trim().to_string()),
        ..proto::Run::default()
    });
    run.terminal = id.map_err(failed)?;
    host.show(&run.terminal, &dir);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::store::tests::schedule;
    use super::*;
    use crate::engine::status::Report;
    use std::sync::Mutex;
    use std::sync::mpsc::channel;

    /// 2026-12-23, a Wednesday, at 12:00.
    const NOON: i64 = 1_798_027_200;
    const HOUR: i64 = 3600;

    /// A core that only writes down what it is asked for.
    #[derive(Default)]
    struct Fake {
        there: Mutex<Vec<(Info, bool)>>,
        started: Mutex<Vec<proto::Run>>,
        ended: Mutex<Vec<String>>,
        /// Goes through the real way to start.
        user: Option<UserLayer>,
    }

    impl Host for Fake {
        fn terminals(&self) -> Vec<(Info, bool)> {
            self.there.lock().unwrap().clone()
        }

        fn start(&self, run: proto::Run) -> Result<String, String> {
            let mut all = self.started.lock().unwrap();
            all.push(run);
            let id = format!("t{}", all.len());
            let info = Info {
                id: id.clone(),
                state: "live".into(),
                ..Info::default()
            };
            self.there.lock().unwrap().push((info, true));
            Ok(id)
        }

        fn end(&self, t: &str) {
            self.ended.lock().unwrap().push(t.into());
            self.there.lock().unwrap().retain(|(i, _)| i.id != t);
        }

        fn show(&self, _: &str, _: &Path) {}

        fn launch(&self, s: &Schedule, run: &mut Run) -> Result<(), (How, String)> {
            if let Some(user) = &self.user {
                return launch(self, user, Default::default(), s, run);
            }
            run.terminal = self.start(proto::Run::default()).unwrap();
            Ok(())
        }
    }

    struct Bench {
        host: Arc<Fake>,
        r: Runner,
        rx: Receiver<Msg>,
        dir: PathBuf,
    }

    impl Bench {
        fn new(name: &str, user: Option<UserLayer>) -> Bench {
            let dir = format!("ring-schedules-{name}-{}", std::process::id());
            let dir = std::env::temp_dir().join(dir);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let host = Arc::new(Fake {
                user,
                ..Fake::default()
            });
            let (r, rx) = Bench::runner(&host, &dir);
            Bench { host, r, rx, dir }
        }

        fn runner(host: &Arc<Fake>, dir: &Path) -> (Runner, Receiver<Msg>) {
            let (tx, rx) = channel();
            let file = dir.join("schedules.toml");
            let mut r = Runner::new(host.clone(), tx, file, dir.join("state"));
            r.zone = Zone::Utc;
            (r, rx)
        }

        fn write(&self, old: Option<&str>, s: &Schedule) {
            store::change(&self.r.file, old, Some(s)).unwrap();
        }

        /// One look, and what started by it is under way.
        fn at(&mut self, now: i64) -> Option<Duration> {
            let before = self.r.book.runs.iter().filter(|r| r.how == How::Starting);
            let before = before.filter(|r| r.terminal.is_empty()).count();
            assert_eq!(before, 0);
            let wait = self.r.step(now);
            while self
                .r
                .book
                .runs
                .iter()
                .any(|r| r.how == How::Starting && r.terminal.is_empty())
            {
                let m = self.rx.recv_timeout(Duration::from_secs(20)).unwrap();
                self.r.take(m);
            }
            wait
        }

        fn says(&self, t: &str, state: &str, msg: &str) {
            let mut all = self.host.there.lock().unwrap();
            let (i, busy) = all.iter_mut().find(|(i, _)| i.id == t).unwrap();
            i.status_at += 1;
            *busy = state == "working";
            i.status = Some(Report {
                state: state.into(),
                msg: msg.into(),
                session: "s-1".into(),
                ..Report::default()
            });
        }

        fn last(&self) -> &Run {
            self.r.book.runs.last().unwrap()
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn runs_at_its_time_and_follows_the_agent() {
        let mut b = Bench::new("follows", None);
        assert_eq!(b.at(NOON), None, "nothing to wake up for");
        b.write(None, &schedule("a", "hourly"));
        assert_eq!(b.at(NOON), Some(LOOK));
        assert_eq!(b.at(NOON + HOUR - 20), Some(Duration::from_secs(20)));
        b.at(NOON + HOUR);
        assert_eq!(
            (b.last().how, b.last().due),
            (How::Starting, Some(NOON + HOUR))
        );
        // It says nothing yet: looks again soon.
        assert_eq!(b.at(NOON + HOUR + 1), Some(LOOK_SOON));
        b.says("t1", "idle", "");
        b.at(NOON + HOUR + 5);
        assert_eq!(b.last().how, How::Starting);
        b.says("t1", "working", "");
        assert_eq!(b.at(NOON + HOUR + 6), Some(LOOK));
        assert_eq!(b.last().how, How::Working);
        b.says("t1", "blocked", "Bash: npm test");
        b.at(NOON + HOUR + 7);
        assert_eq!(
            (b.last().how, b.last().says.as_str()),
            (How::Waiting, "Bash: npm test")
        );
        b.says("t1", "done", "All  is\nwell");
        b.at(NOON + HOUR + 60);
        let r = b.last().clone();
        assert_eq!((r.how, r.says.as_str()), (How::Done, "All is well"));
        assert_eq!(
            (r.ended, r.session.as_str()),
            (Some(NOON + HOUR + 60), "s-1")
        );
        // What the person asks there later isn't this run any more.
        b.says("t1", "error", "");
        b.at(NOON + HOUR + 61);
        assert_eq!(b.last().how, How::Done);
        assert_eq!(Book::load(&store::book_path(&b.r.state)), b.r.book);
    }

    #[test]
    fn one_run_at_a_time() {
        let mut b = Bench::new("one", None);
        b.write(None, &schedule("a", "hourly"));
        b.at(NOON);
        b.at(NOON + HOUR);
        b.says("t1", "working", "");
        b.at(NOON + 2 * HOUR);
        assert_eq!(b.last().how, How::Skipped);
        assert_eq!(b.last().says, "The run before is still at work");
        b.says("t1", "blocked", "");
        b.r.take(Msg::Run("a".into()));
        b.at(NOON + 2 * HOUR + 5);
        assert_eq!(b.last().says, "The run before waits for your answer");
        assert_eq!(b.last().due, None);
        // Stopped by the person: the next one runs.
        b.says("t1", "idle", "");
        b.at(NOON + 2 * HOUR + 6);
        assert_eq!(b.r.book.runs[0].how, How::Stopped);
        b.at(NOON + 3 * HOUR);
        assert_eq!(b.host.started.lock().unwrap().len(), 2);
        // Its terminal goes away.
        b.host.there.lock().unwrap().clear();
        b.at(NOON + 3 * HOUR + 1);
        assert_eq!(
            (b.last().how, b.last().terminal.as_str()),
            (How::Stopped, "")
        );
        // One that is off runs only by hand.
        let mut s = schedule("a", "hourly");
        s.on = false;
        b.write(Some("a"), &s);
        assert_eq!(b.at(NOON + 9 * HOUR), None);
        assert_eq!(b.host.started.lock().unwrap().len(), 2);
        b.r.take(Msg::Run("a".into()));
        b.at(NOON + 9 * HOUR);
        assert_eq!(b.host.started.lock().unwrap().len(), 3);
    }

    #[test]
    fn an_agent_without_a_word() {
        let mut b = Bench::new("silent", None);
        b.write(None, &schedule("a", "hourly"));
        b.at(NOON);
        b.at(NOON + HOUR);
        b.at(NOON + HOUR + FIRST_WORD + 1);
        assert_eq!(b.last().how, How::Starting, "it still prints");
        b.host.there.lock().unwrap()[0].1 = false;
        b.at(NOON + HOUR + FIRST_WORD + 2);
        assert_eq!((b.last().how, b.last().ended), (How::Started, None));
        // It does say something after all.
        b.says("t1", "done", "ok");
        b.at(NOON + HOUR + FIRST_WORD + 3);
        assert_eq!(b.last().how, How::Done);
        // One that ends by itself.
        b.at(NOON + 2 * HOUR);
        let ends = |b: &Bench, i: usize, code: i32| {
            let info = &mut b.host.there.lock().unwrap()[i].0;
            (info.state, info.exit_code) = ("finished".into(), Some(code));
        };
        ends(&b, 1, 0);
        b.at(NOON + 2 * HOUR + 1);
        assert_eq!(b.last().how, How::Done);
        b.at(NOON + 3 * HOUR);
        ends(&b, 2, 127);
        b.at(NOON + 3 * HOUR + 1);
        assert_eq!(
            (b.last().how, b.last().says.as_str()),
            (How::Failed, "It ended with code 127")
        );
    }

    #[test]
    fn old_terminals_close_unless_somebody_went_on() {
        let mut b = Bench::new("tidy", None);
        b.write(None, &schedule("a", "hourly"));
        b.at(NOON);
        for n in 1..=5 {
            b.at(NOON + n * HOUR);
            b.says(&format!("t{n}"), "done", "");
            b.at(NOON + n * HOUR + 1);
            if n == 1 {
                // The person asked more in the first one.
                b.says("t1", "done", "more");
            }
        }
        assert_eq!(*b.host.ended.lock().unwrap(), ["t2"]);
        let open: Vec<&str> = b.r.book.runs.iter().map(|r| r.terminal.as_str()).collect();
        assert_eq!(open, ["t1", "", "t3", "t4", "t5"]);
        assert_eq!(b.r.book.runs[1].session, "s-1", "it can be opened again");
    }

    #[test]
    fn a_new_core_goes_on() {
        let mut b = Bench::new("again", None);
        let mut s = schedule("a", "daily 13:00");
        b.write(None, &s);
        b.at(NOON);
        b.at(NOON + HOUR);
        b.says("t1", "working", "");
        b.at(NOON + HOUR + 1);
        // While the first core holds them, a second one waits.
        let host = Arc::new(Fake::default());
        let (r, rx) = Bench::runner(&host, &b.dir);
        let old = std::mem::replace(&mut b.r, r);
        (b.host, b.rx) = (host, rx);
        assert_eq!(b.at(NOON + 26 * HOUR), Some(LOOK_SOON));
        // By hand: a program that another test starts at this moment has a
        // copy of the open file until it runs.
        old.lock.as_ref().unwrap().unlock().unwrap();
        drop(old);
        // An hour late: missed. What ran in the first core is over.
        s.late = 30;
        b.write(Some("a"), &s);
        b.at(NOON + 26 * HOUR);
        let runs = &b.r.book.runs;
        assert_eq!((runs[0].how, runs[0].terminal.as_str()), (How::Stopped, ""));
        assert_eq!(
            (runs[1].how, runs[1].due),
            (How::Missed, Some(NOON + 25 * HOUR))
        );
        assert!(b.host.started.lock().unwrap().is_empty());
    }

    fn git(at: &Path, args: &[&str]) {
        worktree::git(at, args).unwrap();
    }

    #[test]
    fn the_way_to_the_agent() {
        let nothing = std::env::temp_dir().join("ring-sched-no-config");
        let mut user = UserLayer::load_from(&nothing);
        user.config.shell = "/bin/sh".into();
        user.config.agent_view = "chat".into();
        let trees = std::env::temp_dir().join(format!("ring-sched-trees-{}", std::process::id()));
        user.config.worktree_dir = trees.to_string_lossy().into_owned();
        let mut b = Bench::new("way", Some(user));
        let repo = b.dir.join("repo");
        std::fs::create_dir_all(repo.join("web")).unwrap();
        std::fs::write(repo.join("web/a.txt"), "1\n").unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "t"]);
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "one"]);

        // The check says no, but not to the person.
        let mut s = schedule("Morning: a look!", "hourly");
        s.folder = repo.join("web").to_string_lossy().into_owned();
        s.check = "test -f go || { echo nothing new >&2; false; }".into();
        s.prompt = "-- Look\nclosely".into();
        b.write(None, &s);
        b.at(NOON);
        b.at(NOON + HOUR);
        assert_eq!(b.last().how, How::Skipped);
        assert_eq!(
            b.last().says,
            "The check said no: exited with 1: nothing new"
        );
        b.r.take(Msg::Run(s.name.clone()));
        b.at(NOON + HOUR + 1);
        let runs = b.host.started.lock().unwrap().clone();
        assert_eq!(
            runs[0].argv[1..],
            ["chat", "claude", "--", "-- Look\nclosely"]
        );
        assert!(runs[0].task.is_none() && runs[0].window);
        // Not through a login shell: that knows less of PATH than the
        // person's own, which it gets.
        let spec = runs[0].spec.as_ref().unwrap();
        assert_eq!(spec.program, std::env::current_exe().unwrap());
        assert!(
            spec.env
                .iter()
                .any(|(k, v)| k == "PATH" && v.contains("/bin"))
        );
        b.says("t1", "done", "");

        // A worktree of its own, without a setup nobody approved.
        let setup = "[workspace]\nsetup = \"echo $KEY > made\"\n[workspace.env]\nKEY = \"v\"\n";
        std::fs::write(repo.join("ringmaster.toml"), setup).unwrap();
        let name = s.name.clone();
        (s.worktree, s.check, s.agent) = (true, String::new(), "amp".into());
        b.write(Some(&name), &s);
        b.at(NOON + 2 * HOUR);
        let r = b.last().clone();
        assert_eq!(r.how, How::Starting, "{r:?}");
        assert!(r.branch.starts_with("morning-a-look-1223-"), "{}", r.branch);
        assert!(r.folder.ends_with("web") && r.folder.join("a.txt").is_file());
        assert!(r.note.contains("didn't approve"), "{}", r.note);
        assert!(!r.folder.parent().unwrap().join("made").exists());
        let runs = b.host.started.lock().unwrap().clone();
        assert_eq!(runs[1].argv, ["amp"]);
        assert_eq!(runs[1].task.as_deref(), Some("-- Look\nclosely"));
        b.says("t2", "done", "");

        // With it.
        s.setup = projectsetup::to_approve(&repo).unwrap().unwrap().0;
        b.write(Some(&name), &s);
        b.at(NOON + 3 * HOUR);
        let r = b.last().clone();
        assert_eq!((r.how, r.note.as_str()), (How::Starting, ""), "{r:?}");
        let made = std::fs::read_to_string(r.folder.parent().unwrap().join("made"));
        assert_eq!(made.unwrap(), "v\n");
        let runs = b.host.started.lock().unwrap().clone();
        let env = &runs[2].spec.as_ref().unwrap().env;
        assert!(env.contains(&("KEY".into(), "v".into())));
        b.says("t3", "done", "");

        // The folder is gone.
        s.folder = "/no/such".into();
        b.write(Some(&name), &s);
        b.at(NOON + 4 * HOUR);
        assert_eq!(
            (b.last().how, b.last().says.as_str()),
            (How::Failed, "/no/such isn't there")
        );
        let _ = std::fs::remove_dir_all(trees);
    }

    #[test]
    fn names_of_branches() {
        assert_eq!(branch_of("Утренний обзор", "1223"), "утренний-обзор-1223");
        assert_eq!(branch_of("a/b  (c)", "1"), "a-b-c-1");
        assert_eq!(branch_of("!", "1"), "schedule-1");
    }
}
