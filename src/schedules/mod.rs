//! `ring schedules`: agents that get a prompt at a time.
//!
//! when.rs knows the times, store.rs the two files, runner.rs starts them
//! (in the core), view.rs is the screen (no I/O); this file is the program
//! around it and the commands for scripts and agents.

pub mod runner;
pub mod store;
pub mod view;
pub mod when;

use crate::daemon::proto::{Info, Op};
use crate::editor::keys::Event;
use crate::profiles;
use crate::tui::{Screen, TEXT_KEYS, agents, copy, window};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant, SystemTime};
use store::{Book, Run, Schedule};
use view::{Cmd, View};
use when::{When, Zone};

pub const HELP: &str = "ring schedules: agents that get a prompt at a time

Usage: ring schedules                      the list, with what came of each run
       ring schedules --new                the same, at the form of a new one
       ring schedules list [--json]        the same for scripts and agents
       ring schedules runs [NAME] [--json] what became of the runs
       ring schedules add NAME OPTIONS     a new one
       ring schedules set NAME OPTIONS     changes one
       ring schedules on|off|run|rm NAME

Options of add and set:
  --when WHEN      daily 09:00, weekdays 09:00, mon,thu 18:30, hourly :15,
                   or five cron fields: 0 9 * * 1-5
  --agent AGENT    claude, codex... or a profile of agents.toml
  --prompt TEXT    what it should do
  --folder DIR     where (add: this folder)
  --worktree       every run in a new worktree
  --from REF       what that starts from, say origin/main
  --check COMMAND  runs only if this ends with 0
  --late MINUTES   so late it still runs after sleep (60)
  --off            not yet

They run while Ringmaster's core runs, also without a window. An agent may
write a schedule that is off; only a person turns it on, runs or removes it.
";

/// Opens the screen at the form of a new schedule.
pub const NEW: &str = "--new";

enum Todo {
    /// At the form of a new one?
    Screen(bool),
    List {
        json: bool,
    },
    Runs {
        name: Option<String>,
        json: bool,
    },
    Add(Schedule),
    Set(String, Vec<Change>),
    Turn(String, bool),
    Start(String),
    Remove(String),
}

type Change = Box<dyn FnOnce(&mut Schedule)>;

fn parse(args: &[String], here: &Path) -> Result<Todo, String> {
    let Some(what) = args.first() else {
        return Ok(Todo::Screen(false));
    };
    if args == [NEW] {
        return Ok(Todo::Screen(true));
    }
    let (mut name, mut json) = (None, false);
    let mut changes: Vec<Change> = Vec::new();
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{a} needs a value"));
        let new: Change = match a.as_str() {
            "--json" => {
                json = true;
                continue;
            }
            "--when" => {
                let v = value()?;
                Box::new(|s| s.when = v)
            }
            "--agent" => {
                let v = value()?;
                Box::new(|s| s.agent = v)
            }
            "--prompt" => {
                let v = value()?;
                Box::new(|s| s.prompt = v)
            }
            "--folder" => {
                let dir = here.join(crate::worktree::expand(&value()?));
                let dir = dir.canonicalize().unwrap_or(dir);
                Box::new(move |s| s.folder = dir.to_string_lossy().into_owned())
            }
            "--worktree" => Box::new(|s| s.worktree = true),
            "--from" => {
                let v = value()?;
                Box::new(|s| (s.worktree, s.start) = (true, v))
            }
            "--check" => {
                let v = value()?;
                Box::new(|s| s.check = v)
            }
            "--late" => {
                let v = value()?;
                let n = v.parse().map_err(|_| format!("--late {v}: minutes"))?;
                Box::new(move |s| s.late = n)
            }
            "--off" => Box::new(|s| s.on = false),
            _ if a.starts_with("--") => return Err(format!("{a}: unknown")),
            _ if name.is_none() => {
                name = Some(a.clone());
                continue;
            }
            _ => return Err(format!("{a}: one name, in quotes if it has spaces")),
        };
        changes.push(new);
    }
    let options = matches!(what.as_str(), "add" | "set");
    let known = matches!(what.as_str(), "list" | "runs");
    if (!options && !changes.is_empty()) || (!known && json) {
        return Err(format!("ring schedules {what} takes no such option"));
    }
    let named = |n: Option<String>| n.ok_or(format!("ring schedules {what} needs a name"));
    Ok(match what.as_str() {
        "list" if name.is_none() => Todo::List { json },
        "runs" => Todo::Runs { name, json },
        "add" => {
            let mut s = Schedule {
                name: named(name)?,
                when: String::new(),
                folder: here.to_string_lossy().into_owned(),
                ..Schedule::default()
            };
            changes.into_iter().for_each(|c| c(&mut s));
            Todo::Add(s)
        }
        "set" => Todo::Set(named(name)?, changes),
        "on" | "off" => Todo::Turn(named(name)?, what == "on"),
        "run" => Todo::Start(named(name)?),
        "rm" => Todo::Remove(named(name)?),
        _ => return Err(format!("{what}: unknown")),
    })
}

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return 0;
    }
    let go = || {
        let here = std::env::current_dir().unwrap_or_default();
        let file = Files::real();
        let said = match parse(args, &here).map_err(|e| format!("{e} (ring schedules --help)"))? {
            Todo::Screen(new) => {
                let mut screen = Screen::open("Schedules", TEXT_KEYS)?;
                let mut program = Program::new(file, here);
                if new {
                    program.view.edit(None);
                }
                return Ok(program.run(&mut screen));
            }
            Todo::List { json } => {
                print!("{}", file.list(json));
                return Ok(0);
            }
            Todo::Runs { name, json } => {
                print!("{}", file.runs(name.as_deref(), json)?);
                return Ok(0);
            }
            Todo::Add(mut s) => {
                let agent = by_agent();
                s.on &= !agent;
                let said = file.save(None, s)?;
                match agent {
                    true => "Added, off: a person turns it on in `ring schedules`".into(),
                    false => said,
                }
            }
            Todo::Set(name, changes) => {
                let mut s = file.find(&name)?;
                if s.on && by_agent() {
                    return Err(format!("{name} is on: only a person changes it"));
                }
                changes.into_iter().for_each(|c| c(&mut s));
                file.save(Some(&name), s)?
            }
            Todo::Turn(name, on) => {
                only_person()?;
                file.turn(&name, on)?
            }
            Todo::Start(name) => {
                only_person()?;
                file.start(&name)?
            }
            Todo::Remove(name) => {
                only_person()?;
                file.remove(&name)?
            }
        };
        println!("{said}");
        Ok(0)
    };
    go().unwrap_or_else(|e: String| {
        eprintln!("ring schedules: {e}");
        1
    })
}

