//! The bottom of the chat: what the agent asks, the queue, the plan's
//! steps, and the composer with its menus. Keys come here.

use std::borrow::Cow;
use std::rc::Rc;
use std::sync::mpsc::Receiver;

use super::field::{Cut, Field, Move};
use super::model::{Ask, Chat, Choice, Draft, Given, Input, Kind, Question, State, Status};
use super::page::{Act, Area, Block, Builder, Style, count};
use super::said::{self, Piece};
use super::speech::{self, Mic, Speech};
use super::text::{self, Row, Run};
use super::view::{ARC, Effect, arc, card, paint, put, round, spinner, symbol};
use crate::chrome::Painter;
use crate::engine::layout::Rect;
use crate::engine::render::mix;

/// A key for the chat, already told apart by the window.
#[derive(Clone, Debug, PartialEq)]
pub enum Press {
    Enter,
    Esc,
    Tab,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Back,
    Delete,
    Text(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mods {
    pub cmd: bool,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

/// What a click in the dock does.
#[derive(Clone, Debug, PartialEq)]
enum Do {
    Field,
    Plus,
    Setting(String),
    Send,
    Stop,
    Mic,
    MicMenu,
    RemoveImage(usize),
    /// Text beside the message: into the field, or away.
    Piece(usize),
    RemovePiece(usize),
    Choice(usize),
    Back,
    Unqueue(String),
    Edit(String),
    Steer(String),
    Todos,
    StopTask(String),
    GoOn,
    AfterLimit(bool),
    GoOnWith,
    /// The earlier message stays as it is.
    KeepMessage,
    /// Whether the files go back with it.
    FilesToo,
    Menu(usize),
    AskAct(Act),
}

/// A line of a menu over the composer.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    label: String,
    detail: String,
    /// The current value of a setting.
    on: bool,
    pick: Pick,
}

#[derive(Clone, Debug, PartialEq)]
enum Pick {
    /// Put this in place of the typed word.
    Text(String),
    /// Send it at once (a command that takes nothing).
    Run(String),
    /// Open a setting's menu.
    Open(String),
    Set(String, String),
    /// Change this message of the person.
    Message(String),
}

/// An earlier message in the composer, to be changed.
struct Editing {
    id: String,
    /// What was written before.
    draft: String,
    images: Vec<String>,
    pieces: Vec<Piece>,
    /// The files go back, too.
    files: bool,
}

/// What `Dock::keep` found.
#[derive(Debug, Default, PartialEq)]
pub struct Keep {
    /// For the chat's host.
    pub tell: Option<Draft>,
    /// When to ask again, ms.
    pub again: Option<u64>,
    /// The composer isn't what it was.
    pub changed: bool,
}

/// The menu of the person's messages, where a setting's id goes.
const MESSAGES: &str = "/rewind";
/// Esc twice within this opens it, ms.
const TWICE: u64 = 500;

/// Commands the chat does itself (here or in `host.rs`): name, about.
const OWN: &[(&str, &str)] = &[
    ("side", "Ask something beside this chat"),
    ("fork", "Copy this chat into another tab"),
    ("rewind", "Go back to one of your messages"),
    ("clear", "Start a new session here"),
    ("compact", "Shorten the context"),
    ("model", "Pick the model"),
    ("effort", "Pick how long it thinks"),
    ("rename", "Name this chat"),
    ("exit", "Close the chat"),
];

/// Lines of the field shown at once.
const FIELD_ROWS: usize = 9;
const MENU_ROWS: usize = 8;
/// A question that just appeared doesn't take the key meant for the
/// composer, ms.
const ASK_GUARD: u64 = 500;

pub struct Dock {
    pub field: Field,
    pub images: Vec<String>,
    /// Long pasted text and text from terminals: it goes with the message.
    pub pieces: Vec<Piece>,
    /// The microphone's button, and words that are being spoken.
    pub speech: Speech,
    /// Stamp of the colors and sizes (kept here for the view).
    pub look: u64,
    pub alive: bool,
    /// A setting's menu is open.
    setting: Option<String>,
    /// The typed word whose menu Esc closed.
    dismissed: Option<String>,
    picked: usize,
    /// Wheel travel over a menu, less than a row.
    rolled: f32,
    scroll: usize,
    files: Option<Vec<String>>,
    loading: Option<Receiver<Vec<String>>>,
    /// The open question: its id, when it appeared, the choice under the
    /// highlight.
    ask: String,
    asked: u64,
    /// What the composer holds was begun before the question came: Enter
    /// sends it as a message, not as the answer.
    drafting: bool,
    row: usize,
    ask_all: bool,
    /// Questions: the current one, and the answers so far.
    at: usize,
    answers: Vec<Vec<String>>,
    todos_open: bool,
    /// Going through earlier messages: which, and what was written.
    past: Option<(usize, String, Vec<Piece>)>,
    editing: Option<Editing>,
    /// Esc did nothing at this time.
    esc_at: u64,
    /// From the last `measure`.
    plan: Plan,
    spots: Vec<(Rect, Do)>,
    selecting: bool,
    now: u64,
    /// What the chat's host keeps of the composer. None: this window
    /// hasn't looked yet.
    kept: Option<Draft>,
    /// What stands here is newer since then, ms.
    newer: Option<u64>,
    /// At the usage limit: the names of who could go on instead. The
    /// window looks them up.
    pub others: Vec<String>,
}

impl Default for Dock {
    fn default() -> Dock {
        Dock {
            field: Field::default(),
            images: Vec::new(),
            pieces: Vec::new(),
            speech: Speech::default(),
            look: 0,
            alive: false,
            setting: None,
            dismissed: None,
            picked: 0,
            rolled: 0.0,
            scroll: 0,
            files: None,
            loading: None,
            ask: String::new(),
            asked: 0,
            drafting: false,
            row: 0,
            ask_all: false,
            at: 0,
            answers: Vec::new(),
            todos_open: false,
            past: None,
            editing: None,
            esc_at: 0,
            plan: Plan::default(),
            spots: Vec::new(),
            selecting: false,
            now: 0,
            kept: None,
            newer: None,
            others: Vec::new(),
        }
    }
}

/// Sizes of the last frame.
#[derive(Default)]
struct Plan {
    area: Rect,
    left: f32,
    w: f32,
    h: f32,
    /// The composer's wrapped lines, the first one shown.
    rows: Vec<Row>,
    top: usize,
    text: Area,
    body: Option<Rc<Block>>,
    ask_h: f32,
    menu: Option<Rect>,
}

fn choices(ask: &Ask) -> &[Choice] {
    match ask {
        Ask::Permission { choices, .. } | Ask::Plan { choices, .. } => choices,
        Ask::Questions { .. } => &[],
    }
}

/// The person's messages one can go back to, the newest first.
fn messages(chat: &Chat) -> Vec<Entry> {
    let now = super::host::now_ms();
    let mut list = Vec::new();
    for i in chat.items.iter().rev() {
        let Kind::User { text, at, .. } = &i.kind else {
            continue;
        };
        if chat.back_to(&i.id).is_err() {
            continue;
        }
        let label = match said::title(text) {
            t if t.is_empty() => "Picture".to_string(),
            t => t,
        };
        list.push(Entry {
            label,
            detail: match at {
                0 => String::new(),
                _ => super::history::ago((now.saturating_sub(*at) / 1000) as i64),
            },
            on: false,
            pick: Pick::Message(i.id.clone()),
        });
    }
    list
}

impl Dock {
    /// Notices a new question: the highlight starts at its first choice.
    fn follow(&mut self, chat: &Chat) {
        let id = chat.asking().map_or("", |(id, _)| id);
        if self.ask != id {
            self.ask = id.to_string();
            self.asked = super::host::now_ms();
            (self.row, self.at, self.ask_all) = (0, 0, false);
            self.answers.clear();
            // It came while something else was being written.
            self.drafting = chat.asking().is_some_and(|(_, ask)| ask.meanwhile());
        }
        self.drafting &= !self.field.text().trim().is_empty();
    }

    fn question<'a>(&self, chat: &'a Chat) -> Option<(&'a Question, usize)> {
        match chat.asking()?.1 {
            Ask::Questions { questions, .. } => {
                let at = self.at.min(questions.len().saturating_sub(1));
                Some((questions.get(at)?, questions.len()))
            }
            _ => None,
        }
    }

    /// The height the dock needs.
    pub fn measure(
        &mut self,
        area: Rect,
        left: f32,
        w: f32,
        chat: &Chat,
        s: Style,
        local: bool,
    ) -> f32 {
        self.follow(chat);
        self.load(chat, local);
        let pt = |v: f32| s.pt(v);
        let look = s.look(13.0, s.c.fg);
        let room = w - pt(28.0);
        let pale = mix(s.c.bg, s.c.fg, 0.55);
        let rows = text::wrap(&self.speech.runs(self.field.text(), look, pale), room);
        let (line, _) = self.field.at_row(&rows, self.field.caret());
        let shown = rows.len().min(FIELD_ROWS);
        let mut top = self.plan.top.min(rows.len() - shown);
        top = top.min(line).max((line + 1).saturating_sub(shown));
        let mut h = pt(12.0) + shown as f32 * pt(20.0) + pt(46.0) + pt(12.0);
        if self.extras() {
            h += pt(34.0);
        }
        let mut plan = Plan {
            area,
            left,
            w,
            rows,
            top,
            ..Plan::default()
        };
        if let Some((_, ask)) = chat.asking() {
            let inner = w - pt(28.0);
            let mut b = Builder::new(s, inner, &chat.cwd, false);
            match ask {
                Ask::Permission {
                    target,
                    kind,
                    why,
                    diffs,
                    ..
                } => b.asked(*kind, target, why, diffs, self.ask_all),
                Ask::Questions { .. } => {
                    if let Some((q, _)) = self.question(chat) {
                        let look = s.look(13.5, s.c.fg).bold();
                        b.lines(&[Run::new(&q.text, look)], 0.0, inner, pt(20.0), false);
                    }
                }
                Ask::Plan { .. } => {}
            }
            let body = b.finish();
            let rows: f32 = self
                .options(chat)
                .iter()
                .map(|o| if o.1.is_empty() { pt(32.0) } else { pt(46.0) })
                .sum();
            // A long command scrolls away before the buttons do.
            let most = (area.h as f32 * 0.8 - h - rows - pt(66.0)).max(pt(60.0));
            let body_h = body.h.min(most);
            plan.ask_h = pt(12.0) + pt(26.0) + body_h + pt(8.0) + rows + pt(10.0);
            plan.body = Some(Rc::new(body));
            h += plan.ask_h + pt(8.0);
        }
        h += self.tray_h(chat, s);
        plan.h = h;
        self.plan = plan;
        h
    }

    /// (label, detail) of the open question's rows.
    fn options(&self, chat: &Chat) -> Vec<(String, String)> {
        let list: Vec<&Choice> = match chat.asking() {
            Some((_, Ask::Questions { .. })) => match self.question(chat) {
                Some((q, _)) => q.choices.iter().collect(),
                None => Vec::new(),
            },
            Some((_, ask)) => choices(ask).iter().collect(),
            None => Vec::new(),
        };
        list.iter()
            .map(|c| (c.label.clone(), c.detail.clone()))
            .collect()
    }

    fn open_todos(chat: &Chat) -> bool {
        // Shown until all is done and the turn is over.
        !chat.todos.is_empty()
            && (chat.state == State::Working || chat.todos.iter().any(|t| t.status != Status::Done))
    }

    fn tray_h(&self, chat: &Chat, s: Style) -> f32 {
        let mut rows = chat.queue.len() + chat.tasks.len();
        rows += usize::from(chat.limit.hit) + usize::from(self.editing.is_some());
        rows += usize::from(self.files_since(chat).is_some());
        if Self::open_todos(chat) {
            rows += 1;
            if self.todos_open {
                rows += chat.todos.len().min(12);
            }
        }
        if rows == 0 {
            0.0
        } else {
            rows as f32 * s.pt(28.0) + s.pt(16.0)
        }
    }

    pub fn paint<H: Clone>(
        &mut self,
        p: &mut Painter<H>,
        chat: &Chat,
        s: Style,
        focused: bool,
        now: u64,
    ) {
        self.now = now;
        self.spots.clear();
        self.alive = false;
        let area = self.plan.area;
        let bottom = (area.y + area.h) as f32;
        let mut y = bottom - self.plan.h;
        y = self.tray(p, chat, s, y, now);
        if chat.asking().is_some() {
            y = self.ask_card(p, chat, s, y);
        }
        self.composer(p, chat, s, y, focused);
        self.menu(p, chat, s, y);
    }

    fn spot(&mut self, a: Area, d: Do) -> Rect {
        let r = Rect {
            x: a.x.max(0.0) as usize,
            y: a.y.max(0.0) as usize,
            w: a.w.max(0.0) as usize,
            h: a.h.max(0.0) as usize,
        };
        self.spots.push((r, d));
        r
    }

    /// A round or square icon button. Returns whether the mouse is on it.
    #[allow(clippy::too_many_arguments)]
    fn icon<H: Clone>(
        &mut self,
        p: &mut Painter<H>,
        s: Style,
        x: f32,
        y: f32,
        size: f32,
        name: &'static str,
        mark: &str,
        d: Do,
    ) {
        let r = self.spot(Area::new(x, y, size, size), d);
        let over = p.hovered(r);
        if over {
            round(p, Area::new(x, y, size, size), s.pt(6.0), s.c.fg, 26);
        }
        let i = s.pt(13.0);
        let color = if over { s.c.fg } else { s.c.dim };
        symbol(
            p,
            name,
            mark,
            x + (size - i) / 2.0,
            y + (size - i) / 2.0,
            i,
            color,
        );
    }

    /// Queued messages, the plan's steps, background work: rows over the
    /// composer. Returns where the next part starts.
    fn tray<H: Clone>(
        &mut self,
        p: &mut Painter<H>,
        chat: &Chat,
        s: Style,
        y: f32,
        now: u64,
    ) -> f32 {
        let h = self.tray_h(chat, s);
        if h == 0.0 {
            return y;
        }
        let pt = |v: f32| s.pt(v);
        let (x, w) = (self.plan.left, self.plan.w);
        let a = Area::new(x, y, w, h - pt(8.0));
        card(p, a, pt(12.0), s.card(), Some(s.edge()));
        let row = pt(28.0);
        let mut at = y + pt(4.0);
        let (ix, tx) = (x + pt(12.0), x + pt(34.0));
        let icon_y = |at: f32| at + (row - pt(13.0)) / 2.0;
        if self.editing.is_some() {
            symbol(p, "pencil", "✎", ix, icon_y(at), pt(13.0), s.c.tint);
            let right = x + w - pt(8.0);
            let bx = self.word_button(p, s, right, at, row, "Cancel", Do::KeepMessage);
            let words = "Changing an earlier message";
            let room = bx - tx - pt(6.0);
            let used = put(p, tx, at, row, words, &s.look(12.5, s.soft()), room) + pt(8.0);
            let more = "what came after it goes, the old chat stays saved";
            let look = s.look(12.0, s.c.dim);
            if used + text::width(more, &look) < room {
                put(p, tx + used, at, row, more, &look, room - used);
            }
            at += row;
        }
        if let Some((n, names)) = self.files_since(chat) {
            let on = self.editing.as_ref().is_some_and(|e| e.files);
            let r = self.spot(Area::new(x, at, w, row), Do::FilesToo);
            if p.hovered(r) {
                round(p, Area::new(x + 2.0, at, w - 4.0, row), pt(8.0), s.c.fg, 14);
            }
            let (name, mark, color) = match on {
                true => ("checkmark.square.fill", "☑", s.c.tint),
                false => ("square", "☐", s.c.dim),
            };
            symbol(p, name, mark, ix, icon_y(at), pt(13.0), color);
            let words = match n {
                1 => "1 file goes back, too".to_string(),
                n => format!("{n} files go back, too"),
            };
            let room = x + w - tx - pt(12.0);
            let look = s.look(12.5, if on { s.soft() } else { s.c.dim });
            let used = put(p, tx, at, row, &words, &look, room) + pt(8.0);
            put(
                p,
                tx + used,
                at,
                row,
                &names,
                &s.look(12.0, s.c.dim),
                room - used,
            );
            at += row;
        }
        if chat.limit.hit {
            symbol(p, "hourglass", "⧗", ix, icon_y(at), pt(13.0), s.c.working);
            self.limit_row(p, chat, s, tx, at, row, x + w - pt(8.0), now);
            at += row;
        }
        if Self::open_todos(chat) {
            let done = chat
                .todos
                .iter()
                .filter(|t| t.status == Status::Done)
                .count();
            let r = self.spot(Area::new(x, at, w, row), Do::Todos);
            if p.hovered(r) {
                round(p, Area::new(x + 2.0, at, w - 4.0, row), pt(8.0), s.c.fg, 14);
            }
            symbol(p, "checklist", "☰", ix, icon_y(at), pt(13.0), s.c.tint);
            let n = format!("{done}/{}", chat.todos.len());
            let mut cx = tx;
            cx += put(p, cx, at, row, &n, &s.look(12.0, s.c.dim), w) + pt(8.0);
            let current = chat
                .todos
                .iter()
                .find(|t| t.status == Status::Running)
                .or(chat.todos.iter().find(|t| t.status == Status::Stopped));
            let words = current.map_or("All steps are done", |t| t.text.as_str());
            put(
                p,
                cx,
                at,
                row,
                words,
                &s.look(12.5, s.soft()),
                x + w - cx - pt(30.0),
            );
            let (name, mark) = if self.todos_open {
                ("chevron.down", "⌄")
            } else {
                ("chevron.up", "⌃")
            };
            let cy = at + (row - pt(9.0)) / 2.0;
            symbol(p, name, mark, x + w - pt(22.0), cy, pt(9.0), s.c.dim);
            at += row;
            if self.todos_open {
                // The part around the current step when there are many.
                let cur = chat
                    .todos
                    .iter()
                    .position(|t| t.status == Status::Running)
                    .unwrap_or(0);
                let from = cur
                    .saturating_sub(6)
                    .min(chat.todos.len().saturating_sub(12));
                for t in chat.todos.iter().skip(from).take(12) {
                    let (name, mark, col, text) = match t.status {
                        Status::Done => ("checkmark.circle.fill", "✓", s.added(), s.c.dim),
                        Status::Running => ("circle.dotted", "◌", s.c.tint, s.c.fg),
                        _ => ("circle", "○", s.c.dim, s.soft()),
                    };
                    symbol(p, name, mark, tx, icon_y(at), pt(13.0), col);
                    let mut look = s.look(12.5, text);
                    look.strike = t.status == Status::Done;
                    put(p, tx + pt(21.0), at, row, &t.text, &look, w - pt(70.0));
                    at += row;
                }
            }
        }
        for t in &chat.tasks {
            if t.status == Status::Running {
                spinner(p, ix, icon_y(at), pt(13.0), s.c.dim, now);
                self.alive = true;
            } else {
                symbol(p, "checkmark", "✓", ix, icon_y(at), pt(13.0), s.added());
            }
            let nw = put(p, tx, at, row, &t.name, &s.look(12.5, s.soft()), w * 0.4);
            let ax = tx + nw + pt(8.0);
            let room = x + w - ax - pt(36.0);
            put(p, ax, at, row, &t.about, &s.look(12.0, s.c.dim), room);
            let bx = x + w - pt(32.0);
            let d = Do::StopTask(t.id.clone());
            self.icon(p, s, bx, at + pt(2.0), pt(24.0), "stop.circle", "■", d);
            at += row;
        }
        for q in &chat.queue {
            symbol(p, "clock", "◷", ix, icon_y(at), pt(13.0), s.c.dim);
            let words = said::brief(&q.text);
            let words = if words.is_empty() { "Picture" } else { &words };
            put(
                p,
                tx,
                at,
                row,
                words,
                &s.look(12.5, s.soft()),
                w - pt(130.0),
            );
            let mut bx = x + w - pt(32.0);
            for (name, mark, d) in [
                ("xmark", "×", Do::Unqueue(q.id.clone())),
                ("pencil", "✎", Do::Edit(q.id.clone())),
                ("arrow.up.circle", "↑", Do::Steer(q.id.clone())),
            ] {
                self.icon(p, s, bx, at + pt(2.0), pt(24.0), name, mark, d);
                bx -= pt(26.0);
            }
            at += row;
        }
        y + h
    }

    /// At the usage limit: when it resets, and what happens then.
    #[allow(clippy::too_many_arguments)]
    fn limit_row<H: Clone>(
        &mut self,
        p: &mut Painter<H>,
        chat: &Chat,
        s: Style,
        x: f32,
        y: f32,
        h: f32,
        right: f32,
        now: u64,
    ) {
        let l = &chat.limit;
        let reset = l.resets > 0 && l.resets <= now;
        let time = l.clock(now);
        let mut rx = self.word_button(p, s, right, y, h, "Go On Now", Do::GoOn);
        let gone = !l.with.is_empty();
        if l.resets > 0 && !reset && !gone {
            let label = match l.auto {
                true => "Don't".to_string(),
                false => format!("Go On at {time}"),
            };
            rx = self.word_button(p, s, rx, y, h, &label, Do::AfterLimit(!l.auto));
        }
        if !gone && !self.others.is_empty() {
            rx = self.word_button(p, s, rx, y, h, "Go On With…", Do::GoOnWith);
        }
        let head = match (l.resets, reset) {
            _ if gone => l.words(now),
            (0, _) => "Usage limit reached".to_string(),
            (_, true) => "The usage limit has reset".to_string(),
            _ => format!("Usage limit until {time}"),
        };
        let room = (rx - x - s.pt(6.0)).max(0.0);
        let look = s.look(12.5, s.soft());
        // Little room: the time is what counts.
        let head = match text::width(&head, &look) > room && l.resets > 0 && !reset && !gone {
            true => time,
            false => head,
        };
        let used = put(p, x, y, h, &head, &look, room) + s.pt(8.0);
        let then = "goes on by itself then";
        let look = s.look(12.0, s.c.dim);
        if l.auto && used + text::width(then, &look) < room {
            put(p, x + used, y, h, then, &look, room - used);
        }
    }

    /// A button of words that ends at `right`. Returns where it starts.
    #[allow(clippy::too_many_arguments)]
    fn word_button<H: Clone>(
        &mut self,
        p: &mut Painter<H>,
        s: Style,
        right: f32,
        y: f32,
        h: f32,
        label: &str,
        d: Do,
    ) -> f32 {
        let pad = s.pt(8.0);
        let w = text::width(label, &s.look(12.0, 0)) + 2.0 * pad;
        let a = Area::new(right - w, y + s.pt(3.0), w, h - s.pt(6.0));
        let r = self.spot(a, d);
        let over = p.hovered(r);
        round(p, a, s.pt(6.0), s.c.fg, if over { 40 } else { 20 });
        let color = if over { s.c.fg } else { s.soft() };
        put(p, a.x + pad, y, h, label, &s.look(12.0, color), w);
        a.x - s.pt(6.0)
    }

    fn ask_card<H: Clone>(&mut self, p: &mut Painter<H>, chat: &Chat, s: Style, y: f32) -> f32 {
        let Some((_, ask)) = chat.asking() else {
            return y;
        };
        let pt = |v: f32| s.pt(v);
        let (x, w, h) = (self.plan.left, self.plan.w, self.plan.ask_h);
        let edge = mix(s.c.bg, s.c.tint, 0.55);
        card(p, Area::new(x, y, w, h), pt(14.0), s.card(), Some(edge));
        let pad = pt(14.0);
        let mut at = y + pt(12.0);
        let (icon, mark, title) = match ask {
            Ask::Permission { title, kind, .. } => {
                (super::tools::symbol(*kind), "!", title.clone())
            }
            Ask::Questions { .. } => {
                let (head, n) = self
                    .question(chat)
                    .map_or((String::new(), 1), |(q, n)| (q.header.clone(), n));
                let head = if head.is_empty() {
                    "Question".into()
                } else {
                    head
                };
                let title = match n {
                    1 => head,
                    _ => format!("{head} · {} of {n}", self.at + 1),
                };
                ("questionmark.bubble", "?", title)
            }
            Ask::Plan { .. } => ("checklist", "☰", "Start with this plan?".into()),
        };
        symbol(p, icon, mark, x + pad, at + pt(3.0), pt(14.0), s.c.tint);
        let title_look = s.look(13.0, s.c.fg).bold();
        let mut room = w - pt(120.0);
        // How many wait behind this one.
        let open = chat
            .items
            .iter()
            .filter(|i| matches!(i.kind, Kind::Ask { answer: None, .. }))
            .count();
        let goes_on = ask.meanwhile() && chat.state == State::Working && self.at == 0;
        if open > 1 || goes_on {
            let t = match open {
                1 => format!("{} works on meanwhile", chat.name),
                _ => format!("{} more", open - 1),
            };
            let look = s.look(11.5, s.c.dim);
            let tw = text::width(&t, &look);
            let left = w - 2.0 * pad - pt(22.0) - tw - pt(10.0);
            if left >= text::width(&title, &title_look) {
                room = left;
                put(p, x + w - pad - tw, at, pt(20.0), &t, &look, tw + 1.0);
            }
        } else if self.at > 0 {
            let bx = x + w - pad - pt(20.0);
            self.icon(
                p,
                s,
                bx,
                at - pt(2.0),
                pt(24.0),
                "chevron.left",
                "‹",
                Do::Back,
            );
        }
        put(
            p,
            x + pad + pt(22.0),
            at,
            pt(20.0),
            &title,
            &title_look,
            room,
        );
        at += pt(26.0);
        let options = self.options(chat);
        let rows: f32 = options
            .iter()
            .map(|o| if o.1.is_empty() { pt(32.0) } else { pt(46.0) })
            .sum();
        let body_h = h - pt(12.0) - pt(26.0) - pt(8.0) - rows - pt(10.0);
        if let Some(b) = self.plan.body.clone() {
            let was = p.clip;
            let clip = Rect {
                x: x as usize,
                y: at as usize,
                w: w as usize,
                h: body_h.max(0.0) as usize,
            };
            p.clip = Some(clip);
            paint(p, &b, x + pad, at, None, &[], s);
            p.clip = was;
            for k in &b.spots {
                let a = Area::new(x + pad + k.at.x, at + k.at.y, k.at.w, k.at.h);
                if a.y + a.h <= at + body_h {
                    self.spot(a, Do::AskAct(k.act.clone()));
                }
            }
        }
        at += body_h + pt(8.0);
        let picked = self.answers.get(self.at).cloned().unwrap_or_default();
        let many = self.question(chat).is_some_and(|(q, _)| q.many);
        for (i, (label, detail)) in options.iter().enumerate() {
            let rh = if detail.is_empty() {
                pt(32.0)
            } else {
                pt(46.0)
            };
            let a = Area::new(x + pt(8.0), at, w - pt(16.0), rh - pt(2.0));
            let r = self.spot(a, Do::Choice(i));
            let lit = i == self.row;
            if lit {
                round(p, a, pt(8.0), s.c.tint, 44);
            } else if p.hovered(r) {
                round(p, a, pt(8.0), s.c.fg, 16);
            }
            // The number is its key.
            let k = pt(20.0);
            let (kx, ky) = (x + pad, at + (pt(30.0) - k) / 2.0);
            let on = many && picked.contains(label);
            let (fill, ink) = if on || lit {
                (s.c.tint, s.c.on_tint)
            } else {
                (mix(s.c.bg, s.c.fg, 0.16), s.soft())
            };
            round(p, Area::new(kx, ky, k, k), pt(5.0), fill, 255);
            let n = if on {
                "✓".to_string()
            } else {
                (i + 1).to_string()
            };
            let look = s.look(11.5, ink).bold();
            let nw = text::width(&n, &look);
            put(p, kx + (k - nw) / 2.0, ky, k, &n, &look, k);
            let tx = kx + k + pt(10.0);
            let room = x + w - tx - pad;
            put(p, tx, at, pt(30.0), label, &s.look(13.0, s.c.fg), room);
            if !detail.is_empty() {
                let dy = at + pt(24.0);
                put(p, tx, dy, pt(18.0), detail, &s.look(11.5, s.c.dim), room);
            }
            at += rh;
        }
        y + h + pt(8.0)
    }

    fn hint(&self, chat: &Chat) -> String {
        match chat.asking() {
            Some((_, Ask::Questions { .. })) => "Or type your own answer".into(),
            Some((_, ask)) => match choices(ask).get(self.row) {
                Some(c) if c.no => format!("Tell {} what to do instead (optional)", chat.name),
                _ if self.extras() => "The next message: say something about this".into(),
                _ => "Enter to answer, or write the next message".into(),
            },
            None if chat.state == State::Ended => {
                format!("{} ended. Write to start it again", chat.name)
            }
            None if chat.state == State::Working && chat.steers => {
                "Next message, or ⌘Enter to say it now".into()
            }
            None if chat.state == State::Working => "Next message".into(),
            None if self.extras() => "Say something about this".into(),
            None => "Ask anything, @ to mention files, / for commands".into(),
        }
    }

    fn composer<H: Clone>(
        &mut self,
        p: &mut Painter<H>,
        chat: &Chat,
        s: Style,
        y: f32,
        focused: bool,
    ) {
        let pt = |v: f32| s.pt(v);
        let (x, w) = (self.plan.left, self.plan.w);
        let h = (self.plan.area.y + self.plan.area.h) as f32 - y - pt(12.0);
        let edge = if focused {
            mix(s.c.bg, s.c.fg, 0.3)
        } else {
            s.edge()
        };
        card(p, Area::new(x, y, w, h), pt(16.0), s.card(), Some(edge));
        self.spot(Area::new(x, y, w, h), Do::Field);
        let pad = pt(14.0);
        let mut at = y + pt(12.0);
        // Text and pictures as chips.
        if self.extras() {
            let texts = self.pieces.iter().enumerate().map(|(i, p)| {
                let icon = ("text.alignleft", "≡");
                let size = format!(" · {}", said::lines(&p.text));
                let click = Some(Do::Piece(i));
                (icon, p.name().to_string(), size, click, Do::RemovePiece(i))
            });
            let pictures = self.images.iter().enumerate().map(|(i, path)| {
                let name = path.rsplit('/').next().unwrap_or(path).to_string();
                (
                    ("photo", "▣"),
                    name,
                    String::new(),
                    None,
                    Do::RemoveImage(i),
                )
            });
            let chips: Vec<_> = texts.chain(pictures).collect();
            let many = chips.len();
            let mut cx = x + pad;
            for (n, ((icon, mark), name, size, click, remove)) in chips.into_iter().enumerate() {
                let look = s.look(11.5, s.soft());
                let more = if n + 1 < many { pt(34.0) } else { 0.0 };
                let room = x + w - pad - more - cx - pt(52.0);
                let sw = text::width(&size, &look);
                let mut tw = text::width(&name, &look).min(pt(200.0));
                if n > 0 && tw + sw > room {
                    // All of them go along, seen or not.
                    let rest = format!("+{}", many - n);
                    put(p, cx + pt(4.0), at, pt(26.0), &rest, &look, pt(30.0));
                    break;
                }
                tw = tw.min((room - sw).max(pt(20.0)));
                let cw = tw + sw + pt(52.0);
                let a = Area::new(cx, at, cw, pt(26.0));
                let over = click.map(|d| self.spot(a, d)).is_some_and(|r| p.hovered(r));
                let fill = mix(s.c.bg, s.c.fg, if over { 0.16 } else { 0.1 });
                card(p, a, pt(8.0), fill, None);
                symbol(p, icon, mark, cx + pt(8.0), at + pt(6.5), pt(13.0), s.c.dim);
                put(p, cx + pt(26.0), at, pt(26.0), &name, &look, tw + 1.0);
                let sx = cx + pt(26.0) + tw;
                put(p, sx, at, pt(26.0), &size, &look, sw + 1.0);
                let bx = cx + cw - pt(24.0);
                self.icon(p, s, bx, at + pt(2.0), pt(22.0), "xmark", "×", remove);
                cx += cw + pt(6.0);
            }
            at += pt(34.0);
        }
        // The text.
        let line = pt(20.0);
        let shown = self.plan.rows.len().min(FIELD_ROWS);
        self.plan.text = Area::new(x + pad, at, w - 2.0 * pad, shown as f32 * line);
        let (caret_line, caret_ch) = self.field.at_row(&self.plan.rows, self.field.caret());
        if self.field.is_empty() {
            let look = s.look(13.0, mix(s.c.bg, s.c.fg, 0.42));
            // Beside the caret, not under it.
            let hx = x + pad + if focused { pt(3.0) } else { 0.0 };
            put(p, hx, at, line, &self.hint(chat), &look, w - 2.0 * pad);
        }
        let marked = self.field.selection().map(|(a, b)| {
            (
                self.field.at_row(&self.plan.rows, a),
                self.field.at_row(&self.plan.rows, b),
            )
        });
        let clip = p.whole();
        for (i, row) in self
            .plan
            .rows
            .iter()
            .enumerate()
            .skip(self.plan.top)
            .take(shown)
        {
            let ry = at + (i - self.plan.top) as f32 * line;
            if let Some((a, b)) = marked
                && i >= a.0
                && i <= b.0
            {
                let from = if i == a.0 { text::x_of(row, a.1) } else { 0.0 };
                let to = if i == b.0 {
                    text::x_of(row, b.1)
                } else {
                    row.w.max(from) + pt(5.0)
                };
                round(
                    p,
                    Area::new(x + pad + from, ry, to - from, line),
                    0.0,
                    s.c.tint,
                    90,
                );
            }
            text::draw(p.frame, clip, row, x + pad, ry, line);
            if i == caret_line && focused {
                let cx = x + pad + text::x_of(row, caret_ch);
                let a = Area::new(cx, ry + pt(2.0), pt(2.0), line - pt(4.0));
                round(p, a, 0.0, s.c.tint, 255);
            }
        }
        if self.plan.rows.len() > shown {
            // More text above or below.
            let all = shown as f32 * line;
            let n = self.plan.rows.len() as f32;
            let th = all * shown as f32 / n;
            let ty = at + all * self.plan.top as f32 / n;
            let a = Area::new(x + w - pt(8.0), ty, pt(3.0), th);
            round(p, a, pt(1.5), s.c.fg, 60);
        }
        // The bar: +, permissions … model, effort, context, send.
        let by = y + h - pt(38.0);
        let bh = pt(28.0);
        let mut lx = x + pt(8.0);
        self.icon(p, s, lx, by, bh, "plus", "+", Do::Plus);
        lx += bh + pt(4.0);
        let mut rx = x + w - pt(10.0);
        rx = self.send_buttons(p, chat, s, rx, by, bh);
        rx = self.mic_button(p, s, rx, by, bh);
        rx = self.context(p, chat, s, rx, by, bh);
        if let Some(m) = chat.setting("mode") {
            // What runs without asking is in a warning color.
            let free = matches!(m.value.as_str(), "bypassPermissions" | "full");
            let color = if free { s.c.working } else { s.c.dim };
            let icon = if free { "lock.open" } else { "hand.raised" };
            let room = (w * 0.4).min(rx - lx - pt(4.0));
            let pw = self.pill_w(m.label(), true, s).min(room);
            if pw >= pt(44.0) {
                self.pill(p, s, lx, by, bh, pw, m.label(), Some(icon), color, &m.id);
                lx += pw + pt(4.0);
            }
        }
        // The rest from the right, while there is room.
        let settings: Vec<_> = chat.settings.iter().filter(|m| m.id != "mode").collect();
        let model = settings
            .iter()
            .find(|m| m.id == "model")
            .map_or(0.0, |m| self.pill_w(m.label(), false, s) + pt(2.0));
        for m in settings.iter().rev() {
            let label = m.label();
            // Not every model has an effort.
            if label.is_empty() {
                continue;
            }
            let need = self.pill_w(label, false, s);
            let mut room = rx - lx - pt(4.0);
            // The model stays, cut if it must; others go first.
            if m.id != "model" {
                room -= model;
            }
            if need > room && (m.id != "model" || room < pt(60.0)) {
                continue;
            }
            let pw = need.min(room);
            rx -= pw;
            self.pill(p, s, rx, by, bh, pw, label, None, s.c.dim, &m.id);
            rx -= pt(2.0);
        }
    }

    fn pill_w(&self, label: &str, icon: bool, s: Style) -> f32 {
        let base = if icon { 46.0 } else { 28.0 };
        text::width(label, &s.look(12.0, 0)) + s.pt(base) + 1.0
    }

    #[allow(clippy::too_many_arguments)]
    fn pill<H: Clone>(
        &mut self,
        p: &mut Painter<H>,
        s: Style,
        x: f32,
        y: f32,
        h: f32,
        w: f32,
        label: &str,
        icon: Option<&'static str>,
        color: u32,
        id: &str,
    ) {
        let r = self.spot(Area::new(x, y, w, h), Do::Setting(id.to_string()));
        let open = self.setting.as_deref() == Some(id);
        if open || p.hovered(r) {
            round(p, Area::new(x, y, w, h), s.pt(7.0), s.c.fg, 22);
        }
        let mut tx = x + s.pt(8.0);
        let mut room = w - s.pt(27.0);
        if let Some(i) = icon {
            symbol(p, i, "•", tx, y + (h - s.pt(12.0)) / 2.0, s.pt(12.0), color);
            tx += s.pt(18.0);
            room -= s.pt(18.0);
        }
        let color = if p.hovered(r) {
            mix(color, s.c.fg, 0.6)
        } else {
            color
        };
        tx += put(p, tx, y, h, label, &s.look(12.0, color), room);
        let d = s.pt(7.0);
        symbol(
            p,
            "chevron.down",
            "⌄",
            tx + s.pt(5.0),
            y + (h - d) / 2.0,
            d,
            color,
        );
    }

    /// Send, and stop while the agent works. Returns the left end.
    fn send_buttons<H: Clone>(
        &mut self,
        p: &mut Painter<H>,
        chat: &Chat,
        s: Style,
        right: f32,
        y: f32,
        h: f32,
    ) -> f32 {
        let working = chat.state == State::Working;
        let ready = !self.field.text().trim().is_empty() || self.extras();
        let mut x = right - h;
        if ready || !working {
            let (fill, ink) = if ready {
                (s.c.tint, s.c.on_tint)
            } else {
                (mix(s.c.bg, s.c.fg, 0.16), s.c.dim)
            };
            round(p, Area::new(x, y, h, h), h / 2.0, fill, 255);
            let i = s.pt(13.0);
            let d = (h - i) / 2.0;
            symbol(p, "arrow.up", "↑", x + d, y + d, i, ink);
            self.spot(Area::new(x, y, h, h), Do::Send);
            x -= h + s.pt(6.0);
        }
        if working {
            round(p, Area::new(x, y, h, h), h / 2.0, s.c.fg, 230);
            let i = s.pt(9.0);
            let d = (h - i) / 2.0;
            round(p, Area::new(x + d, y + d, i, i), s.pt(2.0), s.c.bg, 255);
            self.spot(Area::new(x, y, h, h), Do::Stop);
            x -= h + s.pt(6.0);
        }
        x + h
    }

    /// The microphone and the little arrow of its languages.
    fn mic_button<H: Clone>(
        &mut self,
        p: &mut Painter<H>,
        s: Style,
        right: f32,
        y: f32,
        h: f32,
    ) -> f32 {
        if self.speech.mic == Mic::None {
            return right;
        }
        let (aw, d) = (s.pt(14.0), s.pt(7.0));
        let arrow = Area::new(right - aw, y, aw, h);
        let r = self.spot(arrow, Do::MicMenu);
        let color = if p.hovered(r) { s.c.fg } else { s.c.dim };
        let ay = y + (h - d) / 2.0;
        symbol(
            p,
            "chevron.down",
            "⌄",
            arrow.x + (aw - d) / 2.0,
            ay,
            d,
            color,
        );
        let a = Area::new(arrow.x - h, y, h, h);
        let r = self.spot(a, Do::Mic);
        speech::button(p, s, self.speech.mic, a, p.hovered(r));
        a.x - s.pt(6.0)
    }

    /// Whether the microphone's button or its arrow is at a point: where.
    pub fn mic_at(&self, x: f64, y: f64) -> Option<Rect> {
        let mut spots = self.spots.iter().rev();
        let (r, d) = spots.find(|(r, _)| r.contains(x, y))?;
        matches!(d, Do::Mic | Do::MicMenu).then_some(*r)
    }

    /// Somebody starts to speak: the words go where the caret is.
    pub fn hear_begin(&mut self) {
        (self.setting, self.past) = (None, None);
        self.speech.begin();
    }

    /// See `Speech::put`.
    pub fn hear(&mut self, heard: &crate::dictation::Heard) -> bool {
        self.speech.put(&mut self.field, heard)
    }

    /// How full the context is: a ring that fills, and the number.
    fn context<H: Clone>(
        &mut self,
        p: &mut Painter<H>,
        chat: &Chat,
        s: Style,
        right: f32,
        y: f32,
        h: f32,
    ) -> f32 {
        if chat.max == 0 || chat.used == 0 {
            return right;
        }
        let part = (chat.used as f32 / chat.max as f32).clamp(0.0, 1.0);
        let color = match part {
            0.9.. => s.removed(),
            0.75.. => s.c.working,
            _ => s.c.dim,
        };
        let d = s.pt(14.0);
        let mut x = right - d - s.pt(6.0);
        let top = y + (h - d) / 2.0;
        arc(p, x, top, d, (0, ARC), mix(s.c.bg, s.c.fg, 0.2));
        let full = ((part * ARC as f32).round() as usize).max(1);
        arc(p, x, top, d, (0, full), color);
        let over = p.hover.is_some_and(|(mx, my)| {
            Area::new(x - s.pt(4.0), y, d + s.pt(8.0), h).has(mx as f32, my as f32)
        });
        if over {
            let t = format!("{} of {}", count(chat.used), count(chat.max));
            let look = s.look(11.5, s.c.dim);
            let tw = text::width(&t, &look);
            x -= tw + s.pt(6.0);
            put(p, x, y, h, &t, &look, tw + 1.0);
        }
        x - s.pt(6.0)
    }

    // ---- menus ----

    /// Reads the folder's files when "@" is first typed.
    fn load(&mut self, chat: &Chat, local: bool) {
        if let Some(rx) = &self.loading
            && let Ok(list) = rx.try_recv()
        {
            self.files = Some(list);
            self.loading = None;
        }
        let wants = local && self.field.word_after('@').is_some();
        if wants && self.files.is_none() && self.loading.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            self.loading = Some(rx);
            let root = std::path::PathBuf::from(&chat.cwd);
            std::thread::spawn(move || {
                let _ = tx.send(crate::editor::edit::project_files(&root));
            });
        }
        // Files come and go: the next "@" reads them again.
        if !wants && self.loading.is_none() {
            self.files = None;
        }
    }

