//! The screen of `ring spending`: what it shows, its keys and mouse. No
//! I/O: what happens outside is a `Cmd` for the program around it.

use super::look::{self, By, Sum, cost, tokens};
use super::store::{KEEP, Turn};
use crate::editor::keys::{K, Key, MouseKind, m};
use crate::spaceform::tilde;
use crate::tui::{
    ACCENT, Button, Colors, DIM, Entry, HelpLine, Ink, Presses, Spot, Title, cells, head, is_yes,
    latin, light, mix, overlay, press, prose, put_buttons, put_help, put_message, put_question,
    tail,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Quit,
    /// Forget the whole history; the person said yes.
    Clear,
    /// Show the settings of the usage bar and this history.
    Settings,
}

/// How many days are shown, today among them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Range {
    Today,
    Week,
    Month,
}

const RANGES: [(Range, &str); 3] = [
    (Range::Today, " Today "),
    (Range::Week, " 7 Days "),
    (Range::Month, " 30 Days "),
];

impl Range {
    pub fn days(self) -> i64 {
        match self {
            Range::Today => 1,
            Range::Week => 7,
            Range::Month => 30,
        }
    }
}

const GROUPS: [(By, &str); 3] = [
    (By::Project, " By Project "),
    (By::Agent, " By Agent "),
    (By::Model, " By Model "),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Column {
    Name,
    Turns,
    Input,
    Output,
    Cache,
    Tokens,
    Cost,
}

enum Mode {
    Browse,
    Clear,
    /// The list of keys, scrolled so far.
    Help(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Range(Range),
    By(By),
    Sort(Column),
    /// A day in the chart.
    Day(i64),
    Row(usize),
    Key(char),
}

pub struct View {
    pub cmds: Vec<Cmd>,
    pub colors: Colors,
    home: PathBuf,
    /// What agents and profiles are called.
    pub names: HashMap<String, String>,
    /// Whether turns are recorded (`spending_history`).
    pub on: bool,
    turns: Option<Vec<Turn>>,
    today: i64,
    range: Range,
    by: By,
    sort: Column,
    /// The other way round.
    turned: bool,
    /// The row the cursor is on, by its name.
    cursor: Option<String>,
    index: usize,
    mode: Mode,
    message: Option<(String, bool, Instant)>,
    top: usize,
    body: usize,
    total: usize,
    follow: bool,
    mouse: Option<(usize, usize)>,
    presses: Presses,
    hits: Vec<Spot<Hit>>,
}

const NOTE_FOR: Duration = Duration::from_secs(6);
/// Rows of the bars.
const CHART: usize = 5;

/// The line under the sums: nobody should take this for a bill.
const NO_BILL: &str = "Costs are what the agents say themselves: for Claude Code its \
    own estimate at API prices. Not a bill; a plan is paid separately.";
const NO_COST: &str = "no cost reported";

/// "Mon 21 Dec" of a day counted from 1970.
pub fn date(day: i64) -> String {
    let (_, month, date, week) = calendar(day);
    format!("{week} {date} {month}")
}

/// Year, month, day of the month, day of the week.
pub fn calendar(day: i64) -> (i64, &'static str, i64, &'static str) {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    const WEEK: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    let (y, m, d) = civil(day);
    (
        y,
        MONTHS[m as usize - 1],
        d,
        WEEK[day.rem_euclid(7) as usize],
    )
}

/// Year, month and day of a day counted from 1970.
pub fn civil(day: i64) -> (i64, i64, i64) {
    // SAFETY: a plain struct that gmtime_r fills in; zeros are valid.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::gmtime_r(&((day * 86_400) as libc::time_t), &mut tm);
        tm
    };
    (
        i64::from(tm.tm_year) + 1900,
        i64::from(tm.tm_mon) + 1,
        i64::from(tm.tm_mday),
    )
}

fn many(n: u64, one: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    }
}

/// Tokens in words; an agent that says none isn't one that used none.
fn token_text(s: &Sum) -> String {
    match s.tokens() {
        0 if s.turns > 0 => "not reported".into(),
        n => tokens(n),
    }
}

