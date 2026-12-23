//! The screen of `ring top`: what it shows, its keys and mouse. No I/O:
//! what happens outside is a `Cmd` for the program around it.

use super::look::{Group, Id, Item, Kind, Part, Picture, Running, Stranger};
use crate::agents::{display_name, is_agent};
use crate::editor::keys::{K, Key, MouseKind, m};
use crate::procs::Port;
use crate::sidebar::{Tone, mark_for, state_words};
use crate::spaceform::tilde;
pub use crate::trees::view::size_text;
use crate::tui::{
    ACCENT, Button, Colors, DIM, Entry, HelpLine, Ink, Presses, Rgb, Spot, Title, cells, head,
    is_yes, latin, light, mix, overlay, press, prose, put_buttons, put_help, put_message,
    put_question, tail,
};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Quit,
    /// Show this terminal.
    Go(String),
    /// Open a port in the browser; the terminal may have printed how.
    Browse(Port, Option<String>),
    Stop(Victim),
    Copy(String),
}

/// What is to be stopped.
#[derive(Clone, Debug, PartialEq)]
pub enum Victim {
    /// A terminal with everything in it.
    Terminal(String),
    /// A program by its number and start; `true`: at once.
    Program(libc::pid_t, u64, bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Terminals,
    Ports,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sort {
    /// As in the window.
    Place,
    Cpu,
    Memory,
}

struct Question {
    victim: Victim,
    /// "Stop npm?"
    ask: String,
    says: String,
}

enum Mode {
    Browse,
    Stop(Question),
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Row(usize),
    Key(char),
    /// Yes to the question.
    Yes,
    /// A line of the list of keys.
    Help(char),
    Sort(Sort),
    Page(Page),
}

/// A row the cursor can be on.
enum Row<'a> {
    Item(&'a Group, &'a Item),
    Program(&'a Item, &'a Running),
    /// On the page of ports: one of ours.
    Port(&'a Group, &'a Item, Port),
    Stranger(&'a Stranger),
}

impl Row<'_> {
    fn id(&self) -> Id {
        match self {
            Row::Item(_, i) => i.id.clone(),
            Row::Program(_, r) => Id::Program(r.pid, r.started),
            // Several ports of a program are several rows.
            Row::Port(_, _, p) => Id::Program(p.pid, u64::from(p.number)),
            Row::Stranger(s) => Id::Program(s.port.pid, u64::from(s.port.number)),
        }
    }

    fn port(&self) -> Option<Port> {
        match self {
            Row::Item(_, i) => i.ports.iter().find(|p| p.chosen()).or(i.ports.first()),
            Row::Program(i, r) => i.ports.iter().find(|p| p.pid == r.pid),
            Row::Port(_, _, p) => Some(p),
            Row::Stranger(s) => Some(&s.port),
        }
        .copied()
    }

    fn terminal(&self) -> Option<&str> {
        match self {
            Row::Item(_, i) | Row::Program(i, _) | Row::Port(_, i, _) => match &i.id {
                Id::Terminal(t) => Some(t),
                Id::Program(..) => None,
            },
            Row::Stranger(_) => None,
        }
    }
}

pub struct View {
    pub cmds: Vec<Cmd>,
    pub colors: Colors,
    pub home: PathBuf,
    /// The terminal this list is in.
    pub me: Option<String>,
    /// Bytes of memory the computer has.
    pub room: u64,
    pub page: Page,
    sort: Sort,
    /// None: nothing measured yet.
    seen: Option<Picture>,
    cursor: Option<Id>,
    index: usize,
    /// Their programs are shown.
    open: HashSet<Id>,
    /// Programs asked to end: the next time they are made to.
    asked: HashSet<(libc::pid_t, u64)>,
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

pub fn percent(cpu: Option<f32>) -> String {
    match cpu {
        None => String::new(),
        Some(c) if c >= 9.95 => format!("{c:.0} %"),
        Some(c) if c >= 0.05 => format!("{c:.1} %"),
        Some(_) => "0 %".into(),
    }
}

/// Much for one program or terminal: worth a look.
fn tone(cpu: Option<f32>, memory: u64) -> (&'static str, &'static str) {
    let hot = |much: bool| if much { ACCENT } else { DIM };
    (
        hot(cpu.is_some_and(|c| c >= 90.0)),
        hot(memory >= 2_000_000_000),
    )
}

fn name_of(i: &Item) -> String {
    match is_agent(&i.program) {
        true => display_name(&i.program),
        false => i.program.clone(),
    }
}

impl View {
    pub fn new(home: PathBuf, page: Page) -> View {
        View {
            cmds: Vec::new(),
            colors: Colors::default(),
            home,
            me: None,
            room: 0,
            page,
            sort: Sort::Place,
            seen: None,
            cursor: None,
            index: 0,
            open: HashSet::new(),
            asked: HashSet::new(),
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

    /// The programs as they are now.
    pub fn set(&mut self, mut p: Picture) {
        self.arrange(&mut p);
        self.seen = Some(p);
    }

    fn arrange(&self, p: &mut Picture) {
        // Largest first; Ringmaster itself stays the last.
        let down = |n: f32| std::cmp::Reverse((n * 10.0) as u64);
        let by = |cpu: Option<f32>, memory: u64| match self.sort {
            Sort::Place => down(0.0),
            Sort::Cpu => down(cpu.unwrap_or(0.0)),
            Sort::Memory => std::cmp::Reverse(memory),
        };
        for g in &mut p.groups {
            g.items.sort_by_key(|i| by(i.cpu(), i.memory()));
            for i in &mut g.items {
                i.programs.sort_by_key(|r| by(r.cpu, r.memory));
                i.ports.sort();
            }
        }
        p.groups
            .sort_by_key(|g| (g.part == Part::Ringmaster, by(g.cpu(), g.memory())));
        p.others.sort_by_key(|s| s.port);
    }

    fn rows(&self) -> Vec<Row<'_>> {
        let Some(p) = &self.seen else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for g in &p.groups {
            for i in &g.items {
                match self.page {
                    Page::Terminals => {
                        out.push(Row::Item(g, i));
                        if self.open.contains(&i.id) {
                            out.extend(i.programs.iter().map(|r| Row::Program(i, r)));
                        }
                    }
                    Page::Ports => {
                        let chosen = i.ports.iter().filter(|p| p.chosen());
                        out.extend(chosen.map(|p| Row::Port(g, i, *p)));
                    }
                }
            }
        }
        if self.page == Page::Ports {
            out.sort_by_key(|r| r.port());
            // What programs only use between themselves comes later.
            let inner = p.groups.iter().flat_map(|g| {
                let of = g.items.iter().map(move |i| (g, i));
                of.flat_map(|(g, i)| i.ports.iter().map(move |p| (g, i, p)))
            });
            let mut rest: Vec<Row> = inner
                .filter(|(.., p)| !p.chosen())
                .map(|(g, i, p)| Row::Port(g, i, *p))
                .collect();
            rest.extend(p.others.iter().map(Row::Stranger));
            rest.sort_by_key(|r| r.port());
            out.extend(rest);
        }
        out
    }

    /// Ports somebody chose, in the terminals and spaces.
    fn servers(&self) -> usize {
        let groups = self.seen.iter().flat_map(|p| &p.groups);
        let ports = groups.flat_map(|g| g.items.iter().flat_map(|i| &i.ports));
        ports.filter(|p| p.chosen()).count()
    }

    // ── Keys ────────────────────────────────────────────────────────────

    pub fn key(&mut self, k: &Key) {
        self.message = None;
        let ctrl = k.mods & m::CTRL != 0;
        if ctrl && matches!(k.key, K::Char(c) if latin(c) == 'c') {
            return self.cmds.push(Cmd::Quit);
        }
        match std::mem::replace(&mut self.mode, Mode::Browse) {
            Mode::Browse => self.browse(k),
            Mode::Help => {}
            Mode::Stop(q) => {
                if is_yes(k) {
                    if let Victim::Program(pid, started, _) = q.victim {
                        self.asked.insert((pid, started));
                    }
                    self.cmds.push(Cmd::Stop(q.victim));
                }
            }
        }
    }

    fn browse(&mut self, k: &Key) {
        let cmd = k.mods & m::SUPER != 0;
        let ctrl = k.mods & m::CTRL != 0;
        let page = self.body().saturating_sub(2).max(1) as isize;
        let c = match &k.key {
            K::Up if cmd => return self.go(0),
            K::Down if cmd => return self.go(usize::MAX),
            K::Up => return self.go(self.index.saturating_sub(1)),
            K::Down => return self.go(self.index + 1),
            K::Left => return self.unfold(Some(false)),
            K::Right => return self.unfold(Some(true)),
            K::PageUp => return self.scroll(-page),
            K::PageDown => return self.scroll(page),
            K::Home => return self.go(0),
            K::End => return self.go(usize::MAX),
            K::Enter => '\n',
            K::Tab => '\t',
            K::Backspace | K::Delete => 'x',
            K::F(1) => '?',
            K::Char(c) => {
                let typed = k.text.as_deref().and_then(|t| t.chars().next());
                latin(typed.unwrap_or(*c))
            }
            _ => return,
        };
        let c = match c {
            _ if ctrl => match c {
                'n' => 'j',
                'p' => 'k',
                'q' => c,
                _ => return,
            },
            'c' if cmd => 'y',
            _ if cmd => return,
            c => c,
        };
        self.letter(c);
    }

    fn letter(&mut self, c: char) {
        match c {
            'j' => self.go(self.index + 1),
            'k' => self.go(self.index.saturating_sub(1)),
            'g' => self.go(0),
            'G' => self.go(usize::MAX),
            '\t' => self.turn(match self.page {
                Page::Terminals => Page::Ports,
                Page::Ports => Page::Terminals,
            }),
            '\n' if self.page == Page::Ports => self.browser(),
            '\n' | 't' => self.go_there(),
            ' ' => self.unfold(None),
            'o' => self.browser(),
            'x' => self.ask(),
            'y' => self.copy(),
            's' => self.sort_by(match self.sort {
                Sort::Place => Sort::Cpu,
                Sort::Cpu => Sort::Memory,
                Sort::Memory => Sort::Place,
            }),
            '?' => self.mode = Mode::Help,
            'q' => self.cmds.push(Cmd::Quit),
            _ => {}
        }
    }

    fn turn(&mut self, page: Page) {
        if page != self.page {
            self.page = page;
            (self.cursor, self.index, self.top) = (None, 0, 0);
        }
    }

    fn sort_by(&mut self, sort: Sort) {
        if self.page == Page::Ports {
            return self.say("Ports are in their order", false);
        }
        self.sort = sort;
        if let Some(mut p) = self.seen.take() {
            self.arrange(&mut p);
            self.seen = Some(p);
        }
        self.follow = true;
        self.say(
            match sort {
                Sort::Place => "In the order of the sidebar",
                Sort::Cpu => "What works most comes first",
                Sort::Memory => "What takes most memory comes first",
            },
            false,
        );
    }

    fn go(&mut self, to: usize) {
        let rows = self.rows();
        let to = to.min(rows.len().saturating_sub(1));
        let id = rows.get(to).map(Row::id);
        (self.index, self.cursor, self.follow) = (to, id, true);
    }

    /// The programs of the terminal at the cursor; None: the other way.
    fn unfold(&mut self, on: Option<bool>) {
        let rows = self.rows();
        let id = match rows.get(self.index) {
            Some(Row::Item(_, i)) => i.id.clone(),
            // From one of its programs back to the terminal.
            Some(Row::Program(i, _)) if on != Some(true) => i.id.clone(),
            _ => return,
        };
        let open = on.unwrap_or(!self.open.contains(&id));
        if open {
            self.open.insert(id);
        } else {
            self.open.remove(&id);
            self.cursor = Some(id);
        }
        self.follow = true;
    }

    fn go_there(&mut self) {
        let rows = self.rows();
        let Some(row) = rows.get(self.index) else {
            return;
        };
        let to = row.terminal().map(str::to_string);
        match to {
            Some(t) if Some(&t) == self.me.as_ref() => self.say("You are in it", false),
            Some(t) => self.cmds.push(Cmd::Go(t)),
            None => self.say("It runs in no terminal", false),
        }
    }

    fn browser(&mut self) {
        let rows = self.rows();
        let Some(row) = rows.get(self.index) else {
            return;
        };
        let asked = match row {
            Row::Item(_, i) => i.ports.iter().filter(|p| p.chosen()).count(),
            _ => 1,
        };
        match (row.port(), row.terminal().map(str::to_string)) {
            (Some(p), t) if asked < 2 => self.cmds.push(Cmd::Browse(p, t)),
            (Some(p), _) => {
                let to = Id::Program(p.pid, u64::from(p.number));
                self.turn(Page::Ports);
                (self.cursor, self.follow) = (Some(to), true);
                self.say(format!("It listens on {asked} ports: which one?"), false);
            }
            _ => self.say("It listens on no port", false),
        }
    }

    fn copy(&mut self) {
        let rows = self.rows();
        let Some(row) = rows.get(self.index) else {
            return;
        };
        let text = match (row.port(), row) {
            (Some(p), _) => format!("http://localhost:{}", p.number),
            (None, Row::Program(_, r)) => r.pid.to_string(),
            (None, _) => match row.id() {
                Id::Terminal(t) => t,
                Id::Program(pid, _) => pid.to_string(),
            },
        };
        self.say(format!("{text} is copied"), false);
        self.cmds.push(Cmd::Copy(text));
    }

    /// Asks before it stops what is at the cursor.
    fn ask(&mut self) {
        let rows = self.rows();
        let Some(row) = rows.get(self.index) else {
            return;
        };
        let mine = match row {
            Row::Item(_, i) | Row::Program(i, _) | Row::Port(_, i, _) => i.kind == Kind::Ringmaster,
            Row::Stranger(_) => false,
        };
        if mine {
            return self.say("That is Ringmaster itself: ⌘Q quits it", false);
        }
        if row.terminal().is_some() && row.terminal() == self.me.as_deref() {
            return self.say("That is this list: q closes it", false);
        }
        let program = |pid, started, name: &str, port: Option<Port>| {
            let force = self.asked.contains(&(pid, started));
            let port = port.map(|p| format!(", on port {}", p.number));
            let which = format!("{name} (number {pid}{})", port.unwrap_or_default());
            Question {
                victim: Victim::Program(pid, started, force),
                ask: format!("{} {name}?", if force { "Force" } else { "Stop" }),
                says: match force {
                    false => format!("{which} is asked to end."),
                    true => format!(
                        "{which} was asked to end and still runs. Now it ends at once: \
                         it can't save anything."
                    ),
                },
            }
        };
        let q = match row {
            Row::Item(_, i) => match &i.id {
                Id::Terminal(t) => {
                    let mut runs: Vec<String> = Vec::new();
                    for r in i.programs.iter().filter(|r| r.name != "ring") {
                        if !runs.contains(&r.name) {
                            runs.push(r.name.clone());
                        }
                    }
                    let runs = crate::trees::look::names(&runs, 6);
                    let busy = match i.state.as_str() {
                        "working" => " It is working.",
                        "blocked" => " It waits for you.",
                        _ => "",
                    };
                    Question {
                        victim: Victim::Terminal(t.clone()),
                        ask: format!("Stop {}?", name_of(i)),
                        says: match runs.is_empty() {
                            true => format!("The terminal closes.{busy}"),
                            false => format!("The terminal closes, and with it {runs}.{busy}"),
                        },
                    }
                }
                Id::Program(pid, started) => program(*pid, *started, &i.program, None),
            },
            Row::Program(i, r) => {
                let port = i.ports.iter().find(|p| p.pid == r.pid);
                program(r.pid, r.started, &r.name, port.copied())
            }
            Row::Port(_, i, p) => {
                let Some(r) = i.programs.iter().find(|r| r.pid == p.pid) else {
                    return;
                };
                program(r.pid, r.started, &r.name, Some(*p))
            }
            Row::Stranger(s) => {
                let mut q = program(s.port.pid, s.started, &s.name, Some(s.port));
                q.says.push_str(" It wasn't started in Ringmaster.");
                q
            }
        };
        self.mode = Mode::Stop(q);
    }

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
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|(r, c, _)| *r == row && c.contains(&col))
            .map(|h| h.2);
        match (&self.mode, hit) {
            (Mode::Browse, _) => {}
            (Mode::Help, Some(Hit::Help(c))) => {
                self.mode = Mode::Browse;
                return self.key(&press(c));
            }
            // A double click on what asked is no answer.
            (Mode::Stop(_), _) if twice => return,
            (Mode::Stop(_), Some(Hit::Yes)) => return self.key(&press('y')),
            _ => return self.mode = Mode::Browse,
        }
        match hit {
            Some(Hit::Key(c)) => self.key(&press(c)),
            Some(Hit::Sort(s)) => self.sort_by(s),
            Some(Hit::Page(p)) => self.turn(p),
            Some(Hit::Row(i)) if i == self.index => match self.page {
                Page::Terminals => self.unfold(None),
                Page::Ports => {}
            },
            Some(Hit::Row(i)) => self.go(i),
            Some(Hit::Yes | Hit::Help(_)) | None => {}
        }
    }

