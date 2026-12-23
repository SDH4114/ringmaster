//! `ring worktrees`: the checkouts of a repository, or of every project:
//! what is in each, which can go, and a removal that says what is lost.
//!
//! look.rs reads Git, decides and removes; view.rs is the screen (no I/O).

pub mod clean;
pub mod look;
pub mod view;

use crate::editor::keys::Event;
use crate::pr::gh::Past;
use crate::pr::hub::{self, Hub, Service};
use crate::projects::Project;
use crate::projectsetup::{Teardown, teardown_of};
use crate::taskfolder::{self, Task};
use crate::tui::{LIST_KEYS, Screen, copy, tool, window};
use crate::worktree::{self, Worktree};
use look::{Doomed, Fate, Held, Removed};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};
use view::{Cmd, Repo, Tree, View};

pub const HELP: &str = "ring worktrees: this repository's worktrees, and which of them can go

Usage: ring worktrees [--all]                 look at them, remove them;
                                              --all: those of every project
       ring worktrees list [--all] [--json]   the same in lines, for
                                              scripts and agents

One can go when its work is merged (squashed too), its pull request is closed
or its folder is gone. Uncommitted changes and ignored files that are nowhere
else are named; with them a folder goes to the Trash, and a branch with work
of its own stays. Nothing is removed without a yes. The teardown command of
the project's ringmaster.toml runs first; when it fails, the worktree stays.

Settings > Worktrees (`worktree_cleanup`) lets Ringmaster ask by itself, or
remove by itself what is merged or pushed and long untouched.
  --picked   opens with the ones it asked about picked
  --removed  opens with what it removed, and how to bring a branch back
";

struct Args {
    list: bool,
    json: bool,
    all: bool,
    go: Option<Go>,
}

/// What the automatic cleanup opens the screen for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Go {
    /// The ones it asked about.
    Picked,
    Removed,
}

impl Go {
    fn of(word: &str) -> Option<Go> {
        match word {
            "--picked" => Some(Go::Picked),
            "--removed" => Some(Go::Removed),
            _ => None,
        }
    }
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut out = Args {
        list: false,
        json: false,
        all: false,
        go: None,
    };
    for (i, a) in args.iter().enumerate() {
        match a.as_str() {
            "list" if i == 0 => out.list = true,
            "--json" if out.list => out.json = true,
            "--all" => out.all = true,
            w if !out.list && Go::of(w).is_some() => out.go = Go::of(w),
            _ => return Err(format!("{a}: unknown (ring worktrees --help)")),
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
        let cwd = cwd.canonicalize().unwrap_or(cwd);
        let mut place = Place::new(cwd, a.all || a.go.is_some());
        if a.list {
            return list(&place, a.json);
        }
        place.teardown = crate::config::UserLayer::load().config.worktree_teardown != "skip";
        let mut screen = Screen::open("Worktrees", &format!("{LIST_KEYS} super+r"))?;
        let mut program = Program::new(place);
        if let Some(go) = a.go {
            program.go(go);
        }
        Ok(program.run(&mut screen))
    };
    go().unwrap_or_else(|e: String| {
        eprintln!("ring worktrees: {e}");
        1
    })
}

/// Where to look.
#[derive(Clone)]
struct Place {
    cwd: PathBuf,
    /// The main checkout of the repository here.
    one: Option<PathBuf>,
    all: bool,
    /// Teardown scripts of projects run (`worktree_teardown`).
    teardown: bool,
}

impl Place {
    fn new(cwd: PathBuf, all: bool) -> Place {
        let one = worktree::main_checkout(&cwd).ok();
        let all = all || one.is_none();
        Place {
            cwd,
            one,
            all,
            teardown: false,
        }
    }

    /// The repositories, each by its main checkout.
    fn roots(&self, saved: &[Project]) -> Vec<PathBuf> {
        let mut all: Vec<PathBuf> = self.one.iter().cloned().collect();
        if self.all {
            let here = saved.iter().filter(|p| p.machine.is_none());
            all.extend(here.map(|p| PathBuf::from(&p.dir)));
        }
        clean::roots(&all)
    }

