//! What the terminals and agents use: programs put together by the
//! terminal they run in, terminals by their space. No I/O.

use crate::daemon::proto::Info;
use crate::procs::{self, Kin, Port, Proc, Roots};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

type Pid = libc::pid_t;

/// A terminal as the core knows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Terminal {
    pub id: String,
    pub pid: Pid,
    /// Its agent, or the program in front.
    pub program: String,
    pub title: String,
    /// Its agent's: `working`, `blocked`...
    pub state: String,
}

impl Terminal {
    fn of(i: &Info) -> Terminal {
        let status = i.status.as_ref();
        let program = status
            .map(|s| s.app.as_str())
            .filter(|a| !a.is_empty())
            .or(i.foreground.as_deref())
            .or(i.command.split_whitespace().next())
            .unwrap_or_default();
        let program = program.rsplit('/').next().unwrap_or(program);
        let name = i.name.clone().unwrap_or_default();
        Terminal {
            id: i.id.clone(),
            pid: i.pid,
            // A login shell's name starts with a dash.
            program: program.trim_start_matches('-').to_string(),
            title: if i.title.is_empty() {
                name
            } else {
                i.title.clone()
            },
            state: status.map(|s| s.state.clone()).unwrap_or_default(),
        }
    }
}

/// What runs where, before anything is measured.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct World {
    /// Name, folder and terminals of each space, as in the window.
    pub spaces: Vec<(String, Option<PathBuf>, Vec<Terminal>)>,
    /// Terminals no window shows.
    pub background: Vec<Terminal>,
    pub window: Option<Pid>,
    pub core: Option<Pid>,
}

impl World {
    /// From the core's answers: `hello`, `window` (None: none is open) and
    /// its terminals.
    pub fn of(hello: &Value, window: Option<&Value>, infos: &[Info]) -> World {
        let pid = |v: &Value| v["pid"].as_i64().map(|p| p as Pid);
        let mut left: Vec<&Info> = infos.iter().filter(|i| i.state == "live").collect();
        let mut spaces = Vec::new();
        let list = |v: &Value, key: &str| v[key].as_array().cloned().unwrap_or_default();
        let windows = window.map(|w| list(w, "windows")).unwrap_or_default();
        for s in windows.iter().flat_map(|w| list(w, "spaces")) {
            let mut terminals = Vec::new();
            for p in list(&s, "tabs").iter().flat_map(|t| list(t, "panes")) {
                let id = p["terminal"].as_str();
                if let Some(i) = left.iter().position(|i| Some(i.id.as_str()) == id) {
                    let mut t = Terminal::of(left.remove(i));
                    // As it is called in the window.
                    if let Some(title) = p["title"].as_str().filter(|t| !t.is_empty()) {
                        t.title = title.to_string();
                    }
                    terminals.push(t);
                }
            }
            let name = s["name"].as_str().unwrap_or_default().to_string();
            // A machine's folder isn't one of this computer.
            let dir = s["dir"].as_str().filter(|_| s["machine"].is_null());
            spaces.push((name, dir.map(PathBuf::from), terminals));
        }
        World {
            spaces,
            background: left.into_iter().map(Terminal::of).collect(),
            window: window.and_then(pid),
            core: pid(hello),
        }
    }
}

/// What names a row while the numbers change around it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Id {
    Terminal(String),
    /// A program's number and when it started.
    Program(Pid, u64),
}

/// A program and what it takes now.
#[derive(Clone, Debug, PartialEq)]
pub struct Running {
    pub pid: Pid,
    pub started: u64,
    pub name: String,
    /// What it was started with.
    pub line: String,
    /// Percent of one core; None: not measured yet.
    pub cpu: Option<f32>,
    pub memory: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Terminal,
    /// A program that works in a space's folder outside of any terminal:
    /// the one it was started in is closed.
    Loose,
    /// The window or the core.
    Ringmaster,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: Id,
    pub kind: Kind,
    pub program: String,
    pub title: String,
    pub state: String,
    pub ports: Vec<Port>,
    /// Its programs, what takes most memory first.
    pub programs: Vec<Running>,
}

/// The sum; None as long as one isn't measured.
fn cpu<'a>(l: impl Iterator<Item = &'a Running>) -> Option<f32> {
    l.map(|r| r.cpu).sum()
}

