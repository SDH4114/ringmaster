//! `ring top`: what the terminals and agents take of the computer, and
//! the ports their programs listen on.
//!
//! look.rs puts programs where they belong; view.rs is the screen (no
//! I/O); crate::procs asks the system.

pub mod look;
pub mod view;

use crate::daemon::proto::{Info, Op};
use crate::editor::keys::Event;
use crate::procs::{self, Kin, Meter, Port, Proc, Roots};
use crate::tui::{LIST_KEYS, Screen, copy, window};
use look::{Ask, Id, Item, Picture, Stranger, World};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};
use view::{Cmd, Page, Victim, View};

pub const HELP: &str = "ring top: what terminals and agents use, and their ports

Usage: ring top [--ports]        CPU and memory of every terminal with its
                                 programs, by space; --ports: who listens
                                 on which port, to open or stop it
       ring top list [--json]    the same once, for scripts and agents

CPU is in percent of one core. Servers left over from a closed terminal are
listed with the space whose folder they work in. Stopping something asks first.
";

struct Args {
    list: bool,
    json: bool,
    ports: bool,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut out = Args {
        list: false,
        json: false,
        ports: false,
    };
    for (i, a) in args.iter().enumerate() {
        match a.as_str() {
            "list" if i == 0 => out.list = true,
            "--json" if out.list => out.json = true,
            "--ports" if !out.list => out.ports = true,
            _ => return Err(format!("{a}: unknown (ring top --help)")),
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
        if a.list {
            return Ok(list(a.json));
        }
        let mut screen = Screen::open("Resources", LIST_KEYS)?;
        let page = if a.ports {
            Page::Ports
        } else {
            Page::Terminals
        };
        Ok(Program::new(page).run(&mut screen))
    };
    go().unwrap_or_else(|e: String| {
        eprintln!("ring top: {e}");
        1
    })
}

/// Looks at the computer again and again.
#[derive(Default)]
struct Watch {
    meter: Meter,
    /// What programs were started with: asked once.
    lines: HashMap<(libc::pid_t, u64, String), String>,
}

impl Watch {
    fn look(&mut self) -> Picture {
        let world = world();
        let all = self.meter.read();
        let pids: Vec<libc::pid_t> = all.iter().map(|(p, _)| p.pid).collect();
        let ports = procs::listening(&pids);
        let lines = std::cell::RefCell::new((HashMap::new(), &mut self.lines));
        let line = |p: &Proc| {
            let key = (p.pid, p.started, p.name.clone());
            let mut l = lines.borrow_mut();
            let (new, old) = &mut *l;
            let text = old.remove(&key).or_else(|| new.get(&key).cloned());
            let text = text.unwrap_or_else(|| procs::args(p.pid).get(1..).unwrap_or(&[]).join(" "));
            new.insert(key, text.clone());
            text
        };
        let ask = Ask {
            folder: &crate::engine::pty::cwd_of,
            line: &line,
        };
        let p = look::gather(&world, &all, &ports, &ask);
        let (new, _) = lines.into_inner();
        self.lines = new;
        p
    }
}

/// What the core and the window say; empty when Ringmaster isn't running.
fn world() -> World {
    let Ok(core) = crate::tui::agents::core() else {
        return World::default();
    };
    let hello = core.call(Op::Hello).unwrap_or_default();
    let infos = core.call(Op::Ls { all: false }).ok();
    let infos: Vec<Info> = infos
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    // No window answers when none is open.
    let window = core.call(Op::Window).ok();
    World::of(&hello, window.as_ref(), &infos)
}

/// Bytes of memory the computer has.
fn memory() -> u64 {
    // SAFETY: reads two constants of the system.
    let (pages, size) = unsafe {
        (
            libc::sysconf(libc::_SC_PHYS_PAGES),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    pages.max(0) as u64 * size.max(0) as u64
}

// ── For the window ──────────────────────────────────────────────────────

/// Whose a program is, among terminals told by their first programs.
fn roots<T>(terminals: &[(T, libc::pid_t)], kin: &Kin) -> Roots {
    let mut roots = Roots::default();
    for (i, (_, pid)) in terminals.iter().enumerate() {
        roots.add(*pid, i, true, kin);
    }
    roots
}

/// The ports people chose that the programs of these terminals listen on.
/// What an agent opens for itself is not for people.
pub fn ports_of<T: Copy>(terminals: &[(T, libc::pid_t)]) -> Vec<(T, Port)> {
    let kin = procs::kin();
    let roots = roots(terminals, &kin);
    let ours = |p: &libc::pid_t| roots.of(*p, &kin).is_some();
    let pids: Vec<libc::pid_t> = kin.keys().copied().filter(ours).collect();
    let mut found = procs::servers(procs::listening(&pids), &kin);
    let agent = |pid| crate::agents::is_agent(&crate::engine::pty::name_of(pid));
    found.retain(|p| p.chosen() && !agent(p.pid));
    found.sort();
    let whose = |p: Port| Some((terminals[roots.of(p.pid, &kin)?].0, p));
    found.into_iter().filter_map(whose).collect()
}

/// What everything in these terminals takes, in a few words.
pub fn total<T>(meter: &mut Meter, terminals: &[(T, libc::pid_t)]) -> String {
    let all = meter.read();
    let one = |(p, _): &(Proc, _)| (p.pid, (p.parent, p.tty));
    let kin: Kin = all.iter().map(one).collect();
    let roots = roots(terminals, &kin);
    let ours = all.iter().filter(|(p, _)| roots.of(p.pid, &kin).is_some());
    let (mut cpu, mut memory) = (None, 0);
    for (p, c) in ours {
        memory += p.memory;
        if let Some(c) = c {
            *cpu.get_or_insert(0.0) += c;
        }
    }
    match cpu {
        Some(_) => format!("CPU {}  {}", view::percent(cpu), view::size_text(memory)),
        None => view::size_text(memory),
    }
}

/// Port numbers in a row that has little room.
pub fn numbers(ports: impl Iterator<Item = u16>) -> String {
    const MOST: usize = 3;
    let mut ports: Vec<u16> = ports.collect();
    ports.sort_unstable();
    ports.dedup();
    let more = ports.len().saturating_sub(MOST);
    let mut out: Vec<String> = ports.iter().take(MOST).map(|p| format!(":{p}")).collect();
    if more > 0 {
        out.push(format!("+{more}"));
    }
    out.join(" ")
}

// ── For scripts ─────────────────────────────────────────────────────────

fn list(json: bool) -> i32 {
    let mut watch = Watch::default();
    watch.look();
    // What a program takes shows between two looks.
    std::thread::sleep(Duration::from_millis(500));
    let p = watch.look();
    if json {
        println!("{}", crate::daemon::pretty(&as_json(&p)));
    } else {
        print!("{}", in_lines(&p));
    }
    0
}

fn as_json(p: &Picture) -> serde_json::Value {
    use serde_json::json;
    let cpu = |c: Option<f32>| c.map(|c| (f64::from(c) * 10.0).round() / 10.0);
    let port = |p: &Port| json!({"port": p.number, "pid": p.pid, "from_network": p.open});
    let terminal = |i: &Item| match &i.id {
        Id::Terminal(t) => Some(t.clone()),
        Id::Program(..) => None,
    };
    let item = |i: &Item| {
        json!({
            "terminal": terminal(i),
            "program": i.program,
            "title": i.title,
            "state": i.state,
            "cpu": cpu(i.cpu()),
            "memory": i.memory(),
            "ports": i.ports.iter().map(port).collect::<Vec<_>>(),
            // Without what they were started with: it may hold secrets.
            "programs": i.programs.iter().map(|r| json!({
                "pid": r.pid, "name": r.name, "cpu": cpu(r.cpu), "memory": r.memory,
            })).collect::<Vec<_>>(),
        })
    };
    let groups = p.groups.iter().map(|g| {
        json!({
            "name": g.name,
            "part": match g.part {
                look::Part::Space => "space",
                look::Part::Background => "background",
                look::Part::Ringmaster => "ringmaster",
            },
            "folder": g.dir,
            "cpu": cpu(g.cpu()),
            "memory": g.memory(),
            "items": g.items.iter().map(item).collect::<Vec<_>>(),
        })
    });
    let other = |s: &Stranger| {
        let mut v = port(&s.port);
        v["program"] = s.name.clone().into();
        v["folder"] = json!(s.folder);
        v
    };
    json!({
        "groups": groups.collect::<Vec<_>>(),
        "other_ports": p.others.iter().map(other).collect::<Vec<_>>(),
    })
}

fn in_lines(p: &Picture) -> String {
    use view::{percent, size_text};
    let mut out = String::new();
    let row = |name: &str, cpu, memory| {
        let numbers = format!("{:>7} {:>8}", percent(cpu), size_text(memory));
        format!("{numbers}  {name}\n")
    };
    for g in &p.groups {
        out.push_str(&row(&g.name, g.cpu(), g.memory()));
        for i in &g.items {
            let mut name = match &i.id {
                Id::Terminal(t) => format!("  {t} {}", i.program),
                Id::Program(pid, _) => format!("  {} ({pid})", i.program),
            };
            if !i.title.is_empty() && i.title != i.program {
                name.push_str(&format!(" · {}", i.title));
            }
            for p in i.ports.iter().filter(|p| p.chosen()) {
                name.push_str(&format!(" :{}", p.number));
            }
            out.push_str(&row(&name, i.cpu(), i.memory()));
        }
    }
    for s in &p.others {
        out.push_str(&format!(":{} {} ({})\n", s.port.number, s.name, s.port.pid));
    }
    out
}

// ── The program ─────────────────────────────────────────────────────────

/// Between two looks: long enough for steady numbers.
const EVERY: Duration = Duration::from_secs(2);
/// While the person is in another pane or tab.
const AWAY: Duration = Duration::from_secs(5);

enum News {
    /// How things are; when the next look is due.
    Seen(Box<Picture>, Duration),
    Done(Result<(), String>),
}

struct Program {
    view: View,
    tx: Sender<News>,
    rx: Receiver<News>,
    /// Asks the thread that looks for another look now.
    now: Sender<()>,
    /// Whether the person is in this pane.
    here: Arc<AtomicBool>,
    /// When the next look should be done.
    due: Instant,
    /// Threads at work.
    waiting: usize,
}

impl Program {
    fn new(page: Page) -> Program {
        let (tx, rx) = std::sync::mpsc::channel();
        let (now, wanted) = std::sync::mpsc::channel::<()>();
        let mut view = View::new(dirs::home_dir().unwrap_or_default(), page);
        view.me = std::env::var("RING_TERMINAL_ID").ok();
        view.room = memory();
        let news = tx.clone();
        let here = Arc::new(AtomicBool::new(true));
        let watched = here.clone();
        std::thread::spawn(move || {
            let mut watch = Watch::default();
            // What programs take shows between two looks.
            let mut wait = Duration::from_millis(400);
            loop {
                let seen = Box::new(watch.look());
                if news.send(News::Seen(seen, wait)).is_err() {
                    return;
                }
                if let Err(std::sync::mpsc::RecvTimeoutError::Disconnected) =
                    wanted.recv_timeout(wait)
                {
                    return;
                }
                wait = match watched.load(Ordering::Relaxed) {
                    true => EVERY,
                    false => AWAY,
                };
            }
        });
        Program {
            view,
            tx,
            rx,
            now,
            here,
            due: Instant::now(),
            waiting: 0,
        }
    }

    fn beside(&mut self, work: impl FnOnce() -> Result<(), String> + Send + 'static) {
        self.waiting += 1;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(News::Done(work()));
        });
    }

    fn run(&mut self, screen: &mut Screen) -> i32 {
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
            let mut timeout = self.due.saturating_duration_since(Instant::now());
            if self.waiting > 0 {
                timeout = Duration::ZERO;
            }
            if let Some(w) = self.view.wake() {
                timeout = timeout.min(w);
            }
            if let Some(code) = self.read(screen, timeout.max(Duration::from_millis(40))) {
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
                Event::Focus(here) => {
                    self.here.store(here, Ordering::Relaxed);
                    if here {
                        let _ = self.now.send(());
                    }
                }
                Event::Paste(_) | Event::Osc(_) => {}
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
                News::Seen(p, next) => {
                    self.view.set(*p);
                    self.due = Instant::now() + next;
                }
                News::Done(r) => {
                    self.waiting -= 1;
                    if let Err(e) = r {
                        self.view.say(e, true);
                    }
                    self.due = Instant::now();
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
                Cmd::Go(t) => self.beside(move || window::act(format!("goto_terminal:{t}"))),
                Cmd::Browse(port, t) => self.beside(move || browse(&port, t)),
                Cmd::Stop(v) => self.beside(move || stop(v)),
            }
        }
        false
    }
}

/// Opens a port in the browser, at the address its terminal printed.
fn browse(port: &Port, terminal: Option<String>) -> Result<(), String> {
    let read = |t| {
        let core = crate::tui::agents::core().ok()?;
        let v = core
            .call(Op::Read {
                t,
                lines: Some(1000),
            })
            .ok()?;
        Some(v["text"].as_str()?.to_string())
    };
    let printed = terminal.and_then(read).unwrap_or_default();
    let out = crate::os::open_command()
        .arg(procs::address(port.number, &printed))
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    match out.status.success() {
        true => Ok(()),
        false => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
    }
}

fn stop(v: Victim) -> Result<(), String> {
    match v {
        Victim::Program(pid, started, force) => {
            procs::stop(pid, started, force)?;
            // Time to end, so the next look shows it.
            let until = Instant::now() + Duration::from_secs(1);
            let runs = || procs::read(pid).is_some_and(|p| p.started == started);
            while runs() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(())
        }
        Victim::Terminal(t) => crate::tui::agents::core()?
            .call(Op::Kill {
                t,
                from: std::env::var("RING_TERMINAL_ID").ok(),
                note: None,
            })
            .map(drop)
            .map_err(|e| e.message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Result<(bool, bool, bool), String> {
        let a: Vec<String> = a.iter().map(|s| s.to_string()).collect();
        parse(&a).map(|a| (a.list, a.json, a.ports))
    }

    #[test]
    fn arguments() {
        assert_eq!(args(&[]), Ok((false, false, false)));
        assert_eq!(args(&["--ports"]), Ok((false, false, true)));
        assert_eq!(args(&["list", "--json"]), Ok((true, true, false)));
        assert!(args(&["--json"]).is_err());
        assert!(args(&["list", "--ports"]).is_err());
    }

    #[test]
    fn tells_scripts() {
        let p = look::tests::picture();
        let v = as_json(&p);
        let shell = &v["groups"][0]["items"][1];
        assert_eq!(shell["terminal"], "t2");
        assert_eq!(shell["cpu"], 7.5);
        assert_eq!(shell["ports"][0]["port"], 5173);
        assert_eq!(shell["programs"][0]["name"], "tail");
        assert_eq!(v["groups"][0]["part"], "space");
        assert_eq!(v["other_ports"][0]["program"], "postgres");
        // Command lines may hold secrets.
        assert!(!v.to_string().contains("-x 1"));
        let text = in_lines(&p);
        assert!(
            text.contains("  7.5 %     1 MB    t2 zsh · ~/ring :5173\n"),
            "{text}"
        );
        assert!(text.contains("  ruby (500) :3000\n"), "{text}");
        assert!(text.ends_with(":5432 postgres (700)\n"), "{text}");
    }

    #[test]
    fn finds_a_terminals_servers() {
        // SAFETY: a number.
        let shell = unsafe { libc::getppid() };
        let listen = |n| std::net::TcpListener::bind(("127.0.0.1", n)).ok();
        let server = (21_000..22_000).find_map(listen).unwrap();
        let number = server.local_addr().unwrap().port();
        let found = ports_of(&[("other", 1 << 30), ("shell", shell)]);
        assert!(
            found
                .iter()
                .any(|(t, p)| (*t, p.number) == ("shell", number))
        );
        // One the system picked is nobody's to open.
        let inner = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let inner = inner.local_addr().unwrap().port();
        let found = ports_of(&[("shell", shell)]);
        assert!(!found.iter().any(|(_, p)| p.number == inner));
        assert!(ports_of(&[("other", 1 << 30)]).is_empty());
        let mut meter = Meter::default();
        let first = total(&mut meter, &[("shell", shell)]);
        assert!(!first.contains('%') && !first.starts_with("0 "), "{first}");
        let next = total(&mut meter, &[("shell", shell)]);
        assert!(next.starts_with("CPU ") && next.contains("%  "), "{next}");
    }

    #[test]
    fn names_a_few_ports() {
        assert_eq!(numbers([].into_iter()), "");
        assert_eq!(numbers([5173, 3000, 5173].into_iter()), ":3000 :5173");
        assert_eq!(numbers([5, 4, 3, 2, 1].into_iter()), ":1 :2 :3 +2");
    }

    #[test]
    fn looks_at_this_computer() {
        // A core of its own would answer; without one there are no
        // terminals, and this program is nobody's.
        let mut w = Watch::default();
        let me = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let number = me.local_addr().unwrap().port();
        let all = w.meter.read();
        let mine = std::process::id() as libc::pid_t;
        assert!(all.iter().any(|(p, _)| p.pid == mine));
        let ports = procs::listening(&[mine]);
        let ask = Ask {
            folder: &crate::engine::pty::cwd_of,
            line: &|p| procs::args(p.pid).join(" "),
        };
        let p = look::gather(&World::default(), &all, &ports, &ask);
        assert!(p.groups.is_empty());
        let me = p.others.iter().find(|s| s.port.number == number).unwrap();
        assert_eq!(me.port.pid, mine);
        assert!(memory() > 1 << 30);
    }
}