    fn wheel(&mut self, by: isize) {
        match self.mode {
            Mode::Help => self.help_top = self.help_top.saturating_add_signed(by.signum()),
            _ => self.scroll(by),
        }
    }

    /// The head, the names of the columns and the foot are always there.
    fn body(&self) -> usize {
        self.size.1.saturating_sub(3).max(1)
    }

    fn scroll(&mut self, by: isize) {
        let most = self.total.saturating_sub(self.body());
        self.top = self.top.saturating_add_signed(by).min(most);
    }

    // ── Drawing ─────────────────────────────────────────────────────────

    /// The rows of the screen and the caret's place (there is none).
    pub fn draw(&mut self, w: usize, h: usize) -> (Vec<String>, Option<(usize, usize)>) {
        let h = h.max(5);
        self.size = (w, h);
        let old = |m: &(String, bool, Instant)| m.2.elapsed() >= NOTE_FOR;
        if self.message.as_ref().is_some_and(old) {
            self.message = None;
        }
        // The cursor stays on its program, wherever that is now.
        let ids: Vec<Id> = self.rows().iter().map(Row::id).collect();
        let place = ids.iter().position(|i| Some(i) == self.cursor.as_ref());
        self.index = place.unwrap_or(self.index.min(ids.len().saturating_sub(1)));
        if self.cursor.is_some() {
            self.cursor = ids.get(self.index).cloned();
        }
        self.hits.clear();
        let mut out = vec![self.draw_head(w), self.draw_columns(w)];
        let (lines, here) = Lines::of(self, w);
        self.total = lines.len();
        let body = self.body();
        if std::mem::take(&mut self.follow) {
            // With the name of its group, when it is the first there.
            if here < self.top + 1 {
                self.top = here.saturating_sub(1);
            } else if here >= self.top + body {
                self.top = here + 1 - body;
            }
        }
        self.scroll(0);
        if lines.is_empty() {
            let at = out.len();
            out.extend(self.draw_empty(w, body, at));
        }
        for line in lines.into_iter().skip(self.top).take(body) {
            if let Some(i) = line.row {
                self.hits.push((out.len(), 0..w, Hit::Row(i)));
            }
            out.push(line.text);
        }
        out.resize_with(h - 1, || Ink::new(w).done(None));
        out.push(self.draw_foot(w, h - 1));
        self.draw_overlay(&mut out, w);
        let browse = matches!(self.mode, Mode::Browse);
        light(&mut out, &self.hits, self.pointer, &self.colors, |h| {
            browse || matches!(h, Hit::Help(_) | Hit::Yes)
        });
        (out, None)
    }