impl View {
    pub fn new(home: PathBuf) -> View {
        View {
            cmds: Vec::new(),
            colors: Colors::default(),
            home,
            names: HashMap::new(),
            on: true,
            turns: None,
            today: 0,
            range: Range::Week,
            by: By::Project,
            sort: Column::Cost,
            turned: false,
            cursor: None,
            index: 0,
            mode: Mode::Browse,
            message: None,
            top: 0,
            body: 1,
            total: 0,
            follow: true,
            mouse: None,
            presses: Presses::default(),
            hits: Vec::new(),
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

    pub fn set(&mut self, turns: Vec<Turn>, today: i64) {
        (self.turns, self.today) = (Some(turns), today);
    }

    /// What was recorded.
    fn all(&self) -> &[Turn] {
        self.turns.as_deref().unwrap_or_default()
    }

    fn shown(&self) -> impl Iterator<Item = &Turn> {
        look::last(self.all(), self.today, self.range.days())
    }

    /// The table: what a row is, and its sum.
    fn rows(&self) -> Vec<(String, Sum)> {
        let mut rows = look::grouped(self.shown(), self.by);
        // Where nobody knows, equal rows are in the order of their names.
        rows.sort_by_key(|r| self.label(&r.0).to_lowercase());
        let of = |s: &Sum| match self.sort {
            Column::Name => 0,
            Column::Turns => s.turns,
            Column::Input => s.input,
            Column::Output => s.output,
            Column::Cache => s.cache(),
            // Without a cost: after those that have one.
            Column::Cost => s.cost.map_or(0, |c| (c * 1e6) as u64 + 1),
            Column::Tokens => s.tokens(),
        };
        rows.sort_by_key(|r| {
            std::cmp::Reverse((
                of(&r.1),
                match self.sort {
                    Column::Cost => r.1.tokens(),
                    _ => 0,
                },
            ))
        });
        if self.turned {
            rows.reverse();
        }
        rows
    }

    fn label(&self, key: &str) -> String {
        match self.by {
            By::Project if key.is_empty() => "No folder".into(),
            By::Project => tilde(Path::new(key), &self.home),
            By::Agent => match self.names.get(key) {
                Some(n) => n.clone(),
                None => crate::agents::display_name(key),
            },
            By::Model if key.is_empty() => "Model not reported".into(),
            By::Model => key.to_string(),
        }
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
            Mode::Help(top) => match k.key {
                K::Down => self.mode = Mode::Help(top + 1),
                K::Up => self.mode = Mode::Help(top.saturating_sub(1)),
                _ => {}
            },
            Mode::Clear => {
                if is_yes(k) {
                    self.cmds.push(Cmd::Clear);
                }
            }
        }
    }

    fn browse(&mut self, k: &Key) {
        let cmd = k.mods & m::SUPER != 0;
        let page = self.body.saturating_sub(1).max(1) as isize;
        let c = match &k.key {
            K::Up if cmd => return self.go(0),
            K::Down if cmd => return self.go(usize::MAX),
            K::Up => return self.go(self.index.saturating_sub(1)),
            K::Down => return self.go(self.index + 1),
            K::Left => return self.step(-1),
            K::Right => return self.step(1),
            K::PageUp => return self.scroll(-page),
            K::PageDown => return self.scroll(page),
            K::Home => return self.go(0),
            K::End => return self.go(usize::MAX),
            K::Tab => '\t',
            K::F(1) => '?',
            K::Char(c) if k.mods & (m::CTRL | m::SUPER) == 0 => {
                let typed = k.text.as_deref().and_then(|t| t.chars().next());
                latin(typed.unwrap_or(*c))
            }
            _ => return,
        };
        self.letter(c);
    }

    fn letter(&mut self, c: char) {
        match c {
            'j' => self.go(self.index + 1),
            'k' => self.go(self.index.saturating_sub(1)),
            't' => self.show(Range::Today),
            'w' => self.show(Range::Week),
            'm' => self.show(Range::Month),
            '\t' => {
                let at = GROUPS.iter().position(|g| g.0 == self.by).unwrap_or(0);
                self.group(GROUPS[(at + 1) % GROUPS.len()].0);
            }
            's' => self.sort_by(match self.sort {
                Column::Cost => Column::Tokens,
                Column::Tokens => Column::Turns,
                Column::Turns => Column::Name,
                _ => Column::Cost,
            }),
            'x' if self.all().is_empty() => self.say("There is no history", false),
            'x' => self.mode = Mode::Clear,
            ',' => self.cmds.push(Cmd::Settings),
            '?' => self.mode = Mode::Help(0),
            'q' => self.cmds.push(Cmd::Quit),
            _ => {}
        }
    }

    fn step(&mut self, by: isize) {
        let at = RANGES.iter().position(|r| r.0 == self.range).unwrap_or(0);
        let to = at.saturating_add_signed(by).min(RANGES.len() - 1);
        self.show(RANGES[to].0);
    }

    fn show(&mut self, range: Range) {
        (self.range, self.follow) = (range, true);
    }

    fn group(&mut self, by: By) {
        if by != self.by {
            self.by = by;
            (self.cursor, self.index, self.top) = (None, 0, 0);
        }
    }

    /// The same column again: the other way round.
    fn sort_by(&mut self, c: Column) {
        self.turned = c == self.sort && !self.turned;
        (self.sort, self.follow) = (c, true);
    }

    fn go(&mut self, to: usize) {
        let rows = self.rows();
        let to = to.min(rows.len().saturating_sub(1));
        let key = rows.get(to).map(|r| r.0.clone());
        (self.index, self.cursor, self.follow) = (to, key, true);
    }

    fn scroll(&mut self, by: isize) {
        let most = self.total.saturating_sub(self.body);
        self.top = self.top.saturating_add_signed(by).min(most);
    }

    pub fn mouse(&mut self, kind: MouseKind, col: usize, row: usize) {
        self.mouse = Some((col, row));
        let wheel = match kind {
            MouseKind::WheelDown => 3,
            MouseKind::WheelUp => -3,
            MouseKind::Press => 0,
            _ => return,
        };
        if wheel != 0 {
            return match &mut self.mode {
                Mode::Help(top) => *top = top.saturating_add_signed(wheel),
                _ => self.scroll(wheel),
            };
        }
        let again = self.presses.again(col, row);
        self.message = None;
        let at = |(r, c, _): &&Spot<Hit>| *r == row && c.contains(&col);
        let hit = self.hits.iter().rev().find(at).map(|h| h.2);
        if !matches!(self.mode, Mode::Browse) {
            // A click beside the panel closes it.
            return match hit {
                Some(Hit::Key('y')) if again => {}
                Some(Hit::Key(c)) if matches!(self.mode, Mode::Clear) => self.key(&press(c)),
                Some(Hit::Key(c)) => {
                    self.mode = Mode::Browse;
                    self.key(&press(c));
                }
                _ => self.mode = Mode::Browse,
            };
        }
        match hit {
            Some(Hit::Range(r)) => self.show(r),
            Some(Hit::By(b)) => self.group(b),
            Some(Hit::Sort(c)) => self.sort_by(c),
            Some(Hit::Day(d)) => self.tell(d),
            Some(Hit::Row(i)) => self.go(i),
            Some(Hit::Key(c)) => self.key(&press(c)),
            None => {}
        }
    }

    /// What one day was.
    fn tell(&mut self, day: i64) {
        let s = Sum::of(look::last(self.all(), day, 1));
        let text = match s.turns {
            0 => format!("{}: nothing", date(day)),
            n => format!(
                "{}: {}, tokens {}, {}",
                date(day),
                cost(&s).unwrap_or_else(|| NO_COST.into()),
                token_text(&s),
                many(n, "turn")
            ),
        };
        self.say(text, false);
    }

    // ── Drawing ─────────────────────────────────────────────────────────

    /// The rows of the screen and the caret's place (there is none).
    pub fn draw(&mut self, w: usize, h: usize) -> (Vec<String>, Option<(usize, usize)>) {
        let h = h.max(6);
        let old = |m: &(String, bool, Instant)| m.2.elapsed() >= NOTE_FOR;
        if self.message.as_ref().is_some_and(old) {
            self.message = None;
        }
        self.hits.clear();
        let mut out = vec![self.draw_head(w)];
        if self.all().is_empty() {
            out.extend(self.draw_empty(w, h - 2));
        } else {
            self.draw_history(&mut out, w, h);
        }
        out.resize_with(h - 1, || Ink::new(w).done(None));
        out.push(self.draw_foot(w, h - 1));
        self.draw_overlay(&mut out, w);
        let clear = matches!(self.mode, Mode::Browse);
        light(&mut out, &self.hits, self.mouse, &self.colors, |h| {
            clear || matches!(h, Hit::Key(_))
        });
        (out, None)
    }

    fn draw_head(&mut self, w: usize) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let mut ink = Ink::new(w);
        for (range, text) in RANGES {
            let from = ink.col;
            let code = if range == self.range { "1" } else { DIM };
            ink.put(text, code, bg);
            self.hits.push((0, from..ink.col, Hit::Range(range)));
        }
        let off = "Recording is off ";
        if !self.on && ink.col + cells(off) < w {
            ink.to(w - cells(off), bg);
            ink.put(off, ACCENT, bg);
        }
        ink.done(bg)
    }

