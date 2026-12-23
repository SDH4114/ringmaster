//! The pull request screen: what it shows, its keys and mouse. No I/O:
//! what happens outside (gh, git, agents) is a `Cmd` for the program
//! around it.

use super::gh::{Check, Decision, Merge, New, Pr, Rules, Run, Said, State, Thread, plain};
use super::hub::Service;
use super::local::Local;
use crate::chat::field::Field;
use crate::chat::history::ago;
use crate::editor::keys::{K, Key, MouseKind, m};
use crate::tui::agents::{Choice, Menu, Picked, To};
use crate::tui::{
    ACCENT, Button, Colors, DIM, Entry, HelpLine, Ink, Presses, Rgb, Spot, Styled, Title, byte_at,
    caret_at, cells, edit_key, head, is_yes, latin, light, markdown, mix, overlay, press, prose,
    put_buttons, put_help, put_message, put_question, put_row, tail, vertical,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::time::{Duration, Instant};

/// What changes something outside this screen. Always asked about first.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Push,
    Pull,
    Create(New),
    Rerun,
    Ready(bool),
    /// Brings the base branch into this one, on GitHub.
    Update,
    Merge {
        method: String,
        when_green: bool,
    },
    Resolve {
        thread: String,
        done: bool,
    },
}

/// What an agent is asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum Task {
    /// Failed checks and conflicts.
    Fix,
    /// Conversations and comments, by their ids.
    Address(Vec<String>),
}

#[derive(Debug, PartialEq)]
pub enum Cmd {
    Reload,
    /// The log of a check.
    Log(String),
    Do(Step),
    /// The commits this branch doesn't have.
    Base(String),
    /// An agent writes the title and the description.
    WriteUp,
    Agents,
    Send(To, Task),
    Browse(String),
    Copy(String),
    Open(String, u32),
    /// The diff of the branch.
    Review,
    /// A checkout of this pull request in a new worktree.
    Worktree(u64),
    /// The window's New Worktree form.
    NewWorktree,
    Quit,
}

