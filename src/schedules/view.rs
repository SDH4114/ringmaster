//! The screen of `ring schedules` without any I/O: keys and clicks in,
//! rows and commands out.

use super::store::{How, Run, Schedule};
use super::when::{When, Zone, moment, took};
use crate::chat::field::Field;
use crate::editor::keys::{K, Key, MouseKind, m};
use crate::profiles::Listed;
use crate::tui::{
    ACCENT, Button, Colors, DIM, HelpLine, Ink, Presses, Spot, byte_at, caret_at, cells, edit_key,
    head, is_yes, latin, light, mix, press, prose, put_buttons, put_help, put_message,
    put_question, put_row, tail, vertical,
};
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Quit,
    Copy(String),
    /// In the place of the schedule with this name, or a new one.
    Save(Option<String>, Box<Schedule>),
    Turn(String, bool),
    Start(String),
    Delete(String),
    Open(Box<Run>),
    /// The file itself, in the editor.
    File,
}

#[derive(Clone, Debug, PartialEq)]
enum Item {
    Schedule(String),
    Run(u64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Name,
    When,
    Agent,
    Folder,
    Prompt,
    Worktree,
    Start,
    Check,
    Late,
    Save,
    On,
}

#[derive(Clone, Debug, PartialEq)]
enum Hit {
    Key(char),
    /// Yes to the question.
    Yes,
    /// A line of the list of keys.
    Help(char),
    Item(usize),
    /// The switch of a schedule's row.
    Turn(usize),
    /// An example of the empty screen.
    Example(usize),
    /// A choice for when, and ‹ › of the agent, in the form.
    When(usize),
    Agent(bool),
    /// A part of the form; for text its row and where it starts.
    Part(Part, usize, usize),
}

struct Form {
    /// The schedule it changes; its other settings stay.
    old: Option<Schedule>,
    name: Field,
    when: Field,
    folder: Field,
    prompt: Field,
    start: Field,
    check: Field,
    late: Field,
    agent: String,
    worktree: bool,
    on: bool,
    at: Part,
    touched: bool,
}

enum Mode {
    Browse,
    Help,
    /// None: the form goes away.
    Ask(String, Option<Cmd>),
}

pub struct View {
    pub cmds: Vec<Cmd>,
    pub colors: Colors,
    pub now: i64,
    pub zone: Zone,
    pub home: PathBuf,
    /// Where a new schedule works.
    pub here: PathBuf,
    agents: Vec<Listed>,
    pub busy: bool,
    all: Vec<Schedule>,
    bad: Vec<String>,
    runs: Vec<Run>,
    /// The schedule whose runs are shown.
    open: Option<String>,
    cursor: Option<Item>,
    index: usize,
    form: Option<Form>,
    mode: Mode,
    message: Option<(String, bool, Instant)>,
    top: usize,
    total: usize,
    follow: bool,
    size: (usize, usize),
    hits: Vec<Spot<Hit>>,
    /// Where the mouse is.
    pointer: Option<(usize, usize)>,
    presses: Presses,
    help_top: usize,
}

const NOTE_FOR: Duration = Duration::from_secs(6);

const KEYS: &[HelpLine] = &[
    ("↑ ↓  j k", "up, down", '\0'),
    ("↩", "its runs; on a run: open its conversation", '\n'),
    ("Space", "on or off", ' '),
    ("r", "run it now, without its check", 'r'),
    ("n", "a new schedule", 'n'),
    ("e", "change it", 'e'),
    ("y", "copy its prompt, or a run's answer", 'y'),
    ("d", "delete it", 'd'),
    ("f", "schedules.toml in the editor", 'f'),
    ("q", "close", 'q'),
];

/// What the empty screen offers to start from: name, when, prompt.
const EXAMPLES: [(&str, &str, &str); 3] = [
    (
        "Review yesterday's commits",
        "weekdays 09:00",
        "Look through the commits of yesterday and tell me what looks wrong or risky.",
    ),
    (
        "Run the tests and fix what fails",
        "daily 18:30",
        "Run the tests. If any of them fail, find the cause, fix it and run them again.",
    ),
    (
        "Check for outdated dependencies",
        "mon 10:00",
        "List the dependencies that have newer versions and what updating them would \
         change. Don't update anything.",
    ),
];

/// The choices for when, as the form names them.
const WHENS: [&str; 5] = ["Every Day", "Weekdays", "Weekly", "Hourly", "Custom"];

/// Which of them a text is.
fn when_kind(text: &str) -> Option<usize> {
    let words: Vec<&str> = text.split_whitespace().collect();
    match words.as_slice() {
        [_, _, _, _, _] => Some(4),
        [w, ..] => ["daily", "weekdays", "weekly", "hourly"]
            .iter()
            .position(|k| w.eq_ignore_ascii_case(k)),
        [] => None,
    }
}

/// A valid text for a choice, at the time the old one says.
fn when_text(kind: usize, old: &str) -> String {
    let at = old.split_whitespace().last();
    let at = at.filter(|t| When::parse(&format!("daily {t}")).is_ok());
    let at = at.unwrap_or("09:00");
    match kind {
        0 => format!("daily {at}"),
        1 => format!("weekdays {at}"),
        2 => format!("weekly mon {at}"),
        3 => "hourly :00".into(),
        _ => {
            let (h, m) = at.split_once(':').unwrap_or(("9", "0"));
            let number = |t: &str| t.parse::<u32>().unwrap_or(0);
            format!("{} {} * * 1-5", number(m), number(h))
        }
    }
}

fn field(text: &str) -> Field {
    let mut f = Field::default();
    f.insert(text);
    f
}

impl Form {
    fn of(s: Schedule, old: bool) -> Form {
        Form {
            name: field(&s.name),
            when: field(&s.when),
            folder: field(&s.folder),
            prompt: field(s.prompt.trim_end()),
            start: field(&s.start),
            check: field(&s.check),
            late: field(&s.late.to_string()),
            agent: s.agent.clone(),
            worktree: s.worktree,
            on: s.on,
            at: Part::Name,
            touched: false,
            old: old.then_some(s),
        }
    }

    fn text(&mut self, p: Part) -> Option<&mut Field> {
        Some(match p {
            Part::Name => &mut self.name,
            Part::When => &mut self.when,
            Part::Folder => &mut self.folder,
            Part::Prompt => &mut self.prompt,
            Part::Start => &mut self.start,
            Part::Check => &mut self.check,
            Part::Late => &mut self.late,
            Part::Agent | Part::Worktree | Part::Save | Part::On => return None,
        })
    }

    fn parts(&self) -> Vec<Part> {
        use Part::*;
        let mut all = vec![Name, When, Agent, Folder, Prompt, Worktree];
        all.extend(self.worktree.then_some(Start));
        // The switch stands above the name: after Save comes round to it.
        all.extend([Check, Late, Save, On]);
        all
    }

    fn schedule(&self) -> Result<Schedule, String> {
        let line = |f: &Field| f.text().trim().to_string();
        let late = line(&self.late);
        let bad = |_| format!("{late}: how many minutes late is a number");
        Ok(Schedule {
            name: line(&self.name),
            when: line(&self.when),
            folder: line(&self.folder),
            agent: self.agent.clone(),
            prompt: line(&self.prompt),
            worktree: self.worktree,
            on: self.on,
            start: line(&self.start),
            check: line(&self.check),
            late: late.parse().map_err(bad)?,
            ..self.old.clone().unwrap_or_default()
        })
    }
}

impl View {
    pub fn new(home: PathBuf, here: PathBuf) -> View {
        View {
            cmds: Vec::new(),
            colors: Colors::default(),
            now: 0,
            zone: Zone::Local,
            home,
            here,
            agents: Vec::new(),
            busy: false,
            all: Vec::new(),
            bad: Vec::new(),
            runs: Vec::new(),
            open: None,
            cursor: None,
            index: 0,
            form: None,
            mode: Mode::Browse,
            message: None,
            top: 0,
            total: 0,
            follow: true,
            size: (80, 24),
            hits: Vec::new(),
            pointer: None,
            presses: Presses::default(),
            help_top: 0,
        }
    }

