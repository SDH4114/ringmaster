//! `ring review`: the changes of a repository in a pane, with comments on
//! lines that go to a coding agent as one message. Stages, unstages and
//! discards hunks or picked lines; side by side or unified.
//!
//! diff.rs reads `git diff` and makes patches, repo.rs runs Git, notes.rs
//! keeps the comments, view.rs is the screen (no I/O, tested by keys).

pub mod diff;
pub mod notes;
pub mod repo;
pub mod view;

use crate::daemon::proto::{Info, Op};
use crate::editor::keys::Event;
use crate::snapshots::Now;
use crate::tui::agents::{self, Choice, To, agent_in, core};
use crate::tui::{Screen, TEXT_KEYS, copy, tool, window};
use notes::{Note, Stage};
use repo::{Act, Scope, Step, Turn};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};
use view::{Cmd, View};

pub const HELP: &str = "ring review: look through changes and comment on them

Usage: ring review [options] [REVISION] [FILE[:LINE]]
  --staged, --unstaged   only those (default: all changes since the last commit)
  --branch               everything since this branch left the main one
  --base BRANCH          with --branch: since it left that one
  --turn FROM..TO        what one turn of a chat did (its Review button)
  --split                both versions side by side
  REVISION               a commit or a range (main..work) instead

  ring review add FILE:LINE[-LINE] TEXT   comment from a script or an agent
                  [--old]                 the line is a removed one
  ring review list [--all] [--json]       comments not done yet
  ring review done ID...                  mark comments as done

In the review: c comments on the line, a sends the comments to an agent,
Space stages the change, Tab switches what is shown, ? lists all keys.
";

/// The option that names a turn.
pub const TURN: &str = "--turn";

/// What the window tells an open review: `--turn A..B -- /path`.
fn turn_and_file(place: &str) -> Option<(&str, &str)> {
    let rest = place.strip_prefix(TURN)?.strip_prefix(' ')?;
    Some(rest.split_once(" -- ").unwrap_or((rest, "")))
}

struct Args {
    scope: Scope,
    /// The name of a turn to show.
    turn: Option<String>,
    split: Option<bool>,
    file: Option<(String, u32)>,
    /// The branch this one is compared with, if not the main one.
    base: Option<String>,
}

/// `a.rs:12` or `a.rs:12-14` -> (path, first, last).
fn place(s: &str) -> (&str, u32, u32) {
    let Some((path, n)) = s.rsplit_once(':') else {
        return (s, 0, 0);
    };
    let (a, b) = n.split_once('-').unwrap_or((n, n));
    match (a.parse::<u32>(), b.parse::<u32>()) {
        (Ok(a), Ok(b)) if a > 0 => (path, a.min(b), a.max(b)),
        _ => (s, 0, 0),
    }
}

/// A path given on the command line, from the repository's folder.
pub fn from_root(root: &Path, cwd: &Path, path: &str) -> String {
    let full = cwd.join(path);
    // A deleted file has no real path; its folder may.
    let real = full.canonicalize().ok().or_else(|| {
        let dir = full.parent()?.canonicalize().ok()?;
        Some(dir.join(full.file_name()?))
    });
    real.as_deref()
        .unwrap_or(&full)
        .strip_prefix(root)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string())
}

fn parse(args: &[String], root: &Path, cwd: &Path) -> Result<Args, String> {
    let mut out = Args {
        scope: Scope::All,
        turn: None,
        split: None,
        file: None,
        base: None,
    };
    let mut only_files = false;
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--" => only_files = true,
            "--staged" | "--cached" if !only_files => out.scope = Scope::Staged,
            "--unstaged" if !only_files => out.scope = Scope::Unstaged,
            "--branch" if !only_files => out.scope = Scope::Branch,
            TURN if !only_files => {
                out.scope = Scope::Turn;
                out.turn = Some(args.next().ok_or("--turn needs a turn")?.clone());
            }
            "--split" if !only_files => out.split = Some(true),
            "--base" if !only_files => {
                // A name, never an option.
                let base = args.next().filter(|b| !b.starts_with('-'));
                out.base = Some(base.ok_or("--base needs a branch")?.clone());
            }
            a if a.starts_with("--") && !only_files => return Err(format!("unknown option {a}")),
            a => {
                let (path, line, _) = place(a);
                if only_files || cwd.join(path).exists() {
                    out.file = Some((from_root(root, cwd, path), line));
                } else {
                    out.scope = Scope::Range(a.to_string());
                }
            }
        }
    }
    Ok(out)
}

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return 0;
    }
    match go(args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("ring review: {e}");
            1
        }
    }
}