/// What was found out about the branch.
pub struct Look {
    pub pr: Option<Pr>,
    pub local: Local,
    /// Without a pull request: what a new one starts with.
    pub start: Option<Start>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Start {
    pub base: String,
    pub title: String,
    pub body: String,
    pub commits: Vec<String>,
}

/// Something the cursor can stand on.
#[derive(Clone, Debug, PartialEq)]
enum Item {
    Facts,
    Todo(&'static str),
    Check(String),
    Passed,
    Thread(String),
    Resolved,
    Body,
    Said(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Hit {
    Item(usize),
    /// The same as this key.
    Key(char),
    Pick(String),
    More(usize),
    /// A part of the form: the row of its text and where that starts.
    Part(Part, usize, usize),
    Choice(usize),
    /// Yes to the question.
    Yes,
    /// A line of the list of keys.
    Help(char),
    /// The empty screen's way to a new worktree.
    NewWorktree,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Into,
    Title,
    Text,
    Draft,
    Write,
    Create,
}

const PARTS: [Part; 6] = [
    Part::Into,
    Part::Title,
    Part::Text,
    Part::Draft,
    Part::Write,
    Part::Create,
];

struct Form {
    base: Field,
    title: Field,
    body: Field,
    draft: bool,
    at: Part,
    commits: Vec<String>,
    /// The base the commits are counted from.
    counted: String,
    /// The person wrote in it: a new look leaves it alone.
    touched: bool,
}

enum Mode {
    Browse,
    Ask { text: String, yes: Option<Cmd> },
    Merge { sel: usize },
    Agents(Menu, Task),
    Help,
}

enum Log {
    Wanted,
    Read(Result<String, String>),
}

/// A thing between the pull request and its merge.
struct Todo {
    id: &'static str,
    mark: (&'static str, &'static str),
    text: String,
    /// Keys and what they do; the first is the next step.
    acts: Vec<(char, String)>,
}

/// Lines of a log that are shown; the whole of it is on GitHub.
const LOG_ROWS: usize = 24;
/// Rows of a text before Enter shows the rest.
const TEXT_ROWS: usize = 12;
const NOTE_FOR: Duration = Duration::from_secs(5);
const GREEN: &str = "32";
const RED: &str = "31";

pub struct View {
    pub colors: Colors,
    /// Whose words it uses.
    pub service: Service,
    /// The pull request asked for by number, not the one of the branch.
    pub asked: bool,
    /// Unix seconds, for "2 h ago".
    pub now: i64,
    pub rules: Option<Rules>,
    /// What is being done on GitHub right now.
    pub busy: Option<String>,
    pr: Option<Pr>,
    local: Local,
    form: Option<Form>,
    /// Why there is nothing to show.
    problem: Option<String>,
    loaded: bool,
    logs: HashMap<String, Log>,
    /// Folded things that were opened, and the other way round.
    turned: HashSet<String>,
    /// Comments picked for an agent.
    picked: HashSet<String>,
    mode: Mode,
    cursor: Item,
    /// Its place in the list, for when it's gone.
    index: usize,
    items: Vec<(Item, Range<usize>)>,
    total: usize,
    top: usize,
    /// Show the cursor (or the form's caret) in the next frame.
    follow: bool,
    /// Where the cursor's thing stood on the screen before a new look.
    keep: Option<usize>,
    size: (usize, usize),
    message: Option<(String, bool, Instant)>,
    hits: Vec<Spot<Hit>>,
    /// Where the mouse is.
    pointer: Option<(usize, usize)>,
    presses: Presses,
    help_top: usize,
    pub cmds: Vec<Cmd>,
}

fn many(n: usize, one: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {one}{s}")
}

fn lines_of(t: &Thread) -> String {
    match (t.start, t.line) {
        (_, 0) => String::new(),
        (0, b) => format!(":{b}"),
        (a, b) if a == b => format!(":{b}"),
        (a, b) => format!(":{a}–{b}"),
    }
}

/// How long a check ran, or runs.
fn took(c: &Check, now: i64) -> String {
    let secs = match c.run {
        Run::Pending if c.started > 0 => return format!("{} min", (now - c.started).max(0) / 60),
        Run::Skipped | Run::Pending => return String::new(),
        _ if c.started == 0 || c.ended < c.started => return String::new(),
        _ => c.ended - c.started,
    };
    match secs {
        ..60 => format!("{secs}s"),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs % 3600 / 60),
    }
}

impl View {
    pub fn new() -> View {
        View {
            colors: Colors::default(),
            service: Service::GitHub,
            asked: false,
            now: 0,
            rules: None,
            busy: None,
            pr: None,
            local: Local::default(),
            form: None,
            problem: None,
            loaded: false,
            logs: HashMap::new(),
            turned: HashSet::new(),
            picked: HashSet::new(),
            mode: Mode::Browse,
            cursor: Item::Facts,
            index: 0,
            items: Vec::new(),
            total: 0,
            top: 0,
            follow: false,
            keep: None,
            size: (80, 24),
            message: None,
            hits: Vec::new(),
            pointer: None,
            presses: Presses::default(),
            help_top: 0,
            cmds: Vec::new(),
        }
    }

    pub fn say(&mut self, text: impl Into<String>, bad: bool) {
        self.message = Some((text.into(), bad, Instant::now()));
    }

    /// When the message goes away.
    pub fn wake(&self) -> Option<Duration> {
        let (_, _, at) = self.message.as_ref()?;
        Some(NOTE_FOR.saturating_sub(at.elapsed()))
    }

    /// The last look found nothing but a reason.
    pub fn failed(&self) -> bool {
        self.problem.is_some()
    }

    pub fn pr(&self) -> Option<&Pr> {
        self.pr.as_ref()
    }

    /// What a new pull request would be made from: base, title, text.
    pub fn written_so_far(&self) -> Option<(String, String, String)> {
        let f = self.form.as_ref()?;
        let text = |f: &Field| f.text().trim().to_string();
        Some((text(&f.base), text(&f.title), text(&f.body)))
    }

    pub fn log(&self, key: &str) -> Option<&Result<String, String>> {
        match self.logs.get(key) {
            Some(Log::Read(r)) => Some(r),
            _ => None,
        }
    }

    /// What the cursor is on stays where it is on the screen.
    fn keep_place(&mut self) {
        let at = self.items.iter().find(|i| i.0 == self.cursor);
        self.keep = at.and_then(|(_, r)| r.start.checked_sub(self.top));
    }

    pub fn set(&mut self, look: Result<Look, String>) {
        let look = match look {
            Ok(l) => l,
            Err(e) if self.pr.is_some() || self.form.is_some() => return self.say(e, true),
            Err(e) => {
                self.loaded = true;
                self.problem = Some(e);
                return;
            }
        };
        self.keep_place();
        self.loaded = true;
        self.problem = None;
        self.local = look.local;
        self.pr = look.pr;
        if let Some(pr) = &self.pr {
            self.service = pr.service;
            self.form = None;
            // What was picked or read may be gone.
            let ids: HashSet<String> = pr
                .threads
                .iter()
                .map(|t| t.id.clone())
                .chain(pr.said.iter().map(Said::id))
                .collect();
            self.picked.retain(|p| ids.contains(p));
            let failed: HashSet<String> = pr
                .checks
                .iter()
                .filter(|c| c.run == Run::Failed)
                .map(Check::key)
                .collect();
            self.logs.retain(|k, _| failed.contains(k));
        } else if let Some(s) = look.start {
            match &mut self.form {
                Some(f) if f.touched => {
                    if f.counted == s.base {
                        f.commits = s.commits;
                    }
                }
                _ => {
                    let field = |t: &str| {
                        let mut f = Field::default();
                        f.set(t);
                        f
                    };
                    self.form = Some(Form {
                        base: field(&s.base),
                        title: field(&s.title),
                        body: field(&s.body),
                        draft: false,
                        at: self.form.take().map_or(Part::Title, |f| f.at),
                        commits: s.commits,
                        counted: s.base,
                        touched: false,
                    });
                }
            }
        }
    }

    pub fn branch(&self) -> Option<String> {
        self.local.branch.clone()
    }

    /// What changed in this folder since the last look.
    pub fn set_local(&mut self, l: Local) {
        if l != self.local {
            self.keep_place();
            self.local = l;
        }
    }

    /// The commits `base` doesn't have.
    pub fn set_commits(&mut self, base: &str, commits: Result<Vec<String>, String>) {
        match (&mut self.form, commits) {
            (Some(f), Ok(c)) => {
                f.commits = c;
                f.counted = base.to_string();
            }
            (_, Err(e)) => self.say(e, true),
            _ => {}
        }
    }

    pub fn set_log(&mut self, key: String, log: Result<String, String>) {
        self.logs.insert(key, Log::Read(log));
    }

    pub fn agents(&mut self, found: Vec<Choice>) {
        if let Mode::Agents(menu, _) = &mut self.mode {
            menu.list = Some(found);
        }
    }

    /// An agent wrote the title and the description.
    pub fn written(&mut self, r: Result<(String, String, String), String>) {
        match (r, &mut self.form) {
            (Ok((title, body, who)), Some(f)) => {
                f.title.set(&title);
                f.body.set(&body);
                f.touched = true;
                self.say(
                    format!("Written by {who}. ⌘Z in a field takes it back"),
                    false,
                );
            }
            (Err(e), _) => self.say(e, true),
            _ => {}
        }
    }

    // ── What there is to do ─────────────────────────────────────────────

    /// This folder is on the pull request's branch.
    fn here(&self) -> bool {
        !self.asked || self.local.place.is_some()
    }

    /// Why commits can't go to the pull request from here.
    fn no_push(&self, pr: &Pr) -> Option<String> {
        match &self.local.place {
            Some(p) if p.branch().is_some() => None,
            Some(_) => Some(format!("{} lets nobody else push", pr.from)),
            None => Some(format!(
                "No remote here leads to {} of {}",
                pr.head, pr.from
            )),
        }
    }

    fn todos(&self, pr: &Pr) -> Vec<Todo> {
        let mut out: Vec<Todo> = Vec::new();
        const WAIT: (&str, &str) = ("●", "33");
        const BAD: (&str, &str) = ("✗", RED);
        const GOOD: (&str, &str) = ("✓", GREEN);
        const INFO: (&str, &str) = ("·", DIM);
        let mut add = |id, mark, text: String, acts: &[(char, &str)]| {
            out.push(Todo {
                id,
                mark,
                text,
                acts: acts.iter().map(|(c, t)| (*c, t.to_string())).collect(),
            });
        };
        let l = &self.local;
        let here = self.here();
        let hub = self.service.name();
        if !pr.state.is_open() {
            let (mark, text) = match pr.state {
                State::Merged => (GOOD, format!("Merged into {}", pr.base)),
                _ => (INFO, "Closed without merging".to_string()),
            };
            add("end", mark, text, &[]);
            return out;
        }
        if !here {
            let on = l.branch.as_deref().unwrap_or("no branch");
            // A fork's branch may have the same name.
            let whose = match on == pr.head {
                true => format!("{}'s {}", pr.from, pr.head),
                false => pr.head.clone(),
            };
            let text = format!("This folder is on {on}: fixes need a checkout of {whose}");
            add("elsewhere", INFO, text, &[('n', "New worktree")]);
        }
        if here && l.newer {
            let text = format!("{hub} has commits that aren't here");
            let pull = l.place.as_ref().map_or("", |_| "Pull them");
            add("newer", WAIT, text, &[('u', pull)]);
        }
        if here && l.ahead > 0 {
            let what = many(l.ahead, "commit");
            let text = match l.ahead {
                1 => format!("{what} here isn't on {hub}"),
                _ => format!("{what} here aren't on {hub}"),
            };
            let push = self.no_push(pr).map_or("Push", |_| "");
            add("ahead", WAIT, text, &[('p', push)]);
        }
        if here && l.dirty > 0 {
            let text = match l.dirty {
                1 => "1 file here isn't committed".to_string(),
                n => format!("{n} files here aren't committed"),
            };
            add("dirty", INFO, text, &[]);
        }
        let agent = if here { "Fix with an agent" } else { "" };
        if pr.merge == Merge::Conflicts {
            let text = format!("Conflicts with {}", pr.base);
            add("conflicts", BAD, text, &[('f', agent)]);
        }
        let (failed, running) = (pr.count(Run::Failed), pr.count(Run::Pending));
        if failed > 0 {
            let text = format!("{} failed", many(failed, "check"));
            add("failed", BAD, text, &[('f', agent), ('r', "Run again")]);
        }
        if pr.merge == Merge::Behind {
            let text = format!("{} has newer commits that must come in first", pr.base);
            let bring = match self.service {
                Service::GitHub => "Bring them in",
                Service::GitLab => "Rebase it",
            };
            add("behind", WAIT, text, &[('u', bring)]);
        }
        if running > 0 {
            let is = if running == 1 { "is" } else { "are" };
            let text = format!("{} {is} still running", many(running, "check"));
            add("running", WAIT, text, &[]);
        }
        let open = pr.open_threads();
        let give = if here { "Give to an agent" } else { "" };
        if open > 0 || pr.decision == Decision::Changes {
            let who: Vec<&str> = pr
                .said
                .iter()
                .filter(|s| s.verdict == "requested changes")
                .map(|s| s.author.as_str())
                .collect();
            let text = match (who.is_empty(), open) {
                (true, _) => many(open, "open conversation"),
                (_, 0) => format!("{} wants changes", who.join(", ")),
                _ => format!(
                    "{} wants changes, {}",
                    who.join(", "),
                    many(open, "open conversation")
                ),
            };
            add("review", WAIT, text, &[('a', give)]);
        }
        if pr.decision == Decision::Required {
            add("approval", INFO, "Waits for an approval".into(), &[]);
        }
        if pr.state == State::Draft {
            let text = "A draft: nobody is asked for a review yet".to_string();
            add("draft", INFO, text, &[('w', "Ready for review")]);
        } else if pr.auto_merge {
            add(
                "auto",
                GOOD,
                "Merges by itself when everything is green".into(),
                &[],
            );
        } else if pr.merge == Merge::Clean && failed == 0 && running == 0 {
            add("ready", GOOD, "Can be merged".into(), &[('m', "Merge")]);
        } else if pr.merge == Merge::Blocked && out.iter().all(|t| t.mark == INFO) {
            let text = "A rule of the repository holds it back".to_string();
            if pr.decision != Decision::Required {
                out.push(Todo {
                    id: "blocked",
                    mark: WAIT,
                    text,
                    acts: vec![('o', format!("See on {hub}"))],
                });
            }
        }
        for t in &mut out {
            t.acts.retain(|a| !a.1.is_empty());
        }
        out
    }

    /// The first thing that can be done now.
    fn next_step(&self) -> Option<(char, String)> {
        let pr = self.pr.as_ref()?;
        let todos = self.todos(pr);
        let first = todos.iter().flat_map(|t| t.acts.first()).next()?;
        Some(first.clone())
    }

    /// Comments an agent gets when none is picked.
    fn waiting_comments(pr: &Pr) -> Vec<String> {
        let open = pr.threads.iter().filter(|t| !t.resolved);
        let wants = |s: &&Said| s.verdict == "requested changes" && !s.text.trim().is_empty();
        open.map(|t| t.id.clone())
            .chain(pr.said.iter().filter(wants).map(Said::id))
            .collect()
    }

    // ── Keys ────────────────────────────────────────────────────────────

    fn ask(&mut self, text: impl Into<String>, yes: Cmd) {
        self.mode = Mode::Ask {
            text: text.into(),
            yes: Some(yes),
        };
    }

    fn give(&mut self, task: Task) {
        self.mode = Mode::Agents(Menu::default(), task);
        self.cmds.push(Cmd::Agents);
    }

    /// What a letter does, wherever it's pressed or clicked.
    fn letter(&mut self, c: char) {
        match c {
            '?' | 'h' => return self.mode = Mode::Help,
            'q' => return self.leave(),
            'R' => {
                self.say("Looking again…", false);
                return self.cmds.push(Cmd::Reload);
            }
            'd' => return self.cmds.push(Cmd::Review),
            _ => {}
        }
        let Some(pr) = &self.pr else { return };
        let (n, base, headed) = (pr.number, pr.base.clone(), pr.head.clone());
        let (hub, name) = (self.service.name(), self.service.numbered(n));
        let (open, here) = (pr.state.is_open(), self.here());
        let failed = pr.count(Run::Failed);
        match c {
            'o' => {
                let url = self.address(true);
                self.cmds.push(Cmd::Browse(url));
            }
            'y' => {
                let url = self.address(false);
                self.say(format!("Copied {url}"), false);
                self.cmds.push(Cmd::Copy(url));
            }
            'e' => match self.thread_here().map(|t| (t.path.clone(), t.line)) {
                Some((path, _)) if path.is_empty() => self.say("It's about no file", false),
                Some((path, line)) => self.cmds.push(Cmd::Open(path, line.max(1))),
                None => self.say("Put the cursor on a conversation", false),
            },
            'f' | 'a' | 'p' | 'u' | 'r' | 'w' | 'm' | 'x' if !open => {
                self.say("It's closed already", false);
            }
            'n' if here => self.say(format!("This folder is on {headed} already"), false),
            'n' => self.cmds.push(Cmd::Worktree(n)),
            'f' | 'a' | 'p' if !here => {
                self.say(format!("This folder isn't on {headed}"), true);
            }
            'f' if failed == 0 && pr.merge != Merge::Conflicts => {
                self.say("Nothing failed and nothing conflicts", false);
            }
            'f' => self.give(Task::Fix),
            'a' => {
                let ids = match self.picked.is_empty() {
                    true => Self::waiting_comments(pr),
                    // In the order of the page.
                    false => (pr.threads.iter().map(|t| t.id.clone()))
                        .chain(pr.said.iter().map(Said::id))
                        .filter(|i| self.picked.contains(i))
                        .collect(),
                };
                if ids.is_empty() {
                    self.say("No open comments. Space picks one", false);
                } else {
                    self.give(Task::Address(ids));
                }
            }
            'p' if self.local.ahead == 0 => {
                let text = match self.local.dirty {
                    0 => format!("{hub} has every commit already"),
                    _ => "Commit the changes first".into(),
                };
                self.say(text, false);
            }
            'p' => {
                let what = many(self.local.ahead, "commit");
                let text = match (self.no_push(pr), &self.local.place) {
                    (Some(e), _) => return self.say(e, true),
                    (_, Some(p)) if p.remote != "origin" => {
                        format!("Push {what} to {headed} of {}?", pr.from)
                    }
                    _ => format!("Push {what} of {headed}?"),
                };
                self.ask(text, Cmd::Do(Step::Push));
            }
            'u' if here && self.local.newer && self.local.place.is_some() => {
                let text = format!("Pull the new commits of {headed} into this folder?");
                self.ask(text, Cmd::Do(Step::Pull));
            }
            'u' if pr.merge == Merge::Behind => {
                let text = match self.service {
                    Service::GitHub => format!("Bring {base} into {headed} on GitHub?"),
                    Service::GitLab => format!(
                        "Rebase {headed} onto {base} on GitLab? That writes its commits anew; \
                         this folder keeps the old ones."
                    ),
                };
                self.ask(text, Cmd::Do(Step::Update));
            }
            'u' => self.say(format!("{headed} has everything it needs"), false),
            'r' if failed == 0 => self.say("No check failed", false),
            'r' => {
                let what = match failed {
                    1 => "the failed check".to_string(),
                    n => format!("the {n} failed checks"),
                };
                self.ask(format!("Run {what} again?"), Cmd::Do(Step::Rerun));
            }
            'w' => {
                let draft = pr.state == State::Draft;
                let text = match draft {
                    true => format!("Ask for reviews of {name}? It isn't a draft any more then."),
                    false => format!("Turn {name} back into a draft?"),
                };
                self.ask(text, Cmd::Do(Step::Ready(draft)));
            }
            'm' if pr.state == State::Draft => {
                self.say("A draft can't be merged: w makes it ready", false);
            }
            'm' if pr.merge == Merge::Conflicts => {
                self.say(
                    format!("It conflicts with {base}: f gives that to an agent"),
                    true,
                );
            }
            'm' if pr.merge == Merge::Behind => {
                self.say(format!("{base} must come in first: u does that"), false);
            }
            'm' => self.mode = Mode::Merge { sel: 0 },
            'x' => match self.thread_here().map(|t| (t.id.clone(), t.resolved)) {
                Some((thread, resolved)) => {
                    let text = match resolved {
                        true => format!("Open this conversation again on {hub}?"),
                        false => format!("Mark this conversation as resolved on {hub}?"),
                    };
                    let done = !resolved;
                    self.ask(text, Cmd::Do(Step::Resolve { thread, done }));
                }
                None => self.say("Put the cursor on a conversation", false),
            },
            _ => {}
        }
    }

    fn leave(&mut self) {
        if self.form.as_ref().is_some_and(|f| f.touched) {
            return self.ask(
                "Close without creating it? What you wrote is lost.",
                Cmd::Quit,
            );
        }
        self.cmds.push(Cmd::Quit);
    }

    fn thread_here(&self) -> Option<&Thread> {
        let Item::Thread(id) = &self.cursor else {
            return None;
        };
        self.pr.as_ref()?.threads.iter().find(|t| t.id == *id)
    }

    /// The page of what the cursor is on, else the pull request's.
    fn address(&self, exact: bool) -> String {
        let Some(pr) = &self.pr else {
            return String::new();
        };
        let url = match &self.cursor {
            _ if !exact => None,
            Item::Check(k) => pr.checks.iter().find(|c| c.key() == *k).map(|c| &c.url),
            Item::Thread(_) => self
                .thread_here()
                .and_then(|t| t.comments.first())
                .map(|c| &c.url),
            Item::Said(id) => pr.said.iter().find(|s| s.id() == *id).map(|s| &s.url),
            _ => None,
        };
        // Only a web page is opened, whatever a service calls its address.
        url.filter(|u| u.starts_with("https://") || u.starts_with("http://"))
            .unwrap_or(&pr.url)
            .clone()
    }

    /// Ways to merge: the method, whether it waits, what it's called.
    fn ways(&self) -> Vec<(String, bool, String)> {
        let Some(pr) = &self.pr else {
            return Vec::new();
        };
        let all: &[&str] = match self.service {
            Service::GitHub => &["squash", "merge", "rebase"],
            Service::GitLab => &["squash", "merge"],
        };
        let known = self.rules.as_ref().map(|r| r.methods.clone());
        let methods = known
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| all.iter().map(|m| m.to_string()).collect());
        // What GitHub would refuse now can still wait for its turn.
        let wait = pr.merge == Merge::Blocked || pr.count(Run::Pending) > 0;
        let now = pr.merge != Merge::Blocked;
        let name = |m: &str| match m {
            "squash" => "Squash into one commit",
            "rebase" => "Rebase the commits",
            "ff" => "Merge without a merge commit",
            _ => "Merge with a merge commit",
        };
        let mut out = Vec::new();
        for when_green in [true, false] {
            if (when_green && !wait) || (!when_green && !now) {
                continue;
            }
            for m in &methods {
                let when = match (when_green, wait) {
                    (true, _) => " when everything is green",
                    (_, true) => " now",
                    _ => "",
                };
                out.push((m.clone(), when_green, format!("{}{when}", name(m))));
            }
        }
        out
    }

    fn pick_way(&mut self, i: usize) {
        self.mode = Mode::Browse;
        let (Some(pr), Some((method, when_green, name))) =
            (&self.pr, self.ways().into_iter().nth(i))
        else {
            return;
        };
        let warn = match pr.count(Run::Failed) {
            0 => String::new(),
            n => format!("{} failed. ", many(n, "check")),
        };
        let text = format!(
            "{warn}{name}: {} into {}?",
            self.service.numbered(pr.number),
            pr.base
        );
        self.ask(text, Cmd::Do(Step::Merge { method, when_green }));
    }

    fn picked_agent(&mut self, p: Picked) {
        match p {
            Picked::To(to) => {
                if let Mode::Agents(_, task) = std::mem::replace(&mut self.mode, Mode::Browse) {
                    if matches!(task, Task::Address(_)) {
                        self.picked.clear();
                    }
                    self.cmds.push(Cmd::Send(to, task));
                }
            }
            Picked::Close => self.mode = Mode::Browse,
            Picked::Nothing => {}
        }
    }

    pub fn key(&mut self, k: &Key) {
        self.message = None;
        let ctrl_c = k.mods & m::CTRL != 0 && matches!(k.key, K::Char(c) if latin(c) == 'c');
        if ctrl_c {
            return self.leave();
        }
        match &mut self.mode {
            Mode::Ask { yes, .. } => {
                let cmd = yes.take().filter(|_| is_yes(k));
                self.mode = Mode::Browse;
                self.cmds.extend(cmd);
            }
            Mode::Help => self.mode = Mode::Browse,
            Mode::Agents(menu, _) => {
                let picked = menu.key(k);
                self.picked_agent(picked);
            }
            Mode::Merge { sel } => {
                let mut at = *sel;
                let n = self.ways().len();
                match &k.key {
                    K::Up => at = at.saturating_sub(1),
                    K::Down => at = (at + 1).min(n.saturating_sub(1)),
                    K::Enter => return self.pick_way(at),
                    K::Char(c) if c.to_digit(10).is_some_and(|d| d > 0 && d as usize <= n) => {
                        return self.pick_way(*c as usize - '1' as usize);
                    }
                    _ => return self.mode = Mode::Browse,
                }
                self.mode = Mode::Merge { sel: at };
            }
            Mode::Browse if self.pr.is_none() && self.form.is_some() => self.form_key(k),
            Mode::Browse => self.browse(k),
        }
    }

    fn browse(&mut self, k: &Key) {
        let cmd = k.mods & m::SUPER != 0;
        let ctrl = k.mods & m::CTRL != 0;
        let page = self.body().saturating_sub(2).max(1);
        let c = match &k.key {
            K::Up if cmd => return self.go(0),
            K::Down if cmd => return self.go(usize::MAX),
            K::Up => return self.step(false),
            K::Down => return self.step(true),
            K::PageUp => return self.scroll(-(page as isize)),
            K::PageDown => return self.scroll(page as isize),
            K::Home => return self.go(0),
            K::End => return self.go(usize::MAX),
            K::Enter => return self.enter(),
            K::Esc => return self.picked.clear(),
            K::F(1) => '?',
            K::F(5) => 'R',
            K::Char(c) => {
                // The letter as typed (⇧ makes it a capital), on a US layout.
                let typed = k.text.as_deref().and_then(|t| t.chars().next());
                latin(typed.unwrap_or(*c))
            }
            _ => return,
        };
        if cmd {
            return match c.to_ascii_lowercase() {
                'c' => self.letter('y'),
                'r' => self.letter('R'),
                _ => {}
            };
        }
        if ctrl {
            return match c.to_ascii_lowercase() {
                'd' => self.scroll(page as isize / 2),
                'u' => self.scroll(-(page as isize / 2)),
                'f' => self.scroll(page as isize),
                'b' => self.scroll(-(page as isize)),
                'n' => self.step(true),
                'p' => self.step(false),
                'r' => self.letter('R'),
                'q' => self.leave(),
                _ => {}
            };
        }
        match c {
            'j' => self.step(true),
            'k' => self.step(false),
            'g' => self.go(0),
            'G' => self.go(usize::MAX),
            ']' | '[' => self.hop(c == ']'),
            ' ' => {
                let id = match &self.cursor {
                    Item::Thread(id) | Item::Said(id) => id.clone(),
                    _ => return self.say("Space picks a comment for an agent", false),
                };
                self.pick(id);
            }
            c => self.letter(c),
        }
    }

    fn pick(&mut self, id: String) {
        if !self.picked.remove(&id) {
            self.picked.insert(id);
        }
    }

    fn turn(&mut self, id: &str) {
        if !self.turned.remove(id) {
            self.turned.insert(id.to_string());
        }
        self.follow = true;
    }

    fn enter(&mut self) {
        match self.cursor.clone() {
            Item::Facts => self.letter('o'),
            Item::Todo(id) => {
                let act = self.pr.as_ref().and_then(|pr| {
                    let t = self.todos(pr).into_iter().find(|t| t.id == id)?;
                    t.acts.first().map(|a| a.0)
                });
                if let Some(c) = act {
                    self.letter(c);
                }
            }
            Item::Check(key) => {
                let Some(pr) = &self.pr else { return };
                let failed = pr
                    .checks
                    .iter()
                    .any(|c| c.key() == key && c.run == Run::Failed);
                if !failed {
                    return self.letter('o');
                }
                self.turn(&key);
                let again = matches!(self.logs.get(&key), None | Some(Log::Read(Err(_))));
                if self.turned.contains(&key) && again {
                    self.logs.insert(key.clone(), Log::Wanted);
                    self.cmds.push(Cmd::Log(key));
                }
            }
            Item::Passed => self.turn("passed"),
            Item::Resolved => self.turn("resolved"),
            Item::Body => self.turn("body"),
            Item::Thread(id) | Item::Said(id) => self.turn(&id),
        }
    }

    // ── Moving ──────────────────────────────────────────────────────────

    fn body(&self) -> usize {
        self.size.1.saturating_sub(2).max(1)
    }

    fn at(&self) -> usize {
        let at = self.items.iter().position(|i| i.0 == self.cursor);
        at.unwrap_or(self.index.min(self.items.len().saturating_sub(1)))
    }

    fn go(&mut self, i: usize) {
        let i = i.min(self.items.len().saturating_sub(1));
        if let Some((item, _)) = self.items.get(i) {
            self.cursor = item.clone();
            self.index = i;
            self.follow = true;
        }
    }

    fn step(&mut self, down: bool) {
        let at = self.at();
        // Something higher than the screen is read before the next one.
        if let Some((_, r)) = self.items.get(at) {
            let bottom = self.top + self.body();
            if down && r.end > bottom && r.start < bottom {
                return self.scroll(3.min(r.end - bottom) as isize);
            }
            if !down && r.start < self.top && r.end > self.top {
                return self.scroll(-(3.min(self.top - r.start) as isize));
            }
        }
        self.go(if down { at + 1 } else { at.saturating_sub(1) });
    }

    fn scroll(&mut self, by: isize) {
        let max = self.total.saturating_sub(self.body());
        self.top = self.top.saturating_add_signed(by).min(max);
    }

    /// The next conversation or comment.
    fn hop(&mut self, down: bool) {
        let at = self.at();
        let is = |i: &usize| matches!(self.items[*i].0, Item::Thread(_) | Item::Said(_));
        let to = match down {
            true => (at + 1..self.items.len()).find(is),
            false => (0..at).rev().find(is),
        };
        match to {
            Some(i) => self.go(i),
            None => self.say("No more comments that way", false),
        }
    }

    // ── The form ────────────────────────────────────────────────────────

    fn form_cols(&self) -> usize {
        self.size.0.saturating_sub(14).clamp(20, 100)
    }

    fn focus(&mut self, to: Part) {
        let Some(f) = &mut self.form else { return };
        let base = f.base.text().trim().to_string();
        if f.at == Part::Into && to != Part::Into && base != f.counted && !base.is_empty() {
            self.cmds.push(Cmd::Base(base));
        }
        f.at = to;
        self.follow = true;
    }

    fn next_part(&mut self, down: bool) {
        let Some(f) = &self.form else { return };
        let i = PARTS.iter().position(|p| *p == f.at).unwrap_or(0);
        let i = match down {
            true => (i + 1) % PARTS.len(),
            false => (i + PARTS.len() - 1) % PARTS.len(),
        };
        self.focus(PARTS[i]);
    }

    fn press(&mut self, p: Part) {
        self.focus(p);
        match p {
            Part::Draft => {
                if let Some(f) = &mut self.form {
                    f.draft = !f.draft;
                    f.touched = true;
                }
            }
            Part::Write if self.busy.is_none() => self.cmds.push(Cmd::WriteUp),
            Part::Create => self.create(),
            _ => {}
        }
    }

    fn create(&mut self) {
        let Some(f) = &self.form else { return };
        let branch = self.local.branch.clone().unwrap_or_default();
        let (base, title) = (f.base.text().trim(), f.title.text().trim());
        let part = match (base.is_empty(), title.is_empty()) {
            (true, _) => Some((Part::Into, "Which branch should it go into?")),
            (_, true) => Some((Part::Title, "It needs a title")),
            _ => None,
        };
        if let Some((p, text)) = part {
            self.focus(p);
            return self.say(text, true);
        }
        if f.commits.is_empty() && f.counted == base {
            return self.say(
                format!("{branch} has no commits that {base} doesn't have"),
                true,
            );
        }
        let new = New {
            title: title.split_whitespace().collect::<Vec<_>>().join(" "),
            body: f.body.text().trim_end().to_string(),
            base: base.to_string(),
            head: branch.clone(),
            draft: f.draft,
        };
        let hub = self.service.name();
        let what = match f.draft {
            true => "a draft".to_string(),
            false => format!("a {}", self.service.request()),
        };
        let text = match self.local.pushed && self.local.ahead == 0 {
            true => format!("Open {what} into {base} on {hub}?"),
            false => format!("Push {branch} and open {what} into {base} on {hub}?"),
        };
        self.ask(text, Cmd::Do(Step::Create(new)));
    }

    fn form_key(&mut self, k: &Key) {
        let cols = self.form_cols();
        let Some(f) = &mut self.form else { return };
        let at = f.at;
        let cmd = k.mods & m::SUPER != 0;
        let field = match at {
            Part::Into => Some(&mut f.base),
            Part::Title => Some(&mut f.title),
            Part::Text => Some(&mut f.body),
            _ => None,
        };
        match k.key {
            K::Esc => return self.leave(),
            K::Tab => return self.next_part(k.mods & m::SHIFT == 0),
            K::Enter if cmd => return self.create(),
            K::Enter if at != Part::Text => {
                return match at {
                    Part::Into | Part::Title => self.next_part(true),
                    p => self.press(p),
                };
            }
            K::F(1) => return self.letter('?'),
            _ => {}
        }
        let Some(field) = field else {
            match &k.key {
                K::Up | K::Down => self.next_part(k.key == K::Down),
                K::Char(' ') => self.press(at),
                K::Char(c) if !cmd => {
                    let c = latin(*c);
                    self.letter(c);
                }
                _ => {}
            }
            return;
        };
        match k.key {
            K::Up | K::Down => {
                let down = k.key == K::Down;
                if !vertical(field, cols, down, k.mods & m::SHIFT != 0) {
                    self.next_part(down);
                }
            }
            K::Char(c) if cmd && latin(c) == 'c' => {
                let text = field.selected().to_string();
                self.cmds.push(Cmd::Copy(text));
            }
            K::Enter => {
                field.insert("\n");
                f.touched = true;
            }
            _ => {
                if edit_key(field, k) {
                    f.touched = true;
                }
            }
        }
        self.follow = true;
    }

    pub fn paste(&mut self, text: &str) {
        if !matches!(self.mode, Mode::Browse) {
            return;
        }
        let Some(f) = &mut self.form else { return };
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let line = || text.split_whitespace().collect::<Vec<_>>().join(" ");
        match f.at {
            Part::Into => f.base.insert(&line()),
            Part::Title => f.title.insert(&line()),
            Part::Text => f.body.insert(&text),
            _ => return,
        }
        f.touched = true;
        self.follow = true;
    }

    // ── Mouse ───────────────────────────────────────────────────────────

    pub fn mouse(&mut self, kind: MouseKind, col: usize, row: usize) {
        match kind {
            MouseKind::WheelDown => return self.wheel(3),
            MouseKind::WheelUp => return self.wheel(-3),
            MouseKind::Press => {}
            // Moving, with a button or without one.
            MouseKind::Drag => return self.pointer = Some((col, row)),
            _ => return,
        }
        self.message = None;
        let twice = self.presses.again(col, row);
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|(r, c, _)| *r == row && c.contains(&col))
            .map(|h| h.2.clone());
        if !matches!(self.mode, Mode::Browse) {
            match (&mut self.mode, hit) {
                (Mode::Agents(menu, _), Some(Hit::Choice(i))) => {
                    let picked = menu.pick(i);
                    self.picked_agent(picked);
                }
                (Mode::Merge { .. }, Some(Hit::Choice(i))) => self.pick_way(i),
                (Mode::Help, Some(Hit::Help(c))) => {
                    self.mode = Mode::Browse;
                    self.key(&press(c));
                }
                // A double click on what asked is no answer.
                (Mode::Ask { .. }, _) if twice => {}
                (Mode::Ask { .. }, Some(Hit::Yes)) => self.key(&press('y')),
                _ => self.mode = Mode::Browse,
            }
            return;
        }
        match hit {
            Some(Hit::Key(c)) => self.key(&press(c)),
            Some(Hit::NewWorktree) => self.cmds.push(Cmd::NewWorktree),
            Some(Hit::Pick(id)) => self.pick(id),
            Some(Hit::More(i)) => {
                self.go(i);
                self.enter();
            }
            Some(Hit::Item(i)) => {
                self.go(i);
                let folds = matches!(self.cursor, Item::Check(_) | Item::Passed | Item::Resolved);
                let runs = matches!(&self.cursor, Item::Check(k) if self
                    .pr
                    .as_ref()
                    .is_some_and(|p| p.checks.iter().any(|c| c.key() == *k && c.run != Run::Failed)));
                if folds && !runs {
                    self.enter();
                }
                self.follow = false;
            }
            Some(Hit::Part(p, row, x)) => {
                let cols = self.form_cols();
                let at = col.saturating_sub(x);
                if let Some(f) = &mut self.form {
                    let field = match p {
                        Part::Into => &mut f.base,
                        Part::Title => &mut f.title,
                        Part::Text => &mut f.body,
                        _ => return self.press(p),
                    };
                    let rows = prose(field.text(), cols);
                    let r = rows.get(row).or(rows.last()).cloned().unwrap_or(0..0);
                    let to = byte_at(field.text(), &r, at);
                    field.place(to, false);
                }
                self.focus(p);
            }
            Some(Hit::Choice(_) | Hit::Yes | Hit::Help(_)) | None => {}
        }
    }

