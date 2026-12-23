//! `ring extensions`: what agents and Ringmaster can be extended with, in
//! one place: MCP servers, skills, plugins.
//!
//! look.rs reads what is there, change.rs changes it (servers through the
//! agents' own commands), view.rs is the screen (no I/O); this file is the
//! program around it and the commands for scripts.

pub mod change;
pub mod look;
pub mod view;

use crate::daemon::plugins;
use crate::daemon::proto::Op;
use crate::editor::keys::Event;
use crate::tui::{Screen, TEXT_KEYS, copy, tool, window};
use change::{Incoming, Tools};
use look::{Agent, Places, Scope};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;
use view::{Cmd, Data, Draft, Tab, View, Which};

pub const HELP: &str = "ring extensions: MCP servers, skills and plugins

Usage: ring extensions [mcp|skills|plugins]   the list, to look at and change
       ring extensions list [mcp|skills|plugins] [--json]
                                              the same for scripts
       ring extensions add FOLDER|ADDRESS     a plugin of Ringmaster, from a
                                              folder or a Git address; it is
                                              off until you turn it on
       ring extensions on|off|remove PLUGIN   by its id

  --yes   don't ask (add, on, off, remove)

MCP servers are those of Claude Code, Codex and OpenCode in this project and
in all projects, skills those in their folders. Values of environment
variables and headers are never shown. An agent may list; only a person
adds, turns on or off and removes.
";

#[derive(Debug, PartialEq)]
enum Todo {
    Screen(Tab),
    List { only: Option<Tab>, json: bool },
    Add { from: String, yes: bool },
    Turn { id: String, on: bool, yes: bool },
    Remove { id: String, yes: bool },
}

fn parse(args: &[String]) -> Result<Todo, String> {
    let (mut json, mut yes) = (false, false);
    let mut words = Vec::new();
    for a in args {
        match a.as_str() {
            "--json" => json = true,
            "--yes" => yes = true,
            _ if a.starts_with("--") => return Err(format!("{a}: unknown")),
            _ => words.push(a.as_str()),
        }
    }
    let tab = |s: &str| Tab::parse(s).ok_or(format!("{s}: unknown"));
    let todo = match words[..] {
        [] => Todo::Screen(Tab::default()),
        ["list"] => Todo::List { only: None, json },
        ["list", t] => Todo::List {
            only: Some(tab(t)?),
            json,
        },
        ["add", from] => Todo::Add {
            from: from.into(),
            yes,
        },
        [on @ ("on" | "off"), id] => Todo::Turn {
            id: id.into(),
            on: on == "on",
            yes,
        },
        ["remove", id] => Todo::Remove { id: id.into(), yes },
        [one @ ("add" | "on" | "off" | "remove")] => {
            return Err(format!("{one} needs a plugin"));
        }
        [t] => Todo::Screen(tab(t)?),
        [_, more, ..] => return Err(format!("{more}: unknown")),
    };
    let lists = matches!(todo, Todo::List { .. });
    let asks = !lists && !matches!(todo, Todo::Screen(_));
    if (json && !lists) || (yes && !asks) {
        return Err("no such option here".into());
    }
    Ok(todo)
}