    /// The typed word a menu belongs to.
    fn typed(&self) -> Option<(char, String)> {
        let t = self.field.text();
        if let Some(w) = t[..self.field.caret()].strip_prefix('/')
            && !w.contains(char::is_whitespace)
        {
            return Some(('/', w.to_string()));
        }
        let (_, w) = self.field.word_after('@')?;
        Some(('@', w.to_string()))
    }

    fn entries(&self, chat: &Chat) -> Vec<Entry> {
        if self.setting.as_deref() == Some(MESSAGES) {
            return messages(chat);
        }
        if let Some(id) = &self.setting {
            let Some(m) = chat.setting(id) else {
                return Vec::new();
            };
            return m
                .choices
                .iter()
                .map(|c| Entry {
                    label: c.label.clone(),
                    detail: c.detail.clone(),
                    on: c.id == m.value,
                    pick: Pick::Set(id.clone(), c.id.clone()),
                })
                .collect();
        }
        let Some((mark, word)) = self.typed() else {
            return Vec::new();
        };
        if self.dismissed.as_deref() == Some(&format!("{mark}{word}")) {
            return Vec::new();
        }
        let mut found: Vec<(i32, usize, Entry)> = Vec::new();
        let mut add = |name: &str, e: Entry| {
            let n = found.len();
            if word.is_empty() {
                found.push((0, n, e));
            } else if let Some(score) = crate::palette::score(name, &word) {
                // What starts with it comes first, the shorter the better.
                let front = if name.to_lowercase().starts_with(&word.to_lowercase()) {
                    1000 - name.len() as i32
                } else {
                    0
                };
                found.push((score + front, n, e));
            }
        };
        if mark == '/' {
            for (name, about) in OWN {
                let pick = match *name {
                    "model" | "effort" if chat.setting(name).is_none() => continue,
                    "side" | "fork" | "rewind" if !chat.copies => continue,
                    "model" | "effort" => Pick::Open(name.to_string()),
                    "rewind" => Pick::Open(MESSAGES.into()),
                    "rename" | "side" => Pick::Text(format!("/{name} ")),
                    _ => Pick::Run(format!("/{name}")),
                };
                add(
                    name,
                    Entry {
                        label: format!("/{name}"),
                        detail: about.to_string(),
                        on: false,
                        pick,
                    },
                );
            }
            for c in &chat.commands {
                let name = c.name.trim_start_matches('/');
                if OWN.iter().any(|(n, _)| *n == name) {
                    continue;
                }
                let label = match c.hint.is_empty() {
                    true => format!("/{name}"),
                    false => format!("/{name} {}", c.hint),
                };
                add(
                    name,
                    Entry {
                        label,
                        detail: c.about.lines().next().unwrap_or("").to_string(),
                        on: false,
                        // It may take arguments: one more Enter sends it.
                        pick: Pick::Text(format!("/{name} ")),
                    },
                );
            }
        } else {
            for f in self.files.iter().flatten() {
                let (dir, name) = f.rsplit_once('/').unwrap_or(("", f));
                add(
                    if word.contains('/') { f } else { name },
                    Entry {
                        label: name.to_string(),
                        detail: dir.to_string(),
                        on: false,
                        pick: Pick::Text(format!("@{f} ")),
                    },
                );
            }
        }
        found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        found.truncate(200);
        found.into_iter().map(|f| f.2).collect()
    }

