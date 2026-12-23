//! `ring pr`: the branch's pull request in a pane. Checks with their logs,
//! review comments, what stands before the merge; failed checks and
//! comments go to a coding agent. Without one: a form that opens it.
//!
//! gh.rs talks to GitHub through the person's `gh`, glab.rs to GitLab
//! through `glab`, hub.rs says which one it is, local.rs talks to Git,
//! prompt.rs is what agents are told, view.rs is the screen (no I/O),
//! brief.rs is what the window shows of it.

pub mod brief;
pub mod gh;
pub mod glab;
pub mod hub;
pub mod local;
pub mod prompt;
pub mod source;
pub mod view;

use crate::editor::keys::Event;
use crate::gitreview::{Sync, SyncPlan};
use crate::tui::agents::{self, Choice, To};
use crate::tui::{Screen, TEXT_KEYS, copy, window};
use gh::{Check, Merge, New, Pr, Rules, Run, Said};
use hub::{Hub, Service};
use local::Local;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use view::{Cmd, Look, Start, Step, Task, View};

pub const HELP: &str = "ring pr: the pull request of this branch (on GitLab: merge request)

Usage: ring pr [NUMBER]                   look at it, fix it, merge it;
                                          without one: a form that opens it
       ring pr status [NUMBER] [--json]   the same in a few lines, for
                                          scripts and agents

Instead of the number the address of a pull request works, too.

Checks and their logs, review comments, what stands before the merge. In it:
f lets an agent fix failed checks, a gives it the comments, ? lists all keys.
Nothing changes on GitHub or GitLab without a yes.

Needs gh, GitHub's command line tool, signed in: gh auth login. For GitLab
glab, signed in to its host: glab auth login --hostname HOST.
";

struct Args {
    status: bool,
    json: bool,
    number: Option<String>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut out = Args {
        status: false,
        json: false,
        number: None,
    };
    for (i, a) in args.iter().enumerate() {
        let n = a.trim_start_matches(['#', '!']);
        match a.as_str() {
            "status" if i == 0 => out.status = true,
            "--json" if out.status => out.json = true,
            _ if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
                out.number = Some(n.to_string());
            }
            _ => match crate::chat::pulls::address(a) {
                Some(url) => out.number = Some(url),
                None => return Err(format!("{a}: not a number (ring pr --help)")),
            },
        }
    }
    Ok(out)
}

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return 0;
    }
    let go = || {
        let a = parse(args)?;
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let root = crate::worktree::toplevel(&cwd)?;
        let root = root.canonicalize().unwrap_or(root);
        if a.status {
            return status(&root, &a);
        }
        let mut p = Program::new(root, a.number);
        let mut screen = Screen::open("Pull request", &format!("{TEXT_KEYS} super+r"))?;
        Ok(p.run(&mut screen))
    };
    go().unwrap_or_else(|e: String| {
        eprintln!("ring pr: {e}");
        1
    })
}

fn status(root: &Path, a: &Args) -> Result<i32, String> {
    let branch = local::look(root, None).branch.unwrap_or_default();
    let number = a.number.clone().or_else(|| source::pull_of(root, &branch));
    let hub = hub::about(root, number.as_deref());
    let Some(pr) = hub.view(number.as_deref())? else {
        return Err(format!("this branch has no {}", hub.service().request()));
    };
    if a.json {
        let v = serde_json::to_value(&pr).map_err(|e| e.to_string())?;
        println!("{}", crate::daemon::pretty(&v));
    } else {
        print!("{}", in_lines(&pr));
    }
    Ok(0)
}

/// A pull request in a few lines.
fn in_lines(pr: &Pr) -> String {
    let mut out = format!(
        "{} {}\n{}, {} into {}\n{}\n",
        pr.service.numbered(pr.number),
        pr.title,
        pr.state.label(),
        pr.head,
        pr.base,
        pr.url
    );
    if !pr.state.is_open() {
        return out;
    }
    out.push_str(&format!("checks: {}\n", pr.checks_line()));
    for c in pr.checks.iter().filter(|c| c.run == Run::Failed) {
        out.push_str(&format!("  failed: {} {}\n", c.name, c.url));
    }
    let mut review: Vec<String> = pr
        .said
        .iter()
        .filter(|s| !s.verdict.is_empty())
        .map(|s| format!("{} {}", s.author, s.verdict))
        .collect();
    match pr.open_threads() {
        0 => {}
        1 => review.push("1 open conversation".into()),
        n => review.push(format!("{n} open conversations")),
    }
    if pr.decision == gh::Decision::Required {
        review.push("waits for an approval".into());
    }
    if !review.is_empty() {
        out.push_str(&format!("review: {}\n", review.join(", ")));
    }
    let merge = match pr.merge {
        Merge::Conflicts => format!("conflicts with {}", pr.base),
        Merge::Behind => format!("{} must come in first", pr.base),
        Merge::Blocked => "not yet".into(),
        Merge::Clean => "possible".into(),
        Merge::Unknown => return out,
    };
    out.push_str(&format!("merge: {merge}\n"));
    out
}