    fn repos(&self) -> Result<Vec<Repo>, String> {
        let mut out = Vec::new();
        let saved = crate::projects::load(&crate::projects::path());
        let pins = clean::pins(&saved);
        for root in self.roots(&saved) {
            let trees = match worktree::list(&root) {
                Ok(l) => l.into_iter().filter(|t| !t.main),
                // A project that was deleted says nothing about the others.
                Err(_) if self.all => continue,
                Err(e) => return Err(e),
            };
            let (teardown, note) = match self.teardown.then(|| teardown_of(&root)) {
                Some(Ok(t)) => (t, None),
                Some(Err(e)) => (None, Some(format!("no teardown script runs: {e}"))),
                None => (None, None),
            };
            out.push(Repo {
                teardown,
                trees: trees
                    .map(|t| Tree {
                        here: self.cwd.starts_with(&t.path),
                        pinned: clean::is_pinned(&t.path, &pins),
                        ..Tree::new(t)
                    })
                    .collect(),
                root,
                note,
            });
        }
        Ok(out)
    }
}

/// Looks through all checkouts, a few at a time.
fn look_into(repos: &[Repo], each: impl Fn(&Worktree, Result<Held, String>, Vec<String>) + Sync) {
    let jobs: VecDeque<(&Path, &Worktree)> = repos
        .iter()
        .flat_map(|r| r.trees.iter().map(|t| (r.root.as_path(), &t.tree)))
        .collect();
    let jobs = Mutex::new(jobs);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                loop {
                    let next = jobs.lock().map(|mut j| j.pop_front());
                    let Ok(Some((root, t))) = next else { break };
                    each(t, look::read(root, t), look::programs(&t.path));
                }
            });
        }
    });
}

/// What GitHub knows of the checkouts of a repository.
fn pulls(gh: &dyn Hub, r: &Repo) -> Result<Vec<(PathBuf, Past)>, String> {
    if crate::pr::local::origin(&r.root).is_empty() {
        return Ok(Vec::new());
    }
    let all = match gh.past() {
        Err(e) if e.contains(crate::pr::gh::ELSEWHERE) => return Ok(Vec::new()),
        Err(e) if gh.service() == Service::GitLab => return Err(look::not_asked(gh.service(), &e)),
        r => r?,
    };
    let its = |t: &Tree| {
        let p = look::pull_of(&r.root, &t.tree, &all)?;
        Some((t.tree.path.clone(), p.clone()))
    };
    Ok(r.trees.iter().filter_map(its).collect())
}

/// The same, with whoever the repository is on asked.
pub fn pulls_of(r: &Repo) -> Result<Vec<(PathBuf, Past)>, String> {
    pulls(&*hub::of(&r.root), r)
}

/// Bytes a folder takes on the disk.
fn size(path: &Path) -> Option<u64> {
    let out = std::process::Command::new("nice")
        .args(["-n", "15", "du", "-skx"])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    // A folder it couldn't read into is counted without it.
    let text = String::from_utf8_lossy(&out.stdout);
    let kb: u64 = text.split_whitespace().next()?.parse().ok()?;
    Some(kb * 1024)
}

// ── For scripts ─────────────────────────────────────────────────────────

fn list(place: &Place, json: bool) -> Result<i32, String> {
    let mut repos = place.repos()?;
    let found = Mutex::new(Vec::new());
    look_into(&repos, |t, held, runs| {
        if let Ok(mut l) = found.lock() {
            l.push((t.path.clone(), held, runs));
        }
    });
    let mut found = found.into_inner().unwrap_or_default();
    for r in &mut repos {
        let hub = hub::of(&r.root);
        let online = pulls(&*hub, r).unwrap_or_else(|e| {
            match hub.service() {
                Service::GitHub => eprintln!("ring worktrees: GitHub wasn't asked: {e}"),
                Service::GitLab => eprintln!("ring worktrees: {e}"),
            }
            Vec::new()
        });
        for t in &mut r.trees {
            if let Some(i) = found.iter().position(|f| f.0 == t.tree.path) {
                let (_, held, runs) = found.swap_remove(i);
                (t.held, t.programs) = (Some(held), runs);
            }
            let its = online.iter().find(|p| p.0 == t.tree.path);
            t.pull = its.map(|p| p.1.clone());
        }
    }
    let now = crate::pr::unix_now();
    if json {
        let all: Vec<serde_json::Value> = repos
            .iter()
            .flat_map(|r| r.trees.iter().map(|t| as_json(&r.root, t, now)))
            .collect();
        println!("{}", crate::daemon::pretty(&all.into()));
    } else {
        print!("{}", in_lines(&repos, now));
    }
    Ok(0)
}

