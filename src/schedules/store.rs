//! The two files: `schedules.toml` is the person's, `schedule-runs.json`
//! in the state folder is what became of them. Only the core writes the
//! second one.

use super::when::{When, Zone};
use crate::profiles::Profile;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Runs remembered of each schedule, and of all.
const KEPT: usize = 50;
const KEPT_ALL: usize = 1000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub name: String,
    /// See `When`.
    pub when: String,
    pub folder: String,
    /// An agent or a profile of agents.toml.
    pub agent: String,
    pub prompt: String,
    #[serde(default = "yes")]
    pub on: bool,
    /// Every run gets a worktree of its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub worktree: bool,
    /// What that starts from; blank: what the folder has checked out.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub start: String,
    /// A command that decides: the run is skipped unless it ends with 0.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub check: String,
    /// How many minutes late it still runs (the computer was asleep).
    #[serde(default = "an_hour", skip_serializing_if = "is_an_hour")]
    pub late: u32,
    /// The setup of the project's ringmaster.toml that was approved.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub setup: String,
}

fn yes() -> bool {
    true
}

fn an_hour() -> u32 {
    60
}

fn is_an_hour(n: &u32) -> bool {
    *n == 60
}

impl Default for Schedule {
    fn default() -> Schedule {
        Schedule {
            name: String::new(),
            when: "weekdays 09:00".into(),
            folder: String::new(),
            agent: String::new(),
            prompt: String::new(),
            on: true,
            worktree: false,
            start: String::new(),
            check: String::new(),
            late: an_hour(),
            setup: String::new(),
        }
    }
}

impl Schedule {
    pub fn dir(&self) -> PathBuf {
        crate::worktree::expand(self.folder.trim())
    }

    /// What keeps it from being saved; `others` are the other ones.
    pub fn problem(
        &self,
        others: &[Schedule],
        resolve: impl Fn(&str) -> Result<Profile, String>,
    ) -> Option<String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Some("Give it a name".into());
        }
        if name.chars().any(char::is_control) || name.starts_with('-') {
            return Some("The name is one line and doesn't start with -".into());
        }
        if others.iter().any(|o| o.name == name) {
            return Some(format!(
                "There is already a schedule \u{201c}{name}\u{201d}"
            ));
        }
        if let Err(e) = When::parse(&self.when) {
            return Some(e);
        }
        if !self.dir().is_dir() {
            return Some("That folder doesn't exist".into());
        }
        if self.worktree && crate::worktree::toplevel(&self.dir()).is_err() {
            return Some("A worktree needs a Git repository".into());
        }
        if self.agent.trim().is_empty() {
            return Some("Which agent does it?".into());
        }
        if let Err(e) = resolve(self.agent.trim()) {
            return Some(e);
        }
        if self.prompt.trim().is_empty() {
            return Some("Say what the agent should do".into());
        }
        None
    }
}

pub fn path() -> PathBuf {
    crate::config::config_dir().join("schedules.toml")
}

const HEAD: &str = "# Schedules (Ringmaster): an agent gets a prompt at a time. `ring schedules`\n\
    # shows and changes them. when = daily 09:00, weekdays 09:00, mon,thu 18:30,\n\
    # hourly :15 or five cron fields.\n";

/// The schedules in the file, and what is wrong with the other ones.
pub fn parse(text: &str) -> (Vec<Schedule>, Vec<String>) {
    let table: toml::Table = match text.parse() {
        Ok(t) => t,
        Err(e) => return (Vec::new(), vec![e.to_string()]),
    };
    let (mut out, mut bad) = (Vec::<Schedule>::new(), Vec::new());
    for (key, value) in table {
        let toml::Value::Array(list) = value else {
            bad.push(format!("{key}: only [[schedule]] is known"));
            continue;
        };
        if key != "schedule" {
            bad.push(format!("[[{key}]]: only [[schedule]] is known"));
            continue;
        }
        for (i, one) in list.into_iter().enumerate() {
            let name = one.get("name").and_then(|n| n.as_str());
            let name = name.map_or(format!("number {}", i + 1), String::from);
            let read = one.try_into::<Schedule>().map_err(|e| e.to_string());
            let when = |s: Schedule| When::parse(&s.when).map(|_| s);
            match read.and_then(when) {
                Ok(s) if out.iter().any(|o| o.name == s.name) => {
                    bad.push(format!("{name}: two have this name"));
                }
                Ok(s) => out.push(s),
                Err(e) => bad.push(format!("{name}: {}", e.trim())),
            }
        }
    }
    (out, bad)
}