    fn draw_empty(&self, w: usize, n: usize) -> Vec<String> {
        let text = match (&self.turns, self.on) {
            (None, _) => "Reading the history…",
            (_, true) => {
                "Nothing here yet.\n\nStart an agent from the + menu: when a turn in its chat \
                 is over, what it used is listed here. Agents in their own terminal \
                 interface aren't counted."
            }
            (_, false) => {
                "The history is off.\n\nTurn it on under Settings, Usage, Spending history. \
                 It stays on this computer and holds no text of your chats."
            }
        };
        let cols = w.saturating_sub(4).clamp(4, 60);
        let lines = prose(text, cols);
        let from = n.saturating_sub(lines.len()) / 2;
        (0..n)
            .map(|r| {
                let mut ink = Ink::new(w);
                let line = r.checked_sub(from).and_then(|i| Some((i, lines.get(i)?)));
                if let Some((i, line)) = line {
                    let line = text[line.clone()].trim_end();
                    ink.to(w.saturating_sub(cells(line)) / 2, None);
                    ink.put(line, if i == 0 { "1" } else { DIM }, None);
                }
                ink.done(None)
            })
            .collect()
    }

    fn draw_history(&mut self, out: &mut Vec<String>, w: usize, h: usize) {
        let sum = Sum::of(self.shown());
        out.push(self.draw_sums(&sum, w));
        for r in prose(NO_BILL, w.saturating_sub(2)).into_iter().take(2) {
            let mut ink = Ink::new(w);
            ink.put(&format!(" {}", NO_BILL[r].trim_end()), DIM, None);
            out.push(ink.done(None));
        }
        // The table needs its headings, some rows and the foot.
        if h >= out.len() + CHART + 3 + 7 {
            out.push(Ink::new(w).done(None));
            self.draw_chart(out, w);
        }
        out.push(Ink::new(w).done(None));
        let at = out.len();
        out.push(self.draw_groups(w, at));
        let widths = columns(w);
        out.push(self.draw_columns(w, &widths, at + 1));
        self.draw_table(out, w, h, &widths);
    }