    fn menu<H: Clone>(&mut self, p: &mut Painter<H>, chat: &Chat, s: Style, bottom: f32) {
        self.plan.menu = None;
        let list = self.entries(chat);
        if list.is_empty() {
            (self.picked, self.scroll) = (0, 0);
            return;
        }
        let pt = |v: f32| s.pt(v);
        self.picked = self.picked.min(list.len() - 1);
        let row = pt(30.0);
        let above = bottom - self.plan.area.y as f32 - pt(20.0);
        let fits = ((above / row) as usize).clamp(1, MENU_ROWS);
        let shown = list.len().min(fits);
        self.scroll = self
            .scroll
            .min(self.picked)
            .max((self.picked + 1).saturating_sub(shown))
            .min(list.len() - shown);
        let full = self.plan.w;
        let (w, x) = match &self.setting {
            Some(id) if id != MESSAGES => {
                let w = full.min(pt(440.0));
                // Over the pill it came from.
                let from = self
                    .spots
                    .iter()
                    .find(|(_, d)| *d == Do::Setting(id.clone()))
                    .map_or(self.plan.left, |(r, _)| r.x as f32);
                (w, from.min(self.plan.left + full - w).max(self.plan.left))
            }
            _ => (full, self.plan.left),
        };
        let h = shown as f32 * row + pt(12.0);
        let y = bottom - h - pt(6.0);
        let a = Area::new(x, y, w, h);
        let shade = Area::new(x - pt(4.0), y - pt(1.0), w + pt(8.0), h + pt(8.0));
        round(p, shade, pt(16.0), 0, 50);
        card(
            p,
            a,
            pt(12.0),
            mix(s.c.bg, s.c.fg, 0.09),
            Some(mix(s.c.bg, s.c.fg, 0.2)),
        );
        let names = list
            .iter()
            .skip(self.scroll)
            .take(shown)
            .map(|e| text::width(&e.label, &s.look(12.5, 0)))
            .fold(0.0f32, f32::max)
            .min(w * 0.55);
        for (i, e) in list.iter().enumerate().skip(self.scroll).take(shown) {
            let ry = y + pt(6.0) + (i - self.scroll) as f32 * row;
            let ra = Area::new(x + pt(6.0), ry, w - pt(12.0), row);
            let r = self.spot(ra, Do::Menu(i));
            if i == self.picked {
                round(p, ra, pt(8.0), s.c.tint, 60);
            } else if p.hovered(r) {
                round(p, ra, pt(8.0), s.c.fg, 18);
            }
            let tx = x + pt(16.0);
            put(p, tx, ry, row, &e.label, &s.look(12.5, s.c.fg), names + 1.0);
            let dx = tx + names + pt(14.0);
            let room = x + w - dx - pt(if e.on { 36.0 } else { 16.0 });
            if room > pt(30.0) {
                put(p, dx, ry, row, &e.detail, &s.look(11.5, s.c.dim), room);
            }
            if e.on {
                let c = pt(12.0);
                symbol(
                    p,
                    "checkmark",
                    "✓",
                    x + w - pt(30.0),
                    ry + (row - c) / 2.0,
                    c,
                    s.c.tint,
                );
            }
        }
        if list.len() > shown {
            let track = h - pt(12.0);
            let n = list.len() as f32;
            let ty = y + pt(6.0) + track * self.scroll as f32 / n;
            let bar = Area::new(x + w - pt(5.0), ty, pt(3.0), track * shown as f32 / n);
            round(p, bar, pt(1.5), s.c.fg, 70);
        }
        self.plan.menu = Some(Rect {
            x: x as usize,
            y: y as usize,
            w: w as usize,
            h: h as usize,
        });
    }