/// Whether an agent is calling.
pub fn by_agent() -> bool {
    crate::schedules::by_agent()
}

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return 0;
    }
    let go = || {
        let todo = parse(args).map_err(|e| format!("{e} (ring extensions --help)"))?;
        let here = std::env::current_dir().unwrap_or_default();
        let places = Places::real(&here);
        match todo {
            Todo::Screen(tab) => {
                let mut screen = Screen::open("Extensions", TEXT_KEYS)?;
                return Ok(Program::new(places, tab).run(&mut screen));
            }
            Todo::List { only, json } => {
                print!("{}", list(&places, &gather(&places), only, json));
                return Ok(0);
            }
            _ if by_agent() => {
                let what = "only a person adds plugins, turns them on or off or removes them";
                return Err(what.into());
            }
            Todo::Add { from, yes } => {
                core_is_new()?;
                let new = change::bring(&places.plugins, &from, CLONE)?;
                print!("{}", told(&new.plugin));
                let to = places.short(&places.plugins);
                sure(yes, &format!("Add it to {to}, turned off?"))?;
                let id = change::add_plugin(&places.plugins, new)?;
                println!("Added, off. Turn it on with: ring extensions on {id}");
            }
            Todo::Turn { id, on, yes } => {
                let p = plugin(&places, &id)?;
                if on {
                    print!("{}", told(&p));
                }
                let file = places.short(&plugins::off_file(&places.plugins));
                let word = if on { "on" } else { "off" };
                sure(yes, &format!("Turn it {word}? That is noted in {file}."))?;
                println!("{}", turn(&places, &p.folder, on)?);
            }
            Todo::Remove { id, yes } => {
                let p = plugin(&places, &id)?;
                let what = match p.link {
                    Some(_) => "the link goes, its folder stays",
                    None => "it goes to the Trash",
                };
                let root = places.short(&p.root);
                sure(yes, &format!("Remove {root}: {what}?"))?;
                change::remove_plugin(&places.plugins, &p.folder, crate::os::trash)?;
                println!("Removed");
            }
        }
        Ok(0)
    };
    go().unwrap_or_else(|e: String| {
        eprintln!("ring extensions: {e}");
        1
    })
}

fn plugin(places: &Places, id: &str) -> Result<change::Plugin, String> {
    let (all, _) = change::installed(&places.plugins);
    let mut all = all.into_iter();
    all.find(|p| p.id == id || p.folder == id)
        .ok_or(format!("There is no plugin {id}"))
}

/// Text from files must not steer the terminal.
fn harmless(text: String) -> String {
    text.replace(|c: char| c.is_control() && c != '\n', "\u{b7}")
}

/// What a plugin is and runs, before somebody agrees to it.
fn told(p: &change::Plugin) -> String {
    let mut out = format!("{} {} ({})\n", p.name, p.version, p.id);
    if !p.about.is_empty() {
        out.push_str(&format!("{}\n", p.about));
    }
    for a in &p.adds {
        out.push_str(&format!("  {} {}: {}\n", a.what, a.title, a.command));
    }
    for e in &p.problems {
        out.push_str(&format!("  problem: {e}\n"));
    }
    harmless(out)
}

fn sure(yes: bool, question: &str) -> Result<(), String> {
    use std::io::{BufRead, IsTerminal, Write};
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        return Err("nobody to ask here: say --yes".into());
    }
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    match line.trim().to_lowercase().as_str() {
        "y" | "yes" => Ok(()),
        _ => Err("nothing changed".into()),
    }
}

/// A core of an older version doesn't know that a plugin can be off: it
/// would run the hooks of one that was only added.
fn core_is_new() -> Result<(), String> {
    let Ok(core) = crate::tui::agents::core() else {
        return Ok(());
    };
    let hello = core.call(Op::Hello).map_err(|e| e.message)?;
    match hello["version"].as_str() {
        Some(v) if v != env!("CARGO_PKG_VERSION") => Err(format!(
            "Ringmaster's core is still {v} and would run the plugin at once: \
             Restart Core in the palette first"
        )),
        _ => Ok(()),
    }
}

/// Reads everything there is; nothing is started.
fn gather(places: &Places) -> Data {
    let (servers, bad_servers) = look::servers(places);
    let (skills, bad_skills) = look::skills(places);
    let (plugins, bad_plugins) = change::installed(&places.plugins);
    let mut files = Vec::new();
    let mut folders = Vec::new();
    for a in Agent::ALL {
        for s in Scope::ALL {
            files.extend(places.file(a, s).map(|f| (a, s, f)));
        }
        for project in [false, true] {
            let dir = look::skill_folder(places, a, project);
            folders.extend(dir.map(|d| (a, project, d)));
        }
    }
    Data {
        servers,
        skills,
        plugins,
        bad: [bad_servers, bad_skills, bad_plugins],
        files,
        folders,
        off_file: plugins::off_file(&places.plugins),
    }
}