// ── The program ─────────────────────────────────────────────────────────

enum News {
    /// The look it answers.
    Look(u64, Service, Box<Result<Look, String>>),
    Rules(Rules),
    Log(String, Result<String, String>),
    /// This folder now, and the commits a base doesn't have.
    Local(Local, Option<(String, Vec<String>)>, Duration),
    Commits(String, Result<Vec<String>, String>),
    Agents(Vec<Choice>),
    Text(String),
    Done(Result<String, String>),
    /// An agent got its message.
    Sent(Result<String, String>),
    Written(Result<(String, String, String), String>),
}

/// GitHub or GitLab, found out by the first thread that needs it: that may
/// take asking their tools.
#[derive(Clone)]
struct Late {
    root: PathBuf,
    which: Option<String>,
    hub: Arc<OnceLock<Box<dyn Hub>>>,
}

impl Late {
    fn new(root: &Path, which: Option<&str>) -> Late {
        Late {
            root: root.into(),
            which: which.map(String::from),
            hub: Arc::default(),
        }
    }

    fn get(&self) -> &dyn Hub {
        let find = || hub::about(&self.root, self.which.as_deref());
        &**self.hub.get_or_init(find)
    }
}

/// The service's rules for the repository, asked for once.
type Asked = Arc<OnceLock<Result<Rules, String>>>;

struct Program {
    root: PathBuf,
    gh: Late,
    number: Option<String>,
    view: View,
    tx: Sender<News>,
    rx: Receiver<News>,
    rules: Asked,
    /// The look being waited for; older answers are dropped.
    wanted: u64,
    looking: bool,
    /// Other things on their way.
    waiting: usize,
    looked: Option<Instant>,
    next_look: Instant,
    next_local: Instant,
    checking: bool,
    focused: bool,
    title: String,
}

/// The branch a new pull request goes into.
fn usual_base(root: &Path, rules: &Result<Rules, String>) -> String {
    match rules {
        Ok(r) if !r.default_branch.is_empty() => r.default_branch.clone(),
        _ => crate::review::repo::base(root)
            .map(|b| b.trim_start_matches("origin/").to_string())
            .unwrap_or_default(),
    }
}

fn look(gh: &dyn Hub, root: &Path, number: Option<&str>, rules: &Asked) -> Result<Look, String> {
    let here = local::look(root, None);
    let nothing = |local| Look {
        pr: None,
        local,
        start: None,
    };
    let branch = match (number, &here.branch) {
        (None, None) => return Ok(nothing(here)),
        (_, b) => b.clone().unwrap_or_default(),
    };
    let its_own = source::pull_of(root, &branch);
    if let Some(pr) = gh.view(number.or(its_own.as_deref()))? {
        return Ok(Look {
            local: local::look(root, Some(&pr)),
            pr: Some(pr),
            start: None,
        });
    }
    let base = usual_base(root, rules.get_or_init(|| gh.rules()));
    if base == branch {
        return Ok(nothing(here));
    }
    let (title, body) = local::first_words(root, &base, &branch);
    let body = with_closing(root, &branch, body);
    let commits = local::commits(root, &base).unwrap_or_default();
    Ok(Look {
        pr: None,
        local: here,
        start: Some(Start {
            base,
            title,
            body,
            commits,
        }),
    })
}

/// Does what was said yes to; what to tell about it.
fn act(
    gh: &dyn Hub,
    root: &Path,
    rules: &Asked,
    pr: Option<&Pr>,
    s: Step,
) -> Result<String, String> {
    if let Step::Create(new) = s {
        let plan = SyncPlan::prepare(root, Sync::Push)?;
        if local::look(root, None).branch.as_ref() != Some(&new.head) {
            return Err(format!("This folder isn't on {} any more", new.head));
        }
        plan.run()?;
        // Like `git push -u`: Pull and gh find the branch by it.
        local::follow(root, &new.head);
        let repo = match rules.get_or_init(|| gh.rules()) {
            Ok(r) => r.name.clone(),
            Err(_) => String::new(),
        };
        let head = local::head_ref(&local::origin(root), &repo, &new.head);
        return gh
            .create(&New { head, ..new })
            .map(|url| format!("Created {url}"));
    }
    let on = gh.service();
    let pr = pr.ok_or_else(|| format!("There is no {}", on.request()))?;
    match s {
        Step::Push | Step::Pull => {
            let place = local::look(root, Some(pr)).place;
            let place = place.ok_or(format!("This folder isn't on {} any more", pr.head))?;
            if s == Step::Pull {
                local::at(root, Sync::Pull, &place)?.run()?;
                return Ok("This folder has the new commits".into());
            }
            local::at(root, Sync::Push, &place)?.run()?;
            Ok("Pushed. Its checks start again".into())
        }
        Step::Rerun => gh.rerun(pr).map(|()| "The failed checks run again".into()),
        Step::Ready(true) => gh.ready(pr, true).map(|()| "Ready for review".into()),
        Step::Ready(false) => gh.ready(pr, false).map(|()| "A draft again".into()),
        Step::Update => gh.update(pr).map(|()| match on {
            Service::GitHub => format!("{} is in now", pr.base),
            Service::GitLab => "GitLab rebases it now".into(),
        }),
        Step::Merge { method, when_green } => {
            gh.merge(pr, &method, when_green)?;
            Ok(match when_green {
                true => format!("{} merges it when everything is green", on.name()),
                false => format!("Merged into {}", pr.base),
            })
        }
        Step::Resolve { thread, done } => {
            gh.resolve(pr, &thread, done)?;
            Ok(if done { "Resolved" } else { "Open again" }.into())
        }
        Step::Create(_) => unreachable!("handled above"),
    }
}