fn as_json(root: &Path, t: &Tree, now: i64) -> serde_json::Value {
    let mut v = serde_json::json!({
        "repository": root,
        "path": t.tree.path,
        "branch": t.tree.branch,
        "head": t.tree.head,
        "running": t.programs,
        "pinned": t.pinned,
        "pull_request": t.pull.as_ref().map(|p| serde_json::json!({
            "number": p.number, "state": p.state,
        })),
    });
    let (fate, why) = match t.fate(now) {
        Some(Fate::Done(why)) => ("can_go", why),
        Some(Fate::Look(why)) => ("look_first", why),
        Some(Fate::Stays(why)) => ("stays", why),
        None => ("stays", String::new()),
    };
    v["fate"] = fate.into();
    v["why"] = why.into();
    if let Some(f) = t.facts(now) {
        v["changes"] = f.held.changed.clone().into();
        v["only_here"] = f.held.ignored.clone().into();
        v["made_again"] = f.held.remade.clone().into();
        v["base"] = f.held.base.clone().into();
        v["commits"] = f.held.ahead.into();
        v["not_pushed"] = f.unpushed().into();
        v["last_work"] = f.held.touched.into();
        v["branch_goes_too"] = f.branch_goes().into();
    }
    v
}

fn in_lines(repos: &[Repo], now: i64) -> String {
    let mut out = String::new();
    for r in repos {
        out.push_str(&format!("{}\n", r.root.display()));
        if r.trees.is_empty() {
            out.push_str("  no worktrees besides the main checkout\n");
        }
        for t in &r.trees {
            let (fate, why) = match t.fate(now) {
                Some(Fate::Done(why)) => ("can go", why),
                Some(Fate::Look(why)) => ("look first", why),
                Some(Fate::Stays(why)) => ("stays", why),
                None => ("stays", String::new()),
            };
            let path = t.tree.path.display();
            out.push_str(&format!("  {fate}: {} ({why})\n    {path}\n", t.name()));
        }
    }
    out
}

// ── For the window ──────────────────────────────────────────────────────

/// What "Delete Worktree Checkout…" asks, and what a yes does.
#[derive(Clone, Debug)]
pub struct Deletion {
    pub title: String,
    pub info: String,
    pub ok: &'static str,
    pub doom: Doom,
}

/// One checkout, or the folder of a task with one of each repository.
#[derive(Clone, Debug)]
pub struct Doom {
    pub folder: PathBuf,
    trees: Vec<Doomed>,
    task: Option<Task>,
    /// The script of the folder a task is from.
    teardown: Option<Teardown>,
}

impl Doom {
    /// The teardown scripts that run first.
    pub fn scripts(&self) -> Vec<String> {
        let of_trees = self.trees.iter().filter_map(|d| d.teardown.as_ref());
        let all = self.teardown.iter().chain(of_trees);
        all.map(|t| t.command.trim().to_string()).collect()
    }

    pub fn without_scripts(mut self) -> Doom {
        self.teardown = None;
        for d in &mut self.trees {
            d.teardown = None;
        }
        self
    }

    /// Runs them. After a failure those that didn't run are still there.
    pub fn tear_down(&mut self, path: Option<&str>) -> Result<(), String> {
        if let (Some(script), Some(task)) = (self.teardown.take(), &self.task) {
            script.run(&task.from, &self.folder, path)?;
        }
        for d in &mut self.trees {
            look::tear_down(d, path)?;
        }
        Ok(())
    }
}