    fn pick(&mut self, chat: &Chat, i: usize) -> Vec<Effect> {
        let Some(e) = self.entries(chat).into_iter().nth(i) else {
            return Vec::new();
        };
        (self.picked, self.scroll) = (0, 0);
        match e.pick {
            Pick::Set(id, value) => {
                self.setting = None;
                vec![Effect::Send(Input::Set { id, value })]
            }
            Pick::Open(id) => {
                self.field.take();
                self.open_setting(chat, &id);
                Vec::new()
            }
            Pick::Message(id) => {
                self.edit(chat, &id);
                Vec::new()
            }
            Pick::Run(text) if self.own(&text).is_some() => {
                self.field.set(&text);
                self.submit(chat, false)
            }
            Pick::Run(text) => {
                self.field.take();
                vec![Effect::Send(Input::Send {
                    text,
                    images: Vec::new(),
                    steer: false,
                })]
            }
            Pick::Text(t) => {
                let to = self.field.caret();
                let from = match self.field.word_after('@') {
                    Some((from, _)) => from,
                    None => 0,
                };
                self.field.put(from, to, &t);
                Vec::new()
            }
        }
    }

    pub fn open_setting(&mut self, chat: &Chat, id: &str) {
        if id == MESSAGES && !messages(chat).is_empty() {
            (self.picked, self.scroll) = (0, 0);
            self.setting = Some(id.to_string());
        }
        let Some(m) = chat.setting(id) else { return };
        self.scroll = 0;
        self.picked = m.choices.iter().position(|c| c.id == m.value).unwrap_or(0);
        self.setting = Some(id.to_string());
    }

