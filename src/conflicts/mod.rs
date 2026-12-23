//! `ring conflicts`: what a stopped merge, rebase or cherry-pick left to
//! settle.
//!
//! look.rs reads Git and settles; view.rs is the screen (no I/O).

pub mod look;
pub mod view;

use crate::editor::keys::Event;
use crate::tui::agents::{self, Choice, To};
use crate::tui::{LIST_KEYS, Screen, copy, tool, window};
use look::{Body, Go, Side, Step};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant, SystemTime};
use view::{Cmd, View, many};

pub const HELP: &str = "ring conflicts: settle what a merge, rebase or cherry-pick stopped at

Usage: ring conflicts [FILE]

Every unmerged file with its conflicts: take one side, the other or both, edit
the file, or decide whether a file that one side deleted stays. Then continue,
or abort. The conflicts can be given to an agent. ? lists the keys.
";

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return 0;
    }
    let go = || {
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let root = crate::worktree::toplevel(&cwd)?;
        let root = root.canonicalize().unwrap_or(root);
        let file = parse(args, &root, &cwd)?;
        let mut program = Program::new(root)?;
        if let Some(f) = file {
            program.view.show_file(&f);
        }
        let mut screen = Screen::open("Conflicts", LIST_KEYS)?;
        Ok(program.run(&mut screen))
    };
    go().unwrap_or_else(|e: String| {
        eprintln!("ring conflicts: {e}");
        1
    })
}

fn parse(args: &[String], root: &Path, cwd: &Path) -> Result<Option<String>, String> {
    let (options, files): (Vec<&String>, Vec<&String>) = match args.split_first() {
        Some((dash, files)) if dash == "--" => (Vec::new(), files.iter().collect()),
        _ => args.iter().partition(|a| a.starts_with('-')),
    };
    if let Some(o) = options.first() {
        return Err(format!("{o}: unknown (ring conflicts --help)"));
    }
    match files.as_slice() {
        [] => Ok(None),
        [f] => Ok(Some(crate::review::from_root(root, cwd, f))),
        _ => Err("one file, or none for all (ring conflicts --help)".into()),
    }
}

enum News {
    Agents(Vec<Choice>),
    Sent(Result<String, String>),
    Went(Result<String, String>),
}

/// When Git's files and the conflicted ones changed last.
type Seen = Vec<Option<(SystemTime, u64)>>;

struct Program {
    root: PathBuf,
    git_dir: PathBuf,
    view: View,
    files: Vec<String>,
    seen: Seen,
    looked: Instant,
    /// What `z` takes back; a list each, marked as resolved together.
    steps: Vec<Vec<Step>>,
    tx: Sender<News>,
    rx: Receiver<News>,
    waiting: usize,
}