/// Whether an agent is calling, by the terminal this runs in.
pub fn by_agent() -> bool {
    let Some(t) = window::caller() else {
        return false;
    };
    let info = agents::core().and_then(|c| c.call(Op::Get { t }).map_err(|e| e.message));
    let info = info
        .ok()
        .and_then(|v| serde_json::from_value::<Info>(v).ok());
    info.is_some_and(|i| agents::agent_in(&i).is_some())
}

fn only_person() -> Result<(), String> {
    match by_agent() {
        true => Err("only a person turns schedules on or off, runs or removes them".into()),
        false => Ok(()),
    }
}

/// Lets the core look at the file; with a name it starts that one.
fn tell(op: Op) -> Result<(), String> {
    let told = agents::core()?.call(op);
    told.map(drop).map_err(|e| match e.kind.as_str() {
        "bad_request" => "Restart the core first (Restart Core in the palette): it is older".into(),
        _ => e.message,
    })
}

fn look() -> Op {
    Op::Schedules {
        run: None,
        renamed: None,
        from: window::caller(),
    }
}

#[derive(Clone)]
struct Files {
    list: PathBuf,
    book: PathBuf,
}

impl Files {
    fn real() -> Files {
        Files {
            list: store::path(),
            book: store::book_path(&crate::session::state_dir()),
        }
    }

    fn find(&self, name: &str) -> Result<Schedule, String> {
        let (all, bad) = store::load(&self.list);
        let found = all.into_iter().find(|s| s.name == name);
        found.ok_or_else(|| match bad.first() {
            Some(b) => format!("schedules.toml: {b}"),
            None => format!("There is no schedule \u{201c}{name}\u{201d}"),
        })
    }

    /// Writes a schedule down; what to say about it.
    fn save(&self, old: Option<&str>, mut s: Schedule) -> Result<String, String> {
        s.name = s.name.trim().to_string();
        let (mut others, _) = store::load(&self.list);
        others.retain(|o| Some(o.name.as_str()) != old);
        if let Some(p) = s.problem(&others, profiles::resolve) {
            return Err(p);
        }
        let note = match s.on {
            true => approve(&mut s)?,
            false => None,
        };
        store::change(&self.list, old, Some(&s))?;
        let renamed = old.filter(|o| *o != s.name);
        let told = tell(Op::Schedules {
            run: None,
            renamed: renamed.map(|o| (o.to_string(), s.name.clone())),
            from: window::caller(),
        });
        let next = When::parse(&s.when)?.next(now(), Zone::Local);
        let next = next.map(|t| when::moment(t, now(), Zone::Local));
        Ok(match (note, told, next) {
            (Some(note), _, _) => note,
            (_, Err(e), _) if s.on => format!("Saved. {e}"),
            (_, _, Some(next)) if s.on => format!("Saved, next {next}"),
            _ => "Saved".into(),
        })
    }