/// Looks through the checkout around `dir`, or the task's folder it is.
/// `terminals` are the window's: their space's folder and their process.
/// The ones in it end with it.
pub fn deletion(dir: &Path, terminals: &[(PathBuf, i32)]) -> Result<Deletion, String> {
    let dir = dir.canonicalize().map_err(|e| e.to_string())?;
    let task = taskfolder::around(&dir).filter(|(folder, _)| {
        let mut repos = taskfolder::repos(folder).into_iter();
        !repos.any(|r| dir.starts_with(folder.join(r)))
    });
    let (folder, tops, task) = match task {
        Some((folder, task)) => {
            let repos = taskfolder::repos(&folder);
            let tops = repos.iter().map(|r| folder.join(r)).collect();
            (folder, tops, Some(task))
        }
        None => {
            let top = worktree::toplevel(&dir)?;
            let top = top.canonicalize().unwrap_or(top);
            (top.clone(), vec![top], None)
        }
    };
    let ending: Vec<i32> = terminals
        .iter()
        .filter(|(at, _)| at.starts_with(&folder))
        .map(|t| t.1)
        .collect();
    let (ending, others): (Vec<_>, Vec<_>) = look::working(&folder)
        .into_iter()
        .partition(|(pid, _)| crate::procs::under(*pid, &ending));
    let others = look::called(others);
    let mut says = Vec::new();
    let ending = look::called(ending);
    if !ending.is_empty() {
        let s = if ending.len() == 1 { "ends" } else { "end" };
        says.push(sentence(&format!("{} {s}", look::names(&ending, 3))));
    }
    let (mut trees, mut trash, mut name) = (Vec::new(), false, String::new());
    for top in tops {
        let of = top.strip_prefix(&folder).ok().filter(|_| task.is_some());
        let of = of.map(|p| format!("{}: ", p.display())).unwrap_or_default();
        let one = one(&top, &others).map_err(|e| format!("{of}{e}"))?;
        says.extend(one.says.iter().map(|s| format!("{of}{}", sentence(s))));
        trash |= one.trash;
        if name.is_empty() {
            name = Tree::new(one.doomed.tree.clone()).name();
        }
        trees.push(one.doomed);
    }
    let mut teardown = None;
    let mut title = format!("Delete the worktree of {name}?");
    if let Some(t) = &task {
        title = format!(
            "Delete the folder of {name} with its {} worktrees?",
            trees.len()
        );
        let own = taskfolder::own_files(&folder, t);
        if !own.is_empty() {
            let own: Vec<String> = own.iter().map(|f| f.display().to_string()).collect();
            says.push(format!("Also to the Trash: {}.", look::names(&own, 3)));
            trash = true;
        }
        let mut why = Vec::new();
        teardown = script_of(&t.from, &mut why);
        says.extend(why.iter().map(|s| sentence(s)));
    }
    Ok(Deletion {
        title,
        info: format!("{}\n\n{}", folder.display(), says.join("\n")),
        ok: if trash { "Move to Trash" } else { "Delete" },
        doom: Doom {
            folder,
            trees,
            task,
            teardown,
        },
    })
}

/// One checkout of a deletion.
struct One {
    doomed: Doomed,
    says: Vec<String>,
    trash: bool,
}

/// `programs` are in the way.
fn one(top: &Path, programs: &[String]) -> Result<One, String> {
    let list = worktree::list(top)?;
    let root = list.first().map(|w| w.path.clone()).unwrap_or_default();
    let tree = list
        .into_iter()
        .find(|w| w.path == top)
        .ok_or("Git doesn't know this checkout")?;
    let held = look::read(&root, &tree)?;
    let facts = look::Facts {
        tree: &tree,
        held: &held,
        programs,
        // Asking GitHub takes a while: without it a branch stays rather.
        pull: None,
        // Its own menu was asked for.
        pinned: false,
        here: false,
        now: crate::pr::unix_now(),
    };
    if let Fate::Stays(why) = facts.fate() {
        return Err(why);
    }
    let mut says = facts.after();
    let teardown = script_of(&root, &mut says);
    let gone = tree.gone;
    let (trash, with_branch) = (facts.at_risk(), facts.branch_goes());
    Ok(One {
        doomed: Doomed {
            repo: root,
            tree,
            held,
            pull: None,
            with_branch,
            teardown: teardown.filter(|_| !gone),
        },
        says,
        trash,
    })
}

fn script_of(root: &Path, says: &mut Vec<String>) -> Option<Teardown> {
    teardown_of(root).unwrap_or_else(|e| {
        says.push(format!("no teardown script runs: {e}"));
        None
    })
}

/// Text with a capital and a full stop.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string());
    format!("{}{}.", first.unwrap_or_default(), chars.as_str())
}