    fn draw_sums(&self, s: &Sum, w: usize) -> String {
        let mut ink = Ink::new(w);
        let cost = cost(s).unwrap_or_else(|| match s.turns {
            0 => "Nothing in this time".into(),
            _ => NO_COST.into(),
        });
        ink.put(&format!(" {cost}"), "1;33", None);
        let mut parts = Vec::new();
        if s.turns > 0 {
            parts.push(many(s.turns, "turn"));
            match s.tokens() {
                0 => parts.push("no tokens reported".into()),
                _ => parts.extend([
                    format!("input {}", tokens(s.input)),
                    format!("output {}", tokens(s.output)),
                    format!("cache {}", tokens(s.cache())),
                ]),
            }
            if s.cost.is_some() && s.unpriced > 0 {
                parts.push(format!("{} with {NO_COST}", many(s.unpriced, "turn")));
            }
        }
        for p in parts {
            let text = format!("   {p}");
            // Whole numbers or none.
            if ink.col + cells(&text) >= w {
                break;
            }
            ink.put(&text, "", None);
        }
        ink.done(None)
    }

    /// Bars for the days: of what the table is sorted by. One day alone
    /// says little, so today comes with the week before it.
    fn draw_chart(&mut self, out: &mut Vec<String>, w: usize) {
        let n = self.range.days().max(7);
        let days = look::by_day(self.all(), self.today, n);
        let priced = days.iter().any(|d| d.1.cost.is_some());
        let (what, value): (_, fn(&Sum) -> f64) = match self.sort {
            Column::Cost if priced => ("Cost", |s| s.cost.unwrap_or(0.0)),
            Column::Turns => ("Turns", |s| s.turns as f64),
            Column::Input => ("Input tokens", |s| s.input as f64),
            Column::Output => ("Output tokens", |s| s.output as f64),
            Column::Cache => ("Cache tokens", |s| s.cache() as f64),
            _ => ("Tokens", |s| s.tokens() as f64),
        };
        let words = |v: f64| match what {
            "Cost" => look::dollars(v),
            "Turns" => format!("{v}"),
            _ => tokens(v as u64),
        };
        let most = days.iter().map(|d| value(&d.1)).fold(0.0, f64::max);
        let mut ink = Ink::new(w);
        ink.put(&format!(" {what} per day"), "1", None);
        if most > 0.0 {
            ink.put(&format!("   at most {}", words(most)), DIM, None);
        }
        out.push(ink.done(None));
        let step = (w.saturating_sub(2) / n as usize).clamp(1, 9);
        let bar = step.saturating_sub(1).max(1);
        let first = out.len();
        for level in (0..CHART).rev() {
            let mut ink = Ink::new(w);
            for (i, (day, s)) in days.iter().enumerate() {
                ink.to(1 + i * step, None);
                let v = value(s);
                // Eighths of a cell; what is there at all is seen.
                let full = match v > 0.0 {
                    true => ((v / most * (CHART * 8) as f64).round() as usize).max(1),
                    false => 0,
                };
                let cell = full.saturating_sub(level * 8).min(8);
                let c = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][cell];
                let inside = *day > self.today - self.range.days();
                let code = if inside { ACCENT } else { DIM };
                ink.put(&c.to_string().repeat(bar), code, None);
            }
            out.push(ink.done(None));
        }
        let mut ink = Ink::new(w);
        for (i, (day, _)) in days.iter().enumerate() {
            let (_, _, date, week) = calendar(*day);
            let text = match step {
                7.. => format!("{week} {date}"),
                // Under narrow bars there is room for some.
                _ if (n - 1 - i as i64) % 5 == 0 || step > 3 => date.to_string(),
                _ => continue,
            };
            let at = 1 + i * step;
            if ink.col > at || at + cells(&text) > w {
                continue;
            }
            ink.to(at, None);
            let code = if *day == self.today { "1" } else { DIM };
            ink.put(&text, code, None);
        }
        out.push(ink.done(None));
        for row in first..=first + CHART {
            for (i, (day, _)) in days.iter().enumerate() {
                let at = 1 + i * step;
                self.hits.push((row, at..at + bar, Hit::Day(*day)));
            }
        }
    }

    fn draw_groups(&mut self, w: usize, row: usize) -> String {
        let mut ink = Ink::new(w);
        for (by, text) in GROUPS {
            let from = ink.col;
            let on = by == self.by;
            let bg = on.then(|| self.colors.chip());
            ink.put(text, if on { "1" } else { DIM }, bg);
            self.hits.push((row, from..ink.col, Hit::By(by)));
        }
        ink.done(None)
    }

    fn draw_columns(&mut self, w: usize, widths: &[(Column, usize)], row: usize) -> String {
        let mut ink = Ink::new(w);
        let name = match self.by {
            By::Project => "Project",
            By::Agent => "Agent",
            By::Model => "Model",
        };
        let mark = |c| match (self.sort == c, self.turned) {
            (false, _) => "",
            (_, false) => " ↓",
            (_, true) => " ↑",
        };
        let code = |c| if self.sort == c { ACCENT } else { DIM };
        let mut hits = Vec::new();
        ink.put(
            &format!("  {name}{}", mark(Column::Name)),
            code(Column::Name),
            None,
        );
        hits.push((row, 1..ink.col, Hit::Sort(Column::Name)));
        let mut end = w.saturating_sub(1 + widths.iter().map(|c| c.1).sum::<usize>());
        for (c, width) in widths {
            let text = match c {
                Column::Turns => "Turns",
                Column::Input => "Input",
                Column::Output => "Output",
                Column::Cache => "Cache",
                Column::Tokens => "Tokens",
                Column::Cost => "Cost",
                Column::Name => name,
            };
            let text = format!("{text}{}", mark(*c));
            ink.to(end, None);
            ink.put(&format!("{text:>width$}"), code(*c), None);
            end += width;
            let from = end - cells(&text).min(*width);
            hits.push((row, from..end, Hit::Sort(*c)));
        }
        self.hits.extend(hits);
        ink.done(None)
    }

    fn draw_table(
        &mut self,
        out: &mut Vec<String>,
        w: usize,
        h: usize,
        widths: &[(Column, usize)],
    ) {
        let rows = self.rows();
        // The cursor stays on its row, wherever that is now.
        let place = rows.iter().position(|r| Some(&r.0) == self.cursor.as_ref());
        self.index = place.unwrap_or(self.index.min(rows.len().saturating_sub(1)));
        self.total = rows.len();
        self.body = h.saturating_sub(out.len() + 1).max(1);
        if std::mem::take(&mut self.follow) {
            self.top = self.top.min(self.index);
            self.top = self.top.max((self.index + 1).saturating_sub(self.body));
        }
        self.scroll(0);
        let lit = Some(mix(self.colors.bg, self.colors.fg, 0.10));
        let room = w.saturating_sub(4 + widths.iter().map(|c| c.1).sum::<usize>());
        for (i, (key, s)) in rows.iter().enumerate().skip(self.top).take(self.body) {
            let here = i == self.index;
            let bg = lit.filter(|_| here);
            let mut ink = Ink::new(w);
            ink.put(if here { "▌ " } else { "  " }, ACCENT, bg);
            let name = self.label(key);
            let name = match self.by {
                By::Project => tail(&name, room),
                _ => head(&name, room),
            };
            ink.put(&name, if here { "1" } else { "" }, bg);
            ink.to(room + 3, bg);
            for (c, width) in widths {
                let (text, code) = match c {
                    Column::Turns => (s.turns.to_string(), ""),
                    Column::Input => (tokens(s.input), DIM),
                    Column::Output => (tokens(s.output), DIM),
                    Column::Cache => (tokens(s.cache()), DIM),
                    Column::Tokens if s.tokens() == 0 => ("not reported".into(), DIM),
                    Column::Tokens => (tokens(s.tokens()), ""),
                    _ => match cost(s) {
                        Some(c) => (c, "1"),
                        None if *width > cells(NO_COST) => (NO_COST.into(), DIM),
                        None => ("no cost".into(), DIM),
                    },
                };
                ink.put(&format!("{text:>width$}"), code, bg);
            }
            self.hits.push((out.len(), 0..w, Hit::Row(i)));
            out.push(ink.done(bg));
        }
        if rows.is_empty() {
            let mut ink = Ink::new(w);
            ink.put("  No turns in this time", DIM, None);
            out.push(ink.done(None));
        }
    }

    fn draw_foot(&mut self, w: usize, row: usize) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let mut ink = Ink::new(w);
        if let Mode::Clear = self.mode {
            let ask = "Clear the whole history?";
            let (yes, no) = put_question(&mut ink, w, ask, "1;33", bg, &self.colors);
            self.hits.push((row, yes, Hit::Key('y')));
            self.hits.push((row, no, Hit::Key('n')));
            return ink.done(bg);
        }
        if let Some((text, bad, _)) = &self.message {
            let code = if *bad { "31" } else { ACCENT };
            put_message(&mut ink, w, text, code, bg);
            return ink.done(bg);
        }
        let mut list = vec![Button::new("Settings…", ",", Hit::Key(','))];
        if !self.on {
            // The first thing to do here.
            list = vec![Button::new("Turn On in Settings…", ",", Hit::Key(',')).main()];
        }
        if !self.all().is_empty() {
            list.push(Button::new("Clear History…", "x", Hit::Key('x')).danger());
        }
        list.push(Button::new("Help", "?", Hit::Key('?')));
        list.push(Button::new("Close", "q", Hit::Key('q')));
        let found = put_buttons(&mut ink, &list, Some(Hit::Key('?')), &self.colors, bg);
        self.hits
            .extend(found.into_iter().map(|(c, h)| (row, c, h)));
        ink.done(bg)
    }

    fn draw_overlay(&mut self, rows: &mut [String], w: usize) {
        match &mut self.mode {
            Mode::Browse => {}
            Mode::Help(top) => {
                let hits = put_help(rows, w, &self.colors, KEYS, top);
                let hits = hits.into_iter().map(|(r, c, k)| (r, c, Hit::Key(k)));
                self.hits.extend(hits);
            }
            Mode::Clear => {
                let turns: u64 = self.all().iter().map(|t| t.turns).sum();
                let text = format!(
                    "What {} used is forgotten on this computer, older days than the {} shown \
                     here too. Your chats stay, and nothing changes at the agents.",
                    many(turns, "turn"),
                    KEEP.min(30),
                );
                let cols = w.saturating_sub(12).clamp(16, 60);
                let entry = |r: std::ops::Range<usize>| Entry {
                    left: text[r].trim_end().to_string(),
                    ..Entry::default()
                };
                let l = prose(&text, cols).into_iter().map(entry).collect();
                overlay(rows, w, &self.colors, Title::Text("Clear History"), l);
            }
        }
    }
}