fn go(args: &[String]) -> Result<i32, String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let root = match crate::worktree::toplevel(&cwd) {
        // A turn can be looked at without Git.
        Err(_) if args.iter().any(|a| a == TURN) => cwd.clone(),
        r => r?,
    };
    let root = root.canonicalize().unwrap_or(root);
    match args.first().map(String::as_str) {
        Some("add") => add(&root, &cwd, &args[1..]),
        Some("list") => list(&root, &args[1..]),
        Some("done") => done(&root, &args[1..]),
        _ => {
            let a = parse(args, &root, &cwd)?;
            screen(root, a)
        }
    }
}

fn add(root: &Path, cwd: &Path, args: &[String]) -> Result<i32, String> {
    let old = args.iter().any(|a| a == "--old");
    let mut rest = args.iter().filter(|a| *a != "--old" && *a != "--");
    let usage = "usage: ring review add FILE:LINE[-LINE] TEXT";
    let at = rest.next().ok_or(usage)?;
    let text = rest.cloned().collect::<Vec<_>>().join(" ");
    if text.trim().is_empty() {
        return Err(usage.into());
    }
    let (path, start, end) = place(at);
    let file = from_root(root, cwd, path);
    // What the lines say now, to find them when they move.
    let source = if old {
        std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["show", &format!("HEAD:{file}")])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| o.stdout)
            .ok_or_else(|| format!("{file} isn't in the last commit"))?
    } else {
        std::fs::read(root.join(&file)).map_err(|e| format!("{file}: {e}"))?
    };
    let source = String::from_utf8_lossy(&source);
    let lines: Vec<String> = source
        .lines()
        .skip(start.saturating_sub(1) as usize)
        .take((end + 1 - start) as usize)
        .map(String::from)
        .filter(|_| end > 0)
        .collect();
    if end > 0 && lines.len() < (end + 1 - start) as usize {
        return Err(format!("{file} has no line {end}"));
    }
    // An agent's comment says whose it is.
    let author = std::env::var("RING_TERMINAL_ID")
        .ok()
        .filter(|t| !t.is_empty())
        .and_then(|t| caller(&t))
        .unwrap_or_default();
    let note = Note {
        file,
        old,
        start,
        end,
        lines,
        text,
        author,
        ..Note::default()
    };
    let shown = note.place();
    let (_, id) = notes::update(root, |s| s.add(note))?;
    println!("comment {id} on {shown}");
    Ok(0)
}

/// The agent running in a terminal; None for a person's shell.
fn caller(t: &str) -> Option<String> {
    let v = core().ok()?.call(Op::Get { t: t.into() }).ok()?;
    let i: Info = serde_json::from_value(v).ok()?;
    agent_in(&i).map(|a| crate::agents::display_name(&a))
}

fn list(root: &Path, args: &[String]) -> Result<i32, String> {
    let all = args.iter().any(|a| a == "--all");
    let store = notes::load(root)?;
    let picked: Vec<&Note> = store
        .notes
        .iter()
        .filter(|n| all || n.stage != Stage::Done)
        .collect();
    if args.iter().any(|a| a == "--json") {
        let v = serde_json::to_value(&picked).map_err(|e| e.to_string())?;
        println!("{}", crate::daemon::pretty(&v));
    } else if picked.is_empty() {
        println!("no comments");
    } else {
        print!(
            "{}",
            notes::message(&picked, "the changes in this repository")
        );
    }
    Ok(0)
}