    /// What there is to say on an empty page, and what to do there; `at`:
    /// the screen's row it starts on.
    fn draw_empty(&mut self, w: usize, n: usize, at: usize) -> Vec<String> {
        let (text, next) = match (&self.seen, self.page) {
            (None, _) => ("Looking at what runs…", None),
            (_, Page::Terminals) => ("No terminals: Ringmaster isn't running", None),
            (_, Page::Ports) => (
                "No program listens on a port",
                Some(Button::new("Show Terminals", "Tab", Hit::Key('\t')).main()),
            ),
        };
        let what = match self.page {
            Page::Terminals => "Here: what each terminal's programs take.",
            Page::Ports => "Here: the servers, and where they listen.",
        };
        (0..n)
            .map(|r| {
                let mut ink = Ink::new(w);
                if r == n / 2 {
                    ink.to(w.saturating_sub(cells(text)) / 2, None);
                    ink.put(text, DIM, None);
                } else if r == n / 2 + 1 && self.seen.is_some() {
                    ink.to(w.saturating_sub(cells(what)) / 2, None);
                    ink.put(&head(what, w.saturating_sub(1)), DIM, None);
                } else if let Some(b) = next.as_ref().filter(|_| r == n / 2 + 2) {
                    ink.to(w.saturating_sub(24) / 2, None);
                    let button = std::slice::from_ref(b);
                    let hits = put_buttons(&mut ink, button, None, &self.colors, None);
                    self.hits
                        .extend(hits.into_iter().map(|(c, h)| (at + r, c, h)));
                }
                ink.done(None)
            })
            .collect()
    }