fn doing(s: &Step, on: Service) -> String {
    match s {
        Step::Push => "Pushing…".into(),
        Step::Pull => "Pulling…".into(),
        Step::Create(_) => format!("Creating the {}…", on.request()),
        Step::Rerun => "Starting the checks…".into(),
        Step::Update if on == Service::GitLab => "Rebasing…".into(),
        Step::Update => "Bringing the base branch in…".into(),
        Step::Merge { .. } => "Merging…".into(),
        Step::Ready(_) | Step::Resolve { .. } => format!("Telling {}…", on.name()),
    }
}

/// What an agent needs to repair the pull request `which`: a name for it,
/// and the text. Slow, it reads logs.
pub fn repair(gh: &dyn Hub, which: &str) -> Result<(String, String), String> {
    let pr = gh.view(Some(which))?.ok_or("It's gone")?;
    if pr.count(Run::Failed) == 0 && pr.merge != gh::Merge::Conflicts {
        return Err("Nothing is broken there any more".into());
    }
    let text = message(gh, &pr, &Task::Fix, &|_| None);
    let name = pr.service.numbered(pr.number);
    Ok((format!("{} {name}", pr.service.title()), text))
}

/// The message for an agent; `known` has the logs that were read already.
fn message(
    gh: &dyn Hub,
    pr: &Pr,
    task: &Task,
    known: &dyn Fn(&str) -> Option<Result<String, String>>,
) -> String {
    match task {
        Task::Fix => {
            let failed: Vec<&Check> = pr.checks.iter().filter(|c| c.run == Run::Failed).collect();
            let with: Vec<(&Check, Option<Result<String, String>>)> = failed
                .into_iter()
                .enumerate()
                .map(|(i, c)| {
                    let read = || known(&c.key()).unwrap_or_else(|| gh.log(pr, c));
                    (c, (i < prompt::LOGS).then(read))
                })
                .collect();
            prompt::fix(pr, &with)
        }
        Task::Address(ids) => {
            let threads: Vec<_> = pr.threads.iter().filter(|t| ids.contains(&t.id)).collect();
            let said: Vec<&Said> = pr.said.iter().filter(|s| ids.contains(&s.id())).collect();
            prompt::address(pr, &threads, &said)
        }
    }
}

fn write_up(
    root: &Path,
    head: &str,
    so_far: (String, String, String),
) -> Result<(String, String, String), String> {
    let (base, title, body) = so_far;
    let mut b = local::changes(root, &base, head)?;
    (b.title, b.body) = (title, body);
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into());
    let found = crate::agents::installed(&shell.to_string_lossy(), Duration::from_secs(6)).0;
    let agent = crate::agenttask::HEADLESS
        .iter()
        .find(|a| found.iter().any(|f| f == *a))
        .ok_or("Needs Claude Code or Codex")?;
    let limit = Duration::from_secs(180);
    let text = prompt::write_up(&b);
    let reply = crate::agenttask::ask_headless(Path::new(&shell), agent, &text, root, limit)?;
    let (title, body) = prompt::parse_write_up(&reply)?;
    let body = with_closing(root, head, body);
    Ok((title, body, crate::agents::display_name(agent)))
}

/// A branch made for an issue closes it: said at the end, once.
fn with_closing(root: &Path, branch: &str, body: String) -> String {
    match source::closing(root, branch) {
        Some(c) if !body.to_lowercase().contains(&c.to_lowercase()) => {
            format!("{}\n\n{c}", body.trim_end())
                .trim_start()
                .to_string()
        }
        _ => body,
    }
}

/// What to say when the last check is done; None while nothing ended.
fn ended(before: &Pr, now: &Pr) -> Option<String> {
    let running = |p: &Pr| p.count(Run::Pending) > 0;
    if before.number != now.number || !running(before) || running(now) || now.checks.is_empty() {
        return None;
    }
    let failed: Vec<&str> = now
        .checks
        .iter()
        .filter(|c| c.run == Run::Failed)
        .map(|c| c.name.as_str())
        .collect();
    let what = match failed.len() {
        0 => "all checks passed".to_string(),
        1 => format!("{} failed", failed[0]),
        n => format!("{n} checks failed: {}", failed.join(", ")),
    };
    let name = now.service.numbered(now.number);
    Some(format!("{name} {}: {what}", now.title))
}