/// Removes it once the programs of its closed terminals have ended.
pub fn delete(d: &Doom) -> Result<String, String> {
    delete_with(d, crate::os::trash)
}

fn delete_with(d: &Doom, trash: fn(&Path) -> Result<(), String>) -> Result<String, String> {
    let until = Instant::now() + Duration::from_secs(5);
    while !look::programs(&d.folder).is_empty() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
    }
    let (Some(task), false) = (&d.task, d.trees.is_empty()) else {
        let one = d.trees.first().ok_or("Nothing is in it")?;
        return look::remove(one, trash).map(|r| r.text());
    };
    let named = |t: &Doomed, e: String| {
        let name = t.tree.path.strip_prefix(&d.folder).unwrap_or(&t.tree.path);
        format!("{}: {e}", name.display())
    };
    // All of them are looked at before the first one goes.
    let mut now = Vec::new();
    for t in &d.trees {
        now.push(look::still(t).map_err(|e| named(t, e))?);
    }
    let own = !taskfolder::own_files(&d.folder, task).is_empty();
    let risk = own || now.iter().any(|(_, held)| held.at_risk());
    if risk {
        trash(&d.folder)?;
    }
    let mut says = vec![if risk { "in the Trash" } else { "removed" }.to_string()];
    for (t, (tree, held)) in d.trees.iter().zip(&now) {
        let r = look::take_out(t, tree, held, risk).map_err(|e| named(t, e))?;
        says.push(named(t, r.branch_text()));
    }
    taskfolder::tidy(&d.trees[0].tree.path);
    Ok(says.join("; "))
}

// ── The program ─────────────────────────────────────────────────────────

enum News {
    /// The look it answers.
    Repos(u64, Result<Vec<Repo>, String>),
    Held(Worktree, Result<Held, String>, Vec<String>),
    Pulls(PathBuf, Result<Vec<(PathBuf, Past)>, String>),
    /// Everything was looked through, by this look.
    Looked(u64),
    Size(PathBuf, Option<u64>),
    Removed(PathBuf, Result<Removed, String>),
    /// All removals are done.
    Cleaned,
    Done(Result<(), String>),
}

struct Program {
    place: Place,
    view: View,
    tx: Sender<News>,
    rx: Receiver<News>,
    /// Waits for the end of the look.
    going: Option<Go>,
    /// The look being waited for; older answers are dropped.
    wanted: u64,
    /// Threads at work.
    waiting: usize,
    looked: Instant,
    /// Checkouts whose size is known or being found out.
    measured: HashSet<PathBuf>,
    /// The ones to measure, one after the other.
    to_measure: VecDeque<PathBuf>,
    measuring: bool,
}

impl Program {
    fn new(place: Place) -> Program {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut view = View::new(dirs::home_dir().unwrap_or_default());
        view.all = place.all;
        view.has_one = place.one.is_some();
        Program {
            place,
            view,
            tx,
            rx,
            going: None,
            wanted: 0,
            waiting: 0,
            looked: Instant::now(),
            measured: HashSet::new(),
            to_measure: VecDeque::new(),
            measuring: false,
        }
    }

    /// Runs something slow beside the screen; it sends its own news, at
    /// least one of them.
    fn beside(&mut self, work: impl FnOnce(&Sender<News>) + Send + 'static) {
        self.waiting += 1;
        let tx = self.tx.clone();
        std::thread::spawn(move || work(&tx));
    }

    /// Shows every project's, with what the automatic cleanup means.
    fn go(&mut self, to: Go) {
        (self.place.all, self.view.all) = (true, true);
        self.view.log_open = to == Go::Removed;
        self.going = Some(to);
    }

    /// What was removed by itself, and the ones it asked about.
    fn read_log(&mut self, looked: bool) {
        let book = match clean::Book::load(&crate::session::state_dir()) {
            Ok(b) => b,
            Err(e) => return self.view.say(e, true),
        };
        if looked && self.going.take() == Some(Go::Picked) {
            self.view.pick_these(&book.picked);
        }
        self.view.log = book.log;
    }