    fn draw_head(&mut self, w: usize) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let mut ink = Ink::new(w);
        let ports = match self.servers() {
            0 => " Ports ".to_string(),
            n => format!(" Ports {n} "),
        };
        for (page, text) in [(Page::Terminals, " Terminals "), (Page::Ports, &ports)] {
            let from = ink.col;
            let code = if page == self.page { "1" } else { DIM };
            ink.put(text, code, bg);
            self.hits.push((0, from..ink.col, Hit::Page(page)));
        }
        let Some(p) = &self.seen else {
            return ink.done(bg);
        };
        let cpu: Option<f32> = p.groups.iter().map(Group::cpu).sum();
        let memory: u64 = p.groups.iter().map(Group::memory).sum();
        let mut sum = size_text(memory);
        if self.room > 0 {
            // As it is sold: 36 GB are 36 times 1024 three times.
            sum = format!(
                "{sum} of {} GB",
                (self.room as f64 / f64::from(1 << 30)).round()
            );
        }
        let sum = match cpu {
            Some(_) => format!("{}   {sum} ", percent(cpu)),
            None => format!("{sum} "),
        };
        if ink.col + cells(&sum) < w {
            ink.to(w - cells(&sum), bg);
            ink.put(&sum, "", bg);
        }
        ink.done(bg)
    }

    fn draw_columns(&mut self, w: usize) -> String {
        let mut ink = Ink::new(w);
        if self.page == Page::Terminals && self.seen.is_some() {
            let (cpu, memory) = columns(w, self.sort);
            let both = [(Sort::Cpu, "CPU", cpu), (Sort::Memory, "memory", memory)];
            for (sort, text, width) in both.into_iter().filter(|c| c.2 > 0) {
                let on = self.sort == sort;
                let end = if sort == Sort::Cpu {
                    w.saturating_sub(memory + 1)
                } else {
                    w - 1
                };
                let from = end.saturating_sub(width);
                ink.to(from, None);
                let text = if on {
                    format!("{text} ↓")
                } else {
                    text.to_string()
                };
                let code = if on { ACCENT } else { DIM };
                ink.put(&format!("{text:>width$}"), code, None);
                self.hits.push((1, from..end, Hit::Sort(sort)));
            }
        }
        ink.done(None)
    }