    pub fn close_menu(&mut self) {
        self.setting = None;
    }

    /// The next value of a setting (Shift+Tab: the permissions).
    fn cycle(&mut self, chat: &Chat, id: &str) -> Vec<Effect> {
        let Some(m) = chat.setting(id) else {
            return Vec::new();
        };
        // The one that asks for nothing is only picked on purpose.
        let list: Vec<&str> = m
            .choices
            .iter()
            .map(|c| c.id.as_str())
            .filter(|c| !matches!(*c, "bypassPermissions" | "full"))
            .collect();
        let at = list.iter().position(|c| *c == m.value);
        let next = at.map_or(0, |i| (i + 1) % list.len().max(1));
        match list.get(next) {
            Some(v) => vec![Effect::Send(Input::Set {
                id: id.to_string(),
                value: v.to_string(),
            })],
            None => Vec::new(),
        }
    }

    // ---- answers ----

    fn answer(&mut self, chat: &Chat, i: usize) -> Vec<Effect> {
        let Some((id, ask)) = chat.asking() else {
            return Vec::new();
        };
        let id = id.to_string();
        if let Ask::Questions { .. } = ask {
            let Some((q, _)) = self.question(chat) else {
                return Vec::new();
            };
            let Some(c) = q.choices.get(i) else {
                return Vec::new();
            };
            self.row = i;
            if q.many {
                let set = self.answers_at();
                match set.iter().position(|v| *v == c.id) {
                    Some(k) => {
                        set.remove(k);
                    }
                    None => set.push(c.id.clone()),
                }
                return Vec::new();
            }
            *self.answers_at() = vec![c.id.clone()];
            return self.next_question(chat);
        }
        let Some(c) = choices(ask).get(i) else {
            return Vec::new();
        };
        let note = if c.no {
            self.take_text()
        } else {
            String::new()
        };
        vec![Effect::Send(Input::Answer {
            id,
            choice: c.id.clone(),
            note,
            answers: Vec::new(),
        })]
    }