const KEYS: &[HelpLine] = &[
    ("↑ ↓  j k", "up, down", '\0'),
    ("← →", "today, 7 days, 30 days", '\0'),
    ("t", "today", 't'),
    ("w", "7 days", 'w'),
    ("m", "30 days", 'm'),
    ("Tab", "by project, by agent, by model", '\t'),
    ("s", "sort: cost, tokens, turns, name", 's'),
    (",", "settings", ','),
    ("x", "clear the history (asks)", 'x'),
    ("q", "close", 'q'),
];

/// The columns that fit beside the names, and how wide they are.
fn columns(w: usize) -> Vec<(Column, usize)> {
    let mut out = Vec::new();
    if w >= 44 {
        out.push((Column::Turns, 8));
    }
    if w >= 92 {
        out.extend([(Column::Input, 9), (Column::Output, 9), (Column::Cache, 9)]);
    }
    if w >= 34 {
        out.push((Column::Tokens, 13));
    }
    out.push((Column::Cost, if w >= 70 { 18 } else { 10 }));
    out
}

#[cfg(test)]
mod tests {
    use super::super::look::tests::history;
    use super::*;
    use crate::tui::plain;

    struct Bench {
        v: View,
        w: usize,
        h: usize,
    }

    impl Bench {
        fn new() -> Bench {
            let mut v = View::new("/w".into());
            v.names.insert("work".into(), "Claude (work)".into());
            v.set(history(), 100);
            Bench { v, w: 110, h: 30 }
        }