fn ids(all: &[Agent]) -> Vec<&'static str> {
    all.iter().map(|a| a.id()).collect()
}

fn json(d: &Data, wanted: impl Fn(Tab) -> bool) -> serde_json::Value {
    use serde_json::json;
    let mut out = serde_json::Map::new();
    if wanted(Tab::Mcp) {
        let all = d.servers.iter().map(|s| {
            json!({
                "name": s.name, "agent": s.agent.id(), "scope": s.scope.id(),
                "state": s.state.word(), "address": s.shown.address,
                "environment": s.shown.env, "headers": s.shown.headers,
                "file": s.file, "line": s.line,
            })
        });
        out.insert("mcp".into(), all.collect());
    }
    if wanted(Tab::Skills) {
        let all = d.skills.iter().map(|s| {
            let places = s.places.iter().map(|p| {
                json!({"folder": p.dir, "link": p.link, "project": p.project,
                    "agents": ids(&p.agents)})
            });
            json!({
                "name": s.name, "description": s.about, "agents": ids(&s.agents()),
                "ringmaster": s.ours, "off_in_codex": s.codex_off, "problem": s.problem,
                "places": places.collect::<Vec<_>>(),
            })
        });
        out.insert("skills".into(), all.collect());
    }
    if wanted(Tab::Plugins) {
        let all = d.plugins.iter().map(|p| {
            let adds = p.adds.iter();
            let adds =
                adds.map(|a| json!({"kind": a.what, "title": a.title, "command": a.command}));
            json!({
                "id": p.id, "name": p.name, "version": p.version, "description": p.about,
                "on": p.on, "folder": p.root, "link": p.link, "problems": p.problems,
                "adds": adds.collect::<Vec<_>>(),
            })
        });
        out.insert("plugins".into(), all.collect());
    }
    let bad = Tab::ALL.into_iter().filter(|t| wanted(*t));
    let bad = bad.flat_map(|t| &d.bad[t as usize]);
    let bad = bad.map(|b| json!({"file": b.file, "text": b.text}));
    out.insert("problems".into(), bad.collect());
    serde_json::Value::Object(out)
}

fn list(places: &Places, d: &Data, only: Option<Tab>, as_json: bool) -> String {
    let wanted = |t: Tab| only.is_none_or(|o| o == t);
    if as_json {
        return crate::daemon::pretty(&json(d, wanted)) + "\n";
    }
    let mut out = String::new();
    if wanted(Tab::Mcp) {
        for s in &d.servers {
            let (agent, scope, state) = (s.agent.id(), s.scope.id(), s.state.word());
            let line = format!("{agent}, {scope}, {state}, {}", s.shown.address);
            out.push_str(&format!("mcp {}: {line}\n", s.name));
        }
    }
    if wanted(Tab::Skills) {
        for s in &d.skills {
            let first = s.places.first();
            let dir = first.map_or(String::new(), |p| places.short(&p.dir));
            let agents = ids(&s.agents()).join(", ");
            out.push_str(&format!("skill {}: {agents}, {dir}\n", s.name));
        }
    }
    if wanted(Tab::Plugins) {
        for p in &d.plugins {
            let state = match (p.id.is_empty(), p.on) {
                (true, _) => "broken",
                (_, true) => "on",
                _ => "off",
            };
            let root = places.short(&p.root);
            out.push_str(&format!("plugin {}: {state}, {root}\n", p.folder));
            for e in &p.problems {
                out.push_str(&format!("  problem: {}\n", e.replace('\n', " ")));
            }
        }
    }
    for t in Tab::ALL.into_iter().filter(|t| wanted(*t)) {
        for b in &d.bad[t as usize] {
            out.push_str(&format!("problem {}: {}\n", places.short(&b.file), b.text));
        }
    }
    if out.is_empty() {
        out.push_str("Nothing yet\n");
    }
    harmless(out)
}

// ── The program ─────────────────────────────────────────────────────────

