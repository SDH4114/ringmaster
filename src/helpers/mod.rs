//! `ring helpers`: agents that other agents started: what each was asked,
//! how it gets on, what came of it, and what becomes of its work.
//!
//! look.rs makes the tree and looks into the checkouts; start.rs starts one
//! or lets it wait for a place (`ring agent start`); review.rs has its work
//! looked at by another one (`ring agent review`); finish.rs merges, keeps
//! or drops (also for `ring agent finish`); view.rs is the screen (no I/O).

pub mod finish;
pub mod look;
pub mod review;
pub mod start;
pub mod view;

use crate::daemon::Client;
use crate::daemon::proto::{Info, Op};
use crate::editor::keys::Event;
use crate::tui::{Screen, TEXT_KEYS, agents, copy, tool, window};
use finish::{By, How};
use look::{Item, Work};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use view::{Cmd, View};

pub const HELP: &str = "ring helpers: agents that work for other agents, and what came of it

Usage: ring helpers [<t>]   the helpers of every agent with their task, state,
                            answer and changes; <t>: starts at that one

There you can show a helper's terminal, write to it, stop it, review its
changes, and merge, keep or drop its work; the agent that started it is told.
Agents start and finish them with ring agent (ring skills
ringmaster-orchestrate).
";

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return 0;
    }
    let go = || {
        let at = match args {
            [] => None,
            [t] if !t.starts_with('-') => Some(t),
            _ => return Err("usage: ring helpers [<t>]".to_string()),
        };
        let mut screen = Screen::open("Helpers", TEXT_KEYS)?;
        Ok(Program::new(at).run(&mut screen))
    };
    go().unwrap_or_else(|e: String| {
        eprintln!("ring helpers: {e}");
        1
    })
}

// ── Looking ─────────────────────────────────────────────────────────────

/// Between two looks at the core.
const EVERY: Duration = Duration::from_secs(1);
/// While the person is in another pane or tab.
const AWAY: Duration = Duration::from_secs(5);
/// Between two looks at the checkout of one that works.
const FILES: Duration = Duration::from_secs(10);

enum News {
    Seen(Vec<Item>),
    Work(String, Box<Result<Work, String>>),
    /// Something the person asked for is done; whether it was `busy`.
    Done(bool, Result<String, String>),
}

/// Looks at the helpers again and again.
#[derive(Default)]
struct Watch {
    core: Option<Client>,
    /// The state each was in, its answer then, and when its checkout was
    /// looked at.
    known: HashMap<String, Known>,
}

struct Known {
    state: (String, Option<String>, u64),
    answer: String,
    files: Option<Instant>,
}

impl Watch {
    /// `all`: also at checkouts nobody works in. False: nobody listens.
    fn look(&mut self, all: bool, news: &Sender<News>) -> bool {
        let list = self.list();
        let mut items = look::tree(&list);
        self.known
            .retain(|id, _| items.iter().any(|i| i.info.id == *id));
        for i in items.iter_mut().filter(|i| i.depth > 0) {
            let now = &i.info;
            let state = now.status.as_ref().map(|s| s.state.clone());
            let state = (now.state.clone(), state, now.status_at);
            let old = self.known.get(&now.id).is_some_and(|k| k.state == state);
            if !old {
                let answer = self.answer(&now.id);
                let known = Known {
                    state,
                    answer,
                    files: None,
                };
                self.known.insert(now.id.clone(), known);
            }
            i.info.answer = self.known[&i.info.id].answer.clone();
        }
        if news.send(News::Seen(items.clone())).is_err() {
            return false;
        }
        for i in items.iter().filter(|i| i.depth > 0) {
            let i = &i.info;
            let Some(k) = self.known.get_mut(&i.id) else {
                continue;
            };
            let idle = matches!(k.state.1.as_deref(), Some("idle" | "done"));
            let works = i.state == "live" && !idle;
            let due = match k.files {
                None => true,
                Some(at) => all || works && at.elapsed() >= FILES,
            };
            if !due || !i.labels.contains_key("worktree") {
                continue;
            }
            let w = look::work(i);
            k.files = Some(Instant::now());
            if news.send(News::Work(i.id.clone(), Box::new(w))).is_err() {
                return false;
            }
        }
        true
    }

    /// Empty when Ringmaster isn't running.
    fn list(&mut self) -> Vec<Info> {
        if self.core.is_none() {
            self.core = agents::core().ok();
        }
        let Some(core) = &self.core else {
            return Vec::new();
        };
        match core.call(Op::Ls { all: true }) {
            Ok(v) => serde_json::from_value(v).unwrap_or_default(),
            Err(_) => {
                self.core = None;
                Vec::new()
            }
        }
    }

    fn answer(&self, id: &str) -> String {
        let get = |c: &Client| c.call(Op::Get { t: id.into() }).ok();
        let v = self.core.as_ref().and_then(get);
        let text = v.and_then(|v| Some(v["answer"].as_str()?.to_string()));
        text.unwrap_or_default()
    }
}

// ── The program ─────────────────────────────────────────────────────────

struct Program {
    view: View,
    tx: Sender<News>,
    rx: Receiver<News>,
    /// Asks the thread that looks for another look now.
    now: Sender<()>,
    /// Whether the person is in this pane.
    here: Arc<AtomicBool>,
    /// Threads at work.
    waiting: usize,
}