impl Program {
    fn new(root: PathBuf) -> Result<Program, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        Ok(Program {
            git_dir: look::git_dir(&root)?,
            view: View::new(root.clone()),
            root,
            files: Vec::new(),
            seen: Vec::new(),
            looked: Instant::now(),
            steps: Vec::new(),
            tx,
            rx,
            waiting: 0,
        })
    }

    fn seen(&self) -> Seen {
        let git = [
            "index",
            "HEAD",
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge/msgnum",
            "rebase-apply/next",
        ];
        let git = git.iter().map(|f| self.git_dir.join(f));
        let files = self.files.iter().map(|f| self.root.join(f));
        git.chain(files)
            .map(|p| {
                let m = p.symlink_metadata().ok()?;
                Some((m.modified().ok()?, m.len()))
            })
            .collect()
    }

    fn look(&mut self) {
        let now = look::read(&self.root, &self.git_dir);
        if let Ok(s) = &now {
            self.files = s.files.iter().map(|f| f.path.clone()).collect();
        }
        self.view.set(now);
        self.seen = self.seen();
        self.looked = Instant::now();
    }

    /// Runs something slow beside the screen.
    fn beside(&mut self, work: impl FnOnce() -> News + Send + 'static) {
        self.waiting += 1;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
    }

    fn run(&mut self, screen: &mut Screen) -> i32 {
        const EVERY: Duration = Duration::from_secs(2);
        self.look();
        // The first frame in the theme's colors, when they come at once.
        if let Some(code) = self.read(screen, Duration::from_millis(120)) {
            return code;
        }
        loop {
            self.news();
            let (w, h) = screen.size();
            let (rows, caret) = self.view.draw(w, h);
            if !screen.show(rows, caret) {
                return 1;
            }
            let mut timeout = EVERY.saturating_sub(self.looked.elapsed());
            if self.waiting > 0 {
                timeout = timeout.min(Duration::from_millis(50));
            }
            if let Some(w) = self.view.wake() {
                timeout = timeout.min(w);
            }
            if let Some(code) = self.read(screen, timeout.max(Duration::from_millis(10))) {
                return code;
            }
            // An editor or an agent works on the same files.
            if self.looked.elapsed() >= EVERY {
                self.looked = Instant::now();
                if self.view.busy.is_none() && self.seen() != self.seen {
                    self.look();
                }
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
                Event::Focus(true) if self.view.busy.is_none() => self.look(),
                Event::Osc(s) => {
                    if let Some(f) = tool::place(&s) {
                        let f = crate::review::from_root(&self.root, &self.root, f);
                        self.look();
                        self.view.show_file(&f);
                    }
                }
                Event::Focus(_) | Event::Paste(_) => {}
            }
            // One key's work is done before the next key.
            if self.work() {
                return Some(0);
            }
        }
        None
    }

    fn news(&mut self) {
        while let Ok(n) = self.rx.try_recv() {
            self.waiting -= 1;
            match n {
                News::Agents(l) => self.view.agents(l),
                News::Sent(Ok(said)) => self.view.say(said, false),
                News::Sent(Err(e)) => self.view.say(format!("Not sent: {e}"), true),
                News::Went(r) => {
                    self.view.busy = None;
                    self.steps.clear();
                    self.look();
                    match r {
                        Ok(said) => self.view.say(said, false),
                        Err(e) => self.view.say(e, true),
                    }
                }
            }
        }
    }

    fn took(&mut self, r: Result<Vec<Step>, String>, said: String) {
        match r {
            Ok(steps) => {
                self.steps.push(steps);
                self.view.say(format!("{said}   z takes it back"), false);
            }
            Err(e) => self.view.say(e, true),
        }
        self.look();
    }

    /// Marks files as resolved; all of them or none.
    fn resolve(&self, paths: &[String]) -> Result<Vec<Step>, String> {
        let mut steps = Vec::new();
        for p in paths {
            match look::resolve(&self.root, p) {
                Ok(s) => steps.push(s),
                Err(e) => {
                    for s in steps.iter().rev() {
                        let _ = look::undo(&self.root, s);
                    }
                    return Err(e);
                }
            }
        }
        Ok(steps)
    }

    fn undo(&mut self) {
        let Some(steps) = self.steps.pop() else {
            return self.view.say("Nothing to take back", false);
        };
        let back = steps.iter().rev().map(|s| look::undo(&self.root, s));
        match back.collect::<Result<Vec<()>, String>>() {
            Ok(_) => {
                self.look();
                if let Some(s) = steps.first().filter(|s| s.path != self.view.path()) {
                    self.view.show_file(&s.path);
                }
                self.view.say("Taken back", false);
            }
            Err(e) => {
                self.look();
                self.view.say(format!("Can't take it back: {e}"), true);
                self.steps.push(steps);
            }
        }
    }

    /// Does what the view asked for; true = the end.
    fn work(&mut self) -> bool {
        for c in std::mem::take(&mut self.view.cmds) {
            match c {
                Cmd::Quit => return true,
                Cmd::Reload => self.look(),
                Cmd::Undo => self.undo(),
                Cmd::Copy(text) => copy(&text),
                Cmd::Open(file, line) => {
                    if let Err(e) = window::open_file(&self.root, &file, line) {
                        self.view.say(e, true);
                    }
                }
                Cmd::Take(path, text, at, side) => {
                    let said = said(&self.view, side, at.len());
                    let r = look::take(&self.root, &path, &text, at, side);
                    self.took(r.map(|s| vec![s]), said);
                }
                Cmd::Whole(f, side) => {
                    let said = match f.has(side) {
                        true if f.ours && f.theirs && f.body != Body::Gone => {
                            said(&self.view, side, 1)
                        }
                        true => format!("{} stays", f.path),
                        false => format!("{} is deleted", f.path),
                    };
                    let r = look::whole(&self.root, &f, side);
                    self.took(r.map(|s| vec![s]), said);
                }
                Cmd::Resolve(paths) => {
                    let r = self.resolve(&paths);
                    self.took(r, format!("{} resolved", many(paths.len(), "file")));
                }
                Cmd::Go(how, run, first) => self.go(how, run, &first),
                Cmd::Agents => {
                    let root = self.root.clone();
                    self.beside(move || News::Agents(agents::find(&root)));
                }
                Cmd::Send(To::Copy, text) => {
                    copy(&text);
                    self.view.say("Copied: paste it to an agent", false);
                }
                Cmd::Send(to, text) => {
                    let root = self.root.clone();
                    self.beside(move || News::Sent(agents::send(&root, &to, &text)));
                }
            }
        }
        false
    }

    /// Continues, skips or aborts beside the screen: a commit's hooks can
    /// take a while.
    fn go(&mut self, how: Go, run: String, first: &[String]) {
        if let Err(e) = self.resolve(first) {
            self.view.say(e, true);
            return self.look();
        }
        self.view.busy = Some(
            match how {
                Go::Continue => "Continuing…",
                Go::Skip => "Leaving it out…",
                Go::Abort => "Aborting…",
            }
            .into(),
        );
        let root = self.root.clone();
        self.beside(move || News::Went(look::go(&root, &run, how)));
    }
}

fn said(v: &View, side: Side, places: usize) -> String {
    let what = match side {
        Side::Both => "Both sides taken".to_string(),
        side => format!("Taken from {}", v.name(side)),
    };
    match places {
        1 => what,
        n => format!("{what}, {n} times"),
    }
}