/// How long a plugin's repository may take.
const CLONE: Duration = Duration::from_secs(120);
/// While something is being done, and when nothing is.
const SOON: Duration = Duration::from_millis(150);
const EVERY: Duration = Duration::from_secs(60);

enum News {
    Data(Box<Data>),
    Agents(Vec<Agent>, Option<String>),
    Added(String, Vec<(Agent, Result<(), String>)>),
    Brought(Result<Box<Incoming>, String>),
    /// A plugin that is there now, by its folder.
    Plugin(Result<String, String>),
    Done(Result<String, String>),
}

struct Program {
    view: View,
    places: Places,
    tools: Tools,
    incoming: Option<Box<Incoming>>,
    tx: Sender<News>,
    rx: Receiver<News>,
    /// Being read, and asked for again meanwhile.
    reading: bool,
    again: bool,
}

impl Program {
    fn new(places: Places, tab: Tab) -> Program {
        let (tx, rx) = std::sync::mpsc::channel();
        let view = View::new(places.home.clone(), places.project.as_deref(), tab);
        let news = tx.clone();
        std::thread::spawn(move || {
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
            let (found, path) = crate::agents::installed(&shell, Duration::from_secs(6));
            let ours = Agent::ALL.into_iter();
            let ours = ours.filter(|a| found.iter().any(|f| f == a.id()));
            let _ = news.send(News::Agents(ours.collect(), path));
        });
        Program {
            view,
            places,
            tools: Tools::default(),
            incoming: None,
            tx,
            rx,
            reading: false,
            again: false,
        }
    }

    fn look(&mut self) {
        if std::mem::replace(&mut self.reading, true) {
            self.again = true;
            return;
        }
        let (tx, places) = (self.tx.clone(), self.places.clone());
        std::thread::spawn(move || {
            let _ = tx.send(News::Data(Box::new(gather(&places))));
        });
    }

    /// Does something beside the screen; one thing at a time.
    fn beside(&mut self, what: &str, work: impl FnOnce(&Places, &Tools) -> News + Send + 'static) {
        self.view.busy = Some(what.into());
        let (tx, places, tools) = (self.tx.clone(), self.places.clone(), self.tools.clone());
        std::thread::spawn(move || {
            let _ = tx.send(work(&places, &tools));
        });
    }

    fn run(&mut self, screen: &mut Screen) -> i32 {
        self.look();
        // The first frame with the theme's colors and the list in it.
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
            let lively = self.reading || self.view.busy.is_some() || self.tools.path.is_none();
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
                // It may have been changed elsewhere meanwhile.
                Event::Focus(true) => self.look(),
                Event::Focus(false) => {}
                Event::Osc(o) => {
                    if let Some(t) = tool::place(&o).and_then(Tab::parse) {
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
                News::Data(d) => {
                    self.view.set(*d);
                    self.reading = false;
                    if std::mem::take(&mut self.again) {
                        self.look();
                    }
                    continue;
                }
                News::Agents(found, path) => {
                    self.view.set_agents(found);
                    let own = || std::env::var("PATH").unwrap_or_default();
                    self.tools.path = Some(path.unwrap_or_else(own));
                    continue;
                }
                News::Added(name, all) => self.view.added(&name, all),
                News::Brought(Ok(new)) => {
                    self.view.review(new.plugin.clone(), new.from.clone());
                    self.incoming = Some(new);
                }
                News::Brought(Err(e)) | News::Plugin(Err(e)) => self.view.say(Err(e)),
                News::Plugin(Ok(folder)) => self.view.plugin_added(&folder),
                News::Done(r) => self.view.say(r),
            }
            self.view.busy = None;
            self.look();
        }
    }