    fn draw_foot(&mut self, w: usize, row: usize) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let mut ink = Ink::new(w);
        if let Mode::Stop(q) = &self.mode {
            let (yes, _) = put_question(&mut ink, w, &q.ask, "1;33", bg, &self.colors);
            self.hits.push((row, yes, Hit::Yes));
            return ink.done(bg);
        }
        if let Some((text, bad, _)) = &self.message {
            let code = if *bad { "31" } else { ACCENT };
            put_message(&mut ink, w, text, code, bg);
            return ink.done(bg);
        }
        let more = Some(Hit::Key('?'));
        let hits = put_buttons(&mut ink, &self.buttons(), more, &self.colors, bg);
        self.hits.extend(hits.into_iter().map(|(c, h)| (row, c, h)));
        ink.done(bg)
    }

    /// What can be done with the row at the cursor, the most wanted first.
    fn buttons(&self) -> Vec<Button<Hit>> {
        let key = |label: &str, key, c| Button::new(label, key, Hit::Key(c));
        let mut all = Vec::new();
        let rows = self.rows();
        if let Some(row) = rows.get(self.index) {
            let mine = match row {
                Row::Item(_, i) | Row::Program(i, _) | Row::Port(_, i, _) => {
                    i.kind == Kind::Ringmaster
                }
                Row::Stranger(_) => false,
            };
            let me = row.terminal().is_some() && row.terminal() == self.me.as_deref();
            let there = row.terminal().is_some() && !me;
            let stop = (!mine && !me).then(|| key("Stop", "x", 'x').danger());
            let port = row.port();
            match self.page {
                Page::Terminals => {
                    all.extend(there.then(|| key("Go There", "↩", '\n').main()));
                    let fold = match row {
                        Row::Program(..) => Some("Hide Programs"),
                        Row::Item(_, i) if self.open.contains(&i.id) => Some("Hide Programs"),
                        Row::Item(_, i) if i.programs.len() > 1 => Some("Show Programs"),
                        _ => None,
                    };
                    all.extend(fold.map(|f| key(f, "Space", ' ')));
                    all.extend(stop);
                    let served = port.is_some_and(|p| p.chosen());
                    all.extend(served.then(|| key("Open in Browser", "o", 'o')));
                    let copy = match (port, row) {
                        (Some(_), _) => "Copy Address",
                        (None, Row::Program(..)) => "Copy Number",
                        _ => "Copy ID",
                    };
                    all.push(key(copy, "y", 'y'));
                    all.push(key("Sort", "s", 's'));
                }
                Page::Ports => {
                    all.push(key("Open in Browser", "↩", '\n').main());
                    all.extend(stop);
                    all.push(key("Copy Address", "y", 'y'));
                    all.extend(there.then(|| key("Its Terminal", "t", 't')));
                }
            }
        }
        all.push(match self.page {
            Page::Terminals => key("Show Ports", "Tab", '\t'),
            Page::Ports => key("Show Terminals", "Tab", '\t'),
        });
        all.push(key("Help", "?", '?'));
        all.push(key("Close", "q", 'q'));
        all
    }

    fn draw_overlay(&mut self, rows: &mut [String], w: usize) {
        let entry = |left: String| Entry {
            left,
            ..Entry::default()
        };
        match &self.mode {
            Mode::Browse => self.help_top = 0,
            Mode::Help => {
                let hits = put_help(rows, w, &self.colors, KEYS, &mut self.help_top);
                let hits = hits.into_iter().map(|(r, c, k)| (r, c, Hit::Help(k)));
                self.hits.extend(hits);
            }
            Mode::Stop(q) => {
                let cols = w.saturating_sub(12).clamp(16, 64);
                let text = prose(&q.says, cols).into_iter();
                let l = text.map(|r| entry(q.says[r].trim_end().to_string()));
                overlay(rows, w, &self.colors, Title::Text(&q.ask), l.collect());
            }
        }
    }
}

const KEYS: &[HelpLine] = &[
    ("↑ ↓  j k", "up, down", '\0'),
    ("Tab", "terminals, ports", '\t'),
    (
        "↩",
        "go to the terminal; a port: open it in the browser",
        '\n',
    ),
    ("Space  ← →", "the programs in a terminal", ' '),
    ("o", "open its port in the browser", 'o'),
    ("t", "the terminal of a port", 't'),
    ("x", "stop it (asks; the second time by force)", 'x'),
    ("y", "copy the address", 'y'),
    ("s", "sort: sidebar, CPU, memory", 's'),
    ("q", "close", 'q'),
];

/// Columns of the numbers.
const CPU: usize = 8;
const MEMORY: usize = 9;

/// How wide the columns are: a narrow pane has room for a name and one
/// number, the one it is sorted by.
fn columns(w: usize, sort: Sort) -> (usize, usize) {
    match sort {
        _ if w >= 34 => (CPU, MEMORY),
        Sort::Cpu => (CPU, 0),
        _ => (0, MEMORY),
    }
}

// ── The list ────────────────────────────────────────────────────────────

struct Line {
    text: String,
    /// The row it is of, when the cursor can go there.
    row: Option<usize>,
}

/// All lines of the page; the screen shows a part of them.
struct Lines<'a> {
    v: &'a View,
    w: usize,
    out: Vec<Line>,
}

impl<'a> Lines<'a> {
    /// The lines, and which the cursor is on.
    fn of(v: &'a View, w: usize) -> (Vec<Line>, usize) {
        let mut l = Lines {
            v,
            w,
            out: Vec::new(),
        };
        let mut group: Option<&Group> = None;
        let mut strangers = false;
        for (n, row) in v.rows().iter().enumerate() {
            match row {
                Row::Item(g, i) => {
                    if !group.is_some_and(|o| std::ptr::eq(o, *g)) {
                        l.group(g);
                        group = Some(g);
                    }
                    l.item(n, i);
                }
                Row::Program(i, r) => l.program(n, i, r),
                Row::Port(g, i, p) => {
                    if !p.chosen() && !strangers {
                        strangers = true;
                        l.heading("Other programs, and between programs");
                    }
                    l.port(n, *p, i, g);
                }
                Row::Stranger(s) => {
                    if !strangers {
                        strangers = true;
                        l.heading("Other programs");
                    }
                    l.stranger(n, s);
                }
            }
        }
        let here = l.out.iter().position(|x| x.row == Some(v.index));
        (l.out, here.unwrap_or(0))
    }

    fn line(&mut self, ink: Ink, bg: Option<Rgb>, row: Option<usize>) {
        self.out.push(Line {
            text: ink.done(bg),
            row,
        });
    }

    fn heading(&mut self, text: &str) {
        if !self.out.is_empty() {
            self.line(Ink::new(self.w), None, None);
        }
        let mut ink = Ink::new(self.w);
        ink.put(&format!(" {text}"), DIM, None);
        self.line(ink, None, None);
    }

    /// Where the numbers begin, less a space.
    fn edge(&self) -> usize {
        let (cpu, memory) = columns(self.w, self.v.sort);
        self.w.saturating_sub(cpu + memory + 2)
    }

    /// The numbers at the right end.
    fn numbers(&self, ink: &mut Ink, cpu: Option<f32>, memory: u64, bg: Option<Rgb>, sum: bool) {
        let (a, b) = match sum {
            true => (DIM, DIM),
            false => tone(cpu, memory),
        };
        let (first, second) = columns(self.w, self.v.sort);
        ink.to(self.w.saturating_sub(first + second + 1), bg);
        if first > 0 {
            ink.put(&format!("{:>first$}", percent(cpu)), a, bg);
        }
        if second > 0 {
            ink.put(&format!("{:>second$}", size_text(memory)), b, bg);
        }
        ink.put(" ", "", bg);
    }

    fn group(&mut self, g: &Group) {
        if !self.out.is_empty() {
            self.line(Ink::new(self.w), None, None);
        }
        let mut ink = Ink::new(self.w);
        ink.put(&format!(" {}", g.name), "1", None);
        let room = self.edge().saturating_sub(ink.col + 3);
        if let Some(d) = g.dir.as_ref().filter(|_| room > 8) {
            let place = tail(&tilde(d, &self.v.home), room);
            ink.put(&format!("  {place}"), DIM, None);
        }
        if g.items.len() > 1 {
            self.numbers(&mut ink, g.cpu(), g.memory(), None, true);
        }
        self.line(ink, None, None);
    }