    fn answers_at(&mut self) -> &mut Vec<String> {
        while self.answers.len() <= self.at {
            self.answers.push(Vec::new());
        }
        &mut self.answers[self.at]
    }

    /// The next question, or all answers when it was the last.
    fn next_question(&mut self, chat: &Chat) -> Vec<Effect> {
        let Some((id, Ask::Questions { questions, .. })) = chat.asking() else {
            return Vec::new();
        };
        self.answers_at();
        if self.at + 1 < questions.len() {
            self.at += 1;
            self.row = 0;
            return Vec::new();
        }
        let answers = questions
            .iter()
            .zip(&self.answers)
            .map(|(q, a)| (q.id.clone(), a.clone()))
            .collect();
        vec![Effect::Send(Input::Answer {
            id: id.to_string(),
            choice: String::new(),
            note: String::new(),
            answers,
        })]
    }

    // ---- keys ----

    /// The message that is being changed.
    pub fn editing(&self) -> Option<&str> {
        self.editing.as_ref().map(|e| e.id.as_str())
    }

    /// Puts an earlier message into the composer, to change it.
    pub fn edit(&mut self, chat: &Chat, id: &str) {
        let found = chat.items.iter().find(|i| i.id == id).map(|i| &i.kind);
        let Some(Kind::User { text, images, .. }) = found else {
            return;
        };
        self.keep_message();
        self.editing = Some(Editing {
            id: id.to_string(),
            draft: self.field.take(),
            images: std::mem::replace(&mut self.images, images.clone()),
            pieces: std::mem::take(&mut self.pieces),
            files: true,
        });
        self.write(text);
        (self.setting, self.past, self.dismissed) = (None, None, None);
    }

    /// Puts a message that was written before into the composer.
    fn write(&mut self, message: &str) {
        let (pieces, words) = said::apart(message);
        self.pieces = pieces;
        self.field.set(&words);
    }

    /// Files that were changed after the message that is being changed:
    /// how many, and their names.
    pub fn files_since(&self, chat: &Chat) -> Option<(usize, String)> {
        let id = self.editing()?;
        let n = chat.items.iter().position(|i| i.id == id)?;
        let (mut names, mut more) = (Vec::new(), 0);
        for (_, c) in chat.done_since(n) {
            more += c.more;
            for d in &c.files {
                if !names.contains(&d.path.as_str()) {
                    names.push(&d.path);
                }
            }
        }
        (!names.is_empty()).then(|| (names.len() + more, names.join(", ")))
    }

    /// Clicks the row about the files.
    #[cfg(test)]
    pub fn click_files(&mut self) -> bool {
        let found = self.spots.iter().find(|(_, d)| *d == Do::FilesToo);
        let Some((r, _)) = found else { return false };
        let (x, y) = ((r.x + r.w / 2) as f64, (r.y + r.h / 2) as f64);
        self.press(x, y, 1, false, &Chat::default());
        true
    }

    /// What was written before comes back.
    fn keep_message(&mut self) {
        if let Some(e) = self.editing.take() {
            self.field.set(&e.draft);
            (self.images, self.pieces) = (e.images, e.pieces);
        }
    }

    /// Text from the chat, to say something about it: here, or `aside`
    /// in a chat beside this one.
    pub fn quote(&mut self, text: &str, aside: bool) {
        let mut all = String::new();
        let old = self.field.text().trim().to_string();
        // A side chat that is being written goes on.
        let was = old.strip_prefix("/side").map(str::trim);
        if aside || was.is_some() {
            all.push_str("/side ");
        }
        let old = was.unwrap_or(&old);
        if !old.is_empty() {
            all.push_str(old);
            all.push_str("\n\n");
        }
        for l in text.trim().lines() {
            all.push_str(if l.is_empty() { ">" } else { "> " });
            all.push_str(l);
            all.push('\n');
        }
        all.push('\n');
        (self.setting, self.past) = (None, None);
        self.field.set(&all);
    }

