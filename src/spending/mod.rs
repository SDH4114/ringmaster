//! `ring spending`: what the agents of the chats used, turn by turn, kept
//! on this computer only.
//!
//! store.rs is the file, look.rs the sums, view.rs the screen (no I/O).
//! The numbers are the agents' own: the chat adapters say what a turn came
//! to (`chat::Out.used`), the host writes it down (`record`). Nothing here
//! knows a price.

pub mod look;
pub mod store;
pub mod view;

use crate::editor::keys::Event;
use crate::profiles::{self, Profile};
use crate::tui::{LIST_KEYS, Screen, window};
use look::{By, Sum};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use store::{Turn, Used};
use view::{Cmd, View};

pub const HELP: &str = "ring spending: what your agents used, day by day

Usage: ring spending                 the history: tokens and costs by project,
                                     agent and model
       ring spending list [--days N] [--json]
                                     the same as text (30 days)

Counted are the turns of chats (ring chat), on this computer only. A cost is
there when the agent itself reports one: for Claude Code its own estimate at
API prices, which is not a bill. Off: spending_history = false in config.toml.
";

/// The day it is here, counted from 1970.
fn today() -> i64 {
    day_of(now())
}

fn day_of(t: i64) -> i64 {
    crate::schedules::when::Zone::Local.day(t)
}

fn now() -> i64 {
    (crate::chat::host::now_ms() / 1000) as i64
}

/// Whose turns are recorded: found out once a chat.
pub struct Book {
    state: PathBuf,
    agent: String,
    profile: String,
    dir: String,
}

impl Book {
    /// Also sums up old days, beside the chat.
    pub fn open(state: PathBuf, of: &Profile, cwd: &str) -> Book {
        let old = state.clone();
        std::thread::spawn(move || {
            // Kept in full until the next time, when it fails.
            let _ = store::tidy(&old, today());
        });
        Book {
            state,
            agent: of.agent.clone(),
            profile: match of.id == of.agent {
                true => String::new(),
                false => of.id.clone(),
            },
            dir: project(Path::new(cwd)),
        }
    }

    pub fn record(&self, used: Vec<Used>, at: i64) -> Result<(), String> {
        let turn = Turn {
            day: day_of(at),
            at: Some(at),
            agent: self.agent.clone(),
            profile: self.profile.clone(),
            dir: self.dir.clone(),
            turns: 1,
            used,
        };
        store::add(&self.state, &turn).map_err(|e| e.to_string())
    }
}

/// The project of a folder: worktrees belong to their repository.
fn project(cwd: &Path) -> String {
    let dir = crate::worktree::main_checkout(cwd).unwrap_or(cwd.to_path_buf());
    dir.to_string_lossy().into_owned()
}

fn is_on() -> bool {
    crate::config::UserLayer::load().config.spending_history
}