    fn turn(&self, name: &str, on: bool) -> Result<String, String> {
        let mut s = self.find(name)?;
        s.on = on;
        self.save(Some(name), s)
    }

    fn start(&self, name: &str) -> Result<String, String> {
        self.find(name)?;
        tell(Op::Schedules {
            run: Some(name.into()),
            renamed: None,
            from: window::caller(),
        })?;
        Ok("Started".into())
    }

    fn remove(&self, name: &str) -> Result<String, String> {
        store::change(&self.list, Some(name), None)?;
        let _ = tell(look());
        Ok("Deleted".into())
    }

    fn list(&self, json: bool) -> String {
        let (all, bad) = store::load(&self.list);
        let book = Book::load(&self.book);
        let next = |s: &Schedule| {
            let when = When::parse(&s.when).ok().filter(|_| s.on)?;
            when.next(now(), Zone::Local)
        };
        if json {
            let one = |s: &Schedule| {
                let mut v = serde_json::to_value(s).unwrap_or_default();
                v["next"] = next(s).into();
                v["last_run"] = serde_json::json!(book.of(&s.name).next_back());
                v
            };
            let all: Vec<_> = all.iter().map(one).collect();
            let v = serde_json::json!({"schedules": all, "problems": bad});
            return crate::daemon::pretty(&v) + "\n";
        }
        let mut out = String::new();
        for s in &all {
            let words = When::parse(&s.when).map_or(s.when.clone(), |w| w.words());
            let next = next(s).map(|t| when::moment(t, now(), Zone::Local));
            let next = next.map_or("off".into(), |n| format!("next {n}"));
            let last = book.of(&s.name).next_back();
            let last = last.map_or("not run yet".into(), |r| r.how.word().to_string());
            out.push_str(&format!(
                "{}: {words}, {next}, {}, {last}\n",
                s.name, s.agent
            ));
        }
        for b in bad {
            out.push_str(&format!("schedules.toml: {b}\n"));
        }
        if out.is_empty() {
            out.push_str("No schedules\n");
        }
        out
    }

    fn runs(&self, name: Option<&str>, json: bool) -> Result<String, String> {
        if let Some(n) = name {
            self.find(n)?;
        }
        let book = Book::load(&self.book);
        let ours = |r: &&Run| name.is_none_or(|n| r.schedule == n);
        let all: Vec<&Run> = book.runs.iter().rev().filter(ours).collect();
        if json {
            return Ok(crate::daemon::pretty(&serde_json::json!(all)) + "\n");
        }
        let line = |r: &&Run| {
            let at = when::moment(r.started, now(), Zone::Local);
            let says = if r.says.is_empty() { "" } else { ": " };
            format!("{at}  {}  {}{says}{}\n", r.schedule, r.how.word(), r.says)
        };
        Ok(match all.is_empty() {
            true => "No runs yet\n".into(),
            false => all.iter().map(line).collect(),
        })
    }
}

/// The setup of the project for new worktrees, if this schedule makes some:
/// a person says yes to it in the window, once for each version of it.
/// Returns what to say when it stays without.
fn approve(s: &mut Schedule) -> Result<Option<String>, String> {
    if !s.worktree {
        return Ok(None);
    }
    let top = crate::worktree::toplevel(&s.dir())?;
    let Some((hash, setup)) = crate::projectsetup::to_approve(&top)? else {
        s.setup.clear();
        return Ok(None);
    };
    if hash == s.setup {
        return Ok(None);
    }
    s.setup.clear();
    let answer = agents::core().and_then(|c| {
        let ask = Op::TrustProject {
            dir: top.display().to_string(),
            summary: setup.trust_summary(),
            schedule: Some(s.name.clone()),
            hash: String::new(),
            later: false,
        };
        c.call(ask).map_err(|e| e.message)
    });
    Ok(match answer {
        Ok(v) if v["allow"] == true => {
            s.setup = hash;
            None
        }
        Ok(_) => Some("Saved. Its worktrees go without the setup in ringmaster.toml".into()),
        Err(e) => Some(format!(
            "Saved, but without the setup in ringmaster.toml: {e}"
        )),
    })
}