impl Program {
    fn new(at: Option<&String>) -> Program {
        let (tx, rx) = std::sync::mpsc::channel();
        let (now, wanted) = std::sync::mpsc::channel::<()>();
        let mut view = View::new(dirs::home_dir().unwrap_or_default());
        if let Some(t) = at {
            view.show(t);
        }
        let news = tx.clone();
        let here = Arc::new(AtomicBool::new(true));
        let watched = here.clone();
        std::thread::spawn(move || {
            let mut watch = Watch::default();
            let mut all = true;
            while watch.look(all, &news) {
                let wait = match watched.load(Ordering::Relaxed) {
                    true => EVERY,
                    false => AWAY,
                };
                all = match wanted.recv_timeout(wait) {
                    Ok(()) => true,
                    Err(RecvTimeoutError::Timeout) => false,
                    Err(RecvTimeoutError::Disconnected) => return,
                };
            }
        });
        Program {
            view,
            tx,
            rx,
            now,
            here,
            waiting: 0,
        }
    }

    fn beside(&mut self, work: impl FnOnce() -> News + Send + 'static) {
        self.waiting += 1;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
    }

    fn run(&mut self, screen: &mut Screen) -> i32 {
        // The first frame in the theme's colors, when they come at once.
        if let Some(code) = self.read(screen, Duration::from_millis(120)) {
            return code;
        }
        loop {
            self.news();
            self.view.now = crate::pr::unix_now();
            let (w, h) = screen.size();
            let (rows, caret) = self.view.draw(w, h);
            if !screen.show(rows, caret) {
                return 1;
            }
            let mut timeout = match self.here.load(Ordering::Relaxed) {
                _ if self.waiting > 0 => Duration::from_millis(60),
                true => EVERY / 2,
                false => EVERY,
            };
            if let Some(w) = self.view.wake() {
                timeout = timeout.min(w.max(Duration::from_millis(40)));
            }
            if let Some(code) = self.read(screen, timeout) {
                return code;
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
                Event::Mouse { kind, col, row, .. } => self.view.mouse(kind, col, row),
                Event::Paste(text) => self.view.paste(&text),
                Event::Focus(here) => {
                    self.here.store(here, Ordering::Relaxed);
                    if here {
                        let _ = self.now.send(());
                    }
                }
                Event::Osc(s) => {
                    if let Some(t) = tool::place(&s) {
                        self.view.show(t);
                    }
                }
            }
            if self.work() {
                return Some(0);
            }
        }
        None
    }

    fn news(&mut self) {
        while let Ok(n) = self.rx.try_recv() {
            match n {
                News::Seen(all) => self.view.set(all),
                News::Work(id, w) => self.view.set_work(id, *w),
                News::Done(busy, r) => {
                    self.waiting -= 1;
                    if busy {
                        self.view.busy = None;
                    }
                    match r {
                        Ok(text) if text.is_empty() => {}
                        Ok(text) => self.view.say(text, false),
                        Err(e) => self.view.say(e, true),
                    }
                    let _ = self.now.send(());
                }
            }
        }
    }

    /// Does what the view asked for; true = the end.
    fn work(&mut self) -> bool {
        for c in std::mem::take(&mut self.view.cmds) {
            match c {
                Cmd::Quit => return true,
                Cmd::Copy(text) => copy(&text),
                Cmd::Go(t) => self.call(move || window::act(format!("goto_terminal:{t}"))),
                Cmd::Stop(t) => self.call(move || {
                    let from = window::caller();
                    tell(Op::Interrupt { t, from })
                }),
                Cmd::Send(t, text) => self.call(move || {
                    // In the person's own words, not as this terminal's.
                    tell(Op::Send {
                        t,
                        text,
                        no_enter: false,
                        force: false,
                        from: None,
                    })
                }),
                Cmd::Review(at, into) => self.call(move || {
                    let argv = window::ring(&["review", "--branch", "--base", &into])?;
                    window::show_in_tab(argv, "Review", &at)
                }),
                Cmd::Finish(i, how, w) => {
                    let what = match how {
                        How::Merge => "Merging",
                        How::Keep => "Closing",
                        How::Drop => "Dropping",
                    };
                    let name = i.name.clone().unwrap_or_else(|| i.id.clone());
                    self.view.busy = Some(format!("{what} {name}…"));
                    self.beside(move || News::Done(true, close(&i, how, w)));
                }
            }
        }
        false
    }

    fn call(&mut self, f: impl FnOnce() -> Result<(), String> + Send + 'static) {
        self.beside(move || News::Done(false, f().map(|()| String::new())));
    }
}

fn tell(op: Op) -> Result<(), String> {
    agents::core()?.call(op).map(drop).map_err(|e| e.message)
}

fn close(i: &Info, how: How, w: Box<Work>) -> Result<String, String> {
    let core = agents::core()?;
    let by = By::Person(w, crate::os::trash);
    let said = finish::finish(&|op| core.call(op), i, how, &by, &|_| ());
    let said = said.map_err(|e| e.message)?;
    let mut chars = said.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string());
    Ok(first.unwrap_or_default() + chars.as_str())
}