fn done(root: &Path, args: &[String]) -> Result<i32, String> {
    if args.is_empty() {
        return Err("usage: ring review done ID...".into());
    }
    let ids = args
        .iter()
        .map(|a| {
            a.trim_start_matches('#')
                .parse::<u32>()
                .map_err(|_| format!("{a}: not a comment number"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let (_, missing) = notes::update(root, |s| {
        let mut missing = Vec::new();
        for id in &ids {
            match s.notes.iter_mut().find(|n| n.id == *id) {
                Some(n) => n.stage = Stage::Done,
                None => missing.push(id.to_string()),
            }
        }
        missing
    })?;
    if missing.is_empty() {
        println!("done");
        Ok(0)
    } else {
        Err(format!("no comment {}", missing.join(", ")))
    }
}

// ── The program ─────────────────────────────────────────────────────────

enum News {
    /// The load it answers, how long it took.
    Diff(u64, Duration, Result<Loaded, String>),
    Agents(Vec<Choice>),
    Sent(Vec<u32>, Result<String, String>),
}

struct Loaded {
    raw: Vec<u8>,
    new: Vec<String>,
    base: Option<String>,
    /// How the parts of a turn are now.
    now: Vec<Vec<Now>>,
}

struct Program {
    root: PathBuf,
    /// The branch to compare with, when it was said.
    base: Option<String>,
    turn: Option<Arc<Turn>>,
    view: View,
    tx: Sender<News>,
    rx: Receiver<News>,
    /// The load being waited for; older answers are dropped.
    wanted: u64,
    loading: bool,
    /// Agents are being looked for, or a message is on its way.
    waiting: usize,
    shown: Option<(Scope, u32, u64)>,
    took: Duration,
    next_load: Instant,
    focused: bool,
    steps: Vec<Step>,
    notes_at: Option<std::time::SystemTime>,
}

fn screen(root: PathBuf, a: Args) -> Result<i32, String> {
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let turn = a.turn.map(|name| open_turn(&root, &name)).transpose()?;
    let mut view = View::new(name, a.scope, a.split);
    view.go_to = a.file;
    view.git = crate::worktree::toplevel(&root).is_ok();
    view.turn = turn.is_some();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut p = Program {
        root,
        base: a.base,
        turn,
        view,
        tx,
        rx,
        wanted: 0,
        loading: false,
        waiting: 0,
        shown: None,
        took: Duration::ZERO,
        next_load: Instant::now(),
        focused: true,
        steps: Vec::new(),
        notes_at: None,
    };
    let title = format!("Review: {}", p.view.root_name);
    let keys = format!("{TEXT_KEYS} super+f super+g super+shift+g");
    let mut screen = Screen::open(&title, &keys)?;
    Ok(p.run(&mut screen))
}

fn open_turn(root: &Path, name: &str) -> Result<Arc<Turn>, String> {
    Turn::open(&crate::session::state_dir(), root, name).map(Arc::new)
}

impl Program {
    /// Another turn, from the chat in the pane beside this one.
    fn show_turn(&mut self, name: &str, file: &str) {
        let (path, line, _) = place(file);
        let path = from_root(&self.root, &self.root, path);
        match open_turn(&self.root, name) {
            Ok(t) => {
                self.turn = Some(t);
                self.view.show_turn(path, line);
            }
            Err(e) => self.view.say(e, true),
        }
    }

    /// Reads the diff on a thread. `fresh`: the main branch may be another
    /// one too (asked for, not a look every few seconds).
    fn reload(&mut self, fresh: bool) {
        self.wanted += 1;
        self.loading = true;
        let (n, context) = (self.wanted, self.view.context);
        let (root, scope) = (self.root.clone(), self.view.scope.clone());
        let (known, tx) = (self.view.base.clone(), self.tx.clone());
        let turn = self.turn.clone().filter(|_| scope == Scope::Turn);
        let asked = self.base.clone();
        std::thread::spawn(move || {
            let start = Instant::now();
            let base = match fresh {
                true => asked.or_else(|| repo::base(&root)),
                false => known,
            };
            let r = match turn {
                Some(t) => t.read(context).map(|(raw, now)| (raw, Vec::new(), now)),
                None => repo::load(&root, &scope, base.as_deref(), context, &[])
                    .map(|(raw, new)| (raw, new, Vec::new())),
            };
            let r = r.map(|(raw, new, now)| Loaded {
                raw,
                new,
                base,
                now,
            });
            let _ = tx.send(News::Diff(n, start.elapsed(), r));
        });
    }

    /// Comments written elsewhere (another pane, an agent) show up too.
    fn check_notes(&mut self) {
        let at = std::fs::metadata(notes::path(&self.root))
            .and_then(|m| m.modified())
            .ok();
        if at == self.notes_at {
            return;
        }
        self.notes_at = at;
        match notes::load(&self.root) {
            Ok(s) => self.view.set_store(s),
            Err(e) => self.view.say(e, true),
        }
    }

    fn run(&mut self, screen: &mut Screen) -> i32 {
        self.check_notes();
        self.reload(true);
        // The first frame in the theme's colors, when they come at once.
        if let Some(code) = self.read(screen, Duration::from_millis(120)) {
            return code;
        }
        loop {
            let (w, h) = screen.size();
            let (rows, caret) = self.view.draw(w, h);
            if !screen.show(rows, caret) {
                return 1;
            }
            // Wake for: news from a thread, a message to clear, files to
            // look at again.
            let mut timeout = self
                .next_load
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(10));
            if self.loading || self.waiting > 0 {
                timeout = timeout.min(Duration::from_millis(30));
            }
            if let Some(w) = self.view.wake() {
                timeout = timeout.min(w.max(Duration::from_millis(10)));
            }
            if let Some(code) = self.read(screen, timeout) {
                return code;
            }
            self.news();
            // A file asked for may be in other changes than these.
            if self.work() {
                return 0;
            }
            if Instant::now() >= self.next_load && !self.loading {
                self.check_notes();
                self.reload(false);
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
                Event::Mouse {
                    kind,
                    col,
                    row,
                    mods,
                    ..
                } => self.view.mouse(kind, col, row, mods),
                Event::Focus(on) => {
                    self.focused = on;
                    if on {
                        self.next_load = Instant::now();
                    }
                }
                Event::Osc(s) => {
                    if let Some((turn, file)) = tool::place(&s).and_then(turn_and_file) {
                        self.show_turn(turn, file);
                    } else if let Some(f) = tool::place(&s) {
                        let (path, line, _) = place(f);
                        let path = from_root(&self.root, &self.root, path);
                        self.view.show_file(path, line);
                    }
                }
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
            match n {
                News::Diff(n, took, r) => {
                    if n != self.wanted {
                        continue;
                    }
                    self.loading = false;
                    self.took = took;
                    // Large repositories are looked at less often, and
                    // so is a review nobody looks at.
                    let (least, times) = if self.focused { (2, 10) } else { (15, 60) };
                    self.next_load =
                        Instant::now() + Duration::from_secs(least).max(self.took * times);
                    match r {
                        Ok(l) => {
                            self.view.base = l.base;
                            use std::hash::{Hash, Hasher};
                            let mut h = std::collections::hash_map::DefaultHasher::new();
                            (&l.raw, &l.new).hash(&mut h);
                            let key = (self.view.scope.clone(), self.view.context, h.finish());
                            if self.shown.as_ref() != Some(&key) {
                                self.shown = Some(key);
                                self.view.set_diff(diff::Diff::parse(l.raw, &l.new));
                            }
                            self.view.now = l.now;
                        }
                        Err(e) => {
                            // Git's word stays until something changes.
                            self.view.say(e, true);
                            self.shown = None;
                            self.view.set_diff(diff::Diff::default());
                        }
                    }
                }
                News::Agents(l) => {
                    self.waiting = self.waiting.saturating_sub(1);
                    self.view.agents(l);
                }
                News::Sent(ids, r) => {
                    self.waiting = self.waiting.saturating_sub(1);
                    match r {
                        Ok(said) => {
                            self.change_notes(Box::new(move |s| {
                                for n in s.notes.iter_mut().filter(|n| ids.contains(&n.id)) {
                                    n.stage = Stage::Sent;
                                }
                            }));
                            self.view.say(said, false);
                        }
                        Err(e) => self.view.say(format!("Not sent: {e}"), true),
                    }
                }
            }
        }
    }

    fn change_notes(&mut self, change: Box<dyn FnOnce(&mut notes::Store)>) {
        match notes::update(&self.root, change) {
            Ok((s, ())) => self.view.set_store(s),
            Err(e) => self.view.say(e, true),
        }
    }

    fn step(&mut self, mut s: Step, said: String) {
        if let Step::Patch(Act::Discard, patch) = &s
            && let Err(e) = repo::keep_discarded(&crate::session::state_dir(), &self.root, patch)
        {
            // Nothing is thrown away without a copy.
            return self.view.say(format!("Not discarded: {e}"), true);
        }
        match s.run(&self.root, false) {
            Ok(()) => {
                self.steps.push(s);
                self.view.say(format!("{said}   z takes it back"), false);
                self.reload(true);
            }
            Err(e) => self.view.say(e, true),
        }
    }

    /// Does what the view asked for; true = the end.
    fn work(&mut self) -> bool {
        for c in std::mem::take(&mut self.view.cmds) {
            match c {
                Cmd::Quit => return true,
                Cmd::Reload => self.reload(true),
                Cmd::Notes(change) => self.change_notes(change),
                Cmd::Patch(act, patch, said) => self.step(Step::Patch(act, patch), said),
                Cmd::Paths(act, paths, said) => self.step(Step::Paths(act, paths), said),
                Cmd::Part(patch, redo, said) => {
                    if let Some(t) = self.turn.clone() {
                        self.step(Step::Part(t, patch, redo), said);
                    }
                }
                Cmd::Whole(paths, redo, said) => {
                    if let Some(t) = self.turn.clone() {
                        self.step(Step::Whole(t, paths, redo, None), said);
                    }
                }
                Cmd::Undo => match self.steps.pop() {
                    Some(mut s) => match s.run(&self.root, true) {
                        Ok(()) => {
                            self.view.say("Taken back", false);
                            self.reload(true);
                        }
                        Err(e) => {
                            self.view.say(format!("Can't take it back: {e}"), true);
                            self.steps.push(s);
                        }
                    },
                    None => self.view.say("Nothing to take back", false),
                },
                Cmd::Open(file, line) => {
                    if let Err(e) = window::open_file(&self.root, &file, line) {
                        self.view.say(e, true);
                    }
                }
                Cmd::Copy(text) => copy(&text),
                Cmd::Agents => {
                    self.waiting += 1;
                    let (root, tx) = (self.root.clone(), self.tx.clone());
                    std::thread::spawn(move || {
                        let _ = tx.send(News::Agents(agents::find(&root)));
                    });
                }
                Cmd::Send(To::Copy, text, ids) => {
                    copy(&text);
                    self.change_notes(Box::new(move |s| {
                        for n in s.notes.iter_mut().filter(|n| ids.contains(&n.id)) {
                            n.stage = Stage::Sent;
                        }
                    }));
                    self.view.say("Copied: paste it to an agent", false);
                }
                Cmd::Send(to, text, ids) => {
                    self.waiting += 1;
                    let (root, tx) = (self.root.clone(), self.tx.clone());
                    std::thread::spawn(move || {
                        let r = agents::send(&root, &to, &text);
                        let _ = tx.send(News::Sent(ids, r));
                    });
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_and_arguments() {
        assert_eq!(place("a.rs:12"), ("a.rs", 12, 12));
        assert_eq!(place("a.rs:14-12"), ("a.rs", 12, 14));
        assert_eq!(place("a:b"), ("a:b", 0, 0));
        let t = repo::tests::repo("args");
        repo::tests::write(&t, "src/a.rs", "x\n");
        let args = |a: &[&str], cwd: &Path| {
            let a: Vec<String> = a.iter().map(|s| s.to_string()).collect();
            parse(&a, &t.0, cwd).map(|a| (a.scope, a.file))
        };
        let turn = ["--turn", "a..b", "--", "src/a.rs"].map(String::from);
        let turn = parse(&turn, &t.0, &t.0).unwrap();
        assert_eq!((turn.scope, turn.turn), (Scope::Turn, Some("a..b".into())));
        assert_eq!(turn.file, Some(("src/a.rs".into(), 0)));
        assert!(args(&["--turn"], &t.0).is_err());
        assert_eq!(
            turn_and_file("--turn a..b -- /r/x y"),
            Some(("a..b", "/r/x y"))
        );
        assert_eq!(turn_and_file("--turn a..b"), Some(("a..b", "")));
        assert_eq!(turn_and_file("/r/--turn a"), None);
        let src = t.0.join("src");
        assert_eq!(
            args(&["--staged", "a.rs:3"], &src),
            Ok((Scope::Staged, Some(("src/a.rs".into(), 3))))
        );
        assert_eq!(
            args(&["main..work"], &t.0),
            Ok((Scope::Range("main..work".into()), None))
        );
        assert_eq!(
            args(&["--", "src/gone.rs"], &t.0),
            Ok((Scope::All, Some(("src/gone.rs".into(), 0))))
        );
        assert!(args(&["--what"], &t.0).is_err());
        let base = |a: &[&str]| {
            let a: Vec<String> = a.iter().map(|s| s.to_string()).collect();
            parse(&a, &t.0, &t.0).map(|a| (a.scope, a.base))
        };
        assert_eq!(
            base(&["--branch", "--base", "feat/x"]),
            Ok((Scope::Branch, Some("feat/x".into())))
        );
        assert!(base(&["--base", "--output=x"]).is_err() && base(&["--base"]).is_err());
    }
}