    /// Does what the view asked for; true = the end.
    fn work(&mut self) -> bool {
        for c in std::mem::take(&mut self.view.cmds) {
            match c {
                Cmd::Quit => return true,
                Cmd::Refresh => self.look(),
                Cmd::Copy(text) => copy(&text),
                Cmd::Open(file, line) => self.beside("Opening", move |_, _| {
                    let dir = file.parent().unwrap_or(Path::new("/"));
                    let name = file.file_name().unwrap_or_default().to_string_lossy();
                    News::Done(window::open_file(dir, &name, line).map(|()| String::new()))
                }),
                Cmd::Folder(dir) => {
                    self.beside("Opening", move |_, _| News::Done(show_folder(&dir)));
                }
                Cmd::Check((name, agent, scope)) => {
                    let what = format!("{} looks at {name}", agent.name());
                    self.beside(&what, move |p, t| {
                        News::Done(change::check(p, t, agent, scope, &name))
                    });
                }
                Cmd::Add(d) => self.beside("Adding it", move |p, t| add(p, t, &d)),
                Cmd::CopyServer(from, agent, scope) => {
                    self.beside("Copying it", move |p, t| {
                        News::Done(copy_server(p, t, &from, agent, scope))
                    });
                }
                Cmd::RemoveServer((name, agent, scope)) => {
                    self.beside("Removing it", move |p, t| {
                        let gone = change::remove(p, t, agent, scope, &name);
                        News::Done(gone.map(|()| format!("{name} is gone from {}", agent.name())))
                    });
                }
                Cmd::CopySkill(from, to) => self.beside("Copying it", move |p, _| {
                    let done = change::copy_skill(&from, &to);
                    News::Done(done.map(|()| format!("Copied to {}", p.short(&to))))
                }),
                Cmd::TrashSkill(dir) => self.beside("Moving it", move |p, _| {
                    let done = change::trash_skill(p, &dir, crate::os::trash);
                    News::Done(done.map(|()| "It is in the Trash".into()))
                }),
                Cmd::Turn(folder, on) => {
                    self.beside("Saving", move |p, _| News::Done(turn(p, &folder, on)))
                }
                Cmd::RemovePlugin(folder) => self.beside("Removing it", move |p, _| {
                    let done = change::remove_plugin(&p.plugins, &folder, crate::os::trash);
                    News::Done(done.map(|()| "Removed".into()))
                }),
                Cmd::NewPlugin(id) => self.beside("Making it", move |p, _| {
                    let made = core_is_new().and_then(|()| change::new_plugin(&p.plugins, &id));
                    News::Plugin(made.map(|_| id))
                }),
                Cmd::Bring(from) => self.beside("Looking at it", move |p, _| {
                    let new = core_is_new().and_then(|()| change::bring(&p.plugins, &from, CLONE));
                    News::Brought(new.map(Box::new))
                }),
                Cmd::Take(yes) => {
                    // Without a yes the clone goes away with it.
                    if let Some(new) = self.incoming.take().filter(|_| yes) {
                        self.beside("Adding it", move |p, _| {
                            News::Plugin(change::add_plugin(&p.plugins, *new))
                        });
                    }
                }
            }
        }
        false
    }
}

fn turn(p: &Places, folder: &str, on: bool) -> Result<String, String> {
    if on {
        core_is_new()?;
    }
    plugins::turn(&p.plugins, folder, on)?;
    let there = plugins::all_in(&p.plugins).0;
    let starts = there.iter().any(|x| {
        let same = x.root.file_name().is_some_and(|n| n == folder);
        same && !x.manifest.startup.is_empty()
    });
    Ok(match (on, starts) {
        (true, true) => "On. Its start command runs when the core starts next".into(),
        (true, _) => "On. Its actions are in the palette".into(),
        _ => "Off".into(),
    })
}

fn add(p: &Places, t: &Tools, d: &Draft) -> News {
    let each = |a: &Agent| {
        let def = change::typed(&d.address, &d.values);
        let done = def.and_then(|def| change::add(p, t, *a, d.scope, &d.name, &def));
        (*a, done.map_err(|e| format!("{}: {e}", a.name())))
    };
    News::Added(d.name.clone(), d.agents.iter().map(each).collect())
}