        fn screen(&mut self) -> Vec<String> {
            let (rows, _) = self.v.draw(self.w, self.h);
            crate::appview::tests::keep(&rows, self.w);
            assert_eq!(rows.len(), self.h.max(6));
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

        /// The first words of the table's rows.
        fn table(&mut self) -> Vec<String> {
            let l = self.screen();
            let from = l.iter().position(|r| r.contains("Turns")).unwrap() + 1;
            let rows = l[from..].iter().take_while(|r| !r.is_empty());
            let name = |r: &String| r[r.find(char::is_alphanumeric).unwrap_or(0)..].to_string();
            let names = rows.map(|r| {
                let n = name(r);
                n.split("  ").next().unwrap_or("").to_string()
            });
            names.filter(|n| !n.starts_with("Settings")).collect()
        }

        fn typed(&mut self, text: &str) -> Vec<Cmd> {
            for c in text.chars() {
                self.screen();
                self.v.key(&press(c));
            }
            std::mem::take(&mut self.v.cmds)
        }

        fn click(&mut self, text: &str) -> Vec<Cmd> {
            let l = self.screen();
            let found = |r: &String| r.contains(text);
            let row = l
                .iter()
                .rposition(found)
                .unwrap_or_else(|| panic!("{l:#?}"));
            let at = l[row].find(text).unwrap();
            self.v.presses = Presses::default();
            self.v
                .mouse(MouseKind::Press, cells(&l[row][..at]) + 1, row);
            std::mem::take(&mut self.v.cmds)
        }
    }