    fn wheel(&mut self, by: isize) {
        match self.mode {
            Mode::Help => self.help_top = self.help_top.saturating_add_signed(by.signum()),
            _ => self.scroll(by),
        }
    }

    // ── Drawing ─────────────────────────────────────────────────────────

    /// The rows of the screen and the caret's place (column, row).
    pub fn draw(&mut self, w: usize, h: usize) -> (Vec<String>, Option<(usize, usize)>) {
        let h = h.max(4);
        self.size = (w, h);
        if self
            .message
            .as_ref()
            .is_some_and(|m| m.2.elapsed() >= NOTE_FOR)
        {
            self.message = None;
        }
        self.hits.clear();
        let body = self.body();
        let mut rows = vec![self.draw_head(w)];
        let mut caret = None;
        let (mut items, mut lines, mut caret_at) = Page::of(self, w);
        if !items.is_empty() && !items.iter().any(|i| i.0 == self.cursor) {
            // What the cursor stood on is gone: its neighbour is next.
            let i = self.index.min(items.len() - 1);
            self.cursor = items[i].0.clone();
            (items, lines, caret_at) = Page::of(self, w);
        }
        self.total = lines.len();
        self.items = items;
        self.index = self.at();
        if let (Some((_, r)), Some(y)) = (self.items.get(self.index), self.keep.take()) {
            self.top = r.start.saturating_sub(y);
        }
        if self.follow {
            let at = match caret_at {
                Some((_, y)) => Some(y..y + 1),
                None => self.items.get(self.index).map(|i| i.1.clone()),
            };
            if let Some(r) = at {
                self.reveal(r);
            }
            self.follow = false;
        }
        self.scroll(0);
        if lines.is_empty() {
            let at = rows.len();
            rows.extend(self.draw_empty(w, body, at));
        }
        for line in lines.into_iter().skip(self.top).take(body) {
            let row = rows.len();
            if let Some(i) = line.item {
                self.hits.push((row, 0..w, Hit::Item(i)));
            }
            let hits = line.hits.into_iter().map(|(c, hit)| (row, c, hit));
            self.hits.extend(hits);
            rows.push(line.text);
        }
        rows.resize_with(body + 1, || Ink::new(w).done(None));
        if let Some((x, y)) = caret_at
            && matches!(self.mode, Mode::Browse)
            && (self.top..self.top + body).contains(&y)
        {
            caret = Some((x.min(w.saturating_sub(1)), y - self.top + 1));
        }
        rows.push(self.draw_foot(w, h - 1));
        self.draw_overlay(&mut rows, w);
        let mode = &self.mode;
        light(&mut rows, &self.hits, self.pointer, &self.colors, |h| {
            let browse = matches!(mode, Mode::Browse);
            match h {
                Hit::Help(_) | Hit::Yes => true,
                Hit::Choice(_) => !browse,
                // A field isn't a button.
                Hit::Part(p, ..) => browse && matches!(p, Part::Draft | Part::Write | Part::Create),
                _ => browse,
            }
        });
        (rows, caret)
    }