#[derive(Debug, PartialEq)]
struct Args {
    list: bool,
    json: bool,
    days: i64,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut out = Args {
        list: false,
        json: false,
        days: 30,
    };
    let mut it = args.iter().enumerate();
    while let Some((i, a)) = it.next() {
        match a.as_str() {
            "list" if i == 0 => out.list = true,
            "--json" if out.list => out.json = true,
            "--days" if out.list => {
                let n = it.next().and_then(|(_, n)| n.parse().ok());
                let ok = n.filter(|n| (1..=3650).contains(n));
                out.days = ok.ok_or("--days needs a number from 1 to 3650")?;
            }
            _ => return Err(format!("{a}: unknown (ring spending --help)")),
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
        let state = crate::session::state_dir();
        if a.list {
            let all = store::load(&state).map_err(|e| e.to_string())?;
            let (profiles, _) = profiles::load();
            let name = |id: &str| profiles::name_of(&profiles, id);
            match a.json {
                true => {
                    let v = as_json(&all, today(), a.days, is_on());
                    println!("{}", crate::daemon::pretty(&v));
                }
                false => print!("{}", in_lines(&all, today(), a.days, &name)),
            }
            return Ok(0);
        }
        let mut screen = Screen::open("Spending", LIST_KEYS)?;
        Ok(Program::new(state).run(&mut screen))
    };
    go().unwrap_or_else(|e: String| {
        eprintln!("ring spending: {e}");
        1
    })
}

// ── For scripts ─────────────────────────────────────────────────────────

fn numbers(s: &Sum) -> serde_json::Value {
    serde_json::json!({
        "turns": s.turns,
        "input_tokens": s.input,
        "output_tokens": s.output,
        "cache_read_tokens": s.read,
        "cache_write_tokens": s.write,
        // As the agents say, not a bill; null: none of them did.
        "reported_cost_usd": s.cost.map(|c| (c * 1e6).round() / 1e6),
        "turns_without_cost": s.unpriced,
    })
}

fn as_json(all: &[Turn], today: i64, days: i64, on: bool) -> serde_json::Value {
    let with = |key: &str, name: serde_json::Value, s: &Sum| {
        let mut v = numbers(s);
        v[key] = name;
        v
    };
    let group = |by, key: &str| -> Vec<serde_json::Value> {
        look::grouped(look::last(all, today, days), by)
            .iter()
            .map(|(k, s)| with(key, k.as_str().into(), s))
            .collect()
    };
    let iso = |day| {
        let (y, m, d) = view::civil(day);
        format!("{y}-{m:02}-{d:02}")
    };
    let by_day = look::by_day(all, today, days);
    let used = by_day.iter().filter(|d| d.1.turns > 0);
    serde_json::json!({
        "recording": on,
        "days": days,
        "total": numbers(&Sum::of(look::last(all, today, days))),
        "by_day": used.map(|(d, s)| with("day", iso(*d).into(), s)).collect::<Vec<_>>(),
        "by_project": group(By::Project, "folder"),
        "by_agent": group(By::Agent, "agent"),
        "by_model": group(By::Model, "model"),
    })
}

fn in_lines(all: &[Turn], today: i64, days: i64, name: &dyn Fn(&str) -> String) -> String {
    let line = |what: &str, s: &Sum| {
        let cost = look::cost(s).unwrap_or_else(|| "no cost reported".into());
        let turns = s.turns;
        let tokens = look::tokens(s.tokens());
        format!("{cost:>16} {tokens:>8} tokens {turns:>5} turns  {what}\n")
    };
    let mut out = line(
        &format!("in {days} days"),
        &Sum::of(look::last(all, today, days)),
    );
    for (title, by) in [
        ("Projects", By::Project),
        ("Agents", By::Agent),
        ("Models", By::Model),
    ] {
        let mut rows = look::grouped(look::last(all, today, days), by);
        if rows.is_empty() {
            continue;
        }
        rows.sort_by_key(|r| std::cmp::Reverse(r.1.tokens()));
        out.push_str(&format!("\n{title}\n"));
        for (key, s) in &rows {
            let key = match (by, key.as_str()) {
                (By::Agent, k) => name(k),
                (_, "") => "not reported".into(),
                (_, k) => k.to_string(),
            };
            out.push_str(&line(&key, s));
        }
    }
    out
}

// ── The program ─────────────────────────────────────────────────────────

/// How often the file is looked at: chats write to it meanwhile.
const EVERY: Duration = Duration::from_secs(2);

type Stamp = Option<(SystemTime, u64)>;

struct Program {
    view: View,
    state: PathBuf,
    /// The file as it was read; None: not yet.
    seen: Option<(Stamp, i64)>,
}

impl Program {
    fn new(state: PathBuf) -> Program {
        let mut view = View::new(dirs::home_dir().unwrap_or_default());
        let (profiles, _) = profiles::load();
        view.names = profiles.into_iter().map(|p| (p.id, p.name)).collect();
        view.on = is_on();
        if let Err(e) = store::tidy(&state, today()) {
            view.say(format!("Old days weren't summed up: {e}"), true);
        }
        Program {
            view,
            state,
            seen: None,
        }
    }