    pub fn say(&mut self, text: impl Into<String>, bad: bool) {
        self.message = Some((text.into(), bad, Instant::now()));
    }

    /// When the message goes away.
    pub fn wake(&self) -> Option<Duration> {
        let (_, _, at) = self.message.as_ref()?;
        Some(NOTE_FOR.saturating_sub(at.elapsed()))
    }

    /// The agents of this computer; a form that was open already gets one.
    pub fn set_agents(&mut self, agents: Vec<Listed>) {
        self.agents = agents;
        if let (Some(f), Some(a)) = (&mut self.form, self.agents.first())
            && f.agent.is_empty()
        {
            f.agent = a.id.clone();
        }
    }

    pub fn set(&mut self, all: Vec<Schedule>, bad: Vec<String>, runs: Vec<Run>) {
        (self.all, self.bad, self.runs) = (all, bad, runs);
    }

    /// The form is saved; the cursor goes to what it made.
    pub fn saved(&mut self, name: &str) {
        self.form = None;
        self.cursor = Some(Item::Schedule(name.into()));
        self.open = Some(name.into());
        self.follow = true;
    }

    /// Something to fill in: a schedule there is, or a new one.
    pub fn edit(&mut self, name: Option<&str>) {
        let old = name.and_then(|n| self.all.iter().find(|s| s.name == n));
        self.top = 0;
        self.form = Some(match old {
            Some(s) => Form::of(s.clone(), true),
            None => {
                let agent = self.agents.first().map(|a| a.id.clone());
                let new = Schedule {
                    folder: self.short(&self.here),
                    agent: agent.unwrap_or_default(),
                    ..Schedule::default()
                };
                Form::of(new, false)
            }
        });
    }

    fn short(&self, dir: &std::path::Path) -> String {
        match dir.strip_prefix(&self.home) {
            Ok(d) if d.as_os_str().is_empty() => "~".into(),
            Ok(d) => format!("~/{}", d.display()),
            Err(_) => dir.display().to_string(),
        }
    }

    fn agent_name(&self, id: &str) -> String {
        let known = self.agents.iter().find(|a| a.id == id);
        known.map_or_else(|| crate::agents::display_name(id), |a| a.name.clone())
    }

    fn items(&self) -> Vec<Item> {
        let mut out = Vec::new();
        for s in &self.all {
            out.push(Item::Schedule(s.name.clone()));
            if self.open.as_ref() == Some(&s.name) {
                out.extend(self.runs_of(&s.name).map(|r| Item::Run(r.id)));
            }
        }
        out
    }

    /// The newest first.
    fn runs_of<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Run> {
        self.runs.iter().rev().filter(move |r| r.schedule == name)
    }

    /// The schedule at the cursor, also when that is on a run of it.
    fn at(&self) -> Option<&Schedule> {
        let name = match self.cursor.as_ref()? {
            Item::Schedule(name) => name,
            Item::Run(id) => &self.runs.iter().find(|r| r.id == *id)?.schedule,
        };
        self.all.iter().find(|s| s.name == *name)
    }

    // ── Keys ────────────────────────────────────────────────────────────

    pub fn key(&mut self, k: &Key) {
        self.message = None;
        let ctrl = k.mods & m::CTRL != 0;
        if ctrl && matches!(k.key, K::Char(c) if latin(c) == 'c') {
            return self.cmds.push(Cmd::Quit);
        }
        match &self.mode {
            Mode::Browse if self.form.is_some() => self.form_key(k),
            Mode::Browse => self.browse(k),
            Mode::Help => self.mode = Mode::Browse,
            Mode::Ask(..) => {
                let asked = std::mem::replace(&mut self.mode, Mode::Browse);
                match asked {
                    Mode::Ask(_, cmd) if is_yes(k) => match cmd {
                        Some(c) => self.cmds.push(c),
                        None => self.form = None,
                    },
                    _ => {}
                }
            }
        }
    }

    fn browse(&mut self, k: &Key) {
        let cmd = k.mods & m::SUPER != 0;
        let page = self.body().saturating_sub(2).max(1) as isize;
        let c = match &k.key {
            K::Up if cmd => return self.go(0),
            K::Down if cmd => return self.go(usize::MAX),
            K::Up => return self.go(self.index.saturating_sub(1)),
            K::Down => return self.go(self.index + 1),
            K::PageUp => return self.scroll(-page),
            K::PageDown => return self.scroll(page),
            K::Home => return self.go(0),
            K::End => return self.go(usize::MAX),
            K::Right => return self.fold(false),
            K::Left | K::Esc => return self.fold(true),
            K::Enter => '\n',
            K::Backspace | K::Delete => 'd',
            K::F(1) => '?',
            K::Char(c) if cmd && latin(*c) == 'c' => 'y',
            K::Char(c) if k.mods & (m::SUPER | m::CTRL) == 0 => {
                let typed = k.text.as_deref().and_then(|t| t.chars().next());
                latin(typed.unwrap_or(*c))
            }
            _ => return,
        };
        self.letter(c);
    }

    fn letter(&mut self, c: char) {
        match c {
            'j' => return self.go(self.index + 1),
            'k' => return self.go(self.index.saturating_sub(1)),
            'n' => return self.edit(None),
            'f' => return self.cmds.push(Cmd::File),
            '?' => return self.mode = Mode::Help,
            'q' => return self.cmds.push(Cmd::Quit),
            _ => {}
        }
        let Some(s) = self.at().cloned() else { return };
        let run = match self.cursor {
            Some(Item::Run(id)) => self.runs.iter().find(|r| r.id == id).cloned(),
            _ => None,
        };
        match c {
            '\n' => match run {
                Some(r) => self.cmds.push(Cmd::Open(Box::new(r))),
                None => self.fold(self.open.as_ref() == Some(&s.name)),
            },
            ' ' => self.cmds.push(Cmd::Turn(s.name, !s.on)),
            'r' => self.cmds.push(Cmd::Start(s.name)),
            'e' => self.edit(Some(&s.name)),
            'y' => {
                let text = run.map_or(s.prompt, |r| r.says);
                self.cmds.push(Cmd::Copy(text.trim().into()));
                self.say("Copied", false);
            }
            'd' => {
                let text = format!("Delete \u{201c}{}\u{201d}?", s.name);
                self.mode = Mode::Ask(text, Some(Cmd::Delete(s.name)));
            }
            _ => {}
        }
    }

    fn fold(&mut self, away: bool) {
        let Some(name) = self.at().map(|s| s.name.clone()) else {
            return;
        };
        if away {
            self.open = None;
            self.cursor = Some(Item::Schedule(name));
        } else {
            self.open = Some(name);
        }
        self.follow = true;
    }

    fn go(&mut self, to: usize) {
        let items = self.items();
        self.index = to.min(items.len().saturating_sub(1));
        self.cursor = items.into_iter().nth(self.index);
        self.follow = true;
    }

    // ── The form ────────────────────────────────────────────────────────

    fn cols(&self) -> usize {
        self.size.0.saturating_sub(LABEL + 4).clamp(16, 90)
    }