    fn reveal(&mut self, r: Range<usize>) {
        let body = self.body();
        // The heading above it, too.
        let pad = if body > 10 { 2 } else { 0 };
        if r.start < self.top + pad {
            self.top = r.start.saturating_sub(pad);
        } else if r.end + pad > self.top + body {
            self.top = (r.end + pad)
                .saturating_sub(body)
                .min(r.start.saturating_sub(pad));
        }
    }

    /// What there is to say without a page, and what to do then; `at`: the
    /// screen's row it starts on.
    fn draw_empty(&mut self, w: usize, n: usize, at: usize) -> Vec<String> {
        let branch = self.local.branch.as_deref();
        let text = match (&self.problem, self.loaded, branch) {
            (Some(e), ..) => e.clone(),
            (_, false, _) => format!("Looking for the {}…", self.service.request()),
            (.., None) => "No branch is checked out here".into(),
            (.., Some(b)) => format!(
                "This is {b}. A {} needs a branch of its own",
                self.service.request()
            ),
        };
        let mut buttons = Vec::new();
        if self.loaded {
            if self.problem.is_none() && branch.is_some() {
                let new = Button::new("New Worktree", "", Hit::NewWorktree);
                buttons.push(new.main());
            }
            buttons.push(Button::new("Look Again", "R", Hit::Key('R')));
        }
        let wide = prose(&text, w.saturating_sub(4).min(70));
        let tall = wide.len() + if buttons.is_empty() { 0 } else { 2 };
        let from = n.saturating_sub(tall) / 2;
        (0..n)
            .map(|r| {
                let mut ink = Ink::new(w);
                let i = r.checked_sub(from);
                if let Some(t) = i.and_then(|i| wide.get(i)) {
                    let t = text[t.clone()].trim_end();
                    ink.to(w.saturating_sub(cells(t)) / 2, None);
                    ink.put(t, DIM, None);
                } else if i == Some(wide.len() + 1) && !buttons.is_empty() {
                    let wide: usize = buttons.iter().map(|b| b.width(true) + 1).sum();
                    ink.to(w.saturating_sub(wide + 1) / 2, None);
                    let more = Some(Hit::Key('?'));
                    let hits = put_buttons(&mut ink, &buttons, more, &self.colors, None);
                    self.hits
                        .extend(hits.into_iter().map(|(c, h)| (at + r, c, h)));
                }
                ink.done(None)
            })
            .collect()
    }

    /// The button of the next step, where it has room, and the cells that
    /// leaves for the title.
    fn beside_title(&self, pr: &Pr, w: usize) -> (Option<(char, String)>, usize) {
        let button = self
            .next_step()
            .map(|(c, t)| (c, format!(" {t}  {c} ")))
            .filter(|(_, b)| w > cells(b) + 31);
        let used = cells(&format!(
            " {}  {}    ",
            self.service.numbered(pr.number),
            pr.state.label()
        ));
        let need = button.as_ref().map_or(0, |(_, b)| cells(b) + 1);
        (button, w.saturating_sub(used + need))
    }

    fn draw_head(&mut self, w: usize) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let chip = Some(mix(self.colors.bg, self.colors.fg, 0.16));
        let mut ink = Ink::new(w);
        let Some(pr) = &self.pr else {
            let branch = self.local.branch.as_deref().unwrap_or_default();
            let text = match &self.form {
                Some(_) => format!(" {branch} has no {} yet", self.service.request()),
                None => format!(" {}", self.service.title()),
            };
            ink.put(&text, "1", bg);
            return ink.done(bg);
        };
        let name = self.service.numbered(pr.number);
        ink.put(&format!(" {name} "), "1", bg);
        let state = format!(" {} ", pr.state.label());
        match pr.state {
            State::Open => ink.put(&state, "30;42", None),
            State::Merged => ink.put(&state, "30;45", None),
            State::Closed => ink.put(&state, "30;41", None),
            State::Draft => ink.put(&state, "", chip),
        }
        let (button, room) = self.beside_title(pr, w);
        ink.put("  ", "", bg);
        ink.put(&head(&pr.title, room), "1", bg);
        if let Some((c, text)) = button {
            ink.to(w - cells(&text) - 1, bg);
            let from = ink.col;
            ink.put(&text, "1;30;43", None);
            self.hits.push((0, from..ink.col, Hit::Key(c)));
        }
        ink.done(bg)
    }