/// How long until GitHub is asked again.
fn pause(pr: Option<&Pr>, focused: bool) -> Duration {
    let secs = match pr {
        Some(p) if !p.state.is_open() => 600,
        Some(p) if p.count(Run::Pending) > 0 || p.merge == Merge::Unknown => 20,
        Some(_) => 90,
        None => 60,
    };
    Duration::from_secs(if focused { secs } else { secs * 3 })
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

impl Program {
    fn new(root: PathBuf, number: Option<String>) -> Program {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut view = View::new();
        view.asked = number.is_some();
        // Until it is known, for the words of the first frames.
        view.service = match &number {
            Some(url) if url.contains("://") => Service::of_page(url),
            _ => hub::guess(&root),
        };
        Program {
            gh: Late::new(&root, number.as_deref()),
            root,
            number,
            view,
            tx,
            rx,
            rules: Arc::default(),
            wanted: 0,
            looking: false,
            waiting: 0,
            looked: None,
            next_look: Instant::now(),
            next_local: Instant::now() + Duration::from_secs(3),
            checking: false,
            focused: true,
            title: String::new(),
        }
    }

    /// Runs something slow beside the screen.
    fn beside(&mut self, work: impl FnOnce() -> News + Send + 'static) {
        self.waiting += 1;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
    }

    fn look(&mut self) {
        self.wanted += 1;
        self.looking = true;
        if self.view.failed() {
            // Installed, signed in: another service may answer by now.
            self.gh = Late::new(&self.root, self.number.as_deref());
            self.rules = Arc::default();
        }
        let (n, gh, root) = (self.wanted, self.gh.clone(), self.root.clone());
        let (number, rules, tx) = (self.number.clone(), self.rules.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let gh = gh.get();
            let found = look(gh, &root, number.as_deref(), &rules);
            let _ = tx.send(News::Look(n, gh.service(), Box::new(found)));
        });
    }

    /// Commits and changes in this folder: an agent may be at work.
    fn look_here(&mut self) {
        self.checking = true;
        let (root, tx) = (self.root.clone(), self.tx.clone());
        let pr = self.view.pr().cloned();
        let base = self.view.written_so_far().map(|w| w.0);
        std::thread::spawn(move || {
            let start = Instant::now();
            let l = local::look(&root, pr.as_ref());
            let commits = base.and_then(|b| local::commits(&root, &b).ok().map(|c| (b, c)));
            let _ = tx.send(News::Local(l, commits, start.elapsed()));
        });
    }

    fn run(&mut self, screen: &mut Screen) -> i32 {
        self.look();
        let (gh, rules) = (self.gh.clone(), self.rules.clone());
        self.beside(move || {
            let asked = rules.get_or_init(|| gh.get().rules());
            News::Rules(asked.clone().unwrap_or_default())
        });
        // The first frame in the theme's colors, when they come at once.
        if let Some(code) = self.read(screen, Duration::from_millis(120)) {
            return code;
        }
        loop {
            let (w, h) = screen.size();
            self.view.now = unix_now();
            let (rows, caret) = self.view.draw(w, h);
            if !screen.show(rows, caret) {
                return 1;
            }
            let until = |at: Instant| at.saturating_duration_since(Instant::now());
            let mut timeout = until(self.next_look).min(until(self.next_local));
            if self.looking || self.checking || self.waiting > 0 {
                timeout = timeout.min(Duration::from_millis(50));
            }
            if let Some(w) = self.view.wake() {
                timeout = timeout.min(w);
            }
            if let Some(code) = self.read(screen, timeout.max(Duration::from_millis(10))) {
                return code;
            }
            self.news(screen);
            if until(self.next_look).is_zero() && !self.looking {
                self.look();
            }
            if until(self.next_local).is_zero() && !self.checking {
                self.look_here();
            }
        }
    }

    /// Waits for input and does what it says; Some = the program ends.
    fn read(&mut self, screen: &mut Screen, timeout: Duration) -> Option<i32> {
        let events = match screen.events(timeout) {
            Ok(e) => e,
            Err(code) => return Some(code),
        };
        self.view.colors = screen.colors;
        for e in events {
            match e {
                Event::Key(k) => self.view.key(&k),
                Event::Paste(t) => self.view.paste(&t),
                Event::Mouse { kind, col, row, .. } => self.view.mouse(kind, col, row),
                Event::Focus(on) => {
                    self.focused = on;
                    if on {
                        self.next_local = Instant::now();
                        // Back from GitHub or an agent: things moved.
                        let old = Duration::from_secs(20);
                        if self.looked.is_some_and(|t| t.elapsed() > old) {
                            self.next_look = Instant::now();
                        }
                    }
                }
                Event::Osc(_) => {}
            }
            // One key's work is done before the next key.
            if self.work() {
                return Some(0);
            }
        }
        None
    }

    fn news(&mut self, screen: &mut Screen) {
        while let Ok(n) = self.rx.try_recv() {
            match n {
                News::Look(n, ..) if n != self.wanted => continue,
                News::Look(_, service, r) => {
                    self.view.service = service;
                    self.looking = false;
                    self.looked = Some(Instant::now());
                    let before = self.view.pr().cloned();
                    self.view.set(*r);
                    let now = self.view.pr();
                    self.next_look = Instant::now() + pause(now, self.focused);
                    if let (Some(a), Some(b)) = (&before, now)
                        && !self.focused
                        && let Some(text) = ended(a, b)
                    {
                        let text = text.replace(char::is_control, " ");
                        screen.write(&format!("\x1b]9;{text}\x1b\\"));
                    }
                    let title = match now {
                        Some(p) => format!("{} {}", service.title(), service.numbered(p.number)),
                        None => service.title().to_string(),
                    };
                    if title != self.title {
                        screen.write(&format!("\x1b]2;{title}\x1b\\"));
                        self.title = title;
                    }
                }
                News::Local(l, commits, took) => {
                    self.checking = false;
                    let least = if self.focused { 3 } else { 20 };
                    let wait = Duration::from_secs(least).max(took * 20);
                    self.next_local = Instant::now() + wait;
                    self.view.set_local(l);
                    if let Some((base, c)) = commits {
                        self.view.set_commits(&base, Ok(c));
                    }
                }
                other => {
                    self.waiting = self.waiting.saturating_sub(1);
                    self.answer(other);
                }
            }
        }
    }

    fn answer(&mut self, n: News) {
        match n {
            News::Rules(r) => self.view.rules = Some(r),
            News::Log(key, r) => self.view.set_log(key, r),
            News::Commits(base, r) => self.view.set_commits(&base, r),
            News::Agents(l) => self.view.agents(l),
            News::Sent(r) => {
                self.view.busy = None;
                match r {
                    Ok(said) => self.view.say(said, false),
                    Err(e) => self.view.say(format!("Not sent: {e}"), true),
                }
            }
            News::Text(t) => {
                self.view.busy = None;
                copy(&t);
                self.view.say("Copied: paste it to an agent", false);
            }
            News::Written(r) => {
                self.view.busy = None;
                self.view.written(r);
            }
            News::Done(r) => {
                self.view.busy = None;
                match r {
                    Ok(said) => {
                        self.view.say(said, false);
                        self.look();
                    }
                    Err(e) => self.view.say(e, true),
                }
            }
            News::Look(..) | News::Local(..) => {}
        }
    }

    /// Does what the view asked for; true = the end.
    fn work(&mut self) -> bool {
        for c in std::mem::take(&mut self.view.cmds) {
            let (gh, root) = (self.gh.clone(), self.root.clone());
            match c {
                Cmd::Quit => return true,
                Cmd::Reload => {
                    self.look();
                    self.look_here();
                }
                Cmd::Copy(text) => copy(&text),
                Cmd::Browse(url) => {
                    let r = crate::os::open_command().arg(&url).spawn();
                    if let Err(e) = r {
                        self.view.say(format!("{url}: {e}"), true);
                    }
                }
                Cmd::Open(file, line) => {
                    if let Err(e) = window::open_file(&root, &file, line) {
                        self.view.say(e, true);
                    }
                }
                Cmd::Review => {
                    let r = window::ring(&["review", "--branch"])
                        .and_then(|argv| window::show_in_tab(argv, "Review", &root));
                    if let Err(e) = r {
                        self.view.say(e, true);
                    }
                }
                Cmd::Worktree(n) => {
                    if let Err(e) = window::act(format!("workspace_from:pull/{n}")) {
                        self.view.say(e, true);
                    }
                }
                Cmd::NewWorktree => {
                    if let Err(e) = window::act("new_worktree".into()) {
                        self.view.say(e, true);
                    }
                }
                Cmd::Base(base) => self.beside(move || {
                    let c = local::commits(&root, &base);
                    News::Commits(base, c)
                }),
                Cmd::Agents => self.beside(move || News::Agents(agents::find(&root))),
                Cmd::Log(key) => {
                    let Some(pr) = self.view.pr().cloned() else {
                        continue;
                    };
                    self.beside(move || {
                        let c = pr.checks.iter().find(|c| c.key() == key);
                        let r = c.map_or(Err("It's gone".into()), |c| gh.get().log(&pr, c));
                        News::Log(key, r)
                    });
                }
                Cmd::Do(step) => {
                    if self.view.busy.is_some() {
                        self.view.say("One thing at a time", false);
                        continue;
                    }
                    self.view.busy = Some(doing(&step, self.view.service));
                    let (pr, rules) = (self.view.pr().cloned(), self.rules.clone());
                    self.beside(move || {
                        News::Done(act(gh.get(), &root, &rules, pr.as_ref(), step))
                    });
                }
                Cmd::WriteUp => {
                    let so_far = self.view.written_so_far();
                    let (Some(w), Some(head)) = (so_far, self.view.branch()) else {
                        continue;
                    };
                    self.view.busy = Some("An agent reads the changes and writes…".into());
                    self.beside(move || News::Written(write_up(&root, &head, w)));
                }
                Cmd::Send(to, task) => {
                    let Some(pr) = self.view.pr().cloned() else {
                        continue;
                    };
                    let known: std::collections::HashMap<String, Result<String, String>> = pr
                        .checks
                        .iter()
                        .filter_map(|c| Some((c.key(), self.view.log(&c.key())?.clone())))
                        .collect();
                    self.view.busy = Some("Putting it together…".into());
                    self.beside(move || {
                        let text = message(gh.get(), &pr, &task, &|k| known.get(k).cloned());
                        match to {
                            To::Copy => News::Text(text),
                            to => News::Sent(agents::send(&root, &to, &text)),
                        }
                    });
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::gh::tests as g;
    use super::*;
    use crate::review::repo::tests::{Temp, commit, repo, write};
    use crate::review::repo::{git, line};

    fn run(dir: &Path, args: &[&str]) {
        git(dir, args, None).unwrap();
    }

    /// A clone on `feat/fold`, one commit ahead of what origin has.
    fn branch(name: &str) -> (Temp, Temp) {
        let hub = repo(&format!("{name}-hub"));
        write(&hub, "a.txt", "one\n");
        commit(&hub);
        // Pushing to a branch that is checked out is refused; to others not.
        let t = repo(name);
        run(&t.0, &["remote", "add", "origin", &hub.0.to_string_lossy()]);
        run(&t.0, &["fetch", "-q", "origin"]);
        run(&t.0, &["reset", "-q", "--hard", "origin/main"]);
        run(&t.0, &["switch", "-q", "-c", "feat/fold"]);
        write(&t, "a.txt", "one\ntwo\n");
        run(&t.0, &["commit", "-q", "-am", "Add two"]);
        (t, hub)
    }

    fn known(name: &str) -> Asked {
        let r = Rules {
            name: name.into(),
            default_branch: "main".into(),
            methods: Vec::new(),
        };
        Arc::new(OnceLock::from(Ok(r)))
    }

    #[test]
    fn arguments() {
        let p = |a: &[&str]| {
            let a: Vec<String> = a.iter().map(|s| s.to_string()).collect();
            parse(&a).map(|a| (a.status, a.json, a.number))
        };
        assert_eq!(p(&[]), Ok((false, false, None)));
        assert_eq!(p(&["#12"]), Ok((false, false, Some("12".into()))));
        assert_eq!(
            p(&["status", "3", "--json"]),
            Ok((true, true, Some("3".into())))
        );
        let url = "https://github.com/ana/shop/pull/12";
        let long = format!("{url}/files");
        assert_eq!(p(&[&long]), Ok((false, false, Some(url.into()))));
        // A word is no number, and an option never reaches gh.
        assert!(p(&["--web"]).is_err() && p(&["feat/x"]).is_err() && p(&["--json"]).is_err());
    }

    #[test]
    fn what_is_broken_goes_to_an_agent() {
        let d = g::temp("repair");
        let gh = g::fake(&d);
        let mut pr = g::sample();
        std::fs::write(d.join("pr-view"), pr.to_string()).unwrap();
        std::fs::write(d.join("run-view"), "lint\tClippy\terror: unused\n").unwrap();
        let url = "https://github.com/o/r/pull/12";
        let (name, text) = repair(&gh, url).unwrap();
        assert_eq!(name, "Pull request #12");
        let has = |w: &str| text.contains(w);
        assert!(
            has("\"lint\"") && has("error: unused") && !has("\"test\""),
            "{text}"
        );
        pr["statusCheckRollup"] = serde_json::json!([]);
        std::fs::write(d.join("pr-view"), pr.to_string()).unwrap();
        assert!(repair(&gh, url).is_err());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_branch_without_one_gets_a_form_and_then_a_pull_request() {
        let (t, hub) = branch("pr-create");
        let d = g::temp("create");
        let gh = g::fake(&d);
        std::fs::write(d.join("pr-view.err"), "no pull requests found for branch").unwrap();
        let rules = known("acme/app");
        let l = look(&gh, &t.0, None, &rules).unwrap();
        let s = l.start.unwrap();
        assert_eq!((&*s.base, &*s.title), ("main", "Add two"));
        assert_eq!(s.commits.len(), 1);
        assert!(l.pr.is_none() && !l.local.pushed);
        // Work on an issue: merging closes it.
        assert_eq!(s.body, "");
        source::note(&t.0, "feat/fold", source::Note::Issue, 12);
        let l = look(&gh, &t.0, None, &rules).unwrap();
        assert_eq!(l.start.unwrap().body, "Closes #12");
        let body = |b: &str| with_closing(&t.0, "feat/fold", b.into());
        assert_eq!(body("Because\n"), "Because\n\nCloses #12");
        assert_eq!(body("This closes #12."), "This closes #12.");
        let new = New {
            title: s.title,
            body: "Because".into(),
            base: s.base,
            head: "feat/fold".into(),
            draft: false,
        };
        std::fs::write(d.join("pr-create"), "https://github.com/acme/app/pull/3\n").unwrap();
        let said = act(&gh, &t.0, &rules, None, Step::Create(new.clone())).unwrap();
        assert_eq!(said, "Created https://github.com/acme/app/pull/3");
        // The commit is on origin, and the branch follows it.
        let head = |dir: &Path, r: &str| line(dir, &["rev-parse", r]);
        assert_eq!(head(&hub.0, "feat/fold"), head(&t.0, "HEAD"));
        assert_eq!(
            line(&t.0, &["rev-parse", "--abbrev-ref", "@{u}"]).as_deref(),
            Some("origin/feat/fold")
        );
        let l = local::look(&t.0, None);
        assert!(l.pushed && l.ahead == 0);
        // Another branch by now: nothing is pushed or created.
        run(&t.0, &["switch", "-q", "-c", "other"]);
        let calls = std::fs::read_to_string(d.join("calls")).unwrap();
        assert!(act(&gh, &t.0, &rules, None, Step::Create(new)).is_err());
        assert_eq!(std::fs::read_to_string(d.join("calls")).unwrap(), calls);
        assert!(head(&hub.0, "other").is_none());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_forks_commits_go_to_the_fork() {
        let (t, hub) = branch("pr-fork");
        let fork = repo("pr-fork-theirs");
        run(&fork.0, &["fetch", "-q", &t.0.to_string_lossy(), "main"]);
        run(&fork.0, &["branch", "theirs", "FETCH_HEAD"]);
        // As `gh pr checkout --branch pr-12` leaves it.
        run(&t.0, &["branch", "-q", "-m", "pr-12"]);
        let conf = |k: &str, v: &str| {
            run(&t.0, &["config", &format!("branch.pr-12.{k}"), v]);
        };
        conf("remote", &fork.0.to_string_lossy());
        conf("merge", "refs/heads/theirs");
        let mut pr = gh::parse(&g::sample());
        (pr.from, pr.head) = ("ana/r".into(), "theirs".into());
        let head = |dir: &Path, r: &str| line(dir, &["rev-parse", "--verify", "-q", r]);
        pr.commit = head(&fork.0, "theirs").unwrap();
        let d = g::temp("fork");
        let gh = g::fake(&d);
        let go = |pr: &Pr, s| act(&gh, &t.0, &known("o/r"), Some(pr), s);
        go(&pr, Step::Push).unwrap();
        assert_eq!(head(&fork.0, "theirs"), head(&t.0, "HEAD"));
        assert_eq!(head(&hub.0, "pr-12"), None);
        // Its owner pushed: the commits come here from there.
        run(&fork.0, &["switch", "-q", "theirs"]);
        write(&fork, "b.txt", "b\n");
        commit(&fork);
        pr.commit = head(&fork.0, "theirs").unwrap();
        go(&pr, Step::Pull).unwrap();
        assert_eq!(head(&fork.0, "theirs"), head(&t.0, "HEAD"));
        // The buttons of Changes know nothing of the pull request.
        run(&fork.0, &["checkout", "-q", "--detach"]);
        write(&t, "c.txt", "c\n");
        commit(&t);
        let plan = local::sync(&t.0, Sync::Push).unwrap();
        assert_eq!(plan.question(), "Push with the pull request's repository?");
        assert!(
            plan.description()
                .contains(" to theirs of the pull request's")
        );
        plan.run().unwrap();
        assert_eq!(head(&fork.0, "theirs"), head(&t.0, "HEAD"));
        assert_eq!(head(&hub.0, "pr-12"), None);
        // Only to be read, or not the branch that is checked out.
        conf("merge", "refs/pull/12/head");
        let e = go(&pr, Step::Push).unwrap_err();
        assert_eq!(e, "Its fork lets nobody else push");
        assert_eq!(local::sync(&t.0, Sync::Push).err(), Some(e));
        run(&t.0, &["switch", "-q", "main"]);
        let e = go(&pr, Step::Push).unwrap_err();
        assert_eq!(e, "This folder isn't on theirs any more");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_main_branch_has_nothing_to_open() {
        let (t, _hub) = branch("pr-main");
        let d = g::temp("main");
        let gh = g::fake(&d);
        std::fs::write(d.join("pr-view.err"), "no pull requests found for branch").unwrap();
        run(&t.0, &["switch", "-q", "main"]);
        let l = look(&gh, &t.0, None, &known("a/b")).unwrap();
        assert!(l.pr.is_none() && l.start.is_none());
        // Without a branch GitHub isn't even asked.
        run(&t.0, &["checkout", "-q", "--detach"]);
        let calls = std::fs::read_to_string(d.join("calls")).unwrap();
        let l = look(&gh, &t.0, None, &known("a/b")).unwrap();
        assert!(l.local.branch.is_none() && l.start.is_none());
        assert_eq!(std::fs::read_to_string(d.join("calls")).unwrap(), calls);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn an_agent_gets_logs_that_were_not_read_yet() {
        let d = g::temp("message");
        let gh = g::fake(&d);
        std::fs::write(
            d.join("run-view"),
            "lint\tRun\t2026-12-21T04:21:42Z error: no\n",
        )
        .unwrap();
        let pr = gh::parse(&g::sample());
        let text = message(&gh, &pr, &Task::Fix, &|_| None);
        assert!(
            text.contains("error: no") && text.contains(r#""name": "lint""#),
            "{text}"
        );
        // Read already: not fetched again.
        std::fs::remove_file(d.join("calls")).unwrap();
        let text = message(&gh, &pr, &Task::Fix, &|_| Some(Ok("seen".into())));
        assert!(text.contains("seen") && !d.join("calls").exists(), "{text}");
        let text = message(&gh, &pr, &Task::Address(vec!["u1".into()]), &|_| None);
        assert!(
            text.contains("Nice") && !text.contains("overflow"),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_last_check_is_news() {
        let before = gh::parse(&g::sample());
        assert_eq!(ended(&before, &before), None);
        let mut now = before.clone();
        now.checks.retain(|c| c.run != Run::Pending);
        assert_eq!(ended(&before, &now).unwrap(), "#12 Fold it: lint failed");
        assert_eq!(ended(&now, &now), None);
        now.checks.retain(|c| c.run == Run::Passed);
        assert_eq!(
            ended(&before, &now).unwrap(),
            "#12 Fold it: all checks passed"
        );
        // Checks run: soon; nothing runs: later; nobody looks: much later.
        assert_eq!(pause(Some(&before), true).as_secs(), 20);
        assert_eq!(pause(Some(&before), false).as_secs(), 60);
        now.merge = Merge::Clean;
        assert_eq!(pause(Some(&now), true).as_secs(), 90);
    }

    #[test]
    fn a_few_lines_for_scripts() {
        let mut pr = gh::parse(&g::sample());
        pr.threads = gh::parse_threads(&g::threads_sample());
        assert_eq!(
            in_lines(&pr),
            "#12 Fold it\nOpen, feat/fold into main\nhttps://github.com/o/r/pull/12\n\
             checks: 1 failed, 2 running, 1 passed\n\
             \x20 failed: lint https://github.com/o/r/actions/runs/5/job/51\n\
             review: ana requested changes, 1 open conversation\nmerge: not yet\n"
        );
        pr.state = gh::State::Merged;
        assert!(!in_lines(&pr).contains("checks"));
    }

    /// A whole round on GitLab: the form, creating it, reading it, what an
    /// agent gets.
    #[test]
    fn a_merge_request_from_form_to_repair() {
        use super::glab::tests as lab;
        let (t, hub) = branch("mr-round");
        let d = g::temp("mr-round");
        let gl = lab::fake(&d);
        lab::project(&d);
        lab::answer(&d, "projects/7/merge_requests", &serde_json::json!([]));
        let rules = Asked::default();
        let gl = gl.at(&t.0);
        source::note(&t.0, "feat/fold", source::Note::Issue, 4);
        let l = look(&*gl, &t.0, None, &rules).unwrap();
        let start = l.start.unwrap();
        assert_eq!((&*start.base, &*start.body), ("main", "Closes #4"));
        lab::answer(&d, "projects/7/merge_requests", &lab::sample());
        let new = New {
            title: "Add two".into(),
            body: start.body,
            base: "main".into(),
            head: "feat/fold".into(),
            draft: false,
        };
        let url = "https://gitlab.com/tools/web/shop/-/merge_requests/12";
        let said = act(&*gl, &t.0, &rules, None, Step::Create(new)).unwrap();
        assert_eq!(said, format!("Created {url}"));
        let pushed = git(&hub.0, &["rev-parse", "feat/fold"], None);
        assert!(pushed.is_ok());
        let input = std::fs::read_to_string(d.join("input")).unwrap();
        assert!(input.contains(r#""description":"Closes #4""#), "{input}");
        std::fs::write(
            d.join("projects_tools_2Fweb_2Fshop_jobs_52_trace"),
            "a\nERROR: b\n",
        )
        .unwrap();
        for f in ["approvals", "reviewers", "discussions"] {
            let from = d.join(format!("projects_7_merge_requests_12_{f}"));
            let to = d.join(format!("projects_tools_2Fweb_2Fshop_merge_requests_12_{f}"));
            std::fs::rename(from, to).unwrap();
        }
        let (name, text) = repair(&*gl, url).unwrap();
        assert_eq!(name, "Merge request !12");
        assert!(text.contains(r#""end_of_log": "a\nERROR: b""#), "{text}");
        let pr = gl.view(Some(url)).unwrap().unwrap();
        let lines = in_lines(&pr);
        assert!(
            lines.starts_with("!12 Fold it\nOpen, feat/fold into main\n"),
            "{lines}"
        );
        assert!(lines.contains("review: bob requested changes, eve approved, 2 open"));
        assert_eq!(
            parse(&["!12".into()]).unwrap().number.as_deref(),
            Some("12")
        );
        assert_eq!(parse(&[url.into()]).unwrap().number.as_deref(), Some(url));
        let _ = std::fs::remove_dir_all(d);
    }
}