    fn form_key(&mut self, k: &Key) {
        let cols = self.cols();
        let Some(f) = &mut self.form else { return };
        let at = f.at;
        let cmd = k.mods & m::SUPER != 0;
        let shift = k.mods & m::SHIFT != 0;
        self.follow = true;
        match &k.key {
            K::Esc if f.touched => {
                let text = "Close without saving? What you wrote is lost.";
                self.mode = Mode::Ask(text.into(), None);
            }
            K::Esc => self.form = None,
            K::Tab => self.next(!shift),
            K::Enter if cmd => self.save(),
            K::Enter if matches!(at, Part::Worktree | Part::Save | Part::On) => self.press(at),
            K::Enter if at != Part::Prompt => self.next(true),
            K::Left | K::Right if at == Part::Agent => self.other_agent(k.key == K::Right),
            K::Char(' ') if f.text(at).is_none() => self.press(at),
            K::Up | K::Down => {
                let down = k.key == K::Down;
                let inside = f.text(at).is_some_and(|t| vertical(t, cols, down, shift));
                if !inside {
                    self.next(down);
                }
            }
            K::Char(c) if cmd && latin(*c) == 'c' => {
                let text = f.text(at).map(|t| t.selected().to_string());
                self.cmds.extend(text.map(Cmd::Copy));
            }
            K::Enter => {
                f.prompt.insert("\n");
                f.touched = true;
            }
            _ => {
                if let Some(t) = f.text(at)
                    && edit_key(t, k)
                {
                    f.touched = true;
                }
            }
        }
    }

    pub fn paste(&mut self, text: &str) {
        let (Mode::Browse, Some(f)) = (&self.mode, &mut self.form) else {
            return;
        };
        let at = f.at;
        let Some(t) = f.text(at) else { return };
        match at {
            Part::Prompt => t.insert(&text.replace("\r\n", "\n").replace('\r', "\n")),
            _ => t.insert(&text.split_whitespace().collect::<Vec<_>>().join(" ")),
        }
        f.touched = true;
        self.follow = true;
    }

    fn next(&mut self, down: bool) {
        let Some(f) = &mut self.form else { return };
        let all = f.parts();
        let i = all.iter().position(|p| *p == f.at).unwrap_or(0);
        let step = if down { 1 } else { all.len() - 1 };
        f.at = all[(i + step) % all.len()];
    }

    fn press(&mut self, p: Part) {
        let Some(f) = &mut self.form else { return };
        f.at = p;
        match p {
            Part::Agent => self.other_agent(true),
            Part::Worktree => {
                f.worktree = !f.worktree;
                f.touched = true;
            }
            Part::Save => self.save(),
            Part::On => {
                f.on = !f.on;
                f.touched = true;
            }
            _ => {}
        }
    }

    fn other_agent(&mut self, on: bool) {
        let Some(f) = &mut self.form else { return };
        let n = self.agents.len();
        if n == 0 {
            return self.say("Still looking for agents", false);
        }
        let i = self.agents.iter().position(|a| a.id == f.agent);
        let i = match (i, on) {
            (None, _) => 0,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        };
        f.agent = self.agents[i].id.clone();
        f.touched = true;
    }

    fn save(&mut self) {
        let Some(f) = &self.form else { return };
        if self.busy {
            return self.say("One thing at a time", false);
        }
        let old = f.old.as_ref().map(|s| s.name.clone());
        match f.schedule() {
            Ok(s) => self.cmds.push(Cmd::Save(old, Box::new(s))),
            Err(e) => self.say(e, true),
        }
    }

    // ── Mouse ───────────────────────────────────────────────────────────

    pub fn mouse(&mut self, kind: MouseKind, col: usize, row: usize) {
        match kind {
            MouseKind::WheelDown => return self.wheel(3),
            MouseKind::WheelUp => return self.wheel(-3),
            MouseKind::Press => {}
            // Moving, with a button or without one.
            MouseKind::Drag => return self.pointer = Some((col, row)),
            _ => return,
        }
        self.message = None;
        let twice = self.presses.again(col, row);
        let mut hits = self.hits.iter().rev();
        let hit = hits.find(|(r, c, _)| *r == row && c.contains(&col));
        let hit = hit.map(|h| h.2.clone());
        match (&self.mode, &hit) {
            (Mode::Browse, _) => {}
            (Mode::Help, Some(Hit::Help(c))) => {
                let c = *c;
                self.mode = Mode::Browse;
                return self.key(&press(c));
            }
            // A double click on what asked is no answer.
            (Mode::Ask(..), _) if twice => return,
            (Mode::Ask(..), Some(Hit::Yes)) => return self.key(&press('y')),
            _ => return self.mode = Mode::Browse,
        }
        match hit {
            Some(Hit::Key(c)) => self.key(&press(c)),
            Some(Hit::Turn(i)) => {
                self.go(i);
                self.key(&press(' '));
            }
            Some(Hit::Example(i)) => self.example(i),
            Some(Hit::When(i)) => self.choose_when(i),
            Some(Hit::Agent(on)) => {
                if let Some(f) = &mut self.form {
                    f.at = Part::Agent;
                }
                self.other_agent(on);
            }
            Some(Hit::Item(i)) => {
                let again = i == self.index;
                self.go(i);
                // A schedule unfolds at once, a run opens a tab.
                if again || matches!(self.cursor, Some(Item::Schedule(_))) {
                    self.letter('\n');
                }
            }
            Some(Hit::Part(p, r, x)) => {
                let cols = self.cols();
                let Some(f) = &mut self.form else { return };
                match f.text(p) {
                    Some(t) => {
                        let rows = prose(t.text(), cols);
                        let r = rows.get(r).or(rows.last()).cloned().unwrap_or(0..0);
                        let to = byte_at(t.text(), &r, col.saturating_sub(x));
                        t.place(to, false);
                        f.at = p;
                    }
                    None => self.press(p),
                }
            }
            Some(Hit::Yes | Hit::Help(_)) | None => {}
        }
    }

    /// A form filled with an example: nothing is saved before Save.
    fn example(&mut self, i: usize) {
        let Some(&(name, when, prompt)) = EXAMPLES.get(i) else {
            return;
        };
        self.edit(None);
        if let Some(f) = &mut self.form {
            f.name = field(name);
            f.when = field(when);
            f.prompt = field(prompt);
        }
    }

    fn choose_when(&mut self, kind: usize) {
        let Some(f) = &mut self.form else { return };
        f.at = Part::When;
        self.follow = true;
        if when_kind(f.when.text()) != Some(kind) {
            let text = when_text(kind, f.when.text());
            f.when.set(&text);
            f.touched = true;
        }
    }

    fn wheel(&mut self, by: isize) {
        match self.mode {
            Mode::Help => self.help_top = self.help_top.saturating_add_signed(by.signum()),
            _ => self.scroll(by),
        }
    }

    fn body(&self) -> usize {
        self.size.1.saturating_sub(3).max(1)
    }

    fn scroll(&mut self, by: isize) {
        let most = self.total.saturating_sub(self.body());
        self.top = self.top.saturating_add_signed(by).min(most);
    }

    // ── Drawing ─────────────────────────────────────────────────────────

    /// The rows of the screen and the caret's place (column, row).
    pub fn draw(&mut self, w: usize, h: usize) -> (Vec<String>, Option<(usize, usize)>) {
        let h = h.max(4);
        self.size = (w, h);
        if self.wake() == Some(Duration::ZERO) {
            self.message = None;
        }
        // The cursor stays on what it is on, wherever that is now.
        let items = self.items();
        match items.iter().position(|i| Some(i) == self.cursor.as_ref()) {
            Some(i) => self.index = i,
            None => {
                self.index = self.index.min(items.len().saturating_sub(1));
                self.cursor = items.get(self.index).cloned();
            }
        }
        self.hits.clear();
        let mut rows = vec![self.draw_head(w), Ink::new(w).done(None)];
        let page = match &self.form {
            Some(f) => Page::form(self, f, w),
            None => Page::list(self, w),
        };
        let Page {
            lines, here, caret, ..
        } = page;
        self.total = lines.len();
        let body = self.body();
        if std::mem::take(&mut self.follow) {
            if here.start < self.top {
                self.top = here.start;
            } else if here.end > self.top + body {
                self.top = (here.end - body).min(here.start);
            }
        }
        self.scroll(0);
        let caret = caret.filter(|(_, r)| (self.top..self.top + body).contains(r));
        let caret = caret.map(|(x, r)| (x, r - self.top + rows.len()));
        for line in lines.into_iter().skip(self.top).take(body) {
            let row = rows.len();
            let hits = line.hits.into_iter().map(|(c, hit)| (row, c, hit));
            self.hits.extend(hits);
            rows.push(line.text);
        }
        rows.resize_with(h - 1, || Ink::new(w).done(None));
        rows.push(self.draw_foot(w, h - 1));
        if let Mode::Help = self.mode {
            let hits = put_help(&mut rows, w, &self.colors, KEYS, &mut self.help_top);
            let hits = hits.into_iter().map(|(r, c, k)| (r, c, Hit::Help(k)));
            self.hits.extend(hits);
        } else {
            self.help_top = 0;
        }
        let browse = matches!(self.mode, Mode::Browse);
        light(
            &mut rows,
            &self.hits,
            self.pointer,
            &self.colors,
            |h| match h {
                Hit::Help(_) | Hit::Yes => true,
                // A field isn't a button.
                Hit::Part(p, ..) => browse && !is_text(*p),
                _ => browse,
            },
        );
        let caret = caret.filter(|_| matches!(self.mode, Mode::Browse));
        (rows, caret)
    }