fn now() -> i64 {
    (crate::chat::host::now_ms() / 1000) as i64
}

// ── The program ─────────────────────────────────────────────────────────

/// Between two looks at the files, and while something was just asked for.
const EVERY: Duration = Duration::from_secs(2);
const SOON: Duration = Duration::from_millis(200);

enum News {
    Agents(Vec<profiles::Listed>),
    /// Name of the schedule and what to say.
    Saved(String, Result<String, String>),
    Done(Result<String, String>),
}

type Stamp = [Option<(SystemTime, u64)>; 2];

struct Program {
    view: View,
    files: Files,
    seen: Option<Stamp>,
    tx: Sender<News>,
    rx: Receiver<News>,
    waiting: usize,
    /// Until then something may change at any moment.
    lively: Instant,
}

impl Program {
    fn new(files: Files, here: PathBuf) -> Program {
        let (tx, rx) = std::sync::mpsc::channel();
        let here = crate::worktree::toplevel(&here).unwrap_or(here);
        let view = View::new(dirs::home_dir().unwrap_or_default(), here);
        let news = tx.clone();
        std::thread::spawn(move || {
            // The file may have been changed by hand.
            let _ = tell(look());
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
            let (found, _) = crate::agents::installed(&shell, Duration::from_secs(6));
            let all = profiles::listed(&profiles::load().0, Some(&found));
            let there = all.into_iter().filter(|a| a.there).collect();
            let _ = news.send(News::Agents(there));
        });
        Program {
            view,
            files,
            seen: None,
            tx,
            rx,
            waiting: 0,
            lively: Instant::now(),
        }
    }

    fn look(&mut self) {
        let stamp = |p: &Path| {
            let m = std::fs::metadata(p).ok()?;
            Some((m.modified().ok()?, m.len()))
        };
        let now = [stamp(&self.files.list), stamp(&self.files.book)];
        if self.seen != Some(now) {
            self.seen = Some(now);
            let (all, bad) = store::load(&self.files.list);
            self.view.set(all, bad, Book::load(&self.files.book).runs);
        }
    }

    fn beside(&mut self, work: impl FnOnce() -> News + Send + 'static) {
        self.waiting += 1;
        self.lively = Instant::now() + Duration::from_secs(5);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
    }

    fn run(&mut self, screen: &mut Screen) -> i32 {
        self.look();
        // The first frame in the theme's colors, when they come at once.
        if let Some(code) = self.read(screen, Duration::from_millis(120)) {
            return code;
        }
        loop {
            self.news();
            self.look();
            self.view.now = now();
            let (w, h) = screen.size();
            let (rows, caret) = self.view.draw(w, h);
            if !screen.show(rows, caret) {
                return 1;
            }
            let lively = self.waiting > 0 || Instant::now() < self.lively;
            let mut timeout = if lively { SOON } else { EVERY };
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
                Event::Focus(_) | Event::Osc(_) => {}
            }
            if self.work() {
                return Some(0);
            }
        }
        None
    }

    fn news(&mut self) {
        while let Ok(n) = self.rx.try_recv() {
            let said = match n {
                News::Agents(all) => {
                    self.view.set_agents(all);
                    continue;
                }
                News::Saved(name, r) => {
                    self.view.busy = false;
                    if r.is_ok() {
                        self.look();
                        self.view.saved(&name);
                    }
                    r
                }
                News::Done(r) => r,
            };
            self.waiting -= 1;
            match said {
                Ok(text) if text.is_empty() => {}
                Ok(text) => self.view.say(text, false),
                Err(e) => self.view.say(e, true),
            }
        }
    }

    /// Does what the view asked for; true = the end.
    fn work(&mut self) -> bool {
        for c in std::mem::take(&mut self.view.cmds) {
            let files = self.files.clone();
            match c {
                Cmd::Quit => return true,
                Cmd::Copy(text) => copy(&text),
                Cmd::Save(old, s) => {
                    self.view.busy = true;
                    self.beside(move || {
                        let name = s.name.trim().to_string();
                        News::Saved(name, files.save(old.as_deref(), *s))
                    });
                }
                Cmd::Turn(name, on) => self.beside(move || News::Done(files.turn(&name, on))),
                Cmd::Start(name) => self.beside(move || News::Done(files.start(&name))),
                Cmd::Delete(name) => self.beside(move || News::Done(files.remove(&name))),
                Cmd::Open(r) => self.beside(move || News::Done(open(&r))),
                Cmd::File => self.beside(move || News::Done(files.edit())),
            }
        }
        false
    }
}