    fn draw_foot(&mut self, w: usize, row: usize) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let mut ink = Ink::new(w);
        if let Mode::Ask { text, .. } = &self.mode {
            let (yes, _) = put_question(&mut ink, w, text, "1;33", bg, &self.colors);
            self.hits.push((row, yes, Hit::Yes));
            return ink.done(bg);
        }
        if let Some((text, bad, _)) = &self.message {
            let code = if *bad { RED } else { ACCENT };
            put_message(&mut ink, w, text, code, bg);
            return ink.done(bg);
        }
        if let Some(b) = &self.busy {
            ink.put(&format!(" {b}"), ACCENT, bg);
            return ink.done(bg);
        }
        // A form has no list of keys: it would type them.
        let form = self.pr.is_none() && self.form.is_some();
        let more = (!form).then_some(Hit::Key('?'));
        let hits = put_buttons(&mut ink, &self.buttons(), more, &self.colors, bg);
        self.hits.extend(hits.into_iter().map(|(c, h)| (row, c, h)));
        ink.done(bg)
    }

    /// What can be done now: the next step, then what the cursor is on.
    fn buttons(&self) -> Vec<Button<Hit>> {
        let key = |label: &str, key, c| Button::new(label, key, Hit::Key(c));
        let close = key("Close", "q", 'q');
        let Some(pr) = &self.pr else {
            if self.form.is_some() {
                let part = |p| Hit::Part(p, 0, 0);
                return vec![
                    Button::new("Create", "⌘↩", part(Part::Create)).main(),
                    Button::new("Write With Agent", "", part(Part::Write)),
                    key("Cancel", "Esc", '\x1b'),
                ];
            }
            return vec![key("Look Again", "R", 'R').main(), close];
        };
        let (open, here) = (pr.state.is_open(), self.here());
        let next = self.next_step().map(|n| n.0);
        let mut all = Vec::new();
        let mut add = |label: &str, k, c: char| {
            let mut b = key(label, k, c);
            if next == Some(c) && self.picked.is_empty() {
                b = b.main();
            }
            all.push((c, b));
        };
        let shown = |id: &str, more: &'static str, less: &'static str| {
            if self.turned.contains(id) { less } else { more }
        };
        match &self.cursor {
            Item::Check(k) => match pr.checks.iter().find(|c| c.key() == *k) {
                Some(c) if c.run == Run::Failed => {
                    add(shown(k, "Show Log", "Hide Log"), "↩", '\n');
                }
                _ => add("Open Check", "↩", '\n'),
            },
            Item::Passed => add(shown("passed", "Show Passed", "Hide Passed"), "↩", '\n'),
            Item::Resolved => add(
                shown("resolved", "Show Resolved", "Hide Resolved"),
                "↩",
                '\n',
            ),
            Item::Body => add(shown("body", "Show More", "Show Less"), "↩", '\n'),
            Item::Thread(id) | Item::Said(id) => {
                let picked = self.picked.contains(id);
                add(if picked { "Unpick" } else { "Pick" }, "Space", ' ');
                add("Fold or Unfold", "↩", '\n');
                if let Some(t) = self.thread_here() {
                    add("Open File", "e", 'e');
                    if open {
                        let what = if t.resolved { "Reopen" } else { "Resolve" };
                        add(what, "x", 'x');
                    }
                }
            }
            Item::Facts | Item::Todo(_) => {}
        }
        if open && here {
            let n = self.picked.len();
            if n > 0 {
                add(&format!("Give {n} to an Agent"), "a", 'a');
            } else if !Self::waiting_comments(pr).is_empty() {
                add("Give Comments", "a", 'a');
            }
            if pr.count(Run::Failed) > 0 || pr.merge == Merge::Conflicts {
                add("Fix", "f", 'f');
            }
            if self.local.ahead > 0 && self.no_push(pr).is_none() {
                add("Push", "p", 'p');
            }
        }
        if open {
            if here && self.local.newer && self.local.place.is_some() {
                add("Pull", "u", 'u');
            } else if pr.merge == Merge::Behind {
                add("Update Branch", "u", 'u');
            }
            if pr.count(Run::Failed) > 0 {
                add("Run Again", "r", 'r');
            }
            let draft = pr.state == State::Draft;
            let ready = if draft {
                "Ready for Review"
            } else {
                "Back to Draft"
            };
            add(ready, "w", 'w');
            if !draft && !matches!(pr.merge, Merge::Conflicts | Merge::Behind) {
                add("Merge", "m", 'm');
            }
        }
        if !here {
            add("New Worktree", "n", 'n');
        }
        if !self.picked.is_empty() {
            add("Clear Picks", "Esc", '\x1b');
        }
        add("Review Changes", "d", 'd');
        add(&format!("Open on {}", self.service.name()), "o", 'o');
        add("Copy Address", "y", 'y');
        add("Look Again", "R", 'R');
        // The next step, or what was picked for an agent, stands first.
        let first = if self.picked.is_empty() {
            next
        } else {
            Some('a')
        };
        all.sort_by_key(|(c, _)| first != Some(*c));
        let mut all: Vec<Button<Hit>> = all.into_iter().map(|b| b.1).collect();
        all.push(key("Help", "?", '?'));
        all.push(close);
        all
    }

    fn draw_overlay(&mut self, rows: &mut [String], w: usize) {
        if let Mode::Help = self.mode {
            let hits = put_help(rows, w, &self.colors, KEYS, &mut self.help_top);
            let hits = hits.into_iter().map(|(r, c, k)| (r, c, Hit::Help(k)));
            return self.hits.extend(hits);
        }
        self.help_top = 0;
        let typed;
        let (title, list) = match &self.mode {
            Mode::Agents(menu, task) => {
                typed = match task {
                    Task::Fix => "Who fixes it?".to_string(),
                    Task::Address(ids) => format!("Who gets the {}?", many(ids.len(), "comment")),
                };
                (Title::Text(&typed), menu.entries())
            }
            Mode::Merge { sel } => {
                let l = self.ways().into_iter().enumerate().map(|(i, w)| Entry {
                    left: format!("{} {}", i + 1, w.2),
                    choice: Some(i),
                    lit: i == *sel,
                    ..Entry::default()
                });
                (Title::Text("Merge"), l.collect())
            }
            _ => return,
        };
        let (hits, _) = overlay(rows, w, &self.colors, title, list);
        let hits = hits.into_iter().map(|(r, c, i)| (r, c, Hit::Choice(i)));
        self.hits.extend(hits);
    }
}

const KEYS: &[HelpLine] = &[
    ("↑ ↓  j k", "up, down", '\0'),
    (
        "↩",
        "a check's log, the rest of a text, what a line offers",
        '\n',
    ),
    ("[", "the previous comment", '['),
    ("]", "the next comment", ']'),
    ("f", "an agent fixes failed checks and conflicts", 'f'),
    ("Space", "pick a comment", ' '),
    ("a", "give the comments to an agent", 'a'),
    ("x", "resolve a conversation", 'x'),
    ("e", "open its file", 'e'),
    ("p", "push", 'p'),
    ("u", "bring in what is newer", 'u'),
    ("r", "run the failed checks again", 'r'),
    ("w", "ready, or a draft", 'w'),
    ("m", "merge", 'm'),
    ("d", "the changes, in the review", 'd'),
    ("n", "a new worktree for it, from another branch", 'n'),
    ("o", "its page in the browser", 'o'),
    ("y", "copy the address", 'y'),
    ("R", "look again", 'R'),
    ("q", "close", 'q'),
];

// ── The page ────────────────────────────────────────────────────────────

struct Line {
    text: String,
    item: Option<usize>,
    hits: Vec<(Range<usize>, Hit)>,
}

/// All rows of the page; the screen shows a part of them.
struct Page<'a> {
    v: &'a View,
    w: usize,
    items: Vec<(Item, Range<usize>)>,
    lines: Vec<Line>,
    /// The cursor is on the item being drawn.
    here: bool,
    caret: Option<(usize, usize)>,
}

type Drawn = (Vec<(Item, Range<usize>)>, Vec<Line>, Option<(usize, usize)>);

impl<'a> Page<'a> {
    fn of(v: &'a View, w: usize) -> Drawn {
        let mut p = Page {
            v,
            w,
            items: Vec::new(),
            lines: Vec::new(),
            here: false,
            caret: None,
        };
        match (&v.pr, &v.form) {
            (Some(pr), _) => p.pull(pr),
            (_, Some(f)) if v.problem.is_none() => p.form(f),
            _ => {}
        }
        (p.items, p.lines, p.caret)
    }

    fn bg(&self) -> Option<Rgb> {
        self.here
            .then(|| mix(self.v.colors.bg, self.v.colors.fg, 0.09))
    }

    /// An empty row, unless there is one already.
    fn blank(&mut self) {
        let text = Ink::new(self.w).done(None);
        if self.lines.last().is_some_and(|l| l.text == text) {
            return;
        }
        self.lines.push(Line {
            text,
            item: None,
            hits: Vec::new(),
        });
    }

    fn heading(&mut self, name: &str, about: &str) {
        self.blank();
        let mut ink = Ink::new(self.w);
        ink.put(&format!("  {name}"), "1", None);
        ink.put(&format!("   {about}"), DIM, None);
        self.lines.push(Line {
            text: ink.done(None),
            item: None,
            hits: Vec::new(),
        });
    }

    fn begin(&mut self, item: Item) {
        self.here = self.v.cursor == item;
        let y = self.lines.len();
        self.items.push((item, y..y));
    }

    /// A row of the item that was begun last.
    fn start(&self) -> Ink {
        let mut ink = Ink::new(self.w);
        ink.put(if self.here { "▌ " } else { "  " }, ACCENT, self.bg());
        ink
    }

    fn put(&mut self, ink: Ink, hits: Vec<(Range<usize>, Hit)>) {
        let bg = self.bg();
        self.lines.push(Line {
            text: ink.done(bg),
            item: self.items.len().checked_sub(1),
            hits,
        });
        if let Some((_, r)) = self.items.last_mut() {
            r.end = self.lines.len();
        }
    }

    /// Text under an item, cut after some rows until it is opened.
    fn text(&mut self, rows: Vec<Styled>, indent: usize, id: &str) {
        let open = self.v.turned.contains(id);
        let n = rows.len();
        // One row more is no reason to cut.
        let cut = if open || n <= TEXT_ROWS + 1 {
            n
        } else {
            TEXT_ROWS
        };
        for r in rows.into_iter().take(cut) {
            let mut ink = self.start();
            ink.to(indent, self.bg());
            for (t, code) in r {
                ink.put(&t, &code, self.bg());
            }
            self.put(ink, Vec::new());
        }
        if cut < n || open && n > TEXT_ROWS + 1 {
            let text = match cut < n {
                true => format!("… {} more  ↩", many(n - cut, "row")),
                false => "Show less  ↩".to_string(),
            };
            let mut ink = self.start();
            ink.to(indent, self.bg());
            ink.put(&text, ACCENT, self.bg());
            let i = self.items.len() - 1;
            self.put(ink, vec![(0..self.w, Hit::More(i))]);
        }
    }

    fn cols(&self, indent: usize) -> usize {
        self.w.saturating_sub(indent + 2).clamp(12, 100)
    }

    fn pull(&mut self, pr: &Pr) {
        let v = self.v;
        self.blank();
        self.begin(Item::Facts);
        let mut ink = self.start();
        let bg = self.bg();
        ink.put(&pr.head, "36", bg);
        ink.put(" → ", DIM, bg);
        ink.put(&pr.base, "36", bg);
        ink.put(
            &format!("   {}   ", many(pr.files as usize, "file")),
            "",
            bg,
        );
        ink.put(&format!("+{} ", pr.added), GREEN, bg);
        ink.put(&format!("−{}", pr.removed), RED, bg);
        let when = ago(v.now - pr.updated);
        let by = [format!("   {}, {when}", pr.author), format!("   {when}")];
        if let Some(by) = by.iter().find(|t| ink.col + cells(t) <= self.w) {
            ink.put(by, DIM, bg);
        }
        self.put(ink, Vec::new());
        // A title the head has no room for.
        if cells(&pr.title) > v.beside_title(pr, self.w).1 {
            for r in prose(&pr.title, self.cols(2)) {
                let mut ink = self.start();
                ink.put(&pr.title[r], "1", self.bg());
                self.put(ink, Vec::new());
            }
        }
        self.blank();
        for t in v.todos(pr) {
            self.todo(&t);
        }
        self.checks(pr);
        self.review(pr);
        let body = plain(&pr.body);
        if !body.is_empty() {
            self.heading("Description", "");
            self.begin(Item::Body);
            let rows = markdown(&body, self.cols(2));
            self.text(rows, 2, "body");
        }
        // Reviews with a verdict stand in the review.
        let said: Vec<&Said> = pr.said.iter().filter(|s| s.verdict.is_empty()).collect();
        if !said.is_empty() {
            self.heading("Comments", "");
            for s in said {
                self.said(s);
            }
        }
        self.blank();
    }

    fn todo(&mut self, t: &Todo) {
        self.begin(Item::Todo(t.id));
        let mut ink = self.start();
        ink.put(&format!("{} ", t.mark.0), t.mark.1, self.bg());
        for (i, r) in prose(&t.text, self.cols(4)).into_iter().enumerate() {
            if i > 0 {
                self.put(ink, Vec::new());
                ink = self.start();
                ink.put("  ", "", self.bg());
            }
            ink.put(&t.text[r], "", self.bg());
        }
        let chip = Some(mix(self.v.colors.bg, self.v.colors.fg, 0.16));
        let mut hits = Vec::new();
        for (c, what) in &t.acts {
            // Whole, or on a row of its own.
            if ink.col + cells(what) + 6 > self.w {
                self.put(ink, std::mem::take(&mut hits));
                ink = self.start();
            }
            ink.put("  ", "", self.bg());
            let from = ink.col;
            ink.put(&format!(" {what} "), "", chip);
            ink.put(&format!("{c} "), ACCENT, chip);
            hits.push((from..ink.col, Hit::Key(*c)));
        }
        self.put(ink, hits);
    }

    fn checks(&mut self, pr: &Pr) {
        if pr.checks.is_empty() {
            return;
        }
        let all = pr.count(Run::Failed) + pr.count(Run::Pending) == 0;
        let about = match all {
            true => "all passed".to_string(),
            false => pr.checks_line(),
        };
        self.heading("Checks", &about);
        let quiet = |c: &&Check| matches!(c.run, Run::Passed | Run::Skipped);
        let loud: Vec<&Check> = pr.checks.iter().filter(|c| !quiet(c)).collect();
        let rest: Vec<&Check> = pr.checks.iter().filter(quiet).collect();
        let name_w = |l: &[&Check]| l.iter().map(|c| cells(&c.name)).max().unwrap_or(0);
        let wide = name_w(&loud).min(self.name_room());
        for c in &loud {
            self.check(c, wide);
        }
        if rest.is_empty() {
            return;
        }
        // A handful is shown; more are one line.
        let open = self.v.turned.contains("passed") || pr.checks.len() <= 5;
        if pr.checks.len() > 5 {
            self.begin(Item::Passed);
            let mut ink = self.start();
            ink.put(if open { "▾ " } else { "▸ " }, DIM, self.bg());
            let skipped = pr.count(Run::Skipped);
            let mut text = format!("{} passed", pr.count(Run::Passed));
            if skipped > 0 {
                text.push_str(&format!(", {skipped} skipped"));
            }
            ink.put(&text, DIM, self.bg());
            self.put(ink, Vec::new());
        }
        if open {
            let wide = name_w(&rest).min(self.name_room());
            for c in rest {
                self.check(c, wide);
            }
        }
    }