    #[test]
    fn shows_what_was_used() {
        let mut b = Bench::new();
        let l = b.screen();
        assert!(l[0].starts_with(" Today  7 Days  30 Days"), "{}", l[0]);
        assert_eq!(
            l[1],
            " ≥$3.25   5 turns   input 3.5k   output 6.7k   cache 192k   2 turns with no cost reported"
        );
        assert!(b.has("estimate at API prices. Not a bill"));
        assert!(b.has("Cost per day   at most $2.00"));
        assert_eq!(b.table(), ["ring", "site"]);
        assert!(b.row("~/site").contains("≥$0.25"));
        b.click("Today");
        assert!(b.screen()[1].starts_with(" ≥$1.00   3 turns"));
        b.click("30 Days");
        assert!(b.row("~/ring").ends_with(" $3.50"), "{}", b.row("~/ring"));
        assert!(!b.has("old"), "longer ago");
    }

    #[test]
    fn says_what_nobody_reported() {
        let mut b = Bench::new();
        b.click("By Agent");
        assert_eq!(
            b.table(),
            ["Claude Code", "Claude (work)", "Codex", "Gemini CLI"]
        );
        let codex = b.row("Codex");
        assert!(codex.ends_with("91k  no cost reported"), "{codex}");
        let gemini = b.row("Gemini");
        assert!(
            gemini.contains("not reported  no cost reported"),
            "{gemini}"
        );
        b.click("By Model");
        assert!(b.has("Model not reported"));
        assert!(b.row("claude-haiku-5-5").ends_with("<$0.01"));
    }