fn copy_server(
    p: &Places,
    t: &Tools,
    (name, from, at): &Which,
    to: Agent,
    scope: Scope,
) -> Result<String, String> {
    let def = look::find(p, *from, *at, name)?;
    if let Some(why) = change::copy_refusal(*from, to, scope, &def.show()) {
        return Err(why);
    }
    change::add(p, t, to, scope, name, &def)?;
    Ok(format!("{} has {name} too. New sessions use it", to.name()))
}

fn show_folder(dir: &PathBuf) -> Result<String, String> {
    let done = crate::os::open_command()
        .arg(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    match done {
        Ok(s) if s.success() => Ok(String::new()),
        _ => Err(format!("{} can't be opened", dir.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::look::tests::{bench, clean, write};
    use super::*;

    fn todo(a: &[&str]) -> Result<Todo, String> {
        let a: Vec<String> = a.iter().map(|s| s.to_string()).collect();
        parse(&a)
    }

    #[test]
    fn arguments() {
        assert_eq!(todo(&[]), Ok(Todo::Screen(Tab::Mcp)));
        assert_eq!(todo(&["skills"]), Ok(Todo::Screen(Tab::Skills)));
        let list = |only, json| Ok(Todo::List { only, json });
        assert_eq!(todo(&["list", "--json"]), list(None, true));
        assert_eq!(todo(&["list", "plugins"]), list(Some(Tab::Plugins), false));
        let add = Todo::Add {
            from: "~/x".into(),
            yes: true,
        };
        assert_eq!(todo(&["add", "~/x", "--yes"]), Ok(add));
        assert!(matches!(
            todo(&["off", "a"]),
            Ok(Todo::Turn { on: false, .. })
        ));
        for bad in [
            &["often"][..],
            &["add"],
            &["remove", "a", "b"],
            &["on", "a", "--json"],
            &["list", "--yes"],
            &["mcp", "--json"],
            &["list", "x"],
        ] {
            assert!(todo(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn scripts_get_everything_but_the_secrets() {
        let p = bench("list");
        assert_eq!(list(&p, &gather(&p), None, false), "Nothing yet\n");
        write(
            &p.claude_json,
            r#"{"mcpServers": {"a": {"command": "x", "args": ["--token", "hush"],
                "env": {"K": "hush"}}}}"#,
        );
        write(&p.codex.join("config.toml"), "token = hush");
        write(
            &p.claude.join("skills/s/SKILL.md"),
            "---\nname: s\ndescription: d\n---\n",
        );
        plugins::scaffold(&p.plugins.join("me.x"), "me.x").unwrap();
        plugins::turn(&p.plugins, "me.x", false).unwrap();
        let d = gather(&p);
        assert_eq!(
            list(&p, &d, None, false),
            "mcp a: claude, user, on, x --token …\n\
             skill s: claude, opencode, ~/.claude/skills/s\n\
             plugin me.x: off, ~/.config/ringmaster/plugins/me.x\n\
             problem ~/.codex/config.toml: not valid TOML at line 1\n"
        );
        let json = list(&p, &d, None, true);
        assert!(!json.contains("hush"));
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["mcp"][0]["environment"][0], "K");
        assert_eq!(v["skills"][0]["agents"][1], "opencode");
        assert_eq!(v["plugins"][0]["on"], false);
        assert_eq!(v["plugins"][0]["adds"][1]["kind"], "hook");
        assert_eq!(v["problems"].as_array().unwrap().len(), 1);
        let skills = list(&p, &d, Some(Tab::Skills), true);
        let v: serde_json::Value = serde_json::from_str(&skills).unwrap();
        assert!(v["mcp"].is_null() && v["skills"][0]["name"] == "s");
        clean(&p);
    }

    #[test]
    fn a_manifest_cannot_steer_the_terminal() {
        let p = bench("told");
        write(
            &p.plugins.join("x/ring-plugin.toml"),
            "id = \"x\"\nname = \"x\\u001b[2J\"\nversion = \"1\"\n",
        );
        let (all, _) = change::installed(&p.plugins);
        assert!(!told(&all[0]).contains('\x1b'));
        clean(&p);
    }
}