    fn draw_head(&mut self, w: usize) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let mut ink = Ink::new(w);
        let title = match &self.form {
            None => " Schedules".to_string(),
            Some(Form { old: None, .. }) => " New schedule".into(),
            Some(Form { old: Some(s), .. }) => format!(" {}", s.name),
        };
        ink.put(&head(&title, w.saturating_sub(1)), "1", bg);
        let button = " New  n ";
        if self.form.is_none() && ink.col + cells(button) + 2 < w {
            ink.to(w - cells(button) - 1, bg);
            let from = ink.col;
            ink.put(button, "1;30;43", None);
            self.hits.push((0, from..ink.col, Hit::Key('n')));
        }
        ink.done(bg)
    }

    fn draw_foot(&mut self, w: usize, row: usize) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let mut ink = Ink::new(w);
        if let Mode::Ask(text, _) = &self.mode {
            let (yes, _) = put_question(&mut ink, w, text, "1;33", bg, &self.colors);
            self.hits.push((row, yes, Hit::Yes));
            return ink.done(bg);
        }
        if let Some((text, bad, _)) = &self.message {
            put_message(&mut ink, w, text, if *bad { "31" } else { ACCENT }, bg);
            return ink.done(bg);
        }
        if self.busy {
            ink.put(" Saving: the window may ask something…", ACCENT, bg);
            return ink.done(bg);
        }
        // A form has no list of keys: it would type them.
        let more = self.form.is_none().then_some(Hit::Key('?'));
        let hits = put_buttons(&mut ink, &self.buttons(), more, &self.colors, bg);
        self.hits.extend(hits.into_iter().map(|(c, h)| (row, c, h)));
        ink.done(bg)
    }

    /// What can be done now, the most wanted first.
    fn buttons(&self) -> Vec<Button<Hit>> {
        let key = |label: &str, key, c| Button::new(label, key, Hit::Key(c));
        if let Some(f) = &self.form {
            let mut all = vec![
                Button::new("Save", "⌘↩", Hit::Part(Part::Save, 0, 0)).main(),
                key("Cancel", "Esc", '\x1b'),
            ];
            if f.at == Part::Agent {
                all.push(key("Previous Agent", "←", '←'));
                all.push(key("Next Agent", "→", '→'));
            }
            return all;
        }
        let new = key("New Schedule", "n", 'n');
        let mut all = Vec::new();
        match (self.at(), &self.cursor) {
            (Some(s), Some(at)) => {
                let turn = if s.on { "Turn Off" } else { "Turn On" };
                let turn = key(turn, "Space", ' ');
                let run_now = key("Run Now", "r", 'r');
                let edit = key("Edit", "e", 'e');
                let delete = key("Delete", "d", 'd').danger();
                if let Item::Run(id) = at {
                    all.push(key("Open", "↩", '\n').main());
                    all.push(run_now);
                    if self.runs.iter().any(|r| r.id == *id && !r.says.is_empty()) {
                        all.push(key("Copy Answer", "y", 'y'));
                    }
                    all.push(key("Hide Runs", "←", '←'));
                    all.extend([turn, edit, delete]);
                } else {
                    all.extend([run_now.main(), turn, edit, delete]);
                    let open = self.open.as_ref() == Some(&s.name);
                    let runs = if open { "Hide Runs" } else { "Show Runs" };
                    all.push(key(runs, "↩", '\n'));
                    all.push(key("Copy Prompt", "y", 'y'));
                }
                all.push(new);
            }
            _ => all.push(new.main()),
        }
        all.extend([
            key("Edit File", "f", 'f'),
            key("Help", "?", '?'),
            key("Close", "q", 'q'),
        ]);
        all
    }
}

/// Whether text is typed into this part of the form.
fn is_text(p: Part) -> bool {
    !matches!(p, Part::Agent | Part::Worktree | Part::Save | Part::On)
}

/// Columns before a field of the form.
const LABEL: usize = 12;

fn color(how: How) -> &'static str {
    match how {
        How::Starting | How::Working => ACCENT,
        How::Waiting => "1;33",
        How::Done => "32",
        How::Failed => "31",
        How::Started | How::Stopped | How::Skipped | How::Missed => DIM,
    }
}

struct Line {
    text: String,
    hits: Vec<(Range<usize>, Hit)>,
}

/// All rows; the screen shows a part of them.
struct Page<'a> {
    v: &'a View,
    w: usize,
    lines: Vec<Line>,
    /// The rows to keep in sight.
    here: Range<usize>,
    caret: Option<(usize, usize)>,
}