    /// Cells for the names of checks: how long they took is worth less.
    fn name_room(&self) -> usize {
        let room = self.w.saturating_sub(5);
        room.saturating_sub(9).max(room.min(16)).min(48)
    }

    fn check(&mut self, c: &Check, wide: usize) {
        let key = c.key();
        self.begin(Item::Check(key.clone()));
        let bg = self.bg();
        let mut ink = self.start();
        let (mark, color) = match c.run {
            Run::Failed => ("✗ ", RED),
            Run::Pending => ("● ", "33"),
            Run::Passed => ("✓ ", GREEN),
            Run::Skipped => ("– ", DIM),
        };
        ink.put(mark, color, bg);
        let code = if c.run == Run::Failed { "1" } else { "" };
        ink.put(&head(&c.name, wide), code, bg);
        ink.to(4 + wide + 2, bg);
        if ink.col + 7 <= self.w {
            ink.put(&format!("{:>7}", took(c, self.v.now)), "", bg);
        }
        ink.put(&format!("   {}", c.workflow), DIM, bg);
        self.put(ink, Vec::new());
        if c.run != Run::Failed || !self.v.turned.contains(&key) {
            return;
        }
        match self.v.logs.get(&key) {
            Some(Log::Read(Ok(log))) => self.log(log),
            Some(Log::Read(Err(e))) => {
                let mut ink = self.start();
                ink.to(6, bg);
                ink.put(e, DIM, bg);
                self.put(ink, Vec::new());
            }
            _ => {
                let mut ink = self.start();
                ink.to(6, bg);
                ink.put("Reading its log…", DIM, bg);
                self.put(ink, Vec::new());
            }
        }
    }