    /// The start of a row the cursor can be on.
    fn start(&self, n: usize) -> (Ink, Option<Rgb>, &'static str) {
        let on = n == self.v.index;
        let bg = on.then(|| mix(self.v.colors.bg, self.v.colors.fg, 0.12));
        let mut ink = Ink::new(self.w);
        ink.put(if on { "▌" } else { " " }, ACCENT, bg);
        (ink, bg, if on { "1" } else { "" })
    }

    fn item(&mut self, n: usize, i: &Item) {
        let (mut ink, bg, bold) = self.start(n);
        let open = self.v.open.contains(&i.id);
        let more = i.programs.len() > 1 || open;
        let fold = match (more, open) {
            (false, _) => "  ",
            (_, true) => "▾ ",
            (_, false) => "▸ ",
        };
        ink.put(fold, DIM, bg);
        if !i.state.is_empty() && i.state != "idle" {
            let (mark, tone) = mark_for(&i.state);
            let code = match tone {
                Tone::Alert => "31",
                Tone::Done => "32",
                Tone::Working => ACCENT,
                _ => DIM,
            };
            ink.put(&format!("{mark} "), code, bg);
        }
        let edge = self.edge();
        ink.put(&head(&name_of(i), edge.saturating_sub(ink.col)), bold, bg);
        let ports: Vec<String> = i
            .ports
            .iter()
            .filter(|p| p.chosen())
            .map(|p| format!(":{}", p.number))
            .collect();
        let ports = head(&ports.join(" "), 24);
        let title = match i.kind {
            Kind::Loose => "not in a terminal".to_string(),
            _ if i.state == "blocked" => state_words(&i.state).to_string(),
            _ => self.title(i),
        };
        let room = edge.saturating_sub(ink.col + cells(&ports) + 3);
        if room > 6 && !title.is_empty() {
            ink.put(&format!("  {}", head(&title, room)), DIM, bg);
        }
        if !ports.is_empty() && ink.col + cells(&ports) < edge {
            ink.to(edge - cells(&ports), bg);
            ink.put(&ports, ACCENT, bg);
        }
        self.numbers(&mut ink, i.cpu(), i.memory(), bg, false);
        self.line(ink, bg, Some(n));
    }

    /// A shell calls itself like its folder.
    fn title(&self, i: &Item) -> String {
        let home = self.v.home.to_string_lossy();
        let title = i.title.trim();
        match title.strip_prefix(home.as_ref()) {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
            _ if title == i.program => String::new(),
            _ => title.to_string(),
        }
    }

    fn program(&mut self, n: usize, i: &Item, r: &Running) {
        let (mut ink, bg, bold) = self.start(n);
        ink.put("     ", "", bg);
        let edge = self.edge();
        ink.put(&head(&r.name, edge.saturating_sub(ink.col)), bold, bg);
        let port = i.ports.iter().find(|p| p.pid == r.pid);
        let mut text = format!("  {}", r.pid);
        if let Some(p) = port {
            text.push_str(&format!("  :{}", p.number));
        }
        if !r.line.is_empty() {
            text.push_str(&format!("  {}", self.short(&r.line)));
        }
        let room = edge.saturating_sub(ink.col + 1);
        ink.put(&head(&text, room), DIM, bg);
        self.numbers(&mut ink, r.cpu, r.memory, bg, false);
        self.line(ink, bg, Some(n));
    }

    fn short(&self, line: &str) -> String {
        line.replace(&*self.v.home.to_string_lossy(), "~")
    }

    fn port(&mut self, n: usize, p: Port, i: &Item, g: &Group) {
        let name = i.programs.iter().find(|r| r.pid == p.pid);
        let name = name.map(|r| r.name.as_str()).unwrap_or(&i.program);
        let title = self.title(i);
        let place = match i.kind {
            Kind::Loose => format!("{}, not in a terminal", g.name),
            Kind::Ringmaster => g.name.clone(),
            Kind::Terminal if title.is_empty() || title == g.name => g.name.clone(),
            Kind::Terminal => format!("{} · {title}", g.name),
        };
        self.port_row(n, p, name, &place);
    }

    fn stranger(&mut self, n: usize, s: &Stranger) {
        let place = s.folder.as_ref().map(|f| tilde(f, &self.v.home));
        let place = match place.as_deref() {
            None | Some("~") => self.short(&s.line),
            Some(p) => p.to_string(),
        };
        self.port_row(n, s.port, &s.name, &place);
    }

    fn port_row(&mut self, n: usize, p: Port, name: &str, place: &str) {
        let (mut ink, bg, bold) = self.start(n);
        let code = if p.chosen() { "1;33" } else { DIM };
        ink.put(&format!(" {:<7}", format!(":{}", p.number)), code, bg);
        let name = head(name, 22);
        ink.put(&format!("{name:<15} "), bold, bg);
        // Somebody in the same network could use it.
        let reach = if p.open { "network" } else { "" };
        let room = self.w.saturating_sub(ink.col + cells(reach) + 3);
        ink.put(&head(place, room), DIM, bg);
        if p.open {
            ink.to(self.w.saturating_sub(cells(reach) + 1), bg);
            ink.put(reach, DIM, bg);
        }
        self.line(ink, bg, Some(n));
    }
}

#[cfg(test)]
mod tests {
    use super::super::look::tests::picture;
    use super::*;
    use crate::tui::plain;

    struct Bench {
        v: View,
        w: usize,
        h: usize,
    }

    impl Bench {
        fn new(page: Page) -> Bench {
            let mut v = View::new("/w".into(), page);
            v.room = 36 << 30;
            v.set(picture());
            Bench { v, w: 100, h: 24 }
        }

        fn screen(&mut self) -> Vec<String> {
            let (rows, _) = self.v.draw(self.w, self.h);
            crate::appview::tests::keep(&rows, self.w);
            assert_eq!(rows.len(), self.h);
            let rows: Vec<String> = rows.iter().map(|r| plain(r)).collect();
            for r in &rows {
                assert!(cells(r) <= self.w, "{r:?}");
            }
            rows
        }

        fn row(&mut self, text: &str) -> String {
            let l = self.screen();
            let found = l.iter().find(|r| r.contains(text));
            found
                .cloned()
                .unwrap_or_else(|| panic!("no {text}: {l:#?}"))
        }

        fn has(&mut self, text: &str) -> bool {
            self.screen().iter().any(|r| r.contains(text))
        }