impl Item {
    pub fn cpu(&self) -> Option<f32> {
        cpu(self.programs.iter())
    }

    pub fn memory(&self) -> u64 {
        self.programs.iter().map(|r| r.memory).sum()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Space,
    Background,
    Ringmaster,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub part: Part,
    pub name: String,
    pub dir: Option<PathBuf>,
    pub items: Vec<Item>,
}

impl Group {
    pub fn cpu(&self) -> Option<f32> {
        cpu(self.items.iter().flat_map(|i| &i.programs))
    }

    pub fn memory(&self) -> u64 {
        self.items.iter().map(Item::memory).sum()
    }
}

/// A port of a program that was started elsewhere.
#[derive(Clone, Debug, PartialEq)]
pub struct Stranger {
    pub port: Port,
    pub started: u64,
    pub name: String,
    pub line: String,
    pub folder: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picture {
    /// Spaces, the background, Ringmaster itself; none is empty.
    pub groups: Vec<Group>,
    pub others: Vec<Stranger>,
}

/// What can be asked about a single program.
pub struct Ask<'a> {
    pub folder: &'a dyn Fn(Pid) -> Option<PathBuf>,
    pub line: &'a dyn Fn(&Proc) -> String,
}

/// Puts all programs of the computer (with their share of the processor)
/// where they belong.
pub fn gather(world: &World, all: &[(Proc, Option<f32>)], ports: &[Port], ask: &Ask) -> Picture {
    let by_pid: HashMap<Pid, &Proc> = all.iter().map(|(p, _)| (p.pid, p)).collect();
    let kin: Kin = all
        .iter()
        .map(|(p, _)| (p.pid, (p.parent, p.tty)))
        .collect();
    // The items, each with its group, and the program each starts with.
    let mut items: Vec<(usize, Item)> = Vec::new();
    let mut roots = Roots::default();
    let mut groups: Vec<Group> = Vec::new();
    let mut group = |part, name: &str, dir: Option<PathBuf>| {
        groups.push(Group {
            part,
            name: name.to_string(),
            dir,
            items: Vec::new(),
        });
        groups.len() - 1
    };
    let mut add = |at: usize, pid: Pid, item: Item| {
        let terminal = item.kind == Kind::Terminal;
        roots.add(pid, items.len(), terminal, &kin);
        items.push((at, item));
    };
    let terminal = |t: &Terminal| Item {
        id: Id::Terminal(t.id.clone()),
        kind: Kind::Terminal,
        program: t.program.clone(),
        title: t.title.clone(),
        state: t.state.clone(),
        ports: Vec::new(),
        programs: Vec::new(),
    };
    let mut folders: Vec<(usize, PathBuf)> = Vec::new();
    for (name, dir, terminals) in &world.spaces {
        let at = group(Part::Space, name, dir.clone());
        folders.extend(dir.iter().map(|d| (at, d.clone())));
        for t in terminals {
            add(at, t.pid, terminal(t));
        }
    }
    let at = group(Part::Background, "Background", None);
    for t in &world.background {
        add(at, t.pid, terminal(t));
    }
    let at = group(Part::Ringmaster, "Ringmaster", None);
    let own = |p: &Proc, program: &str, kind| Item {
        id: Id::Program(p.pid, p.started),
        kind,
        program: program.to_string(),
        title: String::new(),
        state: String::new(),
        ports: Vec::new(),
        programs: Vec::new(),
    };
    for (pid, name) in [(world.window, "window"), (world.core, "core")] {
        if let Some(p) = pid.and_then(|p| by_pid.get(&p)) {
            add(at, p.pid, own(p, name, Kind::Ringmaster));
        }
    }
    // What nobody holds any more, in a space's folder.
    let system = |pid: Pid| pid <= 1 || by_pid.get(&pid).is_some_and(|p| p.name == "systemd");
    let mut loose = Vec::new();
    for (p, _) in all.iter().filter(|(p, _)| system(p.parent)) {
        // Another core of Ringmaster's holds somebody's terminals.
        if p.name == "ring" || roots.of(p.pid, &kin).is_some() {
            continue;
        }
        let Some(folder) = (ask.folder)(p.pid) else {
            continue;
        };
        let space = folders
            .iter()
            .filter(|(_, d)| folder.starts_with(d))
            .max_by_key(|(_, d)| d.components().count());
        if let Some((at, _)) = space {
            loose.push((*at, p));
        }
    }
    for (at, p) in loose {
        roots.add(p.pid, items.len(), false, &kin);
        items.push((at, own(p, &p.name, Kind::Loose)));
    }

    for (p, cpu) in all {
        let Some(o) = roots.of(p.pid, &kin) else {
            continue;
        };
        items[o].1.programs.push(Running {
            pid: p.pid,
            started: p.started,
            name: p.name.clone(),
            line: (ask.line)(p),
            cpu: *cpu,
            memory: p.memory,
        });
    }
    let mut others = Vec::new();
    for port in procs::servers(ports.to_vec(), &kin) {
        let Some(p) = by_pid.get(&port.pid) else {
            continue;
        };
        match roots.of(port.pid, &kin) {
            Some(o) => items[o].1.ports.push(port),
            None => others.push(Stranger {
                port,
                started: p.started,
                name: p.name.clone(),
                line: (ask.line)(p),
                folder: (ask.folder)(p.pid).filter(|f| f != Path::new("/")),
            }),
        }
    }
    for (at, mut item) in items {
        item.programs
            .sort_by_key(|r| (std::cmp::Reverse(r.memory), r.pid));
        groups[at].items.push(item);
    }
    groups.retain(|g| !g.items.is_empty());
    Picture { groups, others }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    pub fn info(id: &str, pid: Pid, command: &str) -> Info {
        serde_json::from_value(json!({
            "id": id, "command": command, "cwd": "/w", "pid": pid, "state": "live",
            "cols": 80, "rows": 24, "created": 0,
        }))
        .unwrap()
    }

    fn proc(pid: Pid, parent: Pid, name: &str) -> (Proc, Option<f32>) {
        let p = Proc {
            pid,
            parent,
            tty: 0,
            started: pid as u64 * 10,
            name: name.into(),
            memory: pid as u64 * 1000,
            ..Proc::default()
        };
        (p, Some(1.5))
    }

    fn port(number: u16, pid: Pid) -> Port {
        Port {
            number,
            pid,
            open: false,
        }
    }

    pub fn world() -> World {
        let window = json!({"pid": 20, "windows": [{"spaces": [
            {"name": "ring", "dir": "/w/ring", "machine": null, "tabs": [
                {"panes": [{"terminal": "t1", "title": "Fix the tests"}, {"terminal": "t2", "title": ""}]},
                {"panes": [{"terminal": null, "title": "a shell of the window's own"}]},
            ]},
            {"name": "site", "dir": "/w/ring/site", "machine": null, "tabs": []},
            {"name": "box", "dir": "/w/far", "machine": "me@box", "tabs": []},
        ]}]});
        let mut agent = info("t1", 100, "ring chat claude");
        agent.status = Some(crate::engine::status::Report {
            state: "working".into(),
            app: "claude".into(),
            ..Default::default()
        });
        let mut shell = info("t2", 200, "-zsh");
        shell.title = "~/ring".into();
        let mut back = info("t3", 300, "/bin/sh -c x");
        back.foreground = Some("/usr/bin/cargo".into());
        back.name = Some("watch".into());
        let mut done = info("t4", 400, "make");
        done.state = "finished".into();
        World::of(
            &json!({"pid": 10}),
            Some(&window),
            &[agent, shell, back, done],
        )
    }

    pub fn picture() -> Picture {
        let mut all = vec![
            proc(1, 0, "launchd"),
            proc(10, 1, "ring"),
            proc(20, 1, "ring"),
            proc(21, 20, "codex"),
            proc(100, 10, "ring"),
            proc(101, 100, "claude"),
            proc(102, 101, "node"),
            proc(200, 10, "zsh"),
            proc(201, 200, "npm"),
            proc(202, 201, "node"),
            proc(203, 202, "node"),
            proc(300, 10, "cargo"),
            // Its shell is gone, its terminal isn't.
            proc(204, 1, "tail"),
            // Its terminal is closed.
            proc(500, 1, "ruby"),
            proc(501, 500, "ruby"),
            // Not from here.
            proc(600, 1, "Zed"),
            proc(601, 600, "zsh"),
            proc(700, 1, "postgres"),
            // Another core, of a newer or older Ringmaster.
            proc(800, 1, "ring"),
        ];
        for (p, _) in &mut all {
            p.tty = match p.pid {
                100..=102 => 5,
                200..=204 => 6,
                _ => 0,
            };
        }
        let ports = [
            port(3000, 500),
            port(3000, 501),
            port(5173, 202),
            port(5173, 203),
            port(5432, 700),
            port(51000, 101),
            port(9, 9999),
        ];
        let folder = |pid| {
            let dir = match pid {
                500 => "/w/ring/site/app",
                601 | 800 => "/w/ring",
                700 => "/var/db",
                _ => "/",
            };
            Some(PathBuf::from(dir))
        };
        let line = |p: &Proc| format!("-x {}", p.pid);
        let ask = Ask {
            folder: &folder,
            line: &line,
        };
        gather(&world(), &all, &ports, &ask)
    }

    #[test]
    fn knows_the_terminals_of_each_space() {
        let w = world();
        let names: Vec<&str> = w.spaces.iter().map(|s| s.0.as_str()).collect();
        assert_eq!(names, ["ring", "site", "box"]);
        let t = &w.spaces[0].2;
        assert_eq!(t.len(), 2);
        assert_eq!((t[0].program.as_str(), t[0].pid), ("claude", 100));
        assert_eq!(
            (t[0].title.as_str(), t[0].state.as_str()),
            ("Fix the tests", "working")
        );
        assert_eq!(
            (t[1].program.as_str(), t[1].title.as_str()),
            ("zsh", "~/ring")
        );
        assert_eq!(w.spaces[2].1, None);
        // Not in a window, and still running.
        let b: Vec<(&str, &str)> = w
            .background
            .iter()
            .map(|t| (t.program.as_str(), t.title.as_str()))
            .collect();
        assert_eq!(b, [("cargo", "watch")]);
        assert_eq!((w.window, w.core), (Some(20), Some(10)));
        let none = World::of(&Value::Null, None, &[]);
        assert_eq!(none, World::default());
    }

    #[test]
    fn every_program_is_somebodys_once() {
        let p = picture();
        let of = |g: &Group| {
            let items = g.items.iter().map(|i| {
                let pids: Vec<Pid> = i.programs.iter().map(|r| r.pid).collect();
                let ports: Vec<u16> = i.ports.iter().map(|p| p.number).collect();
                (i.program.clone(), pids, ports)
            });
            (g.name.clone(), items.collect::<Vec<_>>())
        };
        let found: Vec<_> = p.groups.iter().map(of).collect();
        let item = |name: &str, pids: &[Pid], ports: &[u16]| {
            (name.to_string(), pids.to_vec(), ports.to_vec())
        };
        let expected = [
            (
                "ring".to_string(),
                vec![
                    item("claude", &[102, 101, 100], &[51000]),
                    item("zsh", &[204, 203, 202, 201, 200], &[5173]),
                ],
            ),
            ("site".into(), vec![item("ruby", &[501, 500], &[3000])]),
            ("Background".into(), vec![item("cargo", &[300], &[])]),
            (
                "Ringmaster".into(),
                vec![item("window", &[21, 20], &[]), item("core", &[10], &[])],
            ),
        ];
        assert_eq!(found, expected);
        assert_eq!(p.groups[1].items[0].kind, Kind::Loose);
        assert_eq!(p.groups[0].items[1].ports, [port(5173, 202)]);
        assert_eq!(p.groups[0].cpu(), Some(12.0));
        assert_eq!(p.groups[1].memory(), 1_001_000);
        assert_eq!(p.others.len(), 1);
        let o = &p.others[0];
        assert_eq!((o.name.as_str(), o.port.number), ("postgres", 5432));
        assert_eq!(o.folder.as_deref(), Some(Path::new("/var/db")));
        assert_eq!(p.groups[0].items[0].programs[0].line, "-x 102");
    }

    #[test]
    fn says_nothing_before_two_readings() {
        let mut first = proc(100, 1, "claude");
        first.1 = None;
        let nobody = Ask {
            folder: &|_| None,
            line: &|_| String::new(),
        };
        let p = gather(&world(), &[first], &[], &nobody);
        assert_eq!(p.groups[0].cpu(), None);
        assert_eq!(p.groups[0].items[0].memory(), 100_000);
        // A terminal whose program can't be read is still there.
        assert_eq!(p.groups[0].items[1].memory(), 0);
        assert_eq!(p.groups[0].items[1].cpu(), Some(0.0));
    }
}