    fn log(&mut self, log: &str) {
        let shade = Some(mix(self.v.colors.bg, self.v.colors.fg, 0.05));
        let cols = self.w.saturating_sub(8).max(12);
        let lines: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).collect();
        let left = lines.len().saturating_sub(LOG_ROWS);
        if left > 0 {
            let mut ink = self.start();
            ink.to(6, self.bg());
            let text = format!(
                "… {} before this (o shows them on {})",
                many(left, "line"),
                self.v.service.name()
            );
            ink.put(&text, DIM, shade);
            ink.to(self.w.saturating_sub(1), shade);
            self.put(ink, Vec::new());
        }
        for l in &lines[left..] {
            let (text, code) = if let Some(t) = l.strip_prefix("##[error]") {
                (t, RED)
            } else if let Some(t) = l.strip_prefix("##[warning]") {
                (t, "33")
            } else if let Some(t) = l.strip_prefix("##[group]").or(l.strip_prefix("== ")) {
                (t, "1")
            } else if let Some(t) = l
                .strip_prefix("##[command]")
                .or(l.strip_prefix("[command]"))
            {
                (t, "36")
            } else {
                (*l, "")
            };
            let text = text.replace('\t', "    ");
            for r in prose(&text, cols) {
                let mut ink = self.start();
                ink.to(6, self.bg());
                ink.put(&text[r], code, shade);
                ink.to(self.w.saturating_sub(1), shade);
                self.put(ink, Vec::new());
            }
        }
        if lines.is_empty() {
            let mut ink = self.start();
            ink.to(6, self.bg());
            ink.put("The log is empty", DIM, self.bg());
            self.put(ink, Vec::new());
        }
    }

    fn review(&mut self, pr: &Pr) {
        let verdicts: Vec<&Said> = pr.said.iter().filter(|s| !s.verdict.is_empty()).collect();
        let resolved = pr.threads.iter().filter(|t| t.resolved).count();
        if verdicts.is_empty() && pr.threads.is_empty() {
            return;
        }
        let about: Vec<String> = [(pr.open_threads(), "open"), (resolved, "resolved")]
            .iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, w)| format!("{n} {w}"))
            .collect();
        self.heading("Review", &about.join(", "));
        for s in verdicts {
            self.said(s);
        }
        for t in pr.threads.iter().filter(|t| !t.resolved) {
            self.thread(t);
            self.blank();
        }
        if resolved == 0 {
            return;
        }
        self.begin(Item::Resolved);
        let open = self.v.turned.contains("resolved");
        let mut ink = self.start();
        ink.put(if open { "▾ " } else { "▸ " }, DIM, self.bg());
        ink.put(&many(resolved, "resolved conversation"), DIM, self.bg());
        self.put(ink, Vec::new());
        if open {
            for t in pr.threads.iter().filter(|t| t.resolved) {
                self.thread(t);
            }
        }
    }

    /// The box that picks a comment for an agent.
    fn pick_box(&self, ink: &mut Ink, id: &str) -> (Range<usize>, Hit) {
        let on = self.v.picked.contains(id);
        let from = ink.col;
        let (mark, code) = if on { ("☑ ", ACCENT) } else { ("☐ ", DIM) };
        ink.put(mark, code, self.bg());
        (from..ink.col, Hit::Pick(id.to_string()))
    }

    fn thread(&mut self, t: &Thread) {
        self.begin(Item::Thread(t.id.clone()));
        let bg = self.bg();
        let mut ink = self.start();
        let hit = self.pick_box(&mut ink, &t.id);
        let lines = lines_of(t);
        let note = match (t.resolved, t.outdated, t.old) {
            (true, ..) => "   resolved",
            (_, true, _) => "   the code changed since",
            (.., true) => "   on removed lines",
            _ => "",
        };
        let room = self
            .w
            .saturating_sub(ink.col + cells(&lines) + cells(note) + 2);
        let path = match t.path.is_empty() {
            // GitLab has them without a line, too.
            true => "On all of it".to_string(),
            false => tail(&t.path, room),
        };
        let (dir, name) = path.rsplit_once('/').map_or(("", &path[..]), |(d, _)| {
            (&path[..d.len() + 1], &path[d.len() + 1..])
        });
        ink.put(dir, DIM, bg);
        ink.put(name, "1", bg);
        ink.put(&lines, "", bg);
        ink.put(note, DIM, bg);
        self.put(ink, vec![hit]);
        let cols = self.cols(4);
        let mut rows: Vec<Styled> = Vec::new();
        for c in &t.comments {
            rows.push(self.by(c));
            rows.extend(markdown(&plain(&c.text), cols));
        }
        self.text(rows, 4, &t.id);
    }

    fn by(&self, s: &Said) -> Styled {
        let who = if s.author.is_empty() {
            "someone"
        } else {
            &s.author
        };
        let mut out = vec![(who.to_string(), "35".to_string())];
        if !s.verdict.is_empty() {
            let code = match &*s.verdict {
                "approved" => GREEN,
                "requested changes" => RED,
                _ => DIM,
            };
            out.push((format!(" {}", s.verdict), code.into()));
        }
        // The date whole or not at all; the row starts at column 4.
        let when = format!("  {}", ago(self.v.now - s.at));
        let used: usize = out.iter().map(|(t, _)| cells(t)).sum();
        if 4 + used + cells(&when) <= self.w {
            out.push((when, DIM.into()));
        }
        out
    }

    fn said(&mut self, s: &Said) {
        let id = s.id();
        self.begin(Item::Said(id.clone()));
        let mut ink = self.start();
        let mut hits = Vec::new();
        let text = plain(&s.text);
        if text.is_empty() {
            ink.put("  ", "", self.bg());
        } else {
            hits.push(self.pick_box(&mut ink, &id));
        }
        for (t, code) in self.by(s) {
            ink.put(&t, &code, self.bg());
        }
        self.put(ink, hits);
        if !text.is_empty() {
            let rows = markdown(&text, self.cols(4));
            self.text(rows, 4, &id);
        }
    }

    // ── A new one ───────────────────────────────────────────────────────

    fn form(&mut self, f: &Form) {
        self.blank();
        self.field(f, Part::Into, "Into", &f.base, 1);
        self.blank();
        self.field(f, Part::Title, "Title", &f.title, 1);
        self.blank();
        self.field(f, Part::Text, "Text", &f.body, 6);
        self.blank();
        let chip = Some(mix(self.v.colors.bg, self.v.colors.fg, 0.16));
        let lit = Some(mix(self.v.colors.bg, self.v.colors.fg, 0.30));
        let mut row = |parts: &[(Part, &str, &str)]| {
            let mut ink = Ink::new(self.w);
            ink.to(10, None);
            let mut hits = Vec::new();
            for (p, text, code) in parts {
                let from = ink.col;
                let bg = if f.at == *p { lit } else { chip };
                let here = if f.at == *p { "▌" } else { " " };
                match code.is_empty() {
                    true => ink.put(&format!("{here}{text} "), "", bg),
                    false => ink.put(&format!("{here}{text} "), code, None),
                }
                hits.push((from..ink.col, Hit::Part(*p, 0, 0)));
                ink.put("  ", "", None);
            }
            self.lines.push(Line {
                text: ink.done(None),
                item: None,
                hits,
            });
        };
        let draft = match f.draft {
            true => "☑ Draft: nobody is asked for a review yet",
            false => "☐ Draft",
        };
        row(&[(Part::Draft, draft, "")]);
        row(&[]);
        let write = match self.v.busy.is_some() {
            true => "Writing…",
            false => "Write it with an agent",
        };
        row(&[
            (Part::Write, write, ""),
            (Part::Create, "Create  ⌘↩", "1;30;43"),
        ]);
        self.blank();
        let l = &self.v.local;
        let mut notes: Vec<(String, &str)> = Vec::new();
        match f.commits.len() {
            0 => notes.push((
                format!("No commits yet that {} doesn't have", f.counted),
                RED,
            )),
            n => notes.push((many(n, "commit"), "1")),
        }
        notes.extend(f.commits.iter().take(12).map(|c| (format!("  {c}"), DIM)));
        if f.commits.len() > 12 {
            notes.push((format!("  … and {} more", f.commits.len() - 12), DIM));
        }
        if l.dirty > 0 {
            let text = format!("{} not committed: not in it yet", many(l.dirty, "file"));
            notes.push((text, "33"));
        }
        for (text, code) in notes {
            let mut ink = Ink::new(self.w);
            ink.to(10, None);
            ink.put(&head(&text, self.w.saturating_sub(11)), code, None);
            self.lines.push(Line {
                text: ink.done(None),
                item: None,
                hits: Vec::new(),
            });
        }
    }

    fn field(&mut self, f: &Form, part: Part, name: &str, field: &Field, least: usize) {
        let cols = self.v.form_cols();
        let shade = if f.at == part { 0.13 } else { 0.06 };
        let bg = Some(mix(self.v.colors.bg, self.v.colors.fg, shade));
        let rows = prose(field.text(), cols);
        let (caret_row, x) = caret_at(field.text(), &rows, field.caret());
        for i in 0..rows.len().max(least) {
            let mut ink = Ink::new(self.w);
            if i == 0 {
                ink.put(
                    &format!("  {name}"),
                    if f.at == part { "1" } else { DIM },
                    None,
                );
            }
            ink.to(10, None);
            ink.put(" ", "", bg);
            if f.at == part && i == caret_row {
                self.caret = Some((ink.col + x, self.lines.len()));
            }
            if let Some(r) = rows.get(i) {
                put_row(&mut ink, field, r, bg);
            }
            ink.to(11 + cols + 1, bg);
            self.lines.push(Line {
                text: ink.done(None),
                item: None,
                hits: vec![(0..self.w, Hit::Part(part, i, 11))],
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::gh::{self, tests as g};
    use super::super::local::Place;
    use super::*;
    use crate::tui::plain as bare;

    fn pr() -> Pr {
        let mut pr = gh::parse(&g::sample());
        pr.threads = gh::parse_threads(&g::threads_sample());
        pr
    }

    fn local() -> Local {
        Local {
            branch: Some("feat/fold".into()),
            pushed: true,
            place: Some(Place {
                remote: "origin".into(),
                what: "refs/heads/feat/fold".into(),
            }),
            ..Local::default()
        }
    }

    struct Bench {
        v: View,
        w: usize,
        h: usize,
    }

    impl Bench {
        fn new(pr: Pr, local: Local) -> Bench {
            let mut b = Bench {
                v: View::new(),
                w: 100,
                h: 60,
            };
            b.v.now = gh::parse(&g::sample()).updated + 7200;
            b.look(pr, local);
            b
        }

        fn look(&mut self, pr: Pr, local: Local) {
            self.v.set(Ok(Look {
                pr: Some(pr),
                local,
                start: None,
            }));
        }

        fn form(commits: &[&str]) -> Bench {
            let mut b = Bench::new(pr(), local());
            b.v = View::new();
            b.v.set(Ok(Look {
                pr: None,
                local: Local {
                    pushed: false,
                    ..local()
                },
                start: Some(Start {
                    base: "main".into(),
                    title: "Fold".into(),
                    body: "Why".into(),
                    commits: commits.iter().map(|c| c.to_string()).collect(),
                }),
            }));
            b
        }

        fn screen(&mut self) -> Vec<String> {
            let (rows, _) = self.v.draw(self.w, self.h);
            crate::appview::tests::keep(&rows, self.w);
            assert_eq!(rows.len(), self.h);
            let rows: Vec<String> = rows.iter().map(|r| bare(r)).collect();
            let long = rows.iter().map(|r| cells(r)).max().unwrap();
            assert!(long <= self.w, "{long} in {}: {rows:#?}", self.w);
            rows
        }

        fn has(&mut self, text: &str) -> bool {
            self.screen().iter().any(|r| r.contains(text))
        }

        fn key(&mut self, key: K, mods: u8) -> Vec<Cmd> {
            self.screen();
            self.v.key(&Key {
                key,
                mods,
                text: None,
            });
            std::mem::take(&mut self.v.cmds)
        }

        fn typed(&mut self, s: &str) -> Vec<Cmd> {
            let mut out = Vec::new();
            for c in s.chars() {
                self.screen();
                self.v.key(&Key {
                    key: K::Char(c.to_lowercase().next().unwrap()),
                    mods: if c.is_uppercase() { m::SHIFT } else { 0 },
                    text: Some(c.to_string()),
                });
                out.append(&mut self.v.cmds);
            }
            out
        }

        fn click(&mut self, text: &str) -> Vec<Cmd> {
            let s = self.screen();
            let (row, col) = s
                .iter()
                .enumerate()
                .find_map(|(i, r)| Some((i, cells(&r[..r.find(text)?]))))
                .unwrap_or_else(|| panic!("no {text}: {s:#?}"));
            self.v.mouse(MouseKind::Press, col, row);
            std::mem::take(&mut self.v.cmds)
        }

        /// The row the cursor is on.
        fn at(&mut self) -> String {
            let s = self.screen();
            let r = s.iter().find(|r| r.starts_with('▌'));
            r.map(|r| r.trim_start_matches('▌').trim().to_string())
                .unwrap_or_default()
        }

        /// Moves the cursor to the row with this text.
        fn to(&mut self, text: &str) {
            self.key(K::Home, 0);
            for _ in 0..60 {
                if self.at().contains(text) {
                    return;
                }
                self.key(K::Down, 0);
            }
            panic!("never on {text}: {:#?}", self.screen());
        }
    }

    /// Clicks a button of the last row.
    fn button(b: &mut Bench, what: &str) -> Vec<Cmd> {
        let rows = b.screen();
        let line = rows.last().unwrap();
        let at = line
            .find(what)
            .unwrap_or_else(|| panic!("no {what}: {line}"));
        b.v.mouse(MouseKind::Press, cells(&line[..at]), rows.len() - 1);
        std::mem::take(&mut b.v.cmds)
    }

    #[test]
    fn buttons_do_what_their_keys_do() {
        let mut b = Bench::new(pr(), local());
        b.w = 300;
        for (what, key) in [("Review Changes", "d"), ("Look Again", "R")] {
            let clicked = button(&mut b, what);
            assert!(!clicked.is_empty(), "{what}");
            b.v.message = None;
            assert_eq!(clicked, b.typed(key), "{what}");
            b.v.message = None;
        }
        assert_eq!(button(&mut b, "Run Again  r"), []);
        assert!(b.has("Run the failed check again?"));
        assert_eq!(button(&mut b, "other key no"), []);
        button(&mut b, "Run Again  r");
        assert_eq!(button(&mut b, "y or ↩ yes"), [Cmd::Do(Step::Rerun)]);
        assert_eq!(button(&mut b, "Fix  f"), [Cmd::Agents]);
        b.key(K::Esc, 0);
        b.w = 20;
        button(&mut b, "More…");
        assert!(b.has("Keys"));
    }

    #[test]
    fn a_form_is_saved_or_left_by_mouse() {
        let mut b = Bench::form(&["one"]);
        assert!(button(&mut b, "Write With Agent").contains(&Cmd::WriteUp));
        assert_eq!(button(&mut b, "Cancel  Esc"), [Cmd::Quit]);
    }

    #[test]
    fn a_branch_without_one_offers_a_worktree() {
        let mut b = Bench::new(pr(), local());
        b.v = View::new();
        b.v.set(Ok(Look {
            pr: None,
            local: Local {
                branch: Some("main".into()),
                ..local()
            },
            start: None,
        }));
        assert_eq!(b.click("New Worktree"), [Cmd::NewWorktree]);
        assert_eq!(b.click("Look Again"), [Cmd::Reload]);
    }

    #[test]
    fn shows_what_stands_before_the_merge() {
        let mut b = Bench::new(pr(), local());
        let s = b.screen().join("\n");
        let want = [
            " #12  Open   Fold it",
            "feat/fold → main   2 files   +30 −4   me, 2 h ago",
            "✗ 1 check failed   Fix with an agent f    Run again r",
            "● 2 checks are still running",
            "● ana wants changes, 1 open conversation   Give to an agent a",
            "Checks   1 failed, 2 running, 1 passed",
            "✗ lint",
            "Review   1 open, 1 resolved",
            "☐ src/a.rs:10–12",
            "ana  2 h ago",
            "This can overflow",
            "▸ 1 resolved conversation",
            "Description",
            "Why and how",
            "Comments",
            "☐ bob",
        ];
        let mut from = 0;
        for w in want {
            let i = s[from..].find(w);
            from += i.unwrap_or_else(|| panic!("no {w} in its place:\n{s}"));
        }
        // The next step is the button on the first row.
        assert!(b.screen()[0].ends_with("Fix with an agent  f"), "{s}");
        assert!(!s.contains("Old"), "resolved ones are folded");
    }

    #[test]
    fn the_whole_title_is_there_once() {
        let mut long = pr();
        long.title = "Keep the credentials of other accounts".into();
        let mut b = Bench::new(long.clone(), local());
        for w in 30..110 {
            b.w = w;
            let all = b.screen().join(" ");
            let words: Vec<_> = all.split_whitespace().filter(|w| *w != "▌").collect();
            let words = words.join(" ");
            assert_eq!(words.matches(&long.title).count(), 1, "{w}: {words}");
            // A check is told by its name first.
            assert!(
                words.contains("✗ lint") && words.contains("● build"),
                "{words}"
            );
        }
    }

    #[test]
    fn a_narrow_pane_cuts_no_button_and_no_date() {
        let mut b = Bench::new(pr(), local());
        for w in 30..110 {
            b.w = w;
            let s = b.screen();
            let has = |t: &str| s.iter().any(|r| r.contains(t));
            for whole in [
                " Fix with an agent f",
                " Run again r",
                " Give to an agent a",
                " conversation",
            ] {
                assert!(has(whole), "{w}: {s:#?}");
            }
            let branch = s.iter().find(|r| r.contains("feat/fold")).unwrap();
            let after = branch.split_once("−4").map_or("", |s| s.1).trim();
            let known = ["", "2 h ago", "me, 2 h ago"];
            assert!(known.contains(&after), "{w}: {branch}");
            let asked = s.iter().find(|r| r.contains("ana requested")).unwrap();
            assert!(asked.ends_with("changes") || asked.ends_with(" ago"));
        }
        // A button on the second row is pressed like any other.
        b.w = 34;
        assert_eq!(b.click("Run again r"), b.typed("r"));
    }

    #[test]
    fn an_agent_gets_the_failed_checks_or_the_comments() {
        let mut b = Bench::new(pr(), local());
        assert_eq!(b.typed("f"), [Cmd::Agents]);
        assert!(b.has("Looking for agents"));
        b.v.agents(vec![Choice {
            label: "Codex".into(),
            detail: "idle".into(),
            to: To::Terminal("t1".into()),
        }]);
        assert!(b.has("Who fixes it?") && b.has("Codex"));
        let to = To::Terminal("t1".into());
        assert_eq!(b.key(K::Enter, 0), [Cmd::Send(to.clone(), Task::Fix)]);
        // Nothing picked: everything that is open.
        assert_eq!(b.typed("a"), [Cmd::Agents]);
        b.v.agents(vec![Choice {
            label: "Codex".into(),
            detail: String::new(),
            to: to.clone(),
        }]);
        let all = Task::Address(vec!["T1".into()]);
        assert_eq!(b.click("Codex"), [Cmd::Send(to, all)]);
        // Picked ones only, in the order of the page.
        b.to("☐ bob");
        b.typed(" ");
        assert!(b.has("☑ bob") && b.has("Give 1 to an Agent"));
        b.click("☐ src/a.rs");
        b.typed("a");
        let Mode::Agents(_, task) = &b.v.mode else {
            panic!("no menu");
        };
        assert_eq!(*task, Task::Address(vec!["T1".into(), "u1".into()]));
        b.key(K::Esc, 0);
        b.key(K::Esc, 0);
        assert!(b.v.picked.is_empty());
    }

    #[test]
    fn github_changes_only_after_a_yes() {
        let mut p = pr();
        let mut l = local();
        l.ahead = 2;
        let mut b = Bench::new(p.clone(), l.clone());
        assert!(b.screen()[0].ends_with("Push  p"));
        assert!(b.typed("p").is_empty());
        assert!(b.has("Push 2 commits of feat/fold?"));
        // Any other key is a no.
        assert!(b.typed("n").is_empty());
        assert!(!b.has("Push 2 commits of feat/fold?"));
        b.click("Push p");
        assert_eq!(b.typed("y"), [Cmd::Do(Step::Push)]);
        b.typed("r");
        assert_eq!(b.key(K::Enter, 0), [Cmd::Do(Step::Rerun)]);
        b.typed("w");
        assert_eq!(b.typed("y"), [Cmd::Do(Step::Ready(false))]);
        b.to("src/a.rs");
        b.typed("x");
        let done = Step::Resolve {
            thread: "T1".into(),
            done: true,
        };
        // "Да" on a Russian layout.
        assert_eq!(b.typed("д"), [Cmd::Do(done)]);
        // Behind: the newer base comes in first.
        l.ahead = 0;
        p.merge = Merge::Behind;
        b.look(p.clone(), l.clone());
        b.typed("u");
        assert_eq!(b.typed("y"), [Cmd::Do(Step::Update)]);
        l.newer = true;
        b.look(p, l);
        b.typed("u");
        assert_eq!(b.typed("y"), [Cmd::Do(Step::Pull)]);
    }

    #[test]
    fn commits_go_where_the_pull_request_came_from() {
        let mut p = pr();
        (p.from, p.head) = ("ana/r".into(), "main".into());
        let at = |remote: &str, what: &str| Local {
            branch: Some("pr-12".into()),
            ahead: 1,
            newer: true,
            place: Some(Place {
                remote: remote.into(),
                what: what.into(),
            }),
            ..local()
        };
        let mut b = Bench::new(p.clone(), at("https://github.com/ana/r", "refs/heads/main"));
        b.typed("p");
        assert!(b.has("Push 1 commit to main of ana/r?"));
        assert_eq!(b.typed("y"), [Cmd::Do(Step::Push)]);
        // Its owner keeps others out: reading works.
        b.look(p.clone(), at("origin", "refs/pull/12/head"));
        assert!(b.has("1 commit here isn't on GitHub") && !b.has("Push p"));
        assert!(b.typed("p").is_empty() && b.has("ana/r lets nobody else push"));
        b.typed("u");
        assert_eq!(b.typed("y"), [Cmd::Do(Step::Pull)]);
        // No remote leads there.
        let nowhere = Local {
            place: None,
            ..at("", "")
        };
        b.look(p, nowhere);
        assert!(!b.has("Push p") && !b.has("Pull them"));
        assert!(b.typed("p").is_empty() && b.has("No remote here leads to main of ana/r"));
    }

    #[test]
    fn merging_offers_what_works_now() {
        // Blocked: only GitHub's own waiting is possible.
        let mut b = Bench::new(pr(), local());
        b.v.rules = Some(Rules {
            methods: vec!["merge".into(), "squash".into()],
            ..Rules::default()
        });
        b.typed("m");
        assert!(b.has("1 Merge with a merge commit when everything is green"));
        b.typed("2");
        assert!(b.has("1 check failed. Squash into one commit when everything is green: #12"));
        let wait = Step::Merge {
            method: "squash".into(),
            when_green: true,
        };
        assert_eq!(b.typed("y"), [Cmd::Do(wait)]);
        // Green: one key and a yes.
        let mut p = pr();
        p.merge = Merge::Clean;
        p.checks.retain(|c| c.run == Run::Passed);
        p.threads.clear();
        p.said.clear();
        p.decision = Decision::Approved;
        b.look(p.clone(), local());
        assert!(b.screen()[0].ends_with("Merge  m"));
        b.typed("m");
        b.key(K::Enter, 0);
        assert!(b.has("Merge with a merge commit: #12 into main?"));
        let now = Step::Merge {
            method: "merge".into(),
            when_green: false,
        };
        assert_eq!(b.typed("y"), [Cmd::Do(now)]);
        // Conflicts and drafts can't.
        p.merge = Merge::Conflicts;
        b.look(p.clone(), local());
        assert!(b.typed("m").is_empty() && b.has("It conflicts with main"));
        p.state = State::Merged;
        b.look(p, local());
        assert!(b.has("Merged into main") && b.typed("mfa").is_empty());
        assert!(b.has("It's closed already"));
    }

    #[test]
    fn a_failed_check_opens_its_log() {
        let mut b = Bench::new(pr(), local());
        let key = pr().checks[0].key();
        b.to("✗ lint");
        assert_eq!(b.key(K::Enter, 0), [Cmd::Log(key.clone())]);
        assert!(b.has("Reading its log…"));
        let log: String = (1..=90).map(|i| format!("line {i}\n")).collect();
        let log = format!("{log}##[error]Process completed with exit code 1.\n");
        b.v.set_log(key.clone(), Ok(log));
        b.h = 90;
        assert!(b.has("… 67 lines before this") && b.has("line 68"));
        assert!(b.has("Process completed with exit code 1.") && !b.has("##["));
        // Shut and open again: it is known already.
        assert!(b.key(K::Enter, 0).is_empty());
        assert!(!b.has("line 68"));
        assert!(b.key(K::Enter, 0).is_empty() && b.has("line 68"));
        // A log that couldn't be read is tried again.
        b.v.set_log(key.clone(), Err("no".into()));
        b.key(K::Enter, 0);
        assert_eq!(b.key(K::Enter, 0), [Cmd::Log(key)]);
        // A check that passed only has its page.
        b.to("✓ test");
        let url = "https://github.com/o/r/actions/runs/5/job/51".to_string();
        assert_eq!(b.key(K::Enter, 0), [Cmd::Browse(url)]);
    }

    #[test]
    fn the_cursor_stays_through_a_new_look() {
        let mut b = Bench::new(pr(), local());
        b.h = 14;
        b.to("src/a.rs");
        let row = b.screen().iter().position(|r| r.starts_with('▌'));
        // Something more above it.
        let l = Local {
            ahead: 1,
            dirty: 3,
            ..local()
        };
        b.look(pr(), l);
        assert!(b.at().contains("src/a.rs"));
        assert_eq!(b.screen().iter().position(|r| r.starts_with('▌')), row);
        // Its conversation is gone: the cursor is on a neighbour.
        let mut p = pr();
        p.threads.remove(0);
        b.look(p, local());
        assert!(!b.at().is_empty());
        // Down to the end and back up shows everything once.
        for _ in 0..40 {
            b.key(K::Down, 0);
        }
        assert!(b.at().contains("bob") && b.has("Nice"));
        for _ in 0..40 {
            b.key(K::Up, 0);
        }
        assert!(b.at().contains("feat/fold → main"));
    }

    #[test]
    fn a_folder_on_another_branch_only_looks() {
        let mut b = Bench::new(pr(), local());
        b.v.asked = true;
        let l = Local {
            branch: Some("main".into()),
            ahead: 3,
            ..Local::default()
        };
        b.look(pr(), l);
        assert!(b.has("This folder is on main") && !b.has("aren't on GitHub"));
        assert!(!b.has("Fix with an agent"));
        assert!(b.typed("f").is_empty() && b.has("This folder isn't on feat/fold"));
        assert_eq!(b.typed("n"), [Cmd::Worktree(12)]);
        b.typed("r");
        assert_eq!(b.typed("y"), [Cmd::Do(Step::Rerun)]);
        // A fork's branch with the name of the one here.
        let l = Local {
            branch: Some(pr().head),
            ..Local::default()
        };
        b.look(pr(), l);
        assert!(b.has(&format!("a checkout of {}'s feat/fold", pr().from)));
    }

    #[test]
    fn a_new_one_is_written_and_created() {
        let mut b = Bench::form(&["a1 Fold it", "b2 Test it"]);
        assert!(b.has("feat/fold has no pull request yet") && b.has("a1 Fold it"));
        // The caret waits in the title; letters are text there.
        b.key(K::End, 0);
        assert!(b.typed(" qwer").is_empty());
        assert!(b.has("Fold qwer"));
        b.key(K::Tab, 0);
        b.key(K::End, m::SUPER);
        b.key(K::Enter, 0);
        b.typed("so");
        assert_eq!(b.v.written_so_far().unwrap().2, "Why\nso");
        // A look every few seconds doesn't take it away.
        b.v.set(Ok(Look {
            pr: None,
            local: local(),
            start: Some(Start {
                base: "main".into(),
                title: "Other".into(),
                ..Start::default()
            }),
        }));
        assert!(b.has("Fold qwer") && b.has("No commits yet"));
        b.v.set_commits("main", Ok(vec!["a1 Fold it".into()]));
        // Down past the text: the draft box, then the buttons.
        b.key(K::Tab, 0);
        b.typed(" ");
        assert!(b.has("☑ Draft"));
        assert_eq!(b.click("Write it with an agent"), [Cmd::WriteUp]);
        let words = ("Fold the bar".into(), "Because".into(), "Codex".into());
        b.v.written(Ok(words));
        assert!(b.key(K::Enter, m::SUPER).is_empty());
        assert!(b.has("Open a draft into main on GitHub?"));
        let new = New {
            title: "Fold the bar".into(),
            body: "Because".into(),
            base: "main".into(),
            head: "feat/fold".into(),
            draft: true,
        };
        assert_eq!(b.typed("y"), [Cmd::Do(Step::Create(new))]);
        // Leaving asks: it would be lost.
        assert!(b.key(K::Esc, 0).is_empty() && b.has("What you wrote is lost"));
        assert!(b.typed("n").is_empty() && b.has("Fold the bar"));
        // Once it's there the form is gone.
        b.look(pr(), local());
        assert!(b.has("#12") && b.v.form.is_none());
        assert_eq!(b.typed("q"), [Cmd::Quit]);
    }

    #[test]
    fn the_form_says_what_is_missing() {
        let mut b = Bench::form(&["a1 Fold it"]);
        b.key(K::Char('a'), m::SUPER);
        b.key(K::Backspace, 0);
        b.key(K::Enter, m::SUPER);
        assert!(b.has("It needs a title"));
        b.v.paste("Two\nlines ");
        assert!(b.has("Two lines"));
        // Another base: its commits are asked for on the way out.
        b.click("main");
        b.key(K::Char('a'), m::SUPER);
        b.typed("dev");
        assert_eq!(b.key(K::Tab, 0), [Cmd::Base("dev".into())]);
        b.v.set_commits("dev", Ok(Vec::new()));
        b.key(K::Enter, m::SUPER);
        assert!(b.has("feat/fold has no commits that dev doesn't have"));
        // A click puts the caret between two letters.
        b.click("lines");
        b.typed("X");
        assert!(b.has("Two Xlines"));
    }

    #[test]
    fn says_why_there_is_nothing() {
        let mut b = Bench::new(pr(), local());
        b.v = View::new();
        assert!(b.has("Looking for the pull request"));
        b.v.set(Err("Sign in to GitHub first".into()));
        assert!(b.has("Sign in to GitHub first"));
        assert_eq!(b.typed("R"), [Cmd::Reload]);
        let on = |branch: Option<&str>| {
            Ok(Look {
                pr: None,
                local: Local {
                    branch: branch.map(String::from),
                    ..Local::default()
                },
                start: None,
            })
        };
        b.v.set(on(Some("main")));
        assert!(b.has("This is main. A pull request needs a branch of its own"));
        b.v.set(on(None));
        assert!(b.has("No branch is checked out here"));
        // Offline later: what was known stays, with the reason.
        b.look(pr(), local());
        b.v.set(Err("no network".into()));
        assert!(b.has("#12") && b.has("no network"));
    }

    #[test]
    fn every_size_and_key_is_safe() {
        // Random events on random sizes: nothing may panic or overflow.
        let mut seed = 7u64;
        let mut next = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) % n
        };
        let keys = [
            K::Up,
            K::Down,
            K::Enter,
            K::PageDown,
            K::End,
            K::Tab,
            K::Esc,
            K::Home,
        ];
        for round in 0..60 {
            let mut b = match round % 2 {
                0 => Bench::new(pr(), local()),
                _ => Bench::form(&["a1 One"]),
            };
            let key = pr().checks[0].key();
            for _ in 0..40 {
                b.w = 12 + next(140) as usize;
                b.h = 4 + next(50) as usize;
                match next(6) {
                    0 | 1 => drop(b.key(keys[next(8) as usize].clone(), 0)),
                    2 => {
                        let c = b"jkfaxe[] mruwyodq?"[next(18) as usize] as char;
                        drop(b.typed(&c.to_string()));
                    }
                    3 => {
                        b.screen();
                        let kinds = [MouseKind::Press, MouseKind::WheelDown, MouseKind::WheelUp];
                        let (x, y) = (next(b.w as u64), next(b.h as u64));
                        b.v.mouse(kinds[next(3) as usize], x as usize, y as usize);
                    }
                    4 => {
                        b.v.set_log(key.clone(), Ok("x\ty\n".repeat(next(99) as usize)))
                    }
                    _ if round % 2 == 0 => b.look(pr(), local()),
                    _ => b.v.paste("a\n\u{1f600} b"),
                }
                b.screen();
            }
        }
    }

    #[test]
    fn gitlab_has_words_of_its_own() {
        let mut p = pr();
        p.service = Service::GitLab;
        p.checks.clear();
        p.merge = Merge::Behind;
        let mut b = Bench::new(p.clone(), local());
        assert!(b.has(" !12 ") && b.has("Rebase it"));
        // Wide enough for every button.
        let w = std::mem::replace(&mut b.w, 300);
        assert!(b.has("Open on GitLab") && !b.has("GitHub"));
        b.w = w;
        b.typed("u");
        assert!(b.has("Rebase feat/fold onto main on GitLab?"));
        assert_eq!(b.typed("y"), [Cmd::Do(Step::Update)]);
        b.typed("w");
        assert!(b.has("Turn !12 back into a draft?"));
        b.typed("n");
        // Before its rules are known: only what every project can have.
        p.merge = Merge::Clean;
        b.look(p.clone(), local());
        b.typed("m");
        assert!(b.has("Squash into one commit") && !b.has("Rebase"));
        b.typed("n");
        b.v.rules = Some(Rules {
            methods: vec!["ff".into(), "squash".into()],
            ..Rules::default()
        });
        b.typed("m");
        b.key(K::Enter, 0);
        assert!(b.has("Merge without a merge commit: !12 into main?"));
        b.typed("n");
        // A conversation about the whole of it has no file to open.
        p.threads[0].path = String::new();
        p.threads[0].line = 0;
        b.look(p, local());
        assert!(b.has("On all of it"));
        b.click("On all of it");
        assert!(b.typed("e").is_empty() && b.has("It's about no file"));
        assert!(!b.screen().join("\n").contains("GitHub"));
        let mut b = Bench::form(&["a1 Fold it"]);
        b.v.service = Service::GitLab;
        assert!(b.has("has no merge request yet"));
        b.key(K::Enter, m::SUPER);
        assert!(b.has("open a merge request into main on GitLab?"));
    }
}
