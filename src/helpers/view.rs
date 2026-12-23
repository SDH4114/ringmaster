//! The screen of `ring helpers` without any I/O: keys and clicks in,
//! rows and commands out.

use super::finish::How;
use super::look::{Item, QUEUED, REVIEWS, TASK, Work};
use crate::chat::field::Field;
use crate::daemon::proto::Info;
use crate::editor::keys::{K, Key, MouseKind, m};
use crate::schedules::when::took;
use crate::spaceform::tilde;
use crate::trees::look::{many, names};
use crate::tui::agents::agent_in;
use crate::tui::{
    ACCENT, Button, Colors, DIM, HelpLine, Ink, Presses, Rgb, Spot, byte_at, caret_at, cells,
    edit_key, head, is_yes, latin, light, markdown, mix, press, prose, put_buttons, put_help,
    put_message, put_question, put_row, tail, vertical,
};
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Quit,
    Copy(String),
    /// Shows its terminal.
    Go(String),
    Send(String, String),
    Stop(String),
    /// Its checkout, and what its work is compared with.
    Review(PathBuf, String),
    Finish(Box<Info>, How, Box<Work>),
}

#[derive(Clone, Debug, PartialEq)]
enum Hit {
    Key(char),
    /// Yes to the question.
    Yes,
    /// A line of the list of keys.
    Help(char),
    /// Another line of the message being written.
    NewLine,
    Item(usize),
    /// A row of the message and where its text starts.
    Text(usize, usize),
}

enum Mode {
    Browse,
    Help,
    Ask(String, Cmd),
    /// A message to the terminal.
    Write(String, Field),
}

pub struct View {
    pub cmds: Vec<Cmd>,
    pub colors: Colors,
    pub now: i64,
    pub home: PathBuf,
    /// What is being done, while it is.
    pub busy: Option<String>,
    /// None: nobody looked yet.
    all: Option<Vec<Item>>,
    works: HashMap<String, Result<Work, String>>,
    /// Asked for before its checkout was looked at: whose, and the key.
    wanted: Option<(String, char)>,
    /// The one that shows its task and answer.
    open: Option<String>,
    cursor: Option<String>,
    index: usize,
    mode: Mode,
    message: Option<(String, bool, Instant)>,
    top: usize,
    total: usize,
    follow: bool,
    size: (usize, usize),
    /// Rows the message being written takes.
    writing: usize,
    hits: Vec<Spot<Hit>>,
    /// Where the mouse is.
    pointer: Option<(usize, usize)>,
    presses: Presses,
    help_top: usize,
}

const NOTE_FOR: Duration = Duration::from_secs(8);
/// Most rows of a message in sight.
const ROWS: usize = 6;

const KEYS: &[HelpLine] = &[
    ("↑ ↓  j k", "up, down", '\0'),
    ("↩", "show its terminal", '\n'),
    ("Space  → ←", "its task and its answer", ' '),
    ("w", "write to it", 'w'),
    ("s", "stop its turn", 's'),
    ("r", "review its changes", 'r'),
    ("m", "merge its branch and close it", 'm'),
    ("c", "close it, its branch and worktree stay", 'c'),
    ("d", "drop its work", 'd'),
    ("y", "copy its answer", 'y'),
    ("q", "close", 'q'),
];

/// One line of a text of many.
fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How it is, and the color of that.
fn state(i: &Info) -> (String, &'static str) {
    if i.state != "live" {
        return match i.exit_code {
            Some(n) if n != 0 => (format!("ended with {n}"), "31"),
            _ => ("ended".into(), DIM),
        };
    }
    let shown = i.status.as_ref().map_or("", |s| s.shown());
    let color = match shown {
        "working" => ACCENT,
        "blocked" => "1;33",
        "done" => "32",
        "error" => "31",
        _ => DIM,
    };
    let word = if shown.is_empty() { "running" } else { shown };
    (word.into(), color)
}

fn agent(i: &Info) -> String {
    let id = agent_in(i);
    id.map_or("Terminal".into(), |a| crate::agents::display_name(&a))
}

fn name(i: &Info) -> String {
    match &i.name {
        Some(n) => n.clone(),
        None if !i.title.trim().is_empty() => i.title.trim().into(),
        None => i.id.clone(),
    }
}

fn at_work(i: &Info) -> bool {
    let state = i.status.as_ref().map(|s| s.state.as_str());
    i.state == "live" && matches!(state, Some("working" | "blocked"))
}

/// It hasn't started: it waits for a place, or couldn't.
fn queued(i: &Info) -> bool {
    i.labels.contains_key(QUEUED)
}

/// It only looks at the work of another one.
fn reviewer(i: &Info) -> bool {
    i.labels.contains_key(REVIEWS)
}

/// What it made, in a few words.
fn made(w: &Result<Work, String>) -> String {
    let w = match w {
        Ok(w) => w,
        Err(e) => return e.clone(),
    };
    let mut out = Vec::new();
    if w.commits > 0 {
        out.push(many(w.commits, "commit"));
    }
    if !w.held.changed.is_empty() {
        out.push(format!(
            "{} not committed",
            many(w.held.changed.len(), "file")
        ));
    }
    match out.is_empty() {
        true => "no changes".into(),
        false => out.join(", "),
    }
}