pub fn load(path: &Path) -> (Vec<Schedule>, Vec<String>) {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
        Err(e) => (Vec::new(), vec![format!("{}: {e}", path.display())]),
    }
}

/// The file, with a few words about it if there is none yet.
pub fn make(path: &Path) -> Result<(), String> {
    if path.exists() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    crate::config::replace(path, HEAD)
}

/// Puts `new` in the place of the schedule called `old`, adds it (`old`
/// None) or takes that one out (`new` None). The rest of the file stays as
/// the person wrote it.
pub fn change(path: &Path, old: Option<&str>, new: Option<&Schedule>) -> Result<(), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => HEAD.to_string(),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let text = changed(&text, old, new)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    crate::config::replace(path, &text)
}

fn changed(text: &str, old: Option<&str>, new: Option<&Schedule>) -> Result<String, String> {
    let (mut list, bad) = parse(text);
    if let Some(e) = bad.first() {
        return Err(format!("schedules.toml has a mistake: {e}"));
    }
    let block = match new {
        Some(s) => {
            #[derive(Serialize)]
            struct One<'a> {
                schedule: [&'a Schedule; 1],
            }
            toml::to_string_pretty(&One { schedule: [s] }).map_err(|e| e.to_string())?
        }
        None => String::new(),
    };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut out = String::new();
    match old {
        None => {
            out.push_str(text.trim_end());
            out.push_str(if text.trim().is_empty() { "" } else { "\n\n" });
            out.push_str(&block);
            list.extend(new.cloned());
        }
        Some(name) => {
            let gone = || format!("There is no schedule \u{201c}{name}\u{201d}");
            let i = list.iter().position(|s| s.name == name).ok_or_else(gone)?;
            let is_head = |l: &&str| l.trim_start().starts_with("[[");
            let mut heads = lines.iter().enumerate().filter(|(_, l)| is_head(l));
            let from = heads.nth(i).ok_or_else(gone)?.0;
            let mut to = heads.next().map_or(lines.len(), |(n, _)| n);
            // What stands right above the next one belongs to that.
            let above = |l: &str| l.trim().is_empty() || l.trim_start().starts_with('#');
            while to > from + 1 && above(lines[to - 1]) {
                to -= 1;
            }
            out.extend(lines[..from].iter().copied());
            out.push_str(&block);
            out.extend(lines[to..].iter().copied());
            match new {
                Some(s) => list[i] = s.clone(),
                None => drop(list.remove(i)),
            }
        }
    }
    // A file written in an unusual way isn't guessed at.
    match parse(&out) {
        (now, bad) if now == list && bad.is_empty() => Ok(out),
        _ => Err("schedules.toml has to be changed by hand".into()),
    }
}

// ── What became of them ─────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    /// Checking, making the worktree.
    #[default]
    Starting,
    Working,
    /// It asks something.
    Waiting,
    Done,
    /// Its agent never says how it is getting on.
    Started,
    Failed,
    /// Its terminal was closed, or the core ended.
    Stopped,
    Skipped,
    /// The computer was asleep or off, for longer than `late`.
    Missed,
}

impl How {
    pub fn active(self) -> bool {
        matches!(self, How::Starting | How::Working | How::Waiting)
    }