    fn look(&mut self) {
        self.read_log(false);
        self.wanted += 1;
        self.looked = Instant::now();
        let (n, place) = (self.wanted, self.place.clone());
        self.beside(move |tx| {
            let repos = place.repos();
            let _ = tx.send(News::Repos(n, repos.clone()));
            let repos = repos.unwrap_or_default();
            std::thread::scope(|s| {
                s.spawn(|| {
                    for r in repos.iter().filter(|r| !r.trees.is_empty()) {
                        let found = pulls(&*hub::of(&r.root), r);
                        let _ = tx.send(News::Pulls(r.root.clone(), found));
                    }
                });
                let tx = tx.clone();
                look_into(&repos, move |t, held, runs| {
                    let _ = tx.send(News::Held(t.clone(), held, runs));
                });
            });
            let _ = tx.send(News::Looked(n));
        });
    }

    fn measure(&mut self) {
        if self.measuring {
            return;
        }
        let Some(path) = self.to_measure.pop_front() else {
            return;
        };
        self.measuring = true;
        self.beside(move |tx| {
            let bytes = size(&path);
            let _ = tx.send(News::Size(path, bytes));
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
            self.measure();
            let (w, h) = screen.size();
            self.view.now = crate::pr::unix_now();
            let (rows, caret) = self.view.draw(w, h);
            if !screen.show(rows, caret) {
                return 1;
            }
            let mut timeout = Duration::from_secs(60);
            if self.waiting > 0 {
                timeout = Duration::from_millis(50);
            }
            if let Some(w) = self.view.wake() {
                timeout = timeout.min(w);
            }
            if let Some(code) = self.read(screen, timeout.max(Duration::from_millis(10))) {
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
                // Back from a terminal or an agent: things moved.
                Event::Focus(true) if self.looked.elapsed() > Duration::from_secs(5) => {
                    self.look();
                }
                Event::Osc(s) => {
                    if let Some(to) = tool::place(&s).and_then(Go::of) {
                        self.go(to);
                        self.look();
                    }
                }
                Event::Focus(_) | Event::Paste(_) => {}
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
                News::Repos(n, found) if n == self.wanted => {
                    for t in found.iter().flatten().flat_map(|r| &r.trees) {
                        let path = &t.tree.path;
                        if !t.tree.gone && self.measured.insert(path.clone()) {
                            self.to_measure.push_back(path.clone());
                        }
                    }
                    self.view.set(found);
                }
                News::Repos(..) => {}
                News::Held(t, held, runs) => self.view.set_held(&t, held, runs),
                News::Pulls(root, found) => self.view.set_pulls(&root, found),
                News::Looked(n) => {
                    self.waiting -= 1;
                    self.read_log(n == self.wanted);
                }
                News::Size(path, bytes) => {
                    self.waiting -= 1;
                    self.measuring = false;
                    if let Some(n) = bytes {
                        self.view.set_size(&path, n);
                    }
                }
                News::Removed(path, r) => {
                    if r.is_ok() {
                        // Its spaces close; without a window there are none.
                        let _ = window::act(format!("folder_gone:{}", path.display()));
                    }
                    self.view.removed(&path, r);
                }
                News::Cleaned => {
                    self.waiting -= 1;
                    self.view.busy = None;
                    self.look();
                }
                News::Done(r) => {
                    self.waiting -= 1;
                    match r {
                        Ok(()) => self.look(),
                        Err(e) => self.view.say(e, true),
                    }
                }
            }
        }
    }

    /// Does what the view asked for; true = the end.
    fn work(&mut self) -> bool {
        for c in std::mem::take(&mut self.view.cmds) {
            let asked = match c {
                Cmd::Quit => return true,
                Cmd::Reload => {
                    self.measured.clear();
                    self.look();
                    Ok(())
                }
                Cmd::All(all) => {
                    self.place.all = all;
                    self.view.all = all;
                    self.look();
                    Ok(())
                }
                Cmd::Copy(text) => {
                    copy(&text);
                    Ok(())
                }
                Cmd::New => window::act("new_worktree".into()),
                Cmd::Rules => window::act("settings:worktrees".into()),
                Cmd::Open(path) => window::act(format!("open_folder:{}", path.display())),
                Cmd::Review(path) => window::ring(&["review"])
                    .and_then(|argv| window::show_in_tab(argv, "Review", &path)),
                Cmd::Keep(root, path, keep) => {
                    self.beside(move |tx| {
                        let r = worktree::lock(&root, &path, keep.then_some(look::KEPT));
                        let _ = tx.send(News::Done(r));
                    });
                    Ok(())
                }
                Cmd::Remove(list) => {
                    self.remove(list);
                    Ok(())
                }
            };
            if let Err(e) = asked {
                self.view.say(e, true);
            }
        }
        false
    }

    fn remove(&mut self, list: Vec<Doomed>) {
        self.view.busy = Some(match list.as_slice() {
            [one] => format!("Removing {}…", one.tree.path.display()),
            l => format!("Removing {} worktrees…", l.len()),
        });
        self.beside(move |tx| {
            for d in list {
                let path = d.tree.path.clone();
                // It may have been pinned since the look.
                let saved = crate::projects::load(&crate::projects::path());
                let r = match clean::is_pinned(&path, &clean::pins(&saved)) {
                    true => Err("It stays: its space is pinned".into()),
                    false => look::finish(d, crate::os::trash),
                };
                let _ = tx.send(News::Removed(path, r));
            }
            let _ = tx.send(News::Cleaned);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::look::tests::{run as git, tree, with_tree};
    use super::*;

    fn args(a: &[&str]) -> Result<(bool, bool, bool), String> {
        let a: Vec<String> = a.iter().map(|s| s.to_string()).collect();
        parse(&a).map(|a| (a.list, a.json, a.all))
    }

    #[test]
    fn arguments() {
        assert_eq!(args(&[]), Ok((false, false, false)));
        assert_eq!(args(&["--all"]), Ok((false, false, true)));
        assert_eq!(args(&["list", "--json", "--all"]), Ok((true, true, true)));
        assert!(args(&["--json"]).is_err());
        assert!(args(&["remove"]).is_err());
        let go = |a: &str| parse(&[a.to_string()]).unwrap().go;
        assert_eq!(go("--picked"), Some(Go::Picked));
        assert_eq!(go("--removed"), Some(Go::Removed));
        assert!(args(&["list", "--picked"]).is_err());
    }

    #[test]
    fn the_window_says_what_goes_with_a_checkout() {
        let (t, w) = with_tree("trees-ask");
        let none = deletion(&t.0, &[]).unwrap_err();
        assert_eq!(none, "the main checkout");
        let d = deletion(&w.path.join("."), &[]).unwrap();
        assert_eq!(d.title, "Delete the worktree of trees-ask?");
        assert_eq!(d.ok, "Delete");
        let path = w.path.display();
        let says = "Its branch goes too: main has every commit of it.";
        assert_eq!(d.info, format!("{path}\n\n{says}"));
        std::fs::write(w.path.join(".env"), "x").unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(&w.path)
            .spawn()
            .unwrap();
        // In one of its terminals it ends too, elsewhere it is in the way.
        let mine = deletion(&w.path, &[(w.path.clone(), child.id() as i32)]);
        let other = deletion(&w.path, &[(t.0.clone(), child.id() as i32)]);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(other.unwrap_err(), "sleep runs in it");
        let mine = mine.unwrap();
        assert_eq!(mine.ok, "Move to Trash");
        let says = "Sleep ends.\nIts folder goes to the Trash with .env.\nIts branch";
        assert!(mine.info.contains(says), "{}", mine.info);
    }

    #[test]
    fn a_task_goes_with_all_of_its_worktrees() {
        use crate::taskfolder::tests::{acme, git, new, put};
        // The Trash of a test: beside the folder.
        fn trash(p: &Path) -> Result<(), String> {
            std::fs::rename(p, p.with_extension("trash")).map_err(|e| e.to_string())
        }
        let (t, a) = acme("delete");
        let root = t.0.join("trees");
        let two = ["api", "packages/web"].map(PathBuf::from);
        put(
            &a,
            "ringmaster.toml",
            "[workspace]\nteardown = \"touch $RING_ROOT_PATH/down\"\n",
        );
        let make = || crate::taskfolder::make(&new(&a, &root, &two)).unwrap();
        let p = make();
        let web = p.join("packages/web");
        git(&web, &["commit", "-q", "--allow-empty", "-m", "work"]);

        // One of them alone, from inside of it.
        let one = deletion(&p.join("api/src"), &[]).unwrap();
        assert_eq!((one.doom.folder, one.doom.trees.len()), (p.join("api"), 1));

        let d = deletion(&p, &[]).unwrap();
        assert_eq!(d.title, "Delete the folder of feat/x with its 2 worktrees?");
        let says = "api: Its branch goes too: main has every commit of it.\npackages/web: The branch stays with its 1 commit.";
        assert_eq!(d.info, format!("{}\n\n{says}", p.display()));
        assert_eq!((d.ok, d.doom.scripts().len()), ("Delete", 1));
        let mut doom = d.doom;
        doom.tear_down(None).unwrap();
        assert!(a.join("down").is_file() && doom.scripts().is_empty());
        let text = delete_with(&doom, trash).unwrap();
        assert!(
            text.starts_with("removed; api: its branch too: git branch feat/x "),
            "{text}"
        );
        assert!(text.ends_with("; packages/web: its branch stays"), "{text}");
        assert!(!p.exists() && a.join("AGENTS.md").is_file());
        assert_eq!(worktree::list(&a.join("packages/web")).unwrap().len(), 1);

        // What is only there goes to the Trash, all in one piece.
        let p = make();
        put(&p, "notes.md", "mine");
        let d = deletion(&p, &[]).unwrap();
        assert!(
            d.info.contains("Also to the Trash: notes.md."),
            "{}",
            d.info
        );
        assert_eq!(d.ok, "Move to Trash");
        // Something new in one of them: none goes.
        put(&p, "packages/web/new.rs", "");
        assert!(
            delete_with(&d.doom, trash)
                .unwrap_err()
                .starts_with("packages/web: It changed")
        );
        assert!(p.join("api/src/main.rs").is_file());
        let d = deletion(&p, &[]).unwrap();
        assert!(
            delete_with(&d.doom, trash)
                .unwrap()
                .starts_with("in the Trash; ")
        );
        let kept = p.with_extension("trash");
        assert!(!p.exists() && kept.join("notes.md").is_file());
        assert!(kept.join("packages/web/new.rs").is_file());
        assert_eq!(worktree::list(&a.join("api")).unwrap().len(), 1);
    }

    #[test]
    fn lists_a_repository_from_any_of_its_checkouts() {
        let (t, w) = with_tree("trees-list");
        let two = tree(&t, "two");
        std::fs::write(two.path.join(".env"), "x").unwrap();
        git(&w.path, &["commit", "-q", "--allow-empty", "-m", "work"]);
        let place = Place::new(w.path.clone(), false);
        assert_eq!(place.one.as_ref(), Some(&t.0));
        let mut repos = place.repos().unwrap();
        assert_eq!(repos.len(), 1);
        let here: Vec<(String, bool)> = repos[0].trees.iter().map(|t| (t.name(), t.here)).collect();
        let expected = [("trees-list".into(), true), ("two".into(), false)];
        assert_eq!(here, expected);
        // No remote: GitHub isn't asked.
        let none = crate::pr::gh::Gh::new(Path::new("/nowhere"));
        assert_eq!(pulls(&none, &repos[0]), Ok(Vec::new()));
        let found = Mutex::new(Vec::new());
        look_into(&repos, |t, held, runs| {
            found.lock().unwrap().push((t.clone(), held, runs));
        });
        for (w, held, runs) in found.into_inner().unwrap() {
            let t = repos[0].trees.iter_mut().find(|t| t.tree == w).unwrap();
            (t.held, t.programs) = (Some(held), runs);
        }
        let now = crate::pr::unix_now();
        let text = in_lines(&repos, now);
        let two = repos[0].trees.iter().find(|t| t.name() == "two").unwrap();
        assert!(
            text.contains("  stays: trees-list (you are in it)\n"),
            "{text}"
        );
        assert!(
            text.contains("  look first: two (.env only here)\n"),
            "{text}"
        );
        let v = as_json(&t.0, two, now);
        assert_eq!(v["fate"], "look_first");
        assert_eq!(v["only_here"], serde_json::json!([".env"]));
        assert_eq!((&v["commits"], &v["base"]), (&0.into(), &"main".into()));
        assert!(size(&two.tree.path).unwrap() > 0);
    }
}