impl View {
    pub fn new(home: PathBuf) -> View {
        View {
            cmds: Vec::new(),
            colors: Colors::default(),
            now: 0,
            home,
            busy: None,
            all: None,
            works: HashMap::new(),
            wanted: None,
            open: None,
            cursor: None,
            index: 0,
            mode: Mode::Browse,
            message: None,
            top: 0,
            total: 0,
            follow: true,
            size: (80, 24),
            writing: 0,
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

    pub fn set(&mut self, all: Vec<Item>) {
        let there = |id: &String| all.iter().any(|i| i.info.id == *id);
        self.works.retain(|id, _| there(id));
        if let Mode::Write(to, _) = &self.mode
            && !there(to)
        {
            self.say("It is closed: nobody to write to", true);
            self.mode = Mode::Browse;
        }
        // Helpers first: they are what one comes for.
        if self.cursor.is_none() {
            let first = all.iter().find(|i| i.depth > 0);
            self.cursor = first.map(|i| i.info.id.clone());
        }
        self.all = Some(all);
    }

    pub fn set_work(&mut self, id: String, w: Result<Work, String>) {
        self.works.insert(id.clone(), w);
        if let Some((_, c)) = self.wanted.take_if(|w| w.0 == id)
            && matches!(self.mode, Mode::Browse)
            && self.cursor.as_ref() == Some(&id)
        {
            self.message = None;
            self.letter(c);
        }
    }

    /// Goes to this terminal: itself, or the first helper of an agent.
    pub fn show(&mut self, id: &str) {
        self.cursor = Some(id.into());
        self.open = Some(id.into());
        self.follow = true;
    }

    fn items(&self) -> &[Item] {
        self.all.as_deref().unwrap_or(&[])
    }

    fn at(&self) -> Option<&Item> {
        let id = self.cursor.as_ref()?;
        self.items().iter().find(|i| i.info.id == *id)
    }

    // ── Keys ────────────────────────────────────────────────────────────

    pub fn key(&mut self, k: &Key) {
        self.message = None;
        self.wanted = None;
        let ctrl = k.mods & m::CTRL != 0;
        if ctrl && matches!(k.key, K::Char(c) if latin(c) == 'c') {
            return self.cmds.push(Cmd::Quit);
        }
        match &self.mode {
            Mode::Browse => self.browse(k),
            Mode::Help => self.mode = Mode::Browse,
            Mode::Write(..) => self.write_key(k),
            Mode::Ask(..) => {
                let asked = std::mem::replace(&mut self.mode, Mode::Browse);
                if let Mode::Ask(_, cmd) = asked
                    && is_yes(k)
                {
                    self.cmds.push(cmd);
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
            '?' => return self.mode = Mode::Help,
            'q' => return self.cmds.push(Cmd::Quit),
            _ => {}
        }
        let Some(item) = self.at().cloned() else {
            return;
        };
        let i = item.info;
        let live = i.state == "live";
        match c {
            ' ' => self.fold(self.open.as_ref() == Some(&i.id)),
            'y' if i.answer.is_empty() => self.say("It has no answer yet", false),
            'y' => {
                self.cmds.push(Cmd::Copy(i.answer));
                self.say("Copied", false);
            }
            '\n' | 'w' | 's' if !live => self.say("Its terminal has ended", false),
            '\n' => self.cmds.push(Cmd::Go(i.id)),
            // Enter after a message would answer the question.
            'w' if i.status.as_ref().is_some_and(|s| s.state == "blocked") => {
                self.say("It asks something: ↩ goes there to answer", false);
            }
            'w' if queued(&i) => self.say("It hasn't started: nobody reads it yet", false),
            'w' => self.mode = Mode::Write(i.id, Field::default()),
            's' if at_work(&i) => self.cmds.push(Cmd::Stop(i.id)),
            's' => self.say("It isn't at work", false),
            'r' | 'm' | 'c' | 'd' if item.depth > 0 => self.decide(&i, c),
            _ => {}
        }
    }

    /// Something about its checkout.
    fn decide(&mut self, i: &Info, c: char) {
        if queued(i) {
            if c != 'd' {
                return self.say("It hasn't started: d takes it back", false);
            }
            let text = format!("Take {} back? It hasn't started", name(i));
            let end = Cmd::Finish(Box::new(i.clone()), How::Drop, Box::default());
            return self.mode = Mode::Ask(text, end);
        }
        if reviewer(i) {
            if c != 'd' {
                return self.say("A reviewer has no work of its own: d closes it", false);
            }
            let text = format!("Close {}? It only reads, nothing gets lost", name(i));
            let end = Cmd::Finish(Box::new(i.clone()), How::Drop, Box::default());
            return self.mode = Mode::Ask(text, end);
        }
        let Some(at) = i.labels.get("worktree") else {
            return self.say("It works in no worktree of its own", false);
        };
        let branch = i.labels.get("branch").cloned().unwrap_or_default();
        let how = match c {
            'm' => How::Merge,
            'd' => How::Drop,
            _ => How::Keep,
        };
        let w = match self.works.get(&i.id) {
            Some(Ok(w)) => w.clone(),
            // What is left of it can always be closed.
            _ if c == 'c' => Work::default(),
            Some(Err(e)) => return self.say(e.clone(), true),
            None => {
                self.wanted = Some((i.id.clone(), c));
                return self.say("Looking at its worktree…", false);
            }
        };
        if c == 'r' {
            return self.cmds.push(Cmd::Review(at.into(), w.base));
        }
        if self.busy.is_some() {
            return self.say("One thing at a time", false);
        }
        let works = if at_work(i) {
            "It is still working. "
        } else {
            ""
        };
        let its = |o: &&Item| o.info.parent.as_ref() == Some(&i.id);
        let own = self.items().iter().filter(its).count();
        let place = tilde(&w.to, &self.home);
        let commits = many(w.commits, "commit");
        let text = match how {
            _ if how != How::Keep && own > 0 => {
                // They were started from its checkout.
                return self.say("Finish the helpers it started first", true);
            }
            How::Merge if !w.held.changed.is_empty() => {
                let files = names(&w.held.changed, 2);
                return self.say(format!("Not committed: {files}. Ask it to commit"), true);
            }
            How::Merge if w.commits == 0 => {
                return self.say(format!("Nothing to merge: {} has all of it", w.into), false);
            }
            How::Merge => format!("{works}Merge {commits} into {} in {place}?", w.into),
            How::Keep => {
                let at = tilde(Path::new(at), &self.home);
                format!("{works}Close it? {branch} stays in {at}")
            }
            How::Drop => {
                let files = w.held.changed.len() + w.held.ignored.len();
                let folder = match files {
                    0 => String::new(),
                    n => format!(", {} to the Trash", many(n, "file")),
                };
                match w.commits {
                    0 => format!("{works}Drop {branch}{folder}?"),
                    _ => format!("{works}Drop {branch} with {commits}{folder}?"),
                }
            }
        };
        self.mode = Mode::Ask(text, Cmd::Finish(Box::new(i.clone()), how, Box::new(w)));
    }

    fn fold(&mut self, away: bool) {
        self.open = self.cursor.clone().filter(|_| !away);
        self.follow = true;
    }

    fn go(&mut self, to: usize) {
        self.index = to.min(self.items().len().saturating_sub(1));
        self.cursor = self.items().get(self.index).map(|i| i.info.id.clone());
        self.follow = true;
    }

    // ── A message ───────────────────────────────────────────────────────

    fn cols(&self) -> usize {
        self.size.0.saturating_sub(4).max(8)
    }

    fn write_key(&mut self, k: &Key) {
        let cols = self.cols();
        let Mode::Write(to, f) = &mut self.mode else {
            return;
        };
        let shift = k.mods & m::SHIFT != 0;
        match &k.key {
            K::Esc => self.mode = Mode::Browse,
            K::Enter if shift => f.insert("\n"),
            K::Enter => {
                let text = f.text().trim().to_string();
                if !text.is_empty() {
                    self.cmds.push(Cmd::Send(to.clone(), text));
                }
                self.mode = Mode::Browse;
            }
            K::Up | K::Down => {
                vertical(f, cols, k.key == K::Down, shift);
            }
            K::Char(c) if k.mods & m::SUPER != 0 && latin(*c) == 'c' => {
                let text = f.selected().to_string();
                self.cmds.push(Cmd::Copy(text));
            }
            _ => {
                edit_key(f, k);
            }
        }
    }

    pub fn paste(&mut self, text: &str) {
        if let Mode::Write(_, f) = &mut self.mode {
            f.insert(&text.replace("\r\n", "\n").replace('\r', "\n"));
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
        self.wanted = None;
        let twice = self.presses.again(col, row);
        let mut hits = self.hits.iter().rev();
        let hit = hits.find(|(r, c, _)| *r == row && c.contains(&col));
        let hit = hit.map(|h| h.2.clone());
        let cols = self.cols();
        match (&mut self.mode, hit) {
            (Mode::Write(_, f), Some(Hit::Text(r, x))) => {
                let rows = prose(f.text(), cols);
                let r = rows.get(r).or(rows.last()).cloned().unwrap_or(0..0);
                let to = byte_at(f.text(), &r, col.saturating_sub(x));
                f.place(to, false);
            }
            (Mode::Write(..), Some(Hit::Key(c))) => self.key(&press(c)),
            (Mode::Write(_, f), Some(Hit::NewLine)) => f.insert("\n"),
            // What was written stays until Esc.
            (Mode::Write(..), _) => {}
            (Mode::Browse, Some(Hit::Key(c))) => self.key(&press(c)),
            (Mode::Browse, Some(Hit::Item(i))) => {
                let again = i == self.index && self.open == self.cursor;
                self.go(i);
                self.fold(again);
            }
            (Mode::Browse, _) => {}
            (Mode::Help, Some(Hit::Help(c))) => {
                self.mode = Mode::Browse;
                self.key(&press(c));
            }
            // A double click on what asked is no answer.
            (Mode::Ask(..), _) if twice => {}
            (Mode::Ask(..), Some(Hit::Yes)) => self.key(&press('y')),
            _ => self.mode = Mode::Browse,
        }
    }

    fn wheel(&mut self, by: isize) {
        match self.mode {
            Mode::Help => self.help_top = self.help_top.saturating_add_signed(by.signum()),
            _ => self.scroll(by),
        }
    }

    /// What can be done with the one at the cursor, the most wanted first:
    /// the button, its key, what the key types.
    fn actions(&self) -> Vec<(&'static str, &'static str, char)> {
        let Some(item) = self.at() else {
            return Vec::new();
        };
        let i = &item.info;
        let (live, helper) = (i.state == "live", item.depth > 0);
        let has = helper && !queued(i) && !reviewer(i) && i.labels.contains_key("worktree");
        let blocked = i.status.as_ref().is_some_and(|s| s.state == "blocked");
        let open = self.open.as_ref() == Some(&i.id);
        let details = if open { "Hide Details" } else { "Show Details" };
        [
            ("Show", "↩", '\n', live),
            (details, "Space", ' ', helper),
            ("Write", "w", 'w', live && !blocked && !queued(i)),
            ("Stop", "s", 's', live && at_work(i)),
            ("Review", "r", 'r', has),
            ("Merge", "m", 'm', has),
            ("Keep and Close", "c", 'c', has),
            ("Drop", "d", 'd', has),
            ("Take Back", "d", 'd', helper && queued(i)),
            ("Close Reviewer", "d", 'd', helper && reviewer(i)),
            ("Copy Answer", "y", 'y', !i.answer.is_empty()),
        ]
        .into_iter()
        .filter(|a| a.3)
        .map(|a| (a.0, a.1, a.2))
        .collect()
    }

    /// The buttons of the last row.
    fn buttons(&self) -> Vec<Button<Hit>> {
        let key = |label: &str, key, c| Button::new(label, key, Hit::Key(c));
        if let Mode::Write(..) = self.mode {
            return vec![
                key("Send", "↩", '\n').main(),
                Button::new("New Line", "⇧↩", Hit::NewLine),
                key("Cancel", "Esc", '\x1b'),
            ];
        }
        let mut all: Vec<Button<Hit>> = self
            .actions()
            .into_iter()
            .map(|(label, k, c)| {
                let b = key(label, k, c);
                match (c, label) {
                    ('\n', _) => b.main(),
                    (_, "Drop" | "Stop") => b.danger(),
                    _ => b,
                }
            })
            .collect();
        if self.at().is_some() {
            all.push(key("Help", "?", '?'));
        }
        all.push(key("Close", "q", 'q'));
        all
    }

    fn body(&self) -> usize {
        self.size.1.saturating_sub(3 + self.writing).max(1)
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
        let ids = self.items().iter().map(|i| &i.info.id);
        match ids.clone().position(|i| Some(i) == self.cursor.as_ref()) {
            Some(i) => self.index = i,
            None if self.all.is_some() => {
                self.index = self.index.min(self.items().len().saturating_sub(1));
                self.cursor = self.items().get(self.index).map(|i| i.info.id.clone());
            }
            None => {}
        }
        self.hits.clear();
        let (box_rows, caret) = self.draw_message(w, h);
        self.writing = box_rows.len();
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let mut ink = Ink::new(w);
        ink.put(&head(" Helpers", w.saturating_sub(1)), "1", bg);
        let mut rows = vec![ink.done(bg), Ink::new(w).done(None)];
        let Page { lines, here, .. } = Page::of(self, w);
        self.total = lines.len();
        let body = self.body();
        if std::mem::take(&mut self.follow) {
            if here.end > self.top + body {
                self.top = here.end - body;
            }
            // More than fits: from its start.
            self.top = self.top.min(here.start);
        }
        self.scroll(0);
        for line in lines.into_iter().skip(self.top).take(body) {
            let row = rows.len();
            let hits = line.hits.into_iter().map(|(c, hit)| (row, c, hit));
            self.hits.extend(hits);
            rows.push(line.text);
        }
        rows.resize_with(h - 1 - self.writing.min(h - 1), || Ink::new(w).done(None));
        let first = rows.len();
        for (i, (text, hit)) in box_rows.into_iter().enumerate() {
            self.hits.extend(hit.map(|t| (first + i, 0..w, t)));
            rows.push(text);
        }
        rows.truncate(h - 1);
        rows.push(self.draw_foot(w, h - 1));
        if let Mode::Help = self.mode {
            let hits = put_help(&mut rows, w, &self.colors, KEYS, &mut self.help_top);
            let hits = hits.into_iter().map(|(r, c, k)| (r, c, Hit::Help(k)));
            self.hits.extend(hits);
        } else {
            self.help_top = 0;
        }
        let mode = &self.mode;
        light(
            &mut rows,
            &self.hits,
            self.pointer,
            &self.colors,
            |h| match h {
                Hit::Help(_) | Hit::Yes => true,
                Hit::Text(..) => false,
                Hit::Key(_) | Hit::NewLine => matches!(mode, Mode::Browse | Mode::Write(..)),
                Hit::Item(_) => matches!(mode, Mode::Browse),
            },
        );
        let caret = caret.map(|(x, r)| (x, first + r)).filter(|c| c.1 < h - 1);
        (rows, caret)
    }

    /// The message being written, above the last row.
    #[allow(clippy::type_complexity)]
    fn draw_message(
        &self,
        w: usize,
        h: usize,
    ) -> (Vec<(String, Option<Hit>)>, Option<(usize, usize)>) {
        let Mode::Write(to, f) = &self.mode else {
            return (Vec::new(), None);
        };
        let mut out = vec![(Ink::new(w).done(None), None)];
        let to = self.items().iter().find(|i| i.info.id == *to);
        let to = to.map(|i| name(&i.info)).unwrap_or_default();
        let mut ink = Ink::new(w);
        ink.put(&head(&format!("  To {to}"), w.saturating_sub(1)), "1", None);
        out.push((ink.done(None), None));
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.13));
        let rows = prose(f.text(), self.cols());
        let (at, x) = caret_at(f.text(), &rows, f.caret());
        let room = ROWS.min(h.saturating_sub(8).max(1));
        let top = (at + 1).saturating_sub(room);
        let mut caret = None;
        for (n, r) in rows.iter().enumerate().skip(top).take(room) {
            let mut ink = Ink::new(w);
            ink.put("  ", "", bg);
            if n == at {
                caret = Some(((ink.col + x).min(w.saturating_sub(1)), out.len()));
            }
            put_row(&mut ink, f, r, bg);
            out.push((ink.done(bg), Some(Hit::Text(n, 2))));
        }
        (out, caret)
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
        if let Some(what) = &self.busy {
            put_message(&mut ink, w, what, ACCENT, bg);
            return ink.done(bg);
        }
        // What is written isn't the place for a list of keys.
        let more = matches!(self.mode, Mode::Browse).then_some(Hit::Key('?'));
        let hits = put_buttons(&mut ink, &self.buttons(), more, &self.colors, bg);
        self.hits.extend(hits.into_iter().map(|(c, h)| (row, c, h)));
        ink.done(bg)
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
}

impl<'a> Page<'a> {
    fn of(v: &'a View, w: usize) -> Page<'a> {
        let mut p = Page {
            v,
            w,
            lines: Vec::new(),
            here: 0..0,
        };
        let Some(all) = &v.all else {
            p.text(2, "Looking…", DIM);
            return p;
        };
        if all.is_empty() {
            p.blank();
            p.text(2, "No helpers", "1");
            p.blank();
            let what = "An agent can give parts of its task to other agents, each in a worktree \
                of its own. Ask it to: Ringmaster's skill tells it how. Here you see what they \
                do, read their answers and take over their work.";
            p.text(2, what, DIM);
        }
        for (n, i) in all.iter().enumerate() {
            if n > 0 && (i.depth == 0 || i.orphan && !all[n - 1].orphan) {
                p.blank();
            }
            if i.orphan && (n == 0 || !all[n - 1].orphan) {
                p.text(1, "Their agent is closed", DIM);
            }
            match i.depth {
                0 => p.top(&i.info, n),
                _ => p.helper(i, n),
            }
        }
        p
    }

    fn put(&mut self, ink: Ink, bg: Option<Rgb>, hits: Vec<(Range<usize>, Hit)>) {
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

    fn back(&self, n: usize) -> Option<Rgb> {
        let c = &self.v.colors;
        (n == self.v.index).then(|| mix(c.bg, c.fg, 0.12))
    }

    /// Its state and since when, at the right end; what is left of it goes
    /// before.
    fn state(&self, i: &Info) -> (String, &'static str, String) {
        let (word, color) = state(i);
        let since = match i.status_at {
            0 => String::new(),
            at => format!(" {}", took(self.v.now - at as i64)),
        };
        (word, color, since)
    }

    fn row(&mut self, mut ink: Ink, i: &Info, n: usize, words: &[(&str, &str)]) {
        let bg = self.back(n);
        let (word, color, since) = self.state(i);
        let mut long = cells(&word) + cells(&since) + 2;
        // Narrow: since when goes first.
        let since = if self.w < ink.col + long + 24 {
            long -= cells(&since);
            String::new()
        } else {
            since
        };
        for (text, code) in words {
            let room = self.w.saturating_sub(ink.col + long + 1);
            ink.put(&head(text, room), code, bg);
        }
        ink.to(self.w.saturating_sub(long), bg);
        ink.put(&word, color, bg);
        ink.put(&since, DIM, bg);
        self.put(ink, bg, vec![(0..self.w, Hit::Item(n))]);
    }

    /// An agent that started some.
    fn top(&mut self, i: &Info, n: usize) {
        let from = self.lines.len();
        let mut ink = Ink::new(self.w);
        ink.put(" ", "", self.back(n));
        let title = match i.title.trim() {
            "" => String::new(),
            t => format!(" · {t}"),
        };
        let place = i.where_.as_deref().unwrap_or(&i.cwd);
        let place = format!(" · {}", tilde(Path::new(place), &self.v.home));
        let words = [(&*agent(i), "1"), (&*title, ""), (&*place, DIM)];
        self.row(ink, i, n, &words);
        if n == self.v.index {
            self.here = from..self.lines.len();
        }
    }

    fn helper(&mut self, item: &Item, n: usize) {
        let i = &item.info;
        let bg = self.back(n);
        let from = self.lines.len();
        let open = self.v.open.as_ref() == Some(&i.id);
        // Deep ones still have room for words.
        let left = 1 + 2 * (item.depth - 1).min(6);
        let mut ink = Ink::new(self.w);
        ink.to(left, bg);
        ink.put(if open { "▾ " } else { "▸ " }, DIM, bg);
        let who = format!(" · {}", agent(i));
        self.row(ink, i, n, &[(&name(i), "1"), (&who, DIM)]);
        // What is news: the question, the answer, else what it is at.
        let msg = i.status.as_ref().map_or("", |s| s.msg.as_str());
        let blocked = i.status.as_ref().is_some_and(|s| s.state == "blocked");
        let task = i.labels.get(TASK).map_or("", String::as_str);
        let news = match at_work(i) {
            true if blocked && !msg.is_empty() => msg,
            true => task,
            false if !i.answer.is_empty() => &i.answer,
            false if !msg.is_empty() => msg,
            false => task,
        };
        let has = i.labels.contains_key("worktree");
        let made = match self.v.works.get(&i.id) {
            Some(w) => made(w),
            None if has && !queued(i) => "…".into(),
            None => String::new(),
        };
        let mut ink = Ink::new(self.w);
        ink.to(left + 2, bg);
        let long = cells(&made) + 2;
        let room = self.w.saturating_sub(ink.col + long + 2);
        ink.put(
            &head(&flat(news), room),
            if blocked { "1;33" } else { DIM },
            bg,
        );
        ink.to(self.w.saturating_sub(long), bg);
        let room = self.w.saturating_sub(ink.col + 1);
        ink.put(&head(&made, room), DIM, bg);
        self.put(ink, bg, vec![(0..self.w, Hit::Item(n))]);
        if open {
            self.details(item, left + 2);
        }
        if n == self.v.index {
            self.here = from..self.lines.len();
        }
    }

    fn details(&mut self, item: &Item, left: usize) {
        let i = &item.info;
        let cols = self.w.saturating_sub(left + 2).max(8);
        if let Some(task) = i.labels.get(TASK) {
            self.blank();
            self.text(left, "Task", DIM);
            self.text(left, task.trim(), "");
        }
        if !i.answer.is_empty() {
            self.blank();
            self.text(
                left,
                if at_work(i) {
                    "Answer before"
                } else {
                    "Answer"
                },
                DIM,
            );
            for r in markdown(&i.answer, cols) {
                let mut ink = Ink::new(self.w);
                ink.to(left, None);
                for (text, code) in r {
                    ink.put(&text, &code, None);
                }
                self.put(ink, None, Vec::new());
            }
        }
        let work = self.v.works.get(&i.id).and_then(|w| w.as_ref().ok());
        if let (Some(b), Some(at)) = (i.labels.get("branch"), i.labels.get("worktree")) {
            self.blank();
            self.place(left, b, Path::new(at));
            if let Some(w) = work {
                self.place(left, &format!("from {}", w.into), &w.to);
            }
        }
        if let Some(w) = work.filter(|w| !w.held.changed.is_empty()) {
            let files = names(&w.held.changed, 3);
            self.text(left, &format!("Not committed: {files}"), "33");
        }
        self.blank();
        self.buttons(item, left);
        self.blank();
    }

    /// A branch and the end of its folder, on one row.
    fn place(&mut self, left: usize, branch: &str, dir: &Path) {
        let mut ink = Ink::new(self.w);
        ink.to(left, None);
        let room = self.w.saturating_sub(left + 1);
        ink.put(&head(&format!("{branch} in "), room), DIM, None);
        let room = self.w.saturating_sub(ink.col + 1);
        ink.put(&tail(&tilde(dir, &self.v.home), room), DIM, None);
        self.put(ink, None, Vec::new());
    }

    /// They are for the one at the cursor, which is the open one.
    fn buttons(&mut self, item: &Item, left: usize) {
        if self.v.cursor.as_ref() != Some(&item.info.id) {
            return;
        }
        let chip = Some(mix(self.v.colors.bg, self.v.colors.fg, 0.16));
        let mut ink = Ink::new(self.w);
        ink.to(left, None);
        let mut hits = Vec::new();
        // The details and the answer have their places above.
        let skip = |a: &(&str, &str, char)| !matches!(a.2, ' ' | 'y');
        for (text, _, c) in self.v.actions().into_iter().filter(skip) {
            let text = format!(" {text} ");
            if ink.col + cells(&text) + 1 > self.w {
                self.put(ink, None, std::mem::take(&mut hits));
                ink = Ink::new(self.w);
                ink.to(left, None);
            }
            let from = ink.col;
            let code = if text.contains("Drop") { "31" } else { "" };
            ink.put(&text, code, chip);
            hits.push((from..ink.col, Hit::Key(c)));
            ink.put(" ", "", None);
        }
        self.put(ink, None, hits);
    }
}

#[cfg(test)]
mod tests {
    use super::super::look::tests::{info, label};
    use super::super::look::tree;
    use super::*;
    use crate::tui::plain;

    const NOW: i64 = 1_798_027_200;

    struct Bench {
        v: View,
        w: usize,
        all: Vec<Info>,
    }

    impl Bench {
        /// An agent with three helpers, one of them with its own.
        fn new() -> Bench {
            let mut boss = info("t2", None, "working");
            boss.title = "Cart rewrite".into();
            let helper = |id: &str, parent: &str, name: &str, state: &str, ago: u64| {
                let mut i = info(id, Some(parent), state);
                i.name = Some(name.into());
                i.status_at = NOW as u64 - ago;
                label(&mut i, "worktree", &format!("/home/me/trees/{name}"));
                label(&mut i, "branch", &format!("ring/{name}"));
                label(&mut i, TASK, &format!("Write the {name}\nand commit them"));
                i
            };
            let mut tests = helper("t3", "t2", "tests", "done", 90);
            tests.answer = "All **green**.\n\n- 12 new tests\n- one was wrong".into();
            let mut docs = helper("t4", "t2", "docs", "blocked", 30);
            docs.status.as_mut().unwrap().msg = "Bash: npm run docs".into();
            let api = helper("t5", "t2", "api", "working", 4000);
            let own = helper("t6", "t5", "api-types", "idle", 5);
            let mut b = Bench {
                v: View::new("/home/me".into()),
                w: 100,
                all: vec![boss, tests, docs, api, own],
            };
            b.v.now = NOW;
            b.set();
            b.work("t3", 2, &[]);
            b.work("t4", 0, &[]);
            b.work("t5", 1, &["src/api.rs", "new.rs", "x.rs"]);
            b
        }

        fn set(&mut self) {
            self.v.set(tree(&self.all));
        }

        fn work(&mut self, id: &str, commits: usize, open: &[&str]) {
            let mut w = Work {
                head: "abc".into(),
                to: "/home/me/app".into(),
                into: "main".into(),
                base: "main".into(),
                commits,
                ..Work::default()
            };
            w.held.changed = open.iter().map(|f| f.to_string()).collect();
            self.v.set_work(id.into(), Ok(w));
        }

        fn rows(&mut self) -> Vec<String> {
            let (rows, caret) = self.v.draw(self.w, 40);
            crate::appview::tests::keep(&rows, self.w);
            assert_eq!(rows.len(), 40);
            for r in &rows {
                assert!(cells(&plain(r)) <= self.w, "{r}");
            }
            assert!(caret.is_none_or(|(x, y)| x < self.w && y < 39));
            rows.iter().map(|r| plain(r).trim_end().into()).collect()
        }

        fn shows(&mut self, what: &str) -> usize {
            let rows = self.rows();
            let at = rows.iter().position(|r| r.contains(what));
            at.unwrap_or_else(|| panic!("no {what:?} in\n{}", rows.join("\n")))
        }

        fn press(&mut self, keys: &str) -> Vec<Cmd> {
            for c in keys.chars() {
                let (key, text) = match c {
                    '\n' => (K::Enter, None),
                    '\x1b' => (K::Esc, None),
                    c => (K::Char(c), Some(c.to_string())),
                };
                let mods = 0;
                self.v.key(&Key { key, mods, text });
                self.rows();
            }
            std::mem::take(&mut self.v.cmds)
        }

        fn click(&mut self, row: usize, what: &str) -> Vec<Cmd> {
            let rows = self.rows();
            let at = rows[row].find(what).expect("what is clicked");
            let col = cells(&rows[row][..at]);
            self.v.mouse(MouseKind::Press, col, row);
            std::mem::take(&mut self.v.cmds)
        }
    }

    /// Clicks a button of the last row.
    fn button(b: &mut Bench, what: &str) -> Vec<Cmd> {
        b.click(39, what)
    }

    #[test]
    fn buttons_do_what_their_keys_do() {
        let mut b = Bench::new();
        b.w = 300;
        b.v.cursor = Some("t3".into());
        let foot = b.rows().pop().unwrap();
        for what in ["Show  ↩", "Write  w", "Review  r", "Merge  m", "Drop  d"] {
            assert!(foot.contains(what), "{foot}");
        }
        for (what, key) in [("Show  ↩", "\n"), ("Review", "r"), ("Copy Answer", "y")] {
            let clicked = button(&mut b, what);
            assert!(!clicked.is_empty(), "{what}");
            assert_eq!(clicked, b.press(key), "{what}");
        }
        // A message stands where the buttons are, until the next key.
        b.v.message = None;
        assert_eq!(button(&mut b, "Drop  d"), []);
        assert!(b.rows()[39].contains("Drop ring/tests"));
        assert_eq!(button(&mut b, "other key no"), []);
        button(&mut b, "Merge  m");
        assert!(matches!(
            &button(&mut b, "y or ↩ yes")[..],
            [Cmd::Finish(_, How::Merge, _)]
        ));
        button(&mut b, "Write  w");
        b.v.paste("one");
        button(&mut b, "New Line");
        b.v.paste("two");
        let sent = button(&mut b, "Send  ↩");
        assert_eq!(sent, [Cmd::Send("t3".into(), "one\ntwo".into())]);
        button(&mut b, "Write  w");
        button(&mut b, "Cancel");
        assert!(b.rows()[39].contains("Merge"));
        b.w = 20;
        button(&mut b, "More…");
        let at = b.shows("↩");
        assert!(matches!(&b.click(at, "↩")[..], [Cmd::Go(_)]));
    }

    #[test]
    fn one_that_waits_for_a_place() {
        let mut b = Bench::new();
        let mut i = info("t7", Some("t2"), "idle");
        i.name = Some("later".into());
        i.status.as_mut().unwrap().kind = Some("queue".into());
        label(&mut i, QUEUED, "waits");
        label(&mut i, TASK, "Write the changelog");
        b.all.push(i);
        b.set();
        b.v.show("t7");
        let row = b.shows("▾ later · Claude Code");
        let rows = b.rows();
        assert!(rows[row].ends_with("queued"), "{}", rows[row]);
        assert!(rows[row + 1].ends_with("Write the changelog"));
        b.shows("Hide Details  Space   Take Back  d");
        for k in ["w", "m", "c", "r", "s"] {
            assert!(b.press(k).is_empty());
            assert!(matches!(b.v.mode, Mode::Browse));
        }
        let row = b.shows(" Show   Take Back");
        assert!(!b.rows()[row].contains("Write"));
        assert!(b.click(row, "Take Back").is_empty());
        b.shows("Take later back? It hasn't started");
        let cmds = b.press("y");
        assert!(matches!(&cmds[..], [Cmd::Finish(i, How::Drop, _)] if i.id == "t7"));
    }

    #[test]
    fn a_reviewer_has_nothing_to_merge() {
        let mut b = Bench::new();
        let mut i = info("t7", Some("t2"), "done");
        i.name = Some("api-review".into());
        i.answer = "Needs work\n- `a.rs:3` loses the last row".into();
        label(&mut i, REVIEWS, "t5");
        label(&mut i, TASK, "Review ring/api");
        b.all.push(i);
        b.set();
        b.v.show("t7");
        b.shows("Write   Close Reviewer");
        b.shows("loses the last row");
        for k in ["m", "c", "r"] {
            assert!(b.press(k).is_empty());
            b.shows("no work of its own: d closes it");
        }
        let row = b.shows(" Show   Write   Close Reviewer");
        assert!(b.click(row, "Close").is_empty());
        b.shows("Close api-review? It only reads");
        let cmds = b.press("y");
        assert!(matches!(&cmds[..], [Cmd::Finish(i, How::Drop, _)] if i.id == "t7"));
    }

    #[test]
    fn a_tree_with_what_came_of_it() {
        let mut b = Bench::new();
        let rows = b.rows();
        let text = rows.join("\n");
        assert!(
            rows[2].starts_with(" Claude Code · Cart rewrite · ~/app"),
            "{text}"
        );
        assert!(rows[2].ends_with("working"), "{text}");
        assert!(rows[3].starts_with(" ▸ tests · Claude Code"), "{text}");
        assert!(rows[3].ends_with("done 1 min"), "{text}");
        assert!(
            rows[4].starts_with("   All **green**. - 12 new tests"),
            "{text}"
        );
        assert!(rows[4].ends_with("2 commits"), "{text}");
        assert!(rows[6].contains("Bash: npm run docs") && rows[6].ends_with("no changes"));
        assert!(rows[8].contains("Write the api and commit them"), "{text}");
        assert!(
            rows[8].ends_with("1 commit, 3 files not committed"),
            "{text}"
        );
        assert!(rows[9].starts_with("   ▸ api-types"), "{text}");
        assert!(rows[10].ends_with("…"), "nobody looked at it yet: {text}");
        for w in [24, 40, 57, 200] {
            b.w = w;
            b.rows();
            b.press(" ");
        }
    }

    #[test]
    fn unfolds_and_stays_where_it_is() {
        let mut b = Bench::new();
        b.press(" ");
        for what in ["Task", "and commit them", "Answer", "• 12 new tests"] {
            b.shows(what);
        }
        b.shows("ring/tests in ~/trees/tests");
        b.shows("from main in ~/app");
        // One before it goes: the cursor stays on its helper.
        b.press("jj");
        assert_eq!(b.v.cursor.as_deref(), Some("t5"));
        b.all.remove(1);
        b.set();
        b.shows("api · Claude Code");
        assert_eq!((b.v.cursor.as_deref(), b.v.index), (Some("t5"), 2));
        b.v.show("t4");
        b.shows("Keep and Close");
        assert_eq!(b.v.cursor.as_deref(), Some("t4"));
        b.all.clear();
        b.set();
        b.shows("No helpers");
        assert!(b.press(" \nmwsdrc").is_empty());
        // A helper whose agent was closed.
        b.all = vec![info("t9", Some("t1"), "idle")];
        b.set();
        b.shows("Their agent is closed");
        assert!(b.press("m").is_empty());
        b.shows("It works in no worktree of its own");
    }

    #[test]
    fn asks_before_work_goes_anywhere() {
        let mut b = Bench::new();
        assert!(b.press("m").is_empty());
        b.shows("Merge 2 commits into main in ~/app?");
        assert!(b.press("n").is_empty());
        let done = b.press("my");
        assert!(
            matches!(&done[..], [Cmd::Finish(i, How::Merge, w)] if i.id == "t3" && w.commits == 2),
            "{done:?}"
        );
        assert!(b.press("d").is_empty());
        b.shows("Drop ring/tests with 2 commits?");
        assert!(matches!(&b.press("\n")[..], [Cmd::Finish(_, How::Drop, _)]));
        b.press("c");
        b.shows("Close it? ring/tests stays in ~/trees/tests");
        assert!(matches!(&b.press("y")[..], [Cmd::Finish(_, How::Keep, _)]));
        b.v.busy = Some("Merging…".into());
        assert!(b.press("m").is_empty());
        b.shows("One thing at a time");
        b.v.busy = None;
        // Nothing to merge, and the ones that can't go yet.
        b.press("jm");
        b.shows("Nothing to merge: main has all of it");
        b.press("jd");
        b.shows("Finish the helpers it started first");
        b.press("c");
        b.shows("It is still working. Close it?");
        b.press("\x1bj");
        b.press("m");
        b.shows("Looking at its worktree…");
        // What was asked for comes when it was looked at, unless something
        // else was done meanwhile.
        b.work("t6", 1, &["a", "b", "c"]);
        b.shows("Not committed: a, b and 1 more. Ask it to commit");
        b.v.works.remove("t6");
        b.press("dkj");
        b.work("t6", 1, &["a", "b", "c"]);
        assert!(!b.rows().iter().any(|r| r.contains("Drop ring/api-types")));
        b.press("d");
        b.shows("Drop ring/api-types with 1 commit, 3 files to the Trash?");
        b.press("n");
        b.v.set_work("t6".into(), Err("Its worktree is gone".into()));
        b.press("d");
        b.shows("Its worktree is gone");
        assert!(matches!(&b.press("cy")[..], [Cmd::Finish(..)]));
        // The agent on top is nobody's to merge.
        b.press("kkkk");
        assert_eq!(b.v.cursor.as_deref(), Some("t2"));
        assert!(b.press("mrdc").is_empty());
    }

    #[test]
    fn writes_shows_and_stops() {
        let mut b = Bench::new();
        assert_eq!(b.press("\n"), [Cmd::Go("t3".into())]);
        assert_eq!(
            b.press("r"),
            [Cmd::Review("/home/me/trees/tests".into(), "main".into())]
        );
        assert!(b.press("s").is_empty());
        b.shows("It isn't at work");
        assert!(b.press("wmore d").is_empty());
        let row = b.shows("To tests");
        assert!(b.rows()[row + 1].contains("more d"));
        b.v.paste("etail\r\nplease");
        // A click elsewhere loses nothing.
        b.v.mouse(MouseKind::Press, 3, 3);
        let sent = b.press("\n");
        assert_eq!(sent, [Cmd::Send("t3".into(), "more detail\nplease".into())]);
        assert!(b.press("w \n").is_empty());
        // A question isn't answered by accident.
        b.press("jw");
        b.shows("It asks something");
        assert_eq!(b.press("s"), [Cmd::Stop("t4".into())]);
        b.press("kw");
        b.all.remove(1);
        b.set();
        b.shows("It is closed: nobody to write to");
        b.all[1].state = "finished".into();
        b.all[1].exit_code = Some(1);
        b.set();
        b.shows("ended with 1");
        assert!(b.press("\nws").is_empty());
    }

    #[test]
    fn clicks() {
        let mut b = Bench::new();
        let row = b.shows("docs · ");
        b.click(row, "docs");
        let row = b.shows("Keep and Close");
        assert_eq!(b.click(row, "Show"), [Cmd::Go("t4".into())]);
        b.click(row, "Keep and Close");
        b.shows("Close it?");
        // Beside the question: no.
        assert!(b.click(row, "Drop").is_empty());
        let row = b.shows("docs · ");
        b.click(row, "docs");
        assert!(!b.rows()[..39].iter().any(|r| r.contains("Keep and Close")));
        b.v.mouse(MouseKind::WheelDown, 1, 5);
        assert_eq!(b.v.top, 0);
    }

    #[test]
    fn survives_anything() {
        let mut b = Bench::new();
        let mut n = 7u32;
        let mut next = |of: u32| {
            n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (n >> 16) % of
        };
        let keys: Vec<char> = "jk \nwsrmcdy?qn\x1bab".chars().collect();
        for _ in 0..3000 {
            b.w = 20 + next(100) as usize;
            match next(8) {
                0 => {
                    let kind = [MouseKind::Press, MouseKind::WheelDown, MouseKind::WheelUp];
                    let kind = kind[next(3) as usize];
                    b.v.mouse(kind, next(120) as usize, next(42) as usize);
                }
                1 => {
                    let i = next(b.all.len() as u32) as usize;
                    b.all[i].state = ["live", "finished"][next(2) as usize].into();
                    b.set();
                }
                2 => {
                    b.v.draw(1 + next(30) as usize, next(12) as usize);
                }
                _ => {
                    let k = keys[next(keys.len() as u32) as usize];
                    b.press(&k.to_string());
                }
            }
            b.rows();
        }
    }
}