    pub fn word(self) -> &'static str {
        match self {
            How::Starting => "starting",
            How::Working => "working",
            How::Waiting => "needs you",
            How::Done => "done",
            How::Started => "started",
            How::Failed => "failed",
            How::Stopped => "stopped",
            How::Skipped => "skipped",
            How::Missed => "missed",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Run {
    pub id: u64,
    pub schedule: String,
    pub how: How,
    /// When it was due; None: started by hand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due: Option<i64>,
    pub started: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<i64>,
    /// The agent's last words, or why it went as it did.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub says: String,
    /// Something to know about how it was started.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// So many times in a row, for the same reason.
    #[serde(skip_serializing_if = "is_once")]
    pub times: u32,
    pub agent: String,
    pub folder: PathBuf,
    /// The branch of its own worktree.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub branch: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub terminal: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session: String,
    /// The terminal's `status_at` at the end: another one now means that
    /// somebody went on there.
    #[serde(skip_serializing_if = "is_zero")]
    pub status_at: u64,
}

fn is_once(n: &u32) -> bool {
    *n <= 1
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Up to when a schedule was looked after, and what it said then.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Seen {
    when: String,
    at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Book {
    next: u64,
    seen: BTreeMap<String, Seen>,
    /// The oldest first.
    pub runs: Vec<Run>,
}

pub fn book_path(state: &Path) -> PathBuf {
    state.join("schedule-runs.json")
}

/// A schedule whose time came.
#[derive(Clone, Debug, PartialEq)]
pub struct Due {
    pub schedule: Schedule,
    pub at: i64,
    /// Too late for it.
    pub missed: bool,
}

impl Book {
    /// What is known; nothing when the file can't be read.
    pub fn load(path: &Path) -> Book {
        Book::read(path).unwrap_or_default()
    }

    /// The same for who must know when the file can't be read.
    pub fn read(path: &Path) -> Result<Book, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Book::default()),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::config::replace(path, &text)
    }

    /// The schedules whose time came since the last look, each once.
    pub fn due(&mut self, all: &[Schedule], now: i64, zone: Zone) -> Vec<Due> {
        // One that was off starts anew when it is on again.
        self.seen
            .retain(|name, _| all.iter().any(|s| s.on && s.name == *name));
        let mut out = Vec::new();
        for s in all.iter().filter(|s| s.on) {
            let Ok(when) = When::parse(&s.when) else {
                continue;
            };
            let new = Seen {
                when: s.when.clone(),
                at: now,
            };
            let seen = self.seen.entry(s.name.clone()).or_insert(new.clone());
            // Another time, or the clock was wrong: from now on.
            if seen.when != s.when || seen.at > now {
                *seen = new;
                continue;
            }
            let Some(at) = when.last(seen.at, now, zone) else {
                continue;
            };
            seen.at = now;
            out.push(Due {
                schedule: s.clone(),
                at,
                missed: now - at > i64::from(s.late) * 60,
            });
        }
        out
    }

    /// The schedule has another name; its history stays with it.
    pub fn rename(&mut self, old: &str, new: &str) {
        for r in self.runs.iter_mut().filter(|r| r.schedule == old) {
            r.schedule = new.into();
        }
        if let Some(seen) = self.seen.remove(old) {
            self.seen.insert(new.into(), seen);
        }
    }

    /// Writes down a run and gives it its number.
    pub fn add(&mut self, mut run: Run) -> u64 {
        // The same again and again (a check that says no) is one line.
        let last = self.runs.iter_mut().rfind(|r| r.schedule == run.schedule);
        if let Some(l) = last
            && matches!(run.how, How::Skipped | How::Missed)
            && (l.how, &l.says) == (run.how, &run.says)
        {
            l.times = l.times.max(1) + 1;
            (l.due, l.started, l.ended) = (run.due, run.started, run.ended);
            return l.id;
        }
        self.next += 1;
        run.id = self.next;
        let (id, name) = (run.id, run.schedule.clone());
        self.runs.push(run);
        self.trim(|r| r.schedule == name, KEPT);
        self.trim(|_| true, KEPT_ALL);
        id
    }

    fn trim(&mut self, of: impl Fn(&Run) -> bool, most: usize) {
        let mut over = self.runs.iter().filter(|r| of(r)).count();
        over = over.saturating_sub(most);
        self.runs.retain(|r| {
            let goes = over > 0 && of(r) && !r.how.active();
            over -= usize::from(goes);
            !goes
        });
    }

    pub fn run(&mut self, id: u64) -> Option<&mut Run> {
        self.runs.iter_mut().find(|r| r.id == id)
    }

    pub fn of<'a>(&'a self, name: &'a str) -> impl DoubleEndedIterator<Item = &'a Run> {
        self.runs.iter().filter(move |r| r.schedule == name)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const NOON: i64 = 1_798_027_200;
    const HOUR: i64 = 3600;

    pub fn schedule(name: &str, when: &str) -> Schedule {
        Schedule {
            name: name.into(),
            when: when.into(),
            folder: "/tmp".into(),
            agent: "claude".into(),
            prompt: "Look".into(),
            ..Schedule::default()
        }
    }

    #[test]
    fn the_file_keeps_what_the_person_wrote() {
        let text = "# mine\n[[schedule]]\nname = \"a\" # first\nwhen = \"daily 09:00\"\n\
            folder = \"/tmp\"\nagent = \"claude\"\nprompt = \"\"\"\nOne\ntwo\"\"\"\n\n\
            # the second\n[[schedule]]\nname = \"b\"\nwhen = \"hourly\"\nfolder = \"/tmp\"\n\
            agent = \"codex\"\nprompt = \"x\"\non = false\n";
        let (list, bad) = parse(text);
        assert_eq!((list.len(), bad.len()), (2, 0));
        assert_eq!(list[0].prompt, "One\ntwo");
        assert!(list[0].on && !list[1].on && list[0].late == 60);
        // Added at the end.
        let mut c = schedule("c", "0 9 * * 1-5");
        c.prompt = "Three\n\"quotes\" and '''\n".into();
        let more = changed(text, None, Some(&c)).unwrap();
        assert!(more.starts_with(text.trim_end()));
        assert_eq!(parse(&more).0[2], c);
        // Changed in its place, the others stay as they are.
        let on = Schedule {
            on: true,
            ..list[1].clone()
        };
        let now = changed(&more, Some("b"), Some(&on)).unwrap();
        assert!(now.contains("name = \"a\" # first\n") && now.contains("# the second\n"));
        assert!(parse(&now).0[1].on);
        // Taken out.
        let now = changed(&now, Some("a"), None).unwrap();
        assert!(now.starts_with("# mine\n\n# the second\n[[schedule]]\nname = \"b\""));
        assert_eq!(parse(&now).0.len(), 2);
        assert!(changed(&now, Some("a"), None).is_err());
        // The first one of a new file.
        let first = changed(HEAD, None, Some(&c)).unwrap();
        assert!(first.starts_with("# Schedules (Ringmaster)"));
    }

    #[test]
    fn one_mistake_does_not_stop_the_others() {
        let good = toml::to_string(&schedule("good", "daily 09:00")).unwrap();
        let bad = toml::to_string(&schedule("bad", "often")).unwrap();
        let text = format!(
            "[[schedule]]\n{good}\n[[schedule]]\n{bad}\n[[schedule]]\nname = \"half\"\n\
             [[schedule]]\n{good}\n[[schedule]]\n{good}typo = 1\n"
        );
        let (list, wrong) = parse(&text);
        assert_eq!(list.len(), 1);
        assert_eq!(wrong.len(), 4, "{wrong:?}");
        assert!(wrong[0].starts_with("bad: often: like"), "{}", wrong[0]);
        assert!(wrong[1].starts_with("half: missing field"), "{}", wrong[1]);
        assert_eq!(wrong[2], "good: two have this name");
        assert!(wrong[3].contains("typo"));
        // Nothing is written over what can't be read.
        assert!(changed(&text, Some("good"), None).is_err());
        assert_eq!(parse("[[schedule").1.len(), 1);
        assert_eq!(parse("schedule = 1\n[[other]]\n").1.len(), 2);
    }

    #[test]
    fn says_what_is_missing() {
        let known = |a: &str| match a {
            "claude" => Ok(Profile::plain(a)),
            _ => Err(format!("{a}: no such agent")),
        };
        let ok = schedule("a", "daily 09:00");
        assert_eq!(ok.problem(&[], known), None);
        let other = schedule("a", "hourly");
        assert!(ok.problem(&[other], known).unwrap().contains("already"));
        let with = |f: fn(&mut Schedule)| {
            let mut s = ok.clone();
            f(&mut s);
            s.problem(&[], known).unwrap_or_default()
        };
        assert_eq!(with(|s| s.name = " ".into()), "Give it a name");
        assert!(with(|s| s.when = "daily".into()).contains("at what time"));
        assert!(with(|s| s.folder = "/no/such".into()).contains("doesn't exist"));
        assert!(with(|s| s.prompt = "\n".into()).contains("what the agent"));
        assert_eq!(with(|s| s.agent = " ".into()), "Which agent does it?");
        assert_eq!(with(|s| s.agent = "x".into()), "x: no such agent");
    }

    #[test]
    fn each_time_comes_once() {
        let mut all = vec![schedule("a", "daily 09:00"), schedule("b", "hourly")];
        let mut book = Book::default();
        let start = NOON - 4 * HOUR;
        let mut at = |t: i64, all: &[Schedule]| -> Vec<(String, i64, bool)> {
            let due = book.due(all, t, Zone::Utc).into_iter();
            due.map(|d| (d.schedule.name, d.at - NOON, d.missed))
                .collect()
        };
        assert!(
            at(start, &all).is_empty(),
            "nothing from before it was made"
        );
        assert!(at(start + 60, &all).is_empty());
        let nine = -3 * HOUR;
        let both = [("a".into(), nine, false), ("b".into(), nine, false)];
        assert_eq!(at(NOON + nine + 5, &all), both);
        assert!(at(NOON + nine + 60, &all).is_empty());
        // Asleep until the next day at 09:30: the last ones, half an hour
        // late.
        let next = NOON + nine + 24 * HOUR;
        let late = at(next + HOUR / 2, &all);
        assert_eq!(late.len(), 2);
        assert!(late.iter().all(|d| !d.2 && d.1 == nine + 24 * HOUR));
        // Until 11:30 the day after: too late for the daily one.
        let late = at(next + 26 * HOUR + HOUR / 2, &all);
        assert_eq!((late[0].2, late[1].2), (true, false));
        // Off and on again, or another time: what lies before doesn't count.
        let t = next + 27 * HOUR;
        all[1].on = false;
        assert!(at(t + 5 * HOUR, &all).is_empty());
        all[1].on = true;
        all[0].when = "daily 16:00".into();
        assert!(at(t + 5 * HOUR + 60, &all).is_empty());
        assert_eq!(at(t + 6 * HOUR, &all).len(), 1);
        // A clock that was ahead.
        assert!(at(NOON, &all).is_empty());
        assert_eq!(at(NOON + HOUR, &all).len(), 1);
    }

    #[test]
    fn remembers_runs_but_not_for_ever() {
        let mut book = Book::default();
        let run = |name: &str, how: How, says: &str| Run {
            schedule: name.into(),
            how,
            says: says.into(),
            ..Run::default()
        };
        let first = book.add(run("a", How::Working, ""));
        assert_eq!(book.add(run("a", How::Skipped, "no")), 2);
        assert_eq!(book.add(run("b", How::Skipped, "no")), 3);
        assert_eq!(book.add(run("a", How::Skipped, "no")), 2, "the same again");
        assert_eq!(book.of("a").last().unwrap().times, 2);
        assert_eq!(book.add(run("a", How::Skipped, "why")), 4);
        for i in 0..200 {
            book.add(run("a", How::Done, &i.to_string()));
        }
        assert_eq!(book.of("a").count(), KEPT);
        assert_eq!(book.of("a").next().unwrap().id, first, "it still works");
        assert_eq!(book.of("a").last().unwrap().says, "199");
        assert_eq!(book.of("b").count(), 1);
        book.rename("a", "c");
        assert_eq!((book.of("a").count(), book.of("c").count()), (0, KEPT));
        let dir = std::env::temp_dir().join(format!("ring-runs-{}", std::process::id()));
        let path = book_path(&dir);
        book.save(&path).unwrap();
        assert_eq!(Book::load(&path), book);
        std::fs::write(&path, "{broken").unwrap();
        assert_eq!(Book::load(&path), Book::default());
        let _ = std::fs::remove_dir_all(dir);
    }
}