    /// Reads the history again when it is another one, or another day.
    fn look(&mut self) {
        let stamp = std::fs::metadata(store::path(&self.state)).ok();
        let stamp = stamp.and_then(|m| Some((m.modified().ok()?, m.len())));
        let now = (stamp, today());
        if self.seen == Some(now) {
            return;
        }
        match store::load(&self.state) {
            Ok(all) => self.view.set(all, now.1),
            Err(e) => self
                .view
                .say(format!("The history can't be read: {e}"), true),
        }
        self.seen = Some(now);
    }

    fn run(&mut self, screen: &mut Screen) -> i32 {
        // The first frame in the theme's colors, when they come at once.
        if let Some(code) = self.read(screen, Duration::from_millis(120)) {
            return code;
        }
        loop {
            self.look();
            let (w, h) = screen.size();
            let (rows, caret) = self.view.draw(w, h);
            if !screen.show(rows, caret) {
                return 1;
            }
            let wake = self.view.wake().unwrap_or(EVERY).min(EVERY);
            if let Some(code) = self.read(screen, wake.max(Duration::from_millis(40))) {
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
                // Back from Settings, for one.
                Event::Focus(true) => self.view.on = is_on(),
                Event::Focus(false) | Event::Paste(_) | Event::Osc(_) => {}
            }
            if self.work() {
                return Some(0);
            }
        }
        None
    }

    /// Does what the view asked for; true = the end.
    fn work(&mut self) -> bool {
        for c in std::mem::take(&mut self.view.cmds) {
            match c {
                Cmd::Quit => return true,
                Cmd::Clear => match store::clear(&self.state) {
                    Ok(()) => {
                        self.seen = None;
                        self.view.say("The history is cleared", false);
                    }
                    Err(e) => self.view.say(format!("Not cleared: {e}"), true),
                },
                Cmd::Settings => {
                    if let Err(e) = window::act("settings:usage".into()) {
                        self.view.say(e, true);
                    }
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::look::tests::history;
    use super::store::tests::{folder, used};
    use super::*;

    fn args(a: &[&str]) -> Result<(bool, bool, i64), String> {
        let a: Vec<String> = a.iter().map(|s| s.to_string()).collect();
        parse(&a).map(|a| (a.list, a.json, a.days))
    }

    #[test]
    fn arguments() {
        assert_eq!(args(&[]), Ok((false, false, 30)));
        assert_eq!(
            args(&["list", "--json", "--days", "7"]),
            Ok((true, true, 7))
        );
        assert!(args(&["--json"]).is_err());
        assert!(args(&["list", "--days", "0"]).is_err());
        assert!(args(&["list", "--days"]).is_err());
    }

    #[test]
    fn tells_scripts() {
        let v = as_json(&history(), 100, 7, true);
        assert_eq!(v["total"]["turns"], 5);
        assert_eq!(v["total"]["reported_cost_usd"], 3.251);
        assert_eq!(v["total"]["turns_without_cost"], 2);
        assert_eq!(v["by_day"][0]["day"], "1970-04-08");
        assert_eq!(v["by_agent"][1]["agent"], "codex");
        assert!(v["by_agent"][1]["reported_cost_usd"].is_null());
        let text = in_lines(&history(), 100, 7, &|id| format!("<{id}>"));
        assert!(text.starts_with("          ≥$3.25"), "{text}");
        assert!(
            text.contains("no cost reported      91k tokens     1 turns  <codex>\n"),
            "{text}"
        );
        assert_eq!(in_lines(&[], 100, 7, &|_| String::new()).lines().count(), 1);
    }

    #[test]
    fn records_turns_with_their_project() {
        let dir = folder("book");
        let mut p = Profile::plain("claude");
        p.id = "work".into();
        let book = Book::open(dir.clone(), &p, &dir.to_string_lossy());
        let part = used("m", [1, 0, 0, 0], None);
        book.record(vec![part.clone()], 1_798_027_200).unwrap();
        let all = store::load(&dir).unwrap();
        assert_eq!(all.len(), 1);
        let t = &all[0];
        assert_eq!((t.agent.as_str(), t.profile.as_str()), ("claude", "work"));
        assert_eq!((t.at, &t.used), (Some(1_798_027_200), &vec![part]));
        assert_eq!(t.dir, dir.to_string_lossy());
        assert!((20_809..=20_811).contains(&t.day), "{}", t.day);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