    #[test]
    fn sorts_by_its_headings() {
        let mut b = Bench::new();
        assert!(b.has("Cost ↓"));
        b.click("Tokens");
        assert_eq!(b.table(), ["site", "ring"]);
        assert!(b.has("Tokens ↓") && b.has("Tokens per day"));
        b.click("Tokens ↓");
        assert_eq!(b.table(), ["ring", "site"]);
        assert!(b.has("Tokens ↑"));
        b.click("Project");
        assert_eq!(b.table(), ["ring", "site"]);
        b.click("Project ↓");
        assert_eq!(b.table(), ["site", "ring"]);
        // The cursor stays on its project.
        b.typed("j");
        assert!(b.row("▌").contains("ring"));
        b.click("Cost");
        assert!(b.row("▌").contains("ring"));
    }

    #[test]
    fn clears_only_after_a_yes() {
        let mut b = Bench::new();
        assert_eq!(b.click("Clear History…"), []);
        assert!(b.has("Clear the whole history?") && b.has("What 7 turns used"));
        assert_eq!(b.click("any other key no"), []);
        assert!(!b.has("Clear the whole history?"));
        assert_eq!(b.typed("xn"), []);
        assert_eq!(b.typed("xy"), [Cmd::Clear]);
        b.typed("x");
        assert_eq!(b.click("y or ↩ yes"), [Cmd::Clear]);
        // A double click on something else doesn't answer.
        b.typed("x");
        let row = b.h - 1;
        b.screen();
        b.v.mouse(MouseKind::Press, 1, row);
        b.v.set(vec![], 100);
        b.typed("x");
        assert!(b.has("There is no history"));
        assert!(!b.has("Clear History…"));
    }

    #[test]
    fn an_empty_one_says_what_to_do() {
        let mut b = Bench::new();
        b.v.turns = None;
        assert!(b.has("Reading"));
        b.v.set(vec![], 100);
        assert!(b.has("Nothing here yet.") && b.has("Start an agent from the + menu"));
        b.v.on = false;
        assert!(b.has("The history is off."));
        assert_eq!(b.click("Turn On in Settings…"), [Cmd::Settings]);
        b.v.set(history(), 100);
        assert!(b.screen()[0].ends_with("Recording is off"));
    }

    #[test]
    fn a_day_tells_its_numbers() {
        let mut b = Bench::new();
        let l = b.screen();
        let row = l.iter().position(|r| r.contains("Sat 11")).unwrap();
        let at = cells(&l[row][..l[row].find("Sat 11").unwrap()]);
        b.v.mouse(MouseKind::Press, at, row);
        assert!(
            b.has("Sat 11 Apr: ≥$1.00, tokens 128k, 3 turns"),
            "{:#?}",
            b.screen()
        );
        b.v.mouse(MouseKind::Press, 1, row);
        assert!(b.has("Sun 5 Apr: nothing"));
    }

    #[test]
    fn fits_any_pane() {
        let mut b = Bench::new();
        for w in [20, 34, 44, 60, 70, 92, 200] {
            for h in [6, 12, 20, 40] {
                (b.w, b.h) = (w, h);
                b.typed("m");
                b.screen();
                b.typed("w");
                b.screen();
            }
        }
        (b.w, b.h) = (50, 30);
        assert!(b.row("~/ring").ends_with("$3.00"));
    }

    #[test]
    fn nothing_breaks_it() {
        let mut seed = 7u32;
        let mut next = move |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as usize % n
        };
        let mut b = Bench::new();
        for _ in 0..3000 {
            match next(4) {
                0 => {
                    let c = [
                        'j', 'k', 't', 'w', 'm', '\t', 's', 'x', 'y', 'n', ',', '?', 'q', '←', '→',
                    ];
                    b.typed(&c[next(c.len())].to_string());
                }
                1 => {
                    let kinds = [MouseKind::Press, MouseKind::WheelDown, MouseKind::WheelUp];
                    b.v.mouse(kinds[next(3)], next(b.w), next(b.h));
                }
                2 => (b.w, b.h) = (10 + next(130), 6 + next(40)),
                _ => {
                    let mut all = history();
                    all.truncate(next(8));
                    b.v.set(all, 100 + next(3) as i64);
                    b.screen();
                }
            }
            b.v.cmds.clear();
        }
    }
}