impl<'a> Page<'a> {
    fn new(v: &'a View, w: usize) -> Page<'a> {
        Page {
            v,
            w,
            lines: Vec::new(),
            here: 0..0,
            caret: None,
        }
    }

    fn put(&mut self, ink: Ink, bg: Option<crate::tui::Rgb>, hits: Vec<(Range<usize>, Hit)>) {
        let text = ink.done(bg);
        self.lines.push(Line { text, hits });
    }

    fn text(&mut self, from: usize, text: &str, code: &str) {
        for r in prose(text, self.w.saturating_sub(from + 2).max(8)) {
            let mut ink = Ink::new(self.w);
            ink.to(from, None);
            ink.put(text[r].trim_end(), code, None);
            self.put(ink, None, Vec::new());
        }
    }

    fn blank(&mut self) {
        self.put(Ink::new(self.w), None, Vec::new());
    }

    fn list(v: &'a View, w: usize) -> Page<'a> {
        let mut p = Page::new(v, w);
        for b in &v.bad {
            p.text(2, &format!("schedules.toml: {b}"), "31");
        }
        if !v.bad.is_empty() {
            p.text(2, "f opens the file", DIM);
            p.blank();
        }
        if v.all.is_empty() && v.bad.is_empty() {
            p.empty();
        }
        let mut i = 0;
        for s in &v.all {
            p.schedule(s, i);
            i += 1;
            if v.open.as_ref() != Some(&s.name) {
                continue;
            }
            p.details(s);
            let mut none = true;
            for r in v.runs_of(&s.name) {
                p.run(r, i);
                i += 1;
                none = false;
            }
            if none {
                p.text(6, "It hasn't run yet", DIM);
            }
            p.blank();
        }
        p
    }

    fn empty(&mut self) {
        self.text(2, "No schedules yet", "1");
        self.blank();
        let what = "A schedule gives an agent your prompt at a time you choose,";
        self.text(2, what, DIM);
        self.text(2, "and keeps what came of each run.", DIM);
        self.blank();
        let new = [Button::new("New Schedule", "n", Hit::Key('n')).main()];
        let mut ink = Ink::new(self.w);
        ink.to(1, None);
        let hits = put_buttons(&mut ink, &new, None, &self.v.colors, None);
        self.put(ink, None, hits);
        self.blank();
        self.text(2, "Or start from an example:", DIM);
        let chip = Some(self.v.colors.chip());
        for (i, (name, when, _)) in EXAMPLES.iter().enumerate() {
            let mut ink = Ink::new(self.w);
            ink.to(2, None);
            let from = ink.col;
            let name = head(name, self.w.saturating_sub(6));
            ink.put(&format!(" {name} "), "", chip);
            let hits = vec![(from..ink.col, Hit::Example(i))];
            let when = format!("  {when}");
            if ink.col + cells(&when) < self.w {
                ink.put(&when, DIM, None);
            }
            self.put(ink, None, hits);
        }
    }

    fn schedule(&mut self, s: &Schedule, i: usize) {
        let v = self.v;
        let lit = i == v.index && !v.all.is_empty();
        let bg = lit.then(|| mix(v.colors.bg, v.colors.fg, 0.12));
        let from = self.lines.len();
        let mut ink = Ink::new(self.w);
        let open = v.open.as_ref() == Some(&s.name);
        ink.put(if open { " ▾ " } else { " ▸ " }, DIM, bg);
        let from_switch = ink.col;
        let (state, code) = match s.on {
            true => ("● On ", "32"),
            false => ("○ Off", DIM),
        };
        ink.put(state, code, bg);
        let switch = from_switch..ink.col;
        ink.put("  ", "", bg);
        let when = When::parse(&s.when);
        let next = match &when {
            Ok(w) if s.on => match w.next(v.now, v.zone) {
                Some(t) => format!("next {}", moment(t, v.now, v.zone)),
                None => "never".into(),
            },
            _ => "off".into(),
        };
        let words = when.map_or(s.when.clone(), |w| w.words());
        let time = format!("{words} · {next}");
        // For the rows under the name, which start further left.
        let under = self.w.saturating_sub(7);
        let room = self.w.saturating_sub(ink.col + 2);
        // A cron line can be long: then it gets a row of its own.
        let wide = room > 60 && room > cells(&time) + 20;
        let name = if wide { room - cells(&time) - 2 } else { room };
        ink.put(&head(&s.name, name), "1", bg);
        if wide {
            ink.to(self.w - cells(&time) - 2, bg);
            ink.put(&time, DIM, bg);
        }
        let all = 0..self.w;
        let hits = vec![(all.clone(), Hit::Item(i)), (switch, Hit::Turn(i))];
        self.put(ink, bg, hits);
        if !wide {
            let mut ink = Ink::new(self.w);
            ink.to(5, bg);
            ink.put(&head(&time, under), DIM, bg);
            self.put(ink, bg, vec![(all.clone(), Hit::Item(i))]);
        }
        // Who, where, and how it went; that comes first when it is narrow.
        let mut ink = Ink::new(self.w);
        ink.to(5, bg);
        let last = v.runs_of(&s.name).next();
        let last = last.map(|r| (r.how, format!(" {}", moment(r.started, v.now, v.zone))));
        let long = last
            .as_ref()
            .map_or(0, |(h, at)| cells(h.word()) + cells(at) + 3);
        let agent = v.agent_name(&s.agent);
        let left = under.saturating_sub(long);
        let folder = tail(
            &v.short(&s.dir()),
            left.saturating_sub(cells(&agent) + 3).min(40),
        );
        let who = match cells(&folder) {
            0..4 => agent,
            _ => format!("{agent} · {folder}"),
        };
        ink.put(&head(&who, left), DIM, bg);
        if let Some((how, at)) = last {
            ink.put(" · ", DIM, bg);
            ink.put(how.word(), color(how), bg);
            let left = self.w.saturating_sub(ink.col + 2);
            ink.put(&head(&at, left), DIM, bg);
        }
        self.put(ink, bg, vec![(all, Hit::Item(i))]);
        if lit {
            self.here = from..self.lines.len();
        }
    }

    fn details(&mut self, s: &Schedule) {
        let prompt = s.prompt.split_whitespace().collect::<Vec<_>>().join(" ");
        let cols = self.w.saturating_sub(8).max(8);
        self.text(6, &head(&prompt, cols * 3), "");
        let start = match s.start.trim() {
            "" => String::new(),
            from => format!(" from {from}"),
        };
        if s.worktree {
            self.text(6, &format!("Every run in a new worktree{start}"), DIM);
        }
        if !s.check.trim().is_empty() {
            self.text(
                6,
                &format!("Only if this ends well: {}", s.check.trim()),
                DIM,
            );
        }
        // Buttons act on the schedule at the cursor: only its own has them.
        if self.v.at().is_none_or(|at| at.name != s.name) {
            return;
        }
        let turn = if s.on { "Turn Off" } else { "Turn On" };
        let all = [
            Button::new("Run Now", "r", Hit::Key('r')),
            Button::new(turn, "Space", Hit::Key(' ')),
            Button::new("Edit", "e", Hit::Key('e')),
            Button::new("Delete", "d", Hit::Key('d')).danger(),
        ];
        let mut ink = Ink::new(self.w);
        ink.to(5, None);
        let more = Some(Hit::Key('?'));
        let hits = put_buttons(&mut ink, &all, more, &self.v.colors, None);
        self.put(ink, None, hits);
    }

    fn run(&mut self, r: &Run, i: usize) {
        let v = self.v;
        let lit = i == v.index;
        let bg = lit.then(|| mix(v.colors.bg, v.colors.fg, 0.12));
        let from = self.lines.len();
        let mut ink = Ink::new(self.w);
        ink.to(6, bg);
        ink.put(&moment(r.started, v.now, v.zone), "", bg);
        ink.to(23, bg);
        ink.put(r.how.word(), color(r.how), bg);
        ink.to(34, bg);
        let long = match r.ended {
            _ if r.times > 1 => format!("{} times", r.times),
            _ if matches!(r.how, How::Skipped | How::Missed) => String::new(),
            Some(end) => took(end - r.started),
            None if r.how == How::Started => String::new(),
            None => took(v.now - r.started),
        };
        ink.put(&long, DIM, bg);
        ink.to(46, bg);
        let room = self.w.saturating_sub(ink.col + 2);
        let says = match r.says.is_empty() {
            true if r.how == How::Started => "This agent doesn't tell how it gets on",
            _ => &r.says,
        };
        let hit = |p: &Page| vec![(0..p.w, Hit::Item(i))];
        ink.put(&head(says, room), if lit { "" } else { DIM }, bg);
        let hits = hit(self);
        self.put(ink, bg, hits);
        // The whole of it for the one at the cursor.
        let branch = match r.branch.as_str() {
            "" => String::new(),
            b => format!("Branch {b}"),
        };
        let rest = if cells(says) > room { says } else { "" };
        for (text, code) in [(rest, ""), (&r.note, ACCENT), (&branch, DIM)] {
            if !lit || text.is_empty() {
                continue;
            }
            for row in prose(text, self.w.saturating_sub(10).max(8)) {
                let mut ink = Ink::new(self.w);
                ink.to(8, bg);
                ink.put(text[row].trim_end(), code, bg);
                let hits = hit(self);
                self.put(ink, bg, hits);
            }
        }
        if lit {
            self.here = from..self.lines.len();
        }
    }

    // ── The form ────────────────────────────────────────────────────────

    fn form(v: &'a View, f: &'a Form, w: usize) -> Page<'a> {
        let mut p = Page::new(v, w);
        let (state, code) = match f.on {
            true => ("● On", "32"),
            false => ("○ Off", ""),
        };
        p.button(f, Part::On, "Schedule", state, code);
        p.blank();
        p.field(f, Part::Name, "Name", &f.name, 1);
        p.blank();
        p.field(f, Part::When, "When", &f.when, 1);
        let (text, code) = match When::parse(f.when.text()) {
            Ok(when) => {
                let next = when.next(v.now, v.zone);
                let next = next.map_or("never".into(), |t| moment(t, v.now, v.zone));
                (format!("{} · next {next}", when.words()), DIM)
            }
            Err(e) => (e, "31"),
        };
        p.whens(when_kind(f.when.text()));
        p.text(LABEL + 1, &text, code);
        if f.at == Part::When {
            let how = "daily 09:00, weekdays 09:00, mon,thu 18:30, hourly :15 or cron: 0 9 * * 1-5";
            p.text(LABEL + 1, how, DIM);
        }
        p.blank();
        p.agent(f);
        p.blank();
        p.field(f, Part::Folder, "Folder", &f.folder, 1);
        p.blank();
        p.field(f, Part::Prompt, "Prompt", &f.prompt, 5);
        p.blank();
        let tick = if f.worktree { "☑" } else { "☐" };
        let text = format!("{tick} Every run in a new worktree");
        p.button(f, Part::Worktree, "", &text, "");
        if f.worktree {
            p.blank();
            p.field(f, Part::Start, "From", &f.start, 1);
            let what = "A branch such as origin/main; blank: what the folder has checked out";
            p.text(LABEL + 1, what, DIM);
        }
        p.blank();
        p.field(f, Part::Check, "Only if", &f.check, 1);
        let what = "A command in the folder that has to end well first; blank: always";
        p.text(LABEL + 1, what, DIM);
        p.blank();
        p.field(f, Part::Late, "Late", &f.late, 1);
        let what = "So many minutes late it still runs when the computer was asleep";
        p.text(LABEL + 1, what, DIM);
        p.blank();
        p.save(f);
        p
    }

    /// The choices for when, on as many rows as they take.
    fn whens(&mut self, chosen: Option<usize>) {
        let mut ink = Ink::new(self.w);
        ink.to(LABEL, None);
        let mut hits = Vec::new();
        for (i, text) in WHENS.iter().enumerate() {
            if ink.col + cells(text) + 3 > self.w && !hits.is_empty() {
                self.put(ink, None, std::mem::take(&mut hits));
                ink = Ink::new(self.w);
                ink.to(LABEL, None);
            }
            let from = ink.col;
            let shade = if chosen == Some(i) { 0.34 } else { 0.16 };
            let chip = Some(mix(self.v.colors.bg, self.v.colors.fg, shade));
            let mark = if chosen == Some(i) { "1" } else { "" };
            ink.put(&format!(" {text} "), mark, chip);
            hits.push((from..ink.col, Hit::When(i)));
            ink.put(" ", "", None);
        }
        self.put(ink, None, hits);
    }

    /// ‹ name ›: the arrows go through the agents, the name to the next.
    fn agent(&mut self, f: &Form) {
        let name = self.v.agent_name(&f.agent);
        let name = head(&name, self.w.saturating_sub(LABEL + 7).max(4));
        self.button(f, Part::Agent, "Agent", &format!("‹ {name} ›"), "");
        if let Some(line) = self.lines.last_mut()
            && let Some((all, _)) = line.hits.first().cloned()
            && all.len() > 6
        {
            line.hits.extend([
                (all.start..all.start + 3, Hit::Agent(false)),
                (all.end - 3..all.end, Hit::Agent(true)),
            ]);
        }
    }

    fn save(&mut self, f: &Form) {
        let buttons = [
            Button::new("Save", "⌘↩", Hit::Part(Part::Save, 0, 0)).main(),
            Button::new("Cancel", "Esc", Hit::Key('\x1b')),
        ];
        let mut ink = Ink::new(self.w);
        // Narrow: from the edge, so that both fit.
        ink.to(LABEL.min(self.w.saturating_sub(18)).saturating_sub(1), None);
        if f.at == Part::Save {
            ink.put("▌", ACCENT, None);
            self.here = self.lines.len()..self.lines.len() + 1;
        }
        let hits = put_buttons(&mut ink, &buttons, None, &self.v.colors, None);
        self.put(ink, None, hits);
    }

    fn label(&self, ink: &mut Ink, name: &str, here: bool) {
        ink.put(&format!("  {name}"), if here { "1" } else { DIM }, None);
        ink.to(LABEL, None);
    }

    fn button(&mut self, f: &Form, part: Part, name: &str, text: &str, code: &str) {
        let here = f.at == part;
        let shade = if here { 0.30 } else { 0.16 };
        let chip = Some(mix(self.v.colors.bg, self.v.colors.fg, shade));
        let mut ink = Ink::new(self.w);
        self.label(&mut ink, name, here);
        let from = ink.col;
        let mark = if here { "▌" } else { " " };
        ink.put(&format!("{mark}{text} "), code, chip);
        let hits = vec![(from..ink.col, Hit::Part(part, 0, 0))];
        if here {
            self.here = self.lines.len()..self.lines.len() + 1;
        }
        self.put(ink, None, hits);
    }

    fn field(&mut self, f: &Form, part: Part, name: &str, field: &Field, least: usize) {
        let cols = self.v.cols();
        let here = f.at == part;
        let shade = if here { 0.13 } else { 0.06 };
        let bg = Some(mix(self.v.colors.bg, self.v.colors.fg, shade));
        let rows = prose(field.text(), cols);
        let (caret_row, x) = caret_at(field.text(), &rows, field.caret());
        for i in 0..rows.len().max(least) {
            let mut ink = Ink::new(self.w);
            self.label(&mut ink, if i == 0 { name } else { "" }, here);
            ink.put(" ", "", bg);
            if here && i == caret_row {
                let row = self.lines.len();
                self.caret = Some((ink.col + x, row));
                self.here = row..row + 1;
            }
            if let Some(r) = rows.get(i) {
                put_row(&mut ink, field, r, bg);
            }
            ink.to(LABEL + cols + 2, bg);
            let hits = vec![(0..self.w, Hit::Part(part, i, LABEL + 1))];
            self.put(ink, None, hits);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::store::tests::schedule;
    use super::*;
    use crate::tui::plain;

    /// 2026-12-23, a Wednesday, at 12:00.
    const NOON: i64 = 1_798_027_200;
    const HOUR: i64 = 3600;

    struct Bench {
        v: View,
        w: usize,
    }

    impl Bench {
        fn new() -> Bench {
            let mut v = View::new("/home/me".into(), "/home/me/app".into());
            (v.now, v.zone) = (NOON, Zone::Utc);
            v.agents = ["claude", "codex"]
                .map(|id| Listed {
                    id: id.into(),
                    name: crate::agents::display_name(id),
                    agent: id.into(),
                    there: true,
                })
                .into();
            Bench { v, w: 100 }
        }

        fn full() -> Bench {
            let mut b = Bench::new();
            let mut a = schedule("Morning review", "weekdays 09:00");
            a.folder = "/home/me/app".into();
            a.prompt = "Look through the commits of yesterday\nand tell what is odd".into();
            a.check = "git log --since=yesterday | grep .".into();
            let mut night = schedule("Night", "daily 02:00");
            (night.on, night.worktree, night.start) = (false, true, "origin/main".into());
            let run = |id: u64, how: How, away: i64, says: &str| Run {
                id,
                schedule: "Morning review".into(),
                how,
                started: NOON + away,
                ended: Some(NOON + away + 250),
                says: says.into(),
                ..Run::default()
            };
            let mut skipped = run(1, How::Skipped, -27 * HOUR, "The check said no");
            skipped.times = 3;
            let mut done = run(2, How::Done, -3 * HOUR, "All is well");
            (done.branch, done.note) = ("morning-1".into(), "Without the setup".into());
            b.v.set(vec![a, night], Vec::new(), vec![skipped, done]);
            b
        }

        fn rows(&mut self) -> Vec<String> {
            let (rows, _) = self.v.draw(self.w, 40);
            crate::appview::tests::keep(&rows, self.w);
            for r in &rows {
                assert!(cells(&plain(r)) <= self.w, "{r}");
            }
            rows.iter()
                .map(|r| plain(r).trim_end().to_string())
                .collect()
        }

        fn text(&mut self) -> String {
            self.rows().join("\n")
        }

        fn press(&mut self, k: K, mods: u8) {
            let text = match &k {
                K::Char(c) if mods & !m::SHIFT == 0 => Some(c.to_string()),
                _ => None,
            };
            self.v.key(&Key { key: k, mods, text });
        }

        fn keys(&mut self, text: &str) {
            for c in text.chars() {
                match c {
                    '\n' => self.press(K::Enter, 0),
                    '\t' => self.press(K::Tab, 0),
                    c => self.press(K::Char(c), 0),
                }
            }
        }

        fn click(&mut self, what: &str) {
            let rows = self.rows();
            let (y, line) = rows
                .iter()
                .enumerate()
                .find(|(_, r)| r.contains(what))
                .unwrap();
            let x = cells(&line[..line.find(what).unwrap()]);
            self.v.mouse(MouseKind::Press, x + 1, y);
        }

        fn did(&mut self) -> Vec<Cmd> {
            std::mem::take(&mut self.v.cmds)
        }
    }

    #[test]
    fn pictures_as_interface() {
        let mut b = Bench::full();
        let (rows, _) = b.v.draw(110, 26);
        crate::appview::tests::picture("app-schedules", &rows, 110);
        b.v.mode = Mode::Help;
        let (rows, _) = b.v.draw(110, 26);
        crate::appview::tests::picture("app-schedules-keys", &rows, 110);
    }

    #[test]
    fn shows_schedules_and_their_runs() {
        let mut b = Bench::full();
        let rows = b.rows();
        assert!(rows[2].starts_with(" ▸ ● On   Morning review"), "{rows:#?}");
        assert!(rows[2].ends_with("Weekdays at 09:00 · next tomorrow 09:00"));
        assert_eq!(rows[3], "     Claude Code · ~/app · done today 09:00");
        assert!(rows[4].ends_with("Every day at 02:00 · off"));
        b.press(K::Enter, 0);
        let text = b.text();
        assert!(text.contains("yesterday and tell what is odd"), "{text}");
        assert!(text.contains("Only if this ends well: git log"));
        let run = "      today 09:00      done       4 min       All is well\n";
        assert!(text.contains(run), "{text}");
        assert!(text.contains("yesterday 09:00  skipped    3 times     The check said no"));
        assert!(!text.contains("Branch"));
        // The one at the cursor tells more.
        b.press(K::Down, 0);
        let text = b.text();
        assert!(
            text.contains("        Without the setup\n        Branch morning-1"),
            "{text}"
        );
        b.press(K::Enter, 0);
        assert!(matches!(&b.did()[..], [Cmd::Open(r)] if r.id == 2));
        // Back to the schedule, folded.
        b.press(K::Left, 0);
        assert!(!b.text().contains("All is well"));
        b.press(K::Down, 0);
        b.keys("\n");
        let text = b.text();
        assert!(
            text.contains("Every run in a new worktree from origin/main"),
            "{text}"
        );
        assert!(text.contains("It hasn't run yet"));
        // Narrow: nothing overlaps.
        b.w = 44;
        let text = b.text();
        assert!(
            text.contains("Claude Code · …app · done today 09:00"),
            "{text}"
        );
        assert!(
            text.contains(" ▾ ○ Off  Night\n     Every day at 02:00 · off"),
            "{text}"
        );
    }

    #[test]
    fn empty_and_broken() {
        let mut b = Bench::new();
        assert!(b.text().contains("No schedules yet"));
        b.keys("r d\n");
        assert_eq!(b.did(), []);
        b.v.set(Vec::new(), vec!["a: often: like".into()], Vec::new());
        assert!(b.text().contains("schedules.toml: a: often: like"));
        b.keys("f");
        assert_eq!(b.did(), [Cmd::File]);
    }

    #[test]
    fn keys_and_clicks_do_the_same() {
        let mut b = Bench::full();
        b.rows();
        let name = || "Morning review".to_string();
        b.keys(" r");
        assert_eq!(b.did(), [Cmd::Turn(name(), false), Cmd::Start(name())]);
        b.keys("в");
        assert!(b.text().contains("Delete \u{201c}Morning review\u{201d}?"));
        b.keys("n");
        assert_eq!(b.did(), []);
        b.keys("dy");
        assert_eq!(b.did(), [Cmd::Delete(name())]);
        // Buttons belong to the unfolded one, also from a run of it.
        b.click("Night");
        b.click("Turn On");
        assert_eq!(b.did(), [Cmd::Turn("Night".into(), true)]);
        b.click("Morning review");
        b.click("skipped");
        assert_eq!(b.did(), [], "a click only shows it");
        b.click("Run Now");
        assert_eq!(b.did(), [Cmd::Start(name())]);
        b.click("skipped");
        assert!(matches!(&b.did()[..], [Cmd::Open(r)] if r.id == 1));
        b.click("New  n");
        assert!(b.text().contains("New schedule"));
    }

    #[test]
    fn makes_one_in_the_form() {
        let mut b = Bench::new();
        b.keys("n");
        let text = b.text();
        assert!(
            text.contains("Weekdays at 09:00 · next tomorrow 09:00"),
            "{text}"
        );
        assert!(text.contains("‹ Claude Code ›") && text.contains("~/app"));
        b.keys("Tests\t");
        b.press(K::Char('a'), m::SUPER);
        b.keys("often");
        assert!(b.text().contains("often: like `weekdays 09:00`"));
        b.press(K::Char('a'), m::SUPER);
        b.v.paste("daily\n10:00");
        b.keys("\t");
        b.press(K::Right, 0);
        b.keys("\t\tRun all\ntests");
        assert!(!b.text().contains("From"));
        b.keys("\t \torigin/main\ttest -f go\t");
        b.press(K::Char('a'), m::SUPER);
        b.keys("x");
        b.press(K::Enter, m::SUPER);
        assert_eq!(b.did(), []);
        assert!(b.text().contains("x: how many minutes late is a number"));
        b.press(K::Char('a'), m::SUPER);
        b.keys("5\t");
        b.press(K::Enter, 0);
        let made = Schedule {
            name: "Tests".into(),
            when: "daily 10:00".into(),
            folder: "~/app".into(),
            agent: "codex".into(),
            prompt: "Run all\ntests".into(),
            worktree: true,
            start: "origin/main".into(),
            check: "test -f go".into(),
            late: 5,
            ..Schedule::default()
        };
        assert_eq!(b.did(), [Cmd::Save(None, Box::new(made.clone()))]);
        // What was written isn't lost by a slip.
        b.press(K::Esc, 0);
        assert!(b.text().contains("Close without saving?"));
        b.keys("n");
        assert!(b.text().contains("New schedule"));
        b.v.set(vec![made], Vec::new(), Vec::new());
        b.v.saved("Tests");
        assert!(b.text().contains(" ▾ ● On   Tests"));
    }

    #[test]
    fn changes_one_and_keeps_the_rest() {
        let mut b = Bench::full();
        b.rows();
        b.v.all[0].setup = "abc".into();
        b.v.all[0].on = false;
        b.keys("e");
        b.click("Look through");
        b.keys("!");
        b.press(K::Enter, m::SUPER);
        let did = b.did();
        let [Cmd::Save(Some(old), s)] = &did[..] else {
            panic!("{did:?}");
        };
        assert_eq!(old, "Morning review");
        assert_eq!((s.setup.as_str(), s.on), ("abc", false));
        assert!(s.prompt.starts_with("L!ook") || s.prompt.starts_with("!Look"));
        // Nothing was touched: it just closes.
        b.press(K::Esc, 0);
        b.keys("y");
        b.keys("e");
        b.press(K::Esc, 0);
        assert!(b.text().contains("Schedules"));
        assert!(!b.text().contains("Close without"));
    }

    /// The footer: the last row of the 40.
    fn foot(b: &mut Bench) -> String {
        b.rows().pop().unwrap()
    }

    /// Clicks a button of the footer.
    fn button(b: &mut Bench, what: &str) {
        let line = foot(b);
        let at = line
            .find(what)
            .unwrap_or_else(|| panic!("no {what}: {line}"));
        b.v.mouse(MouseKind::Press, cells(&line[..at]), 39);
    }

    #[test]
    fn buttons_do_what_their_keys_do() {
        let mut b = Bench::full();
        b.w = 160;
        let line = foot(&mut b);
        for what in [
            "Run Now  r",
            "Turn Off  Space",
            "Edit  e",
            "Delete  d",
            "Show Runs  ↩",
        ] {
            assert!(line.contains(what), "{line}");
        }
        let name = || "Morning review".to_string();
        button(&mut b, "Run Now");
        button(&mut b, "Turn Off");
        assert_eq!(b.did(), [Cmd::Start(name()), Cmd::Turn(name(), false)]);
        button(&mut b, "Edit  e");
        assert!(b.text().contains("Cancel  Esc"));
        button(&mut b, "Cancel");
        assert!(b.text().contains("Show Runs"));
        button(&mut b, "Show Runs");
        assert!(foot(&mut b).contains("Hide Runs"));
        // Deleting asks; yes and no are clicked.
        button(&mut b, "Delete");
        assert!(foot(&mut b).contains("Delete \u{201c}Morning review\u{201d}?"));
        button(&mut b, "any other key no");
        assert_eq!(b.did(), []);
        button(&mut b, "Delete");
        button(&mut b, "y or ↩ yes");
        assert_eq!(b.did(), [Cmd::Delete(name())]);
    }

    #[test]
    fn a_double_click_does_not_say_yes() {
        let mut b = Bench::full();
        b.w = 30;
        b.rows();
        b.keys("d");
        let line = foot(&mut b);
        let x = cells(&line[..line.find("yes").unwrap()]);
        b.keys("n");
        // The press that asked, and another on the same cell.
        b.v.presses.again(x, 39);
        b.keys("d");
        b.rows();
        b.v.mouse(MouseKind::Press, x, 39);
        assert_eq!(b.did(), []);
        assert!(foot(&mut b).contains("yes"), "it still asks");
    }

    #[test]
    fn the_switch_of_a_row_is_clicked() {
        let mut b = Bench::full();
        b.click("○ Off");
        assert_eq!(b.did(), [Cmd::Turn("Night".into(), true)]);
        b.click("● On");
        assert_eq!(b.did(), [Cmd::Turn("Morning review".into(), false)]);
        // It doesn't unfold the row.
        assert!(!b.text().contains("All is well"));
    }

    #[test]
    fn the_list_of_keys_is_clicked() {
        let mut b = Bench::full();
        b.w = 20;
        button(&mut b, "More…");
        assert!(b.text().contains("Keys"));
        b.click("r         run");
        assert_eq!(b.did(), [Cmd::Start("Morning review".into())]);
        assert!(!b.text().contains("Keys"));
    }

    #[test]
    fn what_is_under_the_mouse_is_lit() {
        let mut b = Bench::full();
        b.w = 100;
        let before = b.v.draw(100, 40).0;
        b.v.mouse(MouseKind::Drag, 3, 39);
        let after = b.v.draw(100, 40).0;
        assert_ne!(before[39], after[39]);
        assert_eq!(before[..39], after[..39]);
        // Moving does nothing else, and keeps a message.
        b.v.say("Copied", false);
        b.v.mouse(MouseKind::Drag, 4, 3);
        assert!(foot(&mut b).contains("Copied"));
        assert_eq!(b.did(), []);
    }

    #[test]
    fn the_empty_screen_offers_a_start() {
        let mut b = Bench::new();
        let text = b.text();
        assert!(
            text.contains("A schedule gives an agent your prompt"),
            "{text}"
        );
        b.click("New Schedule");
        assert!(b.text().contains("New schedule"));
        b.press(K::Esc, 0);
        b.click("Run the tests and fix");
        let text = b.text();
        assert!(text.contains("Every day at 18:30"), "{text}");
        assert!(text.contains("Run the tests. If any"), "{text}");
        assert_eq!(b.did(), [], "nothing is saved before Save");
        b.click("Save  ⌘↩");
        let did = b.did();
        let [Cmd::Save(None, s)] = &did[..] else {
            panic!("{did:?}");
        };
        assert_eq!(
            (s.name.as_str(), s.when.as_str(), s.on),
            ("Run the tests and fix what fails", "daily 18:30", true)
        );
        for (name, when, prompt) in EXAMPLES {
            assert!(When::parse(when).is_ok() && !name.is_empty() && !prompt.is_empty());
        }
    }

    #[test]
    fn the_form_is_filled_by_mouse() {
        let mut b = Bench::new();
        b.keys("n");
        let chosen = |b: &mut Bench| b.v.form.as_ref().unwrap().when.text().to_string();
        for (what, text) in [
            ("Every Day", "daily 09:00"),
            ("Weekly", "weekly mon 09:00"),
            ("Custom", "0 9 * * 1-5"),
            ("Weekdays", "weekdays 09:00"),
            ("Hourly", "hourly :00"),
        ] {
            b.click(what);
            assert_eq!(chosen(&mut b), text);
            assert!(When::parse(text).is_ok());
        }
        // The time stays when only the days change.
        b.v.form.as_mut().unwrap().when.set("daily 18:30");
        b.click("Weekdays");
        assert_eq!(chosen(&mut b), "weekdays 18:30");
        b.click("›");
        assert!(b.text().contains("‹ Codex ›"));
        b.click("‹");
        assert!(b.text().contains("‹ Claude Code ›"));
        b.click("● On");
        b.click("☐ Every run");
        let f = b.v.form.as_ref().unwrap();
        assert!(!f.on && f.worktree);
        assert!(b.text().contains("○ Off"));
        // Cancel asks, as Esc does.
        b.click("Cancel  Esc");
        assert!(foot(&mut b).contains("Close without saving?"));
        b.click("y or ↩ yes");
        assert!(b.text().contains("No schedules yet"));
    }

    #[test]
    fn survives_anything() {
        let mut b = Bench::full();
        let mut seed = 7u64;
        let mut next = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) % n
        };
        for _ in 0..4000 {
            b.w = 10 + next(100) as usize;
            match next(8) {
                0 => {
                    let (x, y) = (next(100) as usize, next(40) as usize);
                    use MouseKind::{Drag, Press, WheelDown, WheelUp};
                    b.v.mouse([Press, WheelDown, WheelUp, Drag][next(4) as usize], x, y);
                }
                1 => b.v.paste("a\nb ж"),
                2 => b.press(K::Enter, if next(2) == 0 { m::SUPER } else { 0 }),
                3 => b.press(K::Esc, 0),
                4 => b.press(
                    [K::Up, K::Down, K::Left, K::Right][next(4) as usize].clone(),
                    0,
                ),
                5 => b.press(K::Tab, 0),
                _ => {
                    let c = "jknedry ?fаж".chars().nth(next(12) as usize).unwrap();
                    b.press(K::Char(c), 0);
                }
            }
            b.v.draw(b.w, 4 + next(40) as usize);
        }
    }

    #[test]
    fn a_long_time_leaves_room_for_the_name() {
        let mut b = Bench::new();
        let when = "cron: 0,5,10,15,20,25,30,35,40,45,50,55 8,9,10,11,12,13,14,15,16,17,18 * * 1-5";
        b.v.set(vec![schedule("Often", when)], Vec::new(), Vec::new());
        for w in [30, 66, 80, 100, 160] {
            b.w = w;
            let rows = b.rows().join("\n");
            assert!(rows.contains("Often"), "{w}: {rows}");
        }
    }
}