    /// A command that is done here, not by the agent's host: its name and
    /// what follows it.
    fn own<'a>(&self, text: &'a str) -> Option<(&'a str, &'a str)> {
        let (name, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let rest = rest.trim();
        let known = match name {
            "/side" | "/btw" | "/fork" | "/branch" => true,
            "/rewind" => rest.is_empty(),
            _ => false,
        };
        known.then_some((name, rest))
    }

    /// Another chat that knows what was said in this one, and maybe is
    /// asked something at once.
    fn other_chat(&mut self, chat: &Chat, text: &str, beside: bool) -> Vec<Effect> {
        let mut effects = Vec::new();
        let text = &said::joined(&self.pieces, text);
        let mut args = match chat.branch(None) {
            Ok(args) => args,
            // A question doesn't need to wait for that.
            Err(e) if beside && !text.is_empty() => {
                effects.push(Effect::Tell(e));
                chat.alike()
            }
            Err(e) => return vec![Effect::Tell(e)],
        };
        for i in std::mem::take(&mut self.images) {
            args.extend(["--image".to_string(), i]);
        }
        if !text.is_empty() {
            args.extend(["--".to_string(), text.to_string()]);
        }
        self.field.take();
        self.pieces.clear();
        effects.push(Effect::Open { args, beside });
        effects
    }

    /// Everything that was written, as one text; the field is empty then.
    fn take_text(&mut self) -> String {
        said::joined(&std::mem::take(&mut self.pieces), &self.field.take())
    }

    fn submit(&mut self, chat: &Chat, steer: bool) -> Vec<Effect> {
        let words = self.field.text().trim().to_string();
        let text = said::joined(&self.pieces, &words);
        if text.is_empty() && self.images.is_empty() {
            return Vec::new();
        }
        if let Some(id) = self.editing().map(String::from) {
            if let Err(e) = chat.back_to(&id) {
                return vec![Effect::Tell(e)];
            }
            let images = std::mem::take(&mut self.images);
            let files = self.editing.as_ref().is_some_and(|e| e.files);
            self.keep_message();
            return vec![Effect::Send(Input::Rewrite {
                id,
                text,
                images,
                files,
            })];
        }
        if let Some((name, rest)) = self.own(&words) {
            if name == "/rewind" {
                self.field.take();
                self.open_setting(chat, MESSAGES);
                return match self.setting {
                    Some(_) => Vec::new(),
                    None => vec![Effect::Tell("There is no message to go back to")],
                };
            }
            let beside = matches!(name, "/side" | "/btw");
            return self.other_chat(chat, rest, beside);
        }
        self.field.take();
        self.past = None;
        self.dismissed = None;
        // "/model" alone opens the list.
        if let Some(id) = text
            .strip_prefix('/')
            .filter(|n| ["model", "effort"].contains(n))
            && chat.setting(id).is_some()
        {
            self.open_setting(chat, id);
            return Vec::new();
        }
        self.pieces.clear();
        vec![Effect::Send(Input::Send {
            text,
            images: std::mem::take(&mut self.images),
            steer,
        })]
    }

    fn enter(&mut self, chat: &Chat, m: Mods) -> Vec<Effect> {
        if m.shift || m.alt {
            self.field.insert("\n");
            return Vec::new();
        }
        let empty = self.field.text().trim().is_empty() && !self.extras();
        if let Some((_, ask)) = chat.asking()
            && !m.cmd
        {
            if let Ask::Questions { .. } = ask {
                if !empty && !self.drafting {
                    // An answer of one's own.
                    let own = self.take_text();
                    let many = self.question(chat).is_some_and(|(q, _)| q.many);
                    let set = self.answers_at();
                    if !many {
                        set.clear();
                    }
                    set.push(own);
                    return self.next_question(chat);
                }
                let many = self.question(chat).is_some_and(|(q, _)| q.many);
                if many && !self.answers_at().is_empty() {
                    return self.next_question(chat);
                }
            }
            let no = choices(ask).get(self.row).is_some_and(|c| c.no);
            if empty || no {
                // A key meant for the composer doesn't approve anything.
                if super::host::now_ms() < self.asked + ASK_GUARD {
                    return Vec::new();
                }
                return self.answer(chat, self.row);
            }
        }
        self.submit(chat, m.cmd)
    }

    fn esc(&mut self, chat: &Chat) -> Vec<Effect> {
        if self.setting.take().is_some() {
            return Vec::new();
        }
        if !self.entries(chat).is_empty() {
            self.dismissed = self.typed().map(|(m, w)| format!("{m}{w}"));
            return Vec::new();
        }
        if let Some((id, _)) = chat.asking() {
            return vec![Effect::Send(Input::Answer {
                id: id.to_string(),
                choice: String::new(),
                note: String::new(),
                answers: Vec::new(),
            })];
        }
        // While it waits for its limit to reset, too: not by itself then.
        if chat.state == State::Working || chat.limit.auto {
            return vec![Effect::Send(Input::Stop)];
        }
        if self.editing.is_some() {
            self.keep_message();
            return Vec::new();
        }
        let now = super::host::now_ms();
        if self.field.is_empty() && now < self.esc_at + TWICE {
            self.open_setting(chat, MESSAGES);
            self.esc_at = 0;
        } else {
            self.esc_at = now;
        }
        Vec::new()
    }

    /// ↑ and ↓: a menu, the choices, the lines, then earlier messages.
    fn vertical(&mut self, chat: &Chat, down: bool, m: Mods) -> Vec<Effect> {
        let list = self.entries(chat).len();
        let step = |at: usize, n: usize| {
            if down { (at + 1) % n } else { (at + n - 1) % n }
        };
        if list > 0 {
            self.picked = step(self.picked.min(list - 1), list);
            return Vec::new();
        }
        let options = self.options(chat).len();
        if options > 0 && self.field.is_empty() {
            self.row = step(self.row.min(options - 1), options);
            return Vec::new();
        }
        let browsing = self.past.is_some() && self.field.selection().is_none();
        if self.field.vertical(&self.plan.rows, down, m.shift) || m.shift {
            return Vec::new();
        }
        if !self.field.is_empty() && !browsing {
            let to = if down { Move::End } else { Move::Start };
            self.field.go(to, false);
            return Vec::new();
        }
        let said: Vec<&str> = chat
            .items
            .iter()
            .filter_map(|i| match &i.kind {
                Kind::User { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let at = self.past.as_ref().map_or(said.len(), |p| p.0);
        let to = if down {
            at + 1
        } else {
            match at.checked_sub(1) {
                Some(i) => i,
                None => return Vec::new(),
            }
        };
        match said.get(to) {
            Some(t) => {
                let (draft, pieces) = match self.past.take() {
                    Some((_, d, p)) => (d, p),
                    None => (self.field.text().into(), self.pieces.clone()),
                };
                self.write(t);
                self.past = Some((to, draft, pieces));
            }
            None => {
                if let Some((_, draft, pieces)) = self.past.take() {
                    self.field.set(&draft);
                    self.pieces = pieces;
                }
            }
        }
        Vec::new()
    }

    /// A key. None = not the chat's (the window's shortcuts).
    pub fn key(&mut self, k: Press, m: Mods, chat: &Chat) -> Option<Vec<Effect>> {
        self.follow(chat);
        let menu = !self.entries(chat).is_empty();
        let mut effects = Vec::new();
        match k {
            Press::Enter if menu && !m.shift && !m.alt => {
                effects = self.pick(chat, self.picked);
            }
            Press::Tab if m.shift => effects = self.cycle(chat, "mode"),
            Press::Tab if menu => effects = self.pick(chat, self.picked),
            Press::Tab => {}
            Press::Enter => effects = self.enter(chat, m),
            Press::Esc => effects = self.esc(chat),
            Press::Up if m.cmd => self.field.go(Move::Start, m.shift),
            Press::Down if m.cmd => self.field.go(Move::End, m.shift),
            Press::Up => effects = self.vertical(chat, false, m),
            Press::Down => effects = self.vertical(chat, true, m),
            Press::Left | Press::Right => {
                let left = k == Press::Left;
                let mv = match (left, m.cmd, m.alt) {
                    (true, true, _) => Move::LineStart,
                    (true, _, true) => Move::WordLeft,
                    (true, ..) => Move::Left,
                    (false, true, _) => Move::LineEnd,
                    (false, _, true) => Move::WordRight,
                    (false, ..) => Move::Right,
                };
                self.field.go(mv, m.shift);
            }
            Press::Home => self.field.go(Move::LineStart, m.shift),
            Press::End => self.field.go(Move::LineEnd, m.shift),
            Press::Back | Press::Delete => {
                let back = k == Press::Back;
                let extra = |d: &mut Dock| d.images.pop().is_some() || d.pieces.pop().is_some();
                if back && self.field.is_empty() && extra(self) {
                    return Some(Vec::new());
                }
                self.field.cut(match (back, m.cmd, m.alt) {
                    (true, true, _) => Cut::ToLineStart,
                    (true, _, true) => Cut::WordBack,
                    (true, ..) => Cut::Back,
                    (false, true, _) => Cut::ToLineEnd,
                    (false, _, true) => Cut::WordForward,
                    (false, ..) => Cut::Forward,
                });
            }
            Press::Text(t) if m.cmd => match t.as_str() {
                "a" => self.field.select_all(),
                "z" if m.shift => self.field.redo(),
                "z" => self.field.undo(),
                "x" => {
                    let t = self.field.selected().to_string();
                    if !t.is_empty() {
                        self.field.cut(Cut::Back);
                        effects.push(Effect::Copy(t));
                    }
                }
                "c" => {
                    let t = self.field.selected().to_string();
                    if !t.is_empty() {
                        effects.push(Effect::Copy(t));
                    }
                }
                "v" => effects.push(Effect::Paste),
                _ => return None,
            },
            // The Emacs keys every Mac text field has.
            Press::Text(t) if m.ctrl => match t.as_str() {
                "a" => self.field.go(Move::LineStart, m.shift),
                "e" => self.field.go(Move::LineEnd, m.shift),
                "w" => self.field.cut(Cut::WordBack),
                "u" => self.field.cut(Cut::ToLineStart),
                "k" => self.field.cut(Cut::ToLineEnd),
                "j" => self.field.insert("\n"),
                "c" if !self.field.is_empty() => {
                    self.field.take();
                }
                "c" => effects = self.esc(chat),
                _ => return None,
            },
            Press::Text(t) => {
                // Digits answer while nothing is written.
                if self.field.is_empty()
                    && !menu
                    && let Ok(n @ 1..=9) = t.parse::<usize>()
                    && n <= self.options(chat).len()
                {
                    if super::host::now_ms() >= self.asked + ASK_GUARD {
                        effects = self.answer(chat, n - 1);
                    }
                    return Some(effects);
                }
                self.type_text(&t);
            }
        }
        Some(effects)
    }

    /// How many texts have their chip on screen.
    #[cfg(test)]
    pub fn pieces_shown(&self) -> usize {
        let chips = self.spots.iter();
        chips.filter(|(_, d)| matches!(d, Do::Piece(_))).count()
    }

    /// Something goes with the message, beside its words.
    fn extras(&self) -> bool {
        !self.images.is_empty() || !self.pieces.is_empty()
    }

    /// Pasted text: a long one beside the message, the field stays small.
    pub fn paste(&mut self, t: &str) {
        match said::is_long(t) {
            true => self.add_piece("", t),
            false => self.type_text(t),
        }
    }

    pub fn add_piece(&mut self, name: &str, text: &str) {
        let p = Piece {
            name: name.to_string(),
            text: text.replace("\r\n", "\n").replace('\r', "\n"),
        };
        if !self.pieces.contains(&p) {
            self.pieces.push(p);
        }
        self.setting = None;
    }

    /// What is being written: not the message that is being changed, nor an
    /// earlier one that is only looked at.
    fn written(&self) -> (&str, &[String], &[Piece]) {
        match (&self.editing, &self.past) {
            (Some(e), _) => (&e.draft, &e.images, &e.pieces),
            (None, Some((_, draft, pieces))) => (draft, &self.images, pieces),
            (None, None) => (self.field.text(), &self.images, &self.pieces),
        }
    }

    /// Something is written here that wasn't sent.
    pub fn unsent(&self) -> bool {
        let (text, images, pieces) = self.written();
        !text.trim().is_empty() || !images.is_empty() || !pieces.is_empty()
    }

    /// The composer outlives the window: the chat's host keeps it. Takes in
    /// what is kept there and what others put in, and says what the host
    /// should have now. Typing isn't told letter by letter; `hurry` = now.
    pub fn keep(&mut self, chat: &Chat, now: u64, hurry: bool) -> Keep {
        let first = self.kept.is_none();
        let kept = self.kept.get_or_insert_with(|| chat.draft.clone()).seen;
        if first && !chat.draft.is_empty() {
            // What was put here before the chat was there follows it.
            let all = format!("{}{}", chat.draft.text, self.field.text());
            self.field.set(&all);
            self.images.splice(0..0, chat.draft.images.iter().cloned());
            self.pieces.splice(0..0, chat.draft.pieces.iter().cloned());
        }
        let new: Vec<&Given> = chat.given.iter().filter(|g| g.n > kept).collect();
        let seen = new.last().map_or(kept, |g| g.n);
        let given: String = new.iter().map(|g| g.text.as_str()).collect();
        if !given.is_empty() {
            if let Some((_, draft, pieces)) = self.past.take() {
                self.field.set(&draft);
                self.pieces = pieces;
            }
            // It waits behind a message that is being changed.
            match &mut self.editing {
                Some(e) => e.draft.push_str(&given),
                None => {
                    let all = format!("{}{given}", self.field.text());
                    self.field.set(&all);
                }
            }
        }
        let mut keep = Keep {
            changed: !given.is_empty() || first && !chat.draft.is_empty(),
            ..Keep::default()
        };
        let (text, images, pieces) = self.written();
        let same = self.kept.as_ref().is_some_and(|k| {
            k.seen == seen && k.text == text && k.images == images && k.pieces == pieces
        });
        if same {
            self.newer = None;
            return keep;
        }
        let draft = Draft {
            text: text.to_string(),
            images: images.to_vec(),
            pieces: pieces.to_vec(),
            seen,
        };
        // All of it goes each time: a long one less often.
        let wait = if draft.len() < 20_000 { 1_000 } else { 5_000 };
        let due = *self.newer.get_or_insert(now) + wait;
        if now < due && !hurry && seen == kept {
            keep.again = Some(due);
            return keep;
        }
        self.newer = None;
        self.kept = Some(draft.clone());
        keep.tell = Some(draft);
        keep
    }

    pub fn type_text(&mut self, t: &str) {
        self.setting = None;
        self.dismissed = None;
        self.past = None;
        (self.picked, self.scroll) = (0, 0);
        self.field.insert(t);
    }

    /// A dropped or picked file: a picture is attached, another file is
    /// mentioned.
    pub fn add_file(&mut self, path: &str, chat: &Chat) {
        let low = path.to_lowercase();
        let picture = [".png", ".jpg", ".jpeg", ".gif", ".webp"]
            .iter()
            .any(|e| low.ends_with(e));
        if picture && chat.images {
            if !self.images.iter().any(|i| i == path) {
                self.images.push(path.to_string());
            }
            return;
        }
        let shown = path
            .strip_prefix(&chat.cwd)
            .and_then(|p| p.strip_prefix('/'))
            .unwrap_or(path);
        let before = self.field.text()[..self.field.caret()]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_whitespace());
        let space = if before { " " } else { "" };
        self.type_text(&format!("{space}@{shown} "));
    }

    // ---- the mouse ----

    /// Over an open menu (it covers the transcript).
    pub fn over(&self, x: f64, y: f64) -> bool {
        self.plan.menu.is_some_and(|r| r.contains(x, y))
    }

    fn at(&self, x: f64, y: f64) -> Option<Do> {
        self.spots
            .iter()
            .rev()
            .find(|(r, _)| r.contains(x, y))
            .map(|(_, d)| d.clone())
    }

    pub fn clickable(&self, x: f64, y: f64) -> Option<bool> {
        match self.at(x, y) {
            Some(Do::Field) => None,
            Some(_) => Some(true),
            None => Some(false),
        }
    }

    fn caret_at(&self, x: f64, y: f64) -> usize {
        let t = self.plan.text;
        let line = ((y as f32 - t.y) / (t.h / self.plan.rows.len().clamp(1, FIELD_ROWS) as f32))
            .floor()
            .max(0.0) as usize
            + self.plan.top;
        let line = line.min(self.plan.rows.len().saturating_sub(1));
        let ch = self
            .plan
            .rows
            .get(line)
            .map_or(0, |r| text::at_x(r, x as f32 - t.x));
        self.field.of_row(&self.plan.rows, line, ch)
    }

    pub fn press(&mut self, x: f64, y: f64, clicks: u8, shift: bool, chat: &Chat) -> Vec<Effect> {
        let what = self.at(x, y);
        let same = matches!((&what, &self.setting), (Some(Do::Setting(a)), Some(b)) if a == b);
        if !matches!(what, Some(Do::Menu(_))) {
            self.setting = None;
        }
        let queued = |id: &str| chat.queue.iter().find(|q| q.id == id).cloned();
        match what {
            None => {}
            Some(Do::Field) => {
                let at = self.caret_at(x, y);
                match clicks {
                    2 => self.field.select_word(at),
                    3.. => self.field.select_all(),
                    _ => self.field.place(at, shift),
                }
                self.selecting = clicks < 2;
            }
            Some(Do::Plus) => return vec![Effect::PickImage],
            Some(Do::Setting(id)) if !same => self.open_setting(chat, &id),
            Some(Do::Setting(_)) => {}
            Some(Do::Send) => return self.submit(chat, false),
            Some(Do::Stop) => return vec![Effect::Send(Input::Stop)],
            Some(Do::Mic) => return vec![Effect::Dictate],
            Some(Do::MicMenu) => return vec![Effect::DictationMenu],
            Some(Do::RemoveImage(i)) => {
                if i < self.images.len() {
                    self.images.remove(i);
                }
            }
            Some(Do::RemovePiece(i)) if i < self.pieces.len() => {
                self.pieces.remove(i);
            }
            Some(Do::Piece(i)) if i < self.pieces.len() => {
                let p = self.pieces.remove(i);
                self.field.insert(&p.text);
            }
            Some(Do::RemovePiece(_) | Do::Piece(_)) => {}
            Some(Do::Choice(i)) => return self.answer(chat, i),
            Some(Do::Back) => {
                self.at = self.at.saturating_sub(1);
                self.row = 0;
            }
            Some(Do::Unqueue(id)) => return vec![Effect::Send(Input::Unqueue { id })],
            Some(Do::Steer(id)) => return vec![Effect::Send(Input::SteerQueued { id })],
            Some(Do::Edit(id)) => {
                if let Some(q) = queued(&id) {
                    // Behind what is already written.
                    let (pieces, words) = said::apart(&q.text);
                    let old = self.field.text().trim_end().to_string();
                    let text = match old.is_empty() {
                        true => words,
                        false => format!("{old}\n{words}"),
                    };
                    self.field.set(&text);
                    self.pieces.extend(pieces);
                    self.images.extend(q.images);
                    return vec![Effect::Send(Input::Unqueue { id })];
                }
            }
            Some(Do::Todos) => self.todos_open = !self.todos_open,
            Some(Do::StopTask(id)) => return vec![Effect::Send(Input::StopTask { id })],
            Some(Do::GoOn) => return vec![Effect::Send(Input::GoOn)],
            Some(Do::GoOnWith) => return vec![Effect::GoOnWith],
            Some(Do::AfterLimit(auto)) => return vec![Effect::Send(Input::AfterLimit { auto })],
            Some(Do::KeepMessage) => self.keep_message(),
            Some(Do::FilesToo) => {
                if let Some(e) = &mut self.editing {
                    e.files = !e.files;
                }
            }
            Some(Do::Menu(i)) => return self.pick(chat, i),
            Some(Do::AskAct(Act::Toggle(_))) => self.ask_all = !self.ask_all,
            Some(Do::AskAct(_)) => {}
        }
        Vec::new()
    }

    pub fn drag(&mut self, x: f64, y: f64) -> bool {
        if self.selecting {
            let at = self.caret_at(x, y);
            self.field.place(at, true);
        }
        self.selecting
    }

    pub fn release(&mut self) {
        self.selecting = false;
    }

    /// The wheel over an open menu or the field. True = taken.
    pub fn wheel(&mut self, x: f64, y: f64, dy: f32, chat: &Chat) -> bool {
        if !self.over(x, y) {
            return false;
        }
        // A row at a time.
        let row = (self.plan.text.h / self.plan.rows.len().clamp(1, FIELD_ROWS) as f32).max(8.0);
        self.rolled += dy;
        let steps = (self.rolled / row).trunc();
        self.rolled -= steps * row;
        let last = self.entries(chat).len().saturating_sub(1) as isize;
        self.picked = (self.picked as isize - steps as isize).clamp(0, last) as usize;
        true
    }

    /// What the button at a point does, for one without words of its own.
    pub fn words(&self, x: f64, y: f64) -> Option<(Rect, Cow<'static, str>)> {
        let spots = self.spots.iter().rev();
        let (r, d) = spots.into_iter().find(|(r, _)| r.contains(x, y))?;
        let words = match d {
            Do::Plus => "Add a file or a picture",
            Do::Send if self.editing.is_some() => "Go on from here with this",
            Do::Send => "Send",
            Do::Stop | Do::StopTask(_) => "Stop",
            Do::Mic => match self.speech.mic {
                Mic::On(_) => "Stop dictating",
                Mic::Busy => "One moment",
                _ => "Dictate: speak instead of typing",
            },
            Do::MicMenu => "Language of dictation",
            Do::RemoveImage(_) | Do::RemovePiece(_) => "Remove",
            Do::Piece(_) => "Put it into the message",
            Do::Unqueue(_) => "Don't send",
            Do::Edit(_) => "Change",
            Do::Steer(_) => "Say it now",
            Do::GoOnWith => return Some((*r, self.goes_over().into())),
            _ => return None,
        };
        Some((*r, words.into()))
    }

    /// What "Go On With…" does, and with whom.
    fn goes_over(&self) -> String {
        let who = match self.others.as_slice() {
            [one] => one.clone(),
            [a, b] => format!("{a} or {b}"),
            [a, b, ..] => format!("{a}, {b}…"),
            [] => String::new(),
        };
        format!("New chat with {who}: it gets the end of this one as text")
    }

    /// The clickable thing under the mouse, for highlights.
    pub fn hot(&self, x: f64, y: f64) -> Option<Rect> {
        self.spots
            .iter()
            .rev()
            .find(|(r, _)| r.contains(x, y))
            .map(|(r, _)| *r)
    }
}