        fn key(&mut self, key: K, text: Option<&str>) -> Vec<Cmd> {
            self.screen();
            self.v.key(&Key {
                key,
                mods: 0,
                text: text.map(str::to_string),
            });
            std::mem::take(&mut self.v.cmds)
        }

        fn typed(&mut self, text: &str) -> Vec<Cmd> {
            text.chars()
                .flat_map(|c| self.key(K::Char(c), Some(&c.to_string())))
                .collect()
        }

        fn click(&mut self, text: &str) -> Vec<Cmd> {
            let l = self.screen();
            let row = l.iter().position(|r| r.contains(text)).unwrap();
            let at = l[row].find(text).unwrap();
            let col = cells(&l[row][..at]);
            self.v.mouse(MouseKind::Press, col, row);
            std::mem::take(&mut self.v.cmds)
        }
    }

    /// Clicks a button of the last row.
    fn button(b: &mut Bench, what: &str) -> Vec<Cmd> {
        let rows = b.screen();
        let line = rows.last().unwrap();
        let at = line
            .find(what)
            .unwrap_or_else(|| panic!("no {what}: {line}"));
        b.v.mouse(MouseKind::Press, cells(&line[..at]), rows.len() - 1);
        std::mem::take(&mut b.v.cmds)
    }

    #[test]
    fn buttons_do_what_their_keys_do() {
        for (what, c) in [("Go There", 't'), ("Copy", 'y')] {
            let mut a = Bench::new(Page::Terminals);
            let mut b = Bench::new(Page::Terminals);
            (a.w, b.w) = (160, 160);
            let clicked = button(&mut a, what);
            assert!(!clicked.is_empty(), "{what}");
            assert_eq!(clicked, b.typed(&c.to_string()), "{what}");
        }
        let mut b = Bench::new(Page::Terminals);
        b.w = 160;
        assert_eq!(button(&mut b, "Stop  x"), []);
        assert!(b.screen().last().unwrap().contains("Stop Claude Code?"));
        assert_eq!(button(&mut b, "other key no"), []);
        button(&mut b, "Stop  x");
        assert!(matches!(
            &button(&mut b, "y or ↩ yes")[..],
            [Cmd::Stop(Victim::Terminal(_))]
        ));
        button(&mut b, "Show Ports");
        assert_eq!(b.v.page, Page::Ports);
        b.w = 20;
        button(&mut b, "More…");
        assert!(b.has("Keys"));
        b.click("Tab ");
        assert_eq!(b.v.page, Page::Terminals);
    }

    #[test]
    fn shows_terminals_by_space() {
        let mut b = Bench::new(Page::Terminals);
        let l = b.screen();
        assert!(l[0].starts_with(" Terminals  Ports 2 "), "{}", l[0]);
        assert!(l[0].contains("of 36 GB"), "{}", l[0]);
        let at = |t: &str| l.iter().position(|r| r.contains(t)).unwrap();
        assert!(at(" ring  ~/ring") < at("Claude Code"));
        assert!(at("Claude Code") < at("zsh") && at("zsh") < at("site"));
        assert!(at("cargo  watch") < at(" Ringmaster") && at("window") < at("core"));
        let agent = b.row("Claude Code");
        assert!(
            agent.starts_with("▌▸ ◌ Claude Code  Fix the tests"),
            "{agent}"
        );
        assert!(agent.trim_end().ends_with("303 KB"), "{agent}");
        assert!(agent.contains("4.5 %"));
        // Ports the system handed out say nothing to people.
        assert!(!agent.contains("51000"));
        let shell = b.row("zsh");
        assert!(
            shell.contains(":5173") && shell.contains("7.5 %"),
            "{shell}"
        );
        assert!(b.row("ruby").contains("not in a terminal"));
        assert!(b.row("ruby").contains(":3000"));
        // Narrow: names and numbers stay.
        for w in [20, 34, 50, 60, 80, 140] {
            b.w = w;
            b.screen();
        }
        b.w = 44;
        let agent = b.row("Claude Code");
        assert!(
            agent.contains("4.5 %") && agent.contains("303 KB"),
            "{agent}"
        );
    }

    /// Beside another pane there may be room for one number only.
    #[test]
    fn a_narrow_pane_keeps_the_names() {
        let mut b = Bench::new(Page::Terminals);
        for w in 23..34 {
            b.w = w;
            assert!(b.has("Claude"), "{w}: {:#?}", b.screen());
            assert!(b.row("Claude").contains(" KB"), "{w}: memory stays");
        }
        // The one that sorts is the one that is asked for.
        b.typed("s");
        b.w = 24;
        assert!(b.row("CPU").contains('↓'), "{:#?}", b.screen());
        assert!(b.row("Claude").contains(" %"));
        assert!(!b.row("Claude").contains(" KB"));
    }

    #[test]
    fn unfolds_goes_there_and_opens() {
        let mut b = Bench::new(Page::Terminals);
        assert_eq!(b.typed("t"), [Cmd::Go("t1".into())]);
        b.typed(" ");
        assert!(b.row("102  -x 102").contains("node"));
        // Down through its three programs, and back up to the terminal.
        b.typed("jj");
        assert!(b.row("▌").contains("101"));
        assert_eq!(b.key(K::Enter, None), [Cmd::Go("t1".into())]);
        b.key(K::Left, None);
        assert!(b.row("▌").contains("Claude Code") && !b.has("-x 102"));
        b.typed("j");
        let five = |pid| Port {
            number: 5173,
            pid,
            open: false,
        };
        let open = Cmd::Browse(five(202), Some("t2".into()));
        assert_eq!(b.typed("o"), [open]);
        assert_eq!(b.typed("y"), [Cmd::Copy("http://localhost:5173".into())]);
        b.typed("j");
        assert_eq!(b.typed("t"), []);
        assert!(b.has("It runs in no terminal"));
        b.v.me = Some("t1".into());
        b.typed("g");
        assert_eq!(b.key(K::Enter, None), []);
        assert!(b.has("You are in it"));
        assert_eq!(b.typed("q"), [Cmd::Quit]);
        // A second click unfolds, like Space.
        b.typed("g");
        b.click("Claude Code");
        assert!(b.has("-x 102"));
    }