impl Files {
    fn edit(&self) -> Result<String, String> {
        store::make(&self.list)?;
        let dir = self.list.parent().unwrap_or(Path::new("/"));
        window::open_file(dir, "schedules.toml", 1)?;
        Ok(String::new())
    }
}

/// Shows the conversation of a run: where it still is, else from the
/// agent's saved session.
fn open(r: &Run) -> Result<String, String> {
    if !r.terminal.is_empty() {
        let t = r.terminal.clone();
        let there = agents::core()?.call(Op::Get { t: t.clone() });
        if there.is_ok_and(|i| i["state"] == "live") {
            window::act(format!("goto_terminal:{t}"))?;
            return Ok(String::new());
        }
    }
    if r.session.is_empty() {
        return Err("There is nothing to open: its terminal is closed".into());
    }
    if !r.folder.is_dir() {
        return Err(format!("Its folder is gone: {}", r.folder.display()));
    }
    let agent = profiles::resolve(&r.agent)?.agent;
    if !crate::chat::supports(&agent) {
        let id = &r.session;
        return Err(format!("Its terminal is closed; the session is {id}"));
    }
    let argv = window::ring(&["chat", &r.agent, "--resume", &r.session])?;
    window::show_in_tab(argv, &r.schedule, &r.folder)?;
    Ok(String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn todo(a: &[&str]) -> Result<Todo, String> {
        let a: Vec<String> = a.iter().map(|s| s.to_string()).collect();
        parse(&a, Path::new("/here"))
    }

    #[test]
    fn arguments() {
        assert!(matches!(todo(&[]), Ok(Todo::Screen(false))));
        assert!(matches!(todo(&["--new"]), Ok(Todo::Screen(true))));
        assert!(todo(&["--new", "a"]).is_err());
        assert!(matches!(
            todo(&["list", "--json"]),
            Ok(Todo::List { json: true })
        ));
        let Ok(Todo::Add(s)) = todo(&[
            "add",
            "Night tests",
            "--when",
            "daily 02:00",
            "--agent",
            "codex",
            "--prompt",
            "Go",
            "--from",
            "origin/main",
            "--late",
            "5",
            "--off",
            "--folder",
            "sub",
        ]) else {
            panic!("not add");
        };
        let want = Schedule {
            name: "Night tests".into(),
            when: "daily 02:00".into(),
            folder: "/here/sub".into(),
            agent: "codex".into(),
            prompt: "Go".into(),
            worktree: true,
            start: "origin/main".into(),
            late: 5,
            on: false,
            ..Schedule::default()
        };
        assert_eq!(s, want);
        let Ok(Todo::Set(name, changes)) = todo(&["set", "a", "--check", "true"]) else {
            panic!("not set");
        };
        let mut s = want;
        changes.into_iter().for_each(|c| c(&mut s));
        assert_eq!((name.as_str(), s.check.as_str(), s.late), ("a", "true", 5));
        assert!(matches!(todo(&["off", "a b"]), Ok(Todo::Turn(n, false)) if n == "a b"));
        for bad in [
            &["add"][..],
            &["add", "a", "b"],
            &["add", "a", "--when"],
            &["add", "a", "--late", "x"],
            &["on", "a", "--off"],
            &["run", "a", "--json"],
            &["list", "a"],
            &["often"],
        ] {
            assert!(todo(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn tells_scripts() {
        let dir = std::env::temp_dir().join(format!("ring-sched-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let files = Files {
            list: dir.join("schedules.toml"),
            book: store::book_path(&dir),
        };
        assert_eq!(files.list(false), "No schedules\n");
        let mut s = store::tests::schedule("Night", "daily 02:00");
        s.on = false;
        store::change(&files.list, None, Some(&s)).unwrap();
        let mut book = Book::default();
        book.add(Run {
            schedule: "Night".into(),
            how: store::How::Failed,
            says: "It ended".into(),
            started: now(),
            ..Run::default()
        });
        book.save(&files.book).unwrap();
        assert_eq!(
            files.list(false),
            "Night: Every day at 02:00, off, claude, failed\n"
        );
        let v: serde_json::Value = serde_json::from_str(&files.list(true)).unwrap();
        assert_eq!(v["schedules"][0]["last_run"]["how"], "failed");
        assert!(v["schedules"][0]["next"].is_null());
        let runs = files.runs(Some("Night"), false).unwrap();
        assert!(runs.starts_with("today ") && runs.ends_with("  Night  failed: It ended\n"));
        assert!(files.runs(Some("x"), false).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