    #[test]
    fn asks_before_it_stops() {
        let mut b = Bench::new(Page::Terminals);
        assert_eq!(b.typed("x"), []);
        assert!(b.has("Stop Claude Code?"));
        assert!(b.has("The terminal closes, and with it node, claude. It is"));
        assert_eq!(b.typed("n"), []);
        assert_eq!(b.typed("xy"), [Cmd::Stop(Victim::Terminal("t1".into()))]);
        // One program, politely first.
        b.typed(" j");
        assert_eq!(b.typed("x"), []);
        assert!(b.has("node (number 102) is asked to end."));
        let stop = |force| Cmd::Stop(Victim::Program(102, 1020, force));
        assert_eq!(b.typed("y"), [stop(false)]);
        b.typed("x");
        assert!(b.has("Force node?") && b.has("still runs"));
        assert_eq!(b.typed("y"), [stop(true)]);
        // Not itself.
        b.typed("Gx");
        assert!(b.has("That is Ringmaster itself") && !b.has("Stop core?"));
        b.v.me = Some("t1".into());
        b.typed("gx");
        assert!(b.has("q closes it"));
    }

    #[test]
    fn lists_ports() {
        let mut b = Bench::new(Page::Ports);
        let l = b.screen();
        let at = |t: &str| l.iter().position(|r| r.contains(t)).unwrap();
        assert!(at(":3000") < at(":5173") && at(":5173") < at("Other programs"));
        assert!(at("Other programs") < at(":5432") && at(":5432") < at(":51000"));
        assert!(
            b.row(":3000")
                .contains("ruby            site, not in a terminal")
        );
        assert!(b.row(":5173").contains("node            ring · ~/ring"));
        assert!(b.row(":5432").contains("postgres        /var/db"));
        let three = Port {
            number: 3000,
            pid: 500,
            open: false,
        };
        assert_eq!(b.key(K::Enter, None), [Cmd::Browse(three, None)]);
        assert_eq!(
            b.typed("xy"),
            [Cmd::Stop(Victim::Program(500, 5000, false))]
        );
        b.typed("j");
        assert_eq!(b.typed("t"), [Cmd::Go("t2".into())]);
        b.typed("jx");
        assert!(b.has("postgres (number 700, on port 5432) is asked to end."));
        assert!(b.has("started in Ringmaster."));
        b.typed("n");
        b.key(K::Tab, None);
        assert!(b.has("Claude Code"));
        b.click("Ports 2");
        assert!(b.has("postgres"));
    }

    #[test]
    fn a_long_title_leaves_the_port() {
        let mut p = picture();
        p.groups[0].items[1].title = "python3 -m http.server ".repeat(9);
        let mut b = Bench::new(Page::Terminals);
        b.v.set(p);
        for w in 50..120 {
            b.w = w;
            assert!(b.row("zsh").contains("… :5173 "), "{w}: {}", b.row("zsh"));
        }
    }

    #[test]
    fn several_ports_are_picked_from_their_page() {
        let mut p = picture();
        let more = Port {
            number: 4000,
            pid: 201,
            open: true,
        };
        p.groups[0].items[1].ports.push(more);
        let mut b = Bench::new(Page::Terminals);
        b.v.set(p);
        b.typed("j");
        assert!(b.row("▌").contains(":4000 :5173"));
        assert_eq!(b.typed("o"), []);
        assert!(b.has("2 ports: which one?"));
        assert!(b.row("▌").contains(":4000") && b.row("▌").ends_with("network"));
        let open = Cmd::Browse(more, Some("t2".into()));
        assert_eq!(b.typed("o"), [open]);
    }

    #[test]
    fn sorts_and_keeps_the_cursor_on_its_program() {
        let mut b = Bench::new(Page::Terminals);
        b.typed("j");
        assert!(b.row("▌").contains("zsh"));
        // By CPU the shell with five programs comes before the agent.
        b.typed("s");
        let l = b.screen();
        let at = |t: &str| l.iter().position(|r| r.contains(t)).unwrap();
        assert!(at("zsh") < at("Claude Code") && l[1].contains("CPU ↓"));
        assert!(b.row("▌").contains("zsh"));
        // The space with the most memory first, Ringmaster last.
        b.typed("s");
        let l = b.screen();
        let at = |t: &str| l.iter().position(|r| r.contains(t)).unwrap();
        assert!(at(" ring  ") < at(" site") && at(" site") < at("Background"));
        assert!(at("Background") < at(" Ringmaster"));
        b.click("CPU");
        assert!(b.row("CPU").contains("CPU ↓"));
        // It ended: the cursor is where it was.
        let mut p = picture();
        p.groups[0].items.remove(1);
        b.v.set(p);
        assert!(b.screen().iter().any(|r| r.starts_with('▌')));
    }

    #[test]
    fn waits_for_the_first_numbers() {
        let mut b = Bench::new(Page::Terminals);
        b.v.seen = None;
        assert!(b.has("Looking at what runs"));
        b.typed("xo y\tjt");
        b.v.set(Picture::default());
        assert!(b.has("No program listens"));
        b.key(K::Tab, None);
        assert!(b.has("Ringmaster isn't running"));
        let mut p = picture();
        for r in p.groups.iter_mut().flat_map(|g| &mut g.items) {
            r.programs.iter_mut().for_each(|r| r.cpu = None);
        }
        b.v.set(p);
        assert!(!b.has("%"));
    }

    #[test]
    fn nothing_breaks_it() {
        let mut seed = 11u32;
        let mut next = move |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as usize % n
        };
        let mut b = Bench::new(Page::Terminals);
        let keys = [
            K::Up,
            K::Down,
            K::Left,
            K::Right,
            K::PageDown,
            K::PageUp,
            K::Home,
            K::End,
            K::Enter,
            K::Tab,
            K::Esc,
            K::Backspace,
            K::F(1),
        ];
        for _ in 0..3000 {
            match next(6) {
                0 => {
                    b.key(keys[next(keys.len())].clone(), None);
                }
                1 => {
                    let c = b"jkgGstoxy ?n\t"[next(13)] as char;
                    b.typed(&c.to_string());
                }
                2 => {
                    let kinds = [MouseKind::Press, MouseKind::WheelDown, MouseKind::WheelUp];
                    b.v.mouse(kinds[next(3)], next(b.w), next(b.h));
                }
                3 => (b.w, b.h) = (10 + next(120), 5 + next(30)),
                4 => {
                    let mut p = picture();
                    let n = next(p.groups.len() + 1);
                    p.groups.truncate(n);
                    b.v.set(p);
                }
                _ => {
                    b.screen();
                }
            }
            b.v.cmds.clear();
        }
    }
}
