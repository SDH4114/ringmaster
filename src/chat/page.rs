//! Turns chat content into shapes and lines of text at fixed places: one
//! `Block` per row of the transcript. No drawing here, so a block can be
//! kept until its content, the width or the colors change.

use std::cell::Cell;
use std::rc::Rc;

use super::md;
use super::model::{Diff, Status, Tool, ToolKind};
use super::pulls::{self, Pull};
use super::text::{self, Join, Look, Row, Run};
use super::tools;
use crate::chrome::Colors;
use crate::config::Theme;
use crate::diagram::{self, Ink, Picture};
use crate::editor::syntax::{self, Tok};
use crate::engine::render::mix;
use crate::pr::brief::{Found, Tone};
use crate::pr::hub::Service;

/// A rectangle in pixels, relative to its block.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Area {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Area {
        Area { x, y, w, h }
    }

    pub fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// A click in the transcript.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// Opens or folds a part.
    Toggle(String),
    Copy(Rc<str>),
    Link(Rc<str>),
    /// A file, maybe at a line.
    File(Rc<str>),
    /// The changes of its repository, or of this turn, from this file on.
    Review(Rc<str>, Option<Rc<str>>),
    /// Change this message of the person and go on from there.
    Edit(Rc<str>),
    /// A chat of its own with everything up to the end of this turn.
    Branch(Rc<str>),
    /// Undo what this item says was done to the files (true), or do it
    /// again.
    Undo(Rc<str>, bool),
    /// The pull request at this address, or a form that opens one ("").
    Pull(Rc<str>),
    /// What keeps the pull request at this address from being merged is
    /// put beside the next message.
    Fix(Rc<str>),
    /// A diagram over the whole chat: its language, its code.
    Larger(Rc<str>, Rc<str>),
}

#[derive(Clone, Debug)]
pub enum Shape {
    /// A rounded box: its fill, and an edge around it.
    Box {
        at: Area,
        radius: f32,
        fill: u32,
        edge: Option<u32>,
    },
    /// A thin or wide bar without corners.
    Bar { at: Area, color: u32 },
    /// A diagram; when it is wider than its place, `pan` says how far it
    /// was moved.
    Drawing {
        at: Area,
        picture: Rc<Picture>,
        pan: Rc<Cell<f32>>,
    },
}

/// How a message's diagrams are shown.
pub struct Drawn<'a> {
    /// The message, for the names of its parts.
    pub key: &'a str,
    /// Whether the code of this part is shown instead.
    pub code: &'a dyn Fn(&str) -> bool,
    /// So many diagrams came before.
    pub count: usize,
}

#[derive(Clone, Debug)]
pub struct Symbol {
    pub name: &'static str,
    /// Where the system has no such symbol.
    pub mark: &'static str,
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub color: u32,
    /// Shown only while the mouse is over the block.
    pub hover: bool,
}

#[derive(Clone, Debug)]
pub struct Line {
    pub row: Row,
    pub x: f32,
    pub y: f32,
    pub h: f32,
    /// Copied with an empty line before it.
    pub gap: bool,
    /// Copied on the same line as the one before (table cells).
    pub cell: bool,
    /// Part of the text one can select (labels aren't).
    pub real: bool,
    /// Not drawn, a picture stands for it: selected and copied as a whole.
    pub cover: bool,
}

#[derive(Clone, Debug)]
pub struct Spot {
    pub at: Area,
    pub act: Act,
    /// Lights up under the mouse.
    pub glow: bool,
    /// What it does, for a button that is only a symbol.
    pub words: &'static str,
}

/// How a button that is only a symbol looks.
#[derive(Clone, Copy, Debug)]
pub struct Face {
    pub name: &'static str,
    /// Where the system has no such symbol.
    pub mark: &'static str,
    pub words: &'static str,
    pub color: u32,
    /// Shown only while the mouse is over the block.
    pub hover: bool,
}

/// A card of changed files.
pub struct Card<'a> {
    pub title: String,
    pub diffs: &'a [Diff],
    /// So many files more than those.
    pub more: usize,
    /// It is undone: pale, and it can be done again.
    pub undone: bool,
    /// The item its Undo is for; None = it can't be undone now.
    pub undo: Option<&'a str>,
    /// The turn a review shows (`snapshots::Step::name`).
    pub turn: Option<String>,
    /// Files the last undo left alone, and why.
    pub left: &'a [(String, String)],
}

/// A pull request in the card under an answer.
#[derive(Clone, Debug, Hash)]
pub struct Shown {
    pub pull: Pull,
    pub found: Found,
    /// The last card about it: what is broken can be given to the agent.
    pub fix: bool,
    /// That is being read.
    pub reading: bool,
}

impl Shown {
    /// A pushed branch says something only with a pull request, or when it
    /// could have one.
    pub fn is_seen(&self) -> bool {
        matches!(self.pull, Pull::Opened(_)) || self.found != Found::Nothing
    }

    fn service(&self) -> Service {
        match &self.found {
            Found::CanOpenMerge => Service::GitLab,
            _ => Service::of_page(self.url()),
        }
    }

    /// Its address on GitHub or GitLab.
    pub fn url(&self) -> &str {
        match (&self.found, &self.pull) {
            (Found::Pr(b), _) if !b.url.is_empty() => &b.url,
            (_, Pull::Opened(url)) => url,
            _ => "",
        }
    }
}

/// So many files are listed at once, and so many when a card is short.
const FILE_ROWS: usize = 8;

/// The width of an icon button, in points.
pub const ICON: f32 = 24.0;

#[derive(Clone, Debug, Default)]
pub struct Block {
    pub h: f32,
    pub shapes: Vec<Shape>,
    pub lines: Vec<Line>,
    pub symbols: Vec<Symbol>,
    pub spots: Vec<Spot>,
}

/// Sizes and colors of the chat, from the interface's font size.
#[derive(Clone, Copy)]
pub struct Style<'a> {
    pub c: Colors,
    pub theme: &'a Theme,
    /// A point of the design (the interface's text is 13) in pixels.
    pub u: f32,
}

impl Style<'_> {
    pub fn pt(&self, v: f32) -> f32 {
        (v * self.u).round()
    }

    pub fn look(&self, size: f32, color: u32) -> Look {
        Look::new(f64::from(size * self.u), color)
    }

    pub fn card(&self) -> u32 {
        mix(self.c.bg, self.c.fg, 0.055)
    }

    pub fn edge(&self) -> u32 {
        mix(self.c.bg, self.c.fg, 0.14)
    }

    pub fn soft(&self) -> u32 {
        mix(self.c.bg, self.c.fg, 0.78)
    }

    pub fn added(&self) -> u32 {
        self.theme.palette[2]
    }

    pub fn removed(&self) -> u32 {
        self.theme.palette[1]
    }

    fn token(&self, t: Tok) -> u32 {
        let p = &self.theme.palette;
        match t {
            Tok::Plain => self.c.fg,
            Tok::Comment => self.c.dim,
            Tok::String => p[2],
            Tok::Number => p[3],
            Tok::Keyword => p[5],
            Tok::Type => p[11],
            Tok::Function | Tok::Heading | Tok::Key => p[4],
            Tok::Constant => p[6],
            Tok::Meta => p[13],
        }
    }
}

/// "4s", "2m 05s", "1h 12m".
pub fn duration(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0 => format!("{:.1}s", ms as f64 / 1000.0),
        1..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

/// "12.3k"
pub fn count(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..100_000 => format!("{:.1}k", n as f64 / 1000.0),
        100_000..1_000_000 => format!("{}k", n / 1000),
        _ => format!("{:.1}M", n as f64 / 1e6).replace(".0M", "M"),
    }
}

/// Lines of an output or a diff shown before "Show all".
const SHORT: usize = 14;

pub struct Builder<'a> {
    pub s: Style<'a>,
    pub w: f32,
    pub y: f32,
    pub out: Block,
    /// The chat's folder: files named in the text are looked up in it.
    pub cwd: &'a str,
    /// The files are on this machine.
    pub local: bool,
    /// None: diagrams are code.
    pub drawn: Option<Drawn<'a>>,
}

impl<'a> Builder<'a> {
    pub fn new(s: Style<'a>, w: f32, cwd: &'a str, local: bool) -> Builder<'a> {
        Builder {
            s,
            w,
            y: 0.0,
            out: Block::default(),
            cwd,
            local,
            drawn: None,
        }
    }

    pub fn finish(mut self) -> Block {
        self.out.h = self.y.ceil();
        self.out
    }

    fn pt(&self, v: f32) -> f32 {
        self.s.pt(v)
    }

    /// Wrapped lines at `x`, `w` wide, each `h` high; moves down.
    /// Returns the widest line.
    pub fn lines(&mut self, runs: &[Run], x: f32, w: f32, h: f32, real: bool) -> f32 {
        let mut widest = 0.0f32;
        for (i, row) in text::wrap(runs, w).into_iter().enumerate() {
            widest = widest.max(row.w);
            for seg in &row.segs {
                let Some(link) = &seg.look.link else { continue };
                let act = match link.strip_prefix("file:") {
                    Some(f) => Act::File(f.into()),
                    None => Act::Link(link.clone()),
                };
                self.out.spots.push(Spot {
                    at: Area::new(x + seg.x, self.y, seg.w, h),
                    act,
                    glow: false,
                    words: "",
                });
            }
            self.out.lines.push(Line {
                row,
                x,
                y: self.y,
                h,
                gap: i == 0 && real,
                cell: false,
                real,
                cover: false,
            });
            self.y += h;
        }
        widest
    }

    /// One line cut to `w`, at (`x`, `y`) without moving down. Returns
    /// its width.
    #[allow(clippy::too_many_arguments)]
    pub fn label(
        &mut self,
        x: f32,
        y: f32,
        h: f32,
        w: f32,
        s: &str,
        look: Look,
        tail: bool,
    ) -> f32 {
        let shown = text::fit(s, &look, w, tail);
        let row = text::wrap(&[Run::new(shown, look)], f32::MAX).remove(0);
        let width = row.w;
        self.out.lines.push(Line {
            row,
            x,
            y,
            h,
            gap: false,
            cell: false,
            real: false,
            cover: false,
        });
        width
    }

    /// A small button that ends at `right`, in the middle of a row `h`
    /// high; returns where it starts.
    fn button(&mut self, right: f32, y: f32, h: f32, text: &str, act: Act) -> f32 {
        let look = self.s.look(11.5, self.s.c.fg);
        let (pad, bh) = (self.pt(9.0), self.pt(21.0));
        let w = text::width(text, &look) + 2.0 * pad;
        let at = Area::new(right - w, y + ((h - bh) / 2.0).round(), w, bh);
        self.out.shapes.push(Shape::Box {
            at,
            radius: self.pt(6.0),
            fill: mix(self.s.c.bg, self.s.c.fg, 0.13),
            edge: None,
        });
        self.label(at.x + pad, at.y, bh, w, text, look, false);
        self.out.spots.push(Spot {
            at,
            act,
            glow: true,
            words: "",
        });
        at.x
    }

    pub fn symbol(&mut self, name: &'static str, mark: &'static str, x: f32, y: f32, color: u32) {
        let size = self.pt(13.0);
        self.out.symbols.push(Symbol {
            name,
            mark,
            x,
            y,
            size,
            color,
            hover: false,
        });
    }

    fn spans(&self, spans: &[md::Span], size: f32, color: u32) -> Vec<Run> {
        spans
            .iter()
            .map(|s| {
                let mut look = self.s.look(size, color);
                if s.bold {
                    look = look.bold();
                }
                // There is one upright family: italics are a softer color.
                if s.italic && !s.bold {
                    look.color = mix(color, self.s.c.tint, 0.35);
                }
                if s.code {
                    look.px *= 0.94;
                    look.back = Some(mix(self.s.c.bg, self.s.c.fg, 0.11));
                    if let Some(f) = self.file(&s.text) {
                        look.link = Some(f.into());
                        look.color = mix(color, self.s.c.tint, 0.75);
                    }
                }
                look.strike = s.strike;
                if let Some(l) = &s.link {
                    let l: Rc<str> = match l.contains("://") || l.starts_with("mailto:") {
                        true => l.as_str().into(),
                        false => match self.file(l) {
                            Some(f) => f.into(),
                            None => l.as_str().into(),
                        },
                    };
                    look.link = Some(l);
                    look.color = self.s.c.tint;
                    look.underline = true;
                }
                Run::new(s.text.clone(), look)
            })
            .collect()
    }

    /// "file:…" when the text names an existing file of the project.
    fn file(&self, t: &str) -> Option<String> {
        let path = t.split(':').next().unwrap_or("");
        let named = !path.is_empty()
            && path.len() < 300
            && !path.contains([' ', '\n', '*'])
            && (path.contains('/') || path.contains('.'));
        (named && self.local && std::path::Path::new(self.cwd).join(path).is_file())
            .then(|| format!("file:{t}"))
    }

    /// Markdown in the given text color.
    pub fn markdown(&mut self, text: &str, x0: f32, w: f32, color: u32) {
        let line = self.pt(20.0);
        for (n, b) in md::parse(text).into_iter().enumerate() {
            if n > 0 {
                self.y += match (&b.kind, b.loose || b.indent == 0) {
                    (md::Kind::Heading(..), _) => self.pt(16.0),
                    (_, true) => self.pt(10.0),
                    _ => self.pt(3.0),
                };
            }
            let quote = b.quote as f32 * self.pt(14.0);
            // Items' text starts after their markers.
            let step = self.pt(20.0);
            let x = x0 + quote + b.indent as f32 * step;
            let room = (w - (x - x0)).max(self.pt(60.0));
            let top = self.y;
            if let Some(m) = &b.marker {
                match b.task {
                    Some(done) => {
                        let (name, mark, col) = if done {
                            ("checkmark.circle.fill", "✓", self.s.added())
                        } else {
                            ("circle", "○", self.s.c.dim)
                        };
                        let y = top + (line - self.pt(13.0)) / 2.0;
                        self.symbol(name, mark, x - step + self.pt(2.0), y, col);
                    }
                    None => {
                        let look = self.s.look(13.0, self.s.c.dim);
                        let mw = text::width(m, &look);
                        let mx = (x - self.pt(8.0) - mw).max(x0 + quote);
                        self.label(mx, top, line, step * 3.0, m, look, false);
                    }
                }
            }
            match &b.kind {
                md::Kind::Para(s) => {
                    let color = if b.quote > 0 {
                        mix(self.s.c.bg, color, 0.7)
                    } else {
                        color
                    };
                    let runs = self.spans(s, 13.0, color);
                    self.lines(&runs, x, room, line, true);
                }
                md::Kind::Heading(level, s) => {
                    let size = match level {
                        1 => 18.0,
                        2 => 16.0,
                        3 => 14.5,
                        _ => 13.0,
                    };
                    let mut runs = self.spans(s, size, color);
                    for r in &mut runs {
                        r.look.weight = crate::uifont::Weight::Bold;
                    }
                    let h = self.pt(size * 1.5);
                    self.lines(&runs, x, room, h, true);
                }
                md::Kind::Code { lang, text, closed } => {
                    if !*closed || !self.drawing(lang, text, x, room) {
                        self.code(lang, text, x, room);
                    }
                }
                md::Kind::Table { head, rows, align } => {
                    self.table(head, rows, align, x, room, color)
                }
                md::Kind::Rule => {
                    let y = self.y + self.pt(6.0);
                    self.out.shapes.push(Shape::Bar {
                        at: Area::new(x, y, room, self.pt(1.0).max(1.0)),
                        color: self.s.edge(),
                    });
                    self.y += self.pt(12.0);
                }
            }
            for q in 0..b.quote {
                self.out.shapes.push(Shape::Bar {
                    at: Area::new(
                        x0 + q as f32 * self.pt(14.0),
                        top - self.pt(2.0),
                        self.pt(3.0),
                        self.y - top + self.pt(4.0),
                    ),
                    color: self.s.edge(),
                });
            }
        }
    }

    /// A button that is only a symbol, in a row `h` high.
    pub fn icon(&mut self, x: f32, y: f32, h: f32, face: Face, act: Act) {
        let (w, size) = (self.pt(ICON), self.pt(12.0));
        self.out.symbols.push(Symbol {
            name: face.name,
            mark: face.mark,
            x: x + (w - size) / 2.0,
            y: y + (h - size) / 2.0,
            size,
            color: face.color,
            hover: face.hover,
        });
        self.out.spots.push(Spot {
            at: Area::new(x, y, w, h),
            act,
            glow: true,
            words: face.words,
        });
    }

    fn copy_button(&mut self, x: f32, y: f32, text: &str) {
        let (size, pad) = (self.pt(12.0), self.pt(6.0));
        self.out.symbols.push(Symbol {
            name: "doc.on.doc",
            mark: "⧉",
            x: x + pad,
            y: y + pad,
            size,
            color: self.s.c.dim,
            hover: false,
        });
        self.out.spots.push(Spot {
            at: Area::new(x, y, size + 2.0 * pad, size + 2.0 * pad),
            act: Act::Copy(text.into()),
            glow: true,
            words: "",
        });
    }

    /// A diagram with its buttons, or its code with a button back to the
    /// picture. False: it is no diagram.
    fn drawing(&mut self, lang: &str, text: &str, x: f32, w: f32) -> bool {
        let Some(d) = &mut self.drawn else {
            return false;
        };
        if !diagram::is_drawn(lang) {
            return false;
        }
        let part = format!("{}/d{}", d.key, d.count);
        d.count += 1;
        let as_code = (d.code)(&part);
        let pad = self.pt(16.0);
        let room = w - 2.0 * pad;
        let ink = Ink::new(self.s.theme, self.s.card(), self.s.c.tint, self.s.u);
        let Some(picture) = diagram::picture(lang, text, ink, room) else {
            return false;
        };
        let copy: Rc<str> = text.into();
        if as_code {
            self.code(lang, text, x, w);
        } else {
            let top = self.y;
            let at = Area::new(x, top, w, picture.h + 2.0 * pad);
            self.out.shapes.push(Shape::Box {
                at,
                radius: self.pt(8.0),
                fill: self.s.card(),
                edge: Some(self.s.edge()),
            });
            let (inner, start) = match picture.w <= room {
                true => (room, ((room - picture.w) / 2.0).round()),
                // To the card's edges: one sees that it goes on.
                false => (w - 2.0, pad),
            };
            let from = if picture.w <= room { x + pad } else { x + 1.0 };
            self.out.shapes.push(Shape::Drawing {
                at: Area::new(from, top + pad, inner, picture.h),
                picture,
                pan: Rc::new(Cell::new(start)),
            });
            // Selecting over it takes its code along.
            let look = self.s.look(12.0, self.s.c.fg);
            let seg = text::Seg {
                x: 0.0,
                w,
                text: text.into(),
                look,
            };
            self.out.lines.push(Line {
                row: Row {
                    segs: vec![seg],
                    w,
                    join: Join::Break,
                },
                x,
                y: top,
                h: at.h,
                gap: true,
                cell: false,
                real: true,
                cover: true,
            });
            self.y += at.h;
        }
        let other = if as_code { "Show Diagram" } else { "Show Code" };
        let large = Act::Larger(lang.into(), copy.clone());
        self.y += self.pt(6.0);
        self.buttons(
            x,
            w,
            &[
                (other, Act::Toggle(part)),
                ("Copy Code", Act::Copy(copy)),
                ("Open Larger", large),
            ],
        );
        true
    }

    /// Small buttons from the left, in as many rows as they need.
    fn buttons(&mut self, x: f32, w: f32, all: &[(&str, Act)]) {
        let look = self.s.look(11.5, self.s.c.fg);
        let (high, gap) = (self.pt(23.0), self.pt(6.0));
        let mut at = x;
        for (words, act) in all {
            let wide = text::width(words, &look) + 2.0 * self.pt(9.0);
            if at > x && at + wide > x + w {
                self.y += high;
                at = x;
            }
            self.button(at + wide, self.y, high, words, act.clone());
            at += wide + gap;
        }
        self.y += high;
    }

    /// A code block: its language, a copy button, the colored text.
    fn code(&mut self, lang: &str, text: &str, x: f32, w: f32) {
        let (top, pad) = (self.y, self.pt(12.0));
        let at = self.out.shapes.len();
        let head = self.pt(26.0);
        let look = self.s.look(11.0, self.s.c.dim);
        let name = if lang.is_empty() { "text" } else { lang };
        self.label(
            x + pad,
            top + self.pt(2.0),
            head,
            w / 2.0,
            name,
            look,
            false,
        );
        self.copy_button(x + w - self.pt(28.0), top + self.pt(2.0), text);
        self.y += head;
        self.colored(lang, text, x + pad, w - 2.0 * pad);
        self.y += self.pt(10.0);
        let card = Shape::Box {
            at: Area::new(x, top, w, self.y - top),
            radius: self.pt(8.0),
            fill: self.s.card(),
            edge: Some(self.s.edge()),
        };
        self.out.shapes.insert(at, card);
    }

    /// Code in its colors.
    fn colored(&mut self, lang: &str, text: &str, x: f32, w: f32) {
        let l = language(lang);
        let mut state = syntax::State::default();
        let h = self.pt(18.0);
        for (i, line) in text.split('\n').enumerate() {
            let (runs, next) = self.tokens(l, line, state);
            state = next;
            let at = self.out.lines.len();
            self.lines(&runs, x, w, h, true);
            if i > 0
                && let Some(l) = self.out.lines.get_mut(at)
            {
                l.gap = false;
            }
        }
    }

    fn tokens(
        &self,
        l: &syntax::Lang,
        line: &str,
        state: syntax::State,
    ) -> (Vec<Run>, syntax::State) {
        if std::ptr::eq(l, &syntax::PLAIN) {
            // Colored numbers alone would only be noise in a log.
            let look = self.s.look(12.0, self.s.token(Tok::Plain));
            return (vec![Run::new(line, look)], state);
        }
        let (toks, next) = syntax::line(l, line, state);
        let chars: Vec<char> = line.chars().collect();
        let mut runs = Vec::new();
        let mut at = 0;
        let mut put = |from: usize, to: usize, t: Tok| {
            if to > from {
                let text: String = chars[from..to.min(chars.len())].iter().collect();
                runs.push(Run::new(text, self.s.look(12.0, self.s.token(t))));
            }
        };
        for (a, b, t) in toks {
            put(at, a.min(chars.len()), Tok::Plain);
            put(a.max(at), b, t);
            at = at.max(b);
        }
        put(at, chars.len(), Tok::Plain);
        (runs, next)
    }

    fn table(
        &mut self,
        head: &[Vec<md::Span>],
        rows: &[Vec<Vec<md::Span>>],
        align: &[i8],
        x: f32,
        w: f32,
        color: u32,
    ) {
        let pad = self.pt(10.0);
        let line = self.pt(19.0);
        let n = head.len().max(1);
        let cell_runs = |b: &Self, cell: &[md::Span], bold: bool| -> Vec<Run> {
            let mut runs = b.spans(cell, 12.5, color);
            if bold {
                for r in &mut runs {
                    r.look.weight = crate::uifont::Weight::Bold;
                }
            }
            runs
        };
        // Natural widths, squeezed when they don't fit: the widest columns
        // give, the narrow ones keep their words whole.
        let mut want = vec![0.0f32; n];
        for (r, row) in std::iter::once(head)
            .chain(rows.iter().map(Vec::as_slice))
            .enumerate()
        {
            for (i, cell) in row.iter().enumerate().take(n) {
                let runs = cell_runs(self, cell, r == 0);
                let cw: f32 = text::wrap(&runs, f32::MAX)
                    .iter()
                    .map(|l| l.w)
                    .fold(0.0, f32::max);
                want[i] = want[i].max(cw + 1.0);
            }
        }
        let room = w - 2.0 * pad * n as f32;
        let mut widths = want.clone();
        if want.iter().sum::<f32>() > room {
            // A cap all columns share, found by halving.
            let (mut lo, mut hi) = (0.0f32, room);
            for _ in 0..24 {
                let cap = (lo + hi) / 2.0;
                if want.iter().map(|v| v.min(cap)).sum::<f32>() > room {
                    hi = cap;
                } else {
                    lo = cap;
                }
            }
            widths = want.iter().map(|v| v.min(lo).max(self.pt(24.0))).collect();
        }
        let total: f32 = widths.iter().map(|v| v + 2.0 * pad).sum();
        let (top, box_at) = (self.y, self.out.shapes.len());
        let mut rules = Vec::new();
        for (r, row) in std::iter::once(head)
            .chain(rows.iter().map(Vec::as_slice))
            .enumerate()
        {
            let row_top = self.y;
            if r > 0 {
                rules.push(row_top);
            }
            let mut bottom = row_top + line;
            let mut cx = x;
            for (i, &cw) in widths.iter().enumerate().take(n) {
                let runs = row
                    .get(i)
                    .map(|c| cell_runs(self, c, r == 0))
                    .unwrap_or_default();
                self.y = row_top + self.pt(5.0);
                let from = self.out.lines.len();
                let from_spot = self.out.spots.len();
                self.lines(&runs, cx + pad, cw + 1.0, line, true);
                for (k, l) in self.out.lines[from..].iter_mut().enumerate() {
                    let shift = match align.get(i) {
                        Some(1) => cw - l.row.w,
                        Some(0) => (cw - l.row.w) / 2.0,
                        _ => 0.0,
                    };
                    l.x += shift.max(0.0);
                    l.gap = r == 0 && i == 0 && k == 0;
                    l.cell = i > 0 && k == 0;
                    let (lx, ly) = (shift.max(0.0), l.y);
                    for s in &mut self.out.spots[from_spot..] {
                        if s.at.y == ly {
                            s.at.x += lx;
                        }
                    }
                }
                bottom = bottom.max(self.y + self.pt(5.0));
                cx += cw + 2.0 * pad;
            }
            self.y = bottom;
        }
        let (edge, card) = (self.s.edge(), self.s.card());
        self.out.shapes.insert(
            box_at,
            Shape::Box {
                at: Area::new(x, top, total, self.y - top),
                radius: self.pt(8.0),
                fill: card,
                edge: Some(edge),
            },
        );
        for y in rules {
            self.out.shapes.push(Shape::Bar {
                at: Area::new(x, y, total, self.pt(1.0).max(1.0)),
                color: edge,
            });
        }
    }

    /// A block of text that came with a message: its name and size; the
    /// text when open.
    pub fn block(&mut self, key: &str, name: &str, lang: &str, text: &str, open: bool, w: f32) {
        let (top, pad, head) = (self.y, self.pt(10.0), self.pt(27.0));
        let at = self.out.shapes.len();
        let (chevron, mark) = match open {
            true => ("chevron.down", "⌄"),
            false => ("chevron.right", "›"),
        };
        let small = self.pt(9.0);
        self.out.symbols.push(Symbol {
            name: chevron,
            mark,
            x: pad,
            y: top + (head - small) / 2.0,
            size: small,
            color: self.s.c.dim,
            hover: false,
        });
        self.out.spots.push(Spot {
            at: Area::new(0.0, top, w, head),
            act: Act::Toggle(key.to_string()),
            glow: true,
            words: "",
        });
        let button = w - self.pt(28.0);
        self.copy_button(button, top + self.pt(1.5), text);
        let size = super::said::lines(text);
        let look = self.s.look(11.0, self.s.c.dim);
        let right = button - text::width(&size, &look) - self.pt(4.0);
        self.label(right, top, head, w, &size, look, false);
        let name = match name {
            "" if lang.is_empty() => "Text",
            "" => lang,
            n => n,
        };
        let look = self.s.look(12.0, mix(self.s.c.bg, self.s.c.fg, 0.8));
        let x = pad + self.pt(17.0);
        self.label(x, top, head, right - x - pad, name, look, false);
        self.y += head;
        if open {
            // Code from a file: "src/a.rs:3-9".
            let file = name.split(':').next().unwrap_or("");
            let file = !file.contains(char::is_whitespace) && file.contains('.');
            let ext = name.split(':').next().and_then(|n| n.rsplit('.').next());
            let lang = if file { ext.unwrap_or(lang) } else { lang };
            self.colored(lang, text, pad, w - 2.0 * pad);
            self.y += self.pt(8.0);
        }
        let card = Shape::Box {
            at: Area::new(0.0, top, w, self.y - top),
            radius: self.pt(8.0),
            fill: mix(self.s.c.bg, self.s.c.fg, 0.05),
            edge: Some(self.s.edge()),
        };
        self.out.shapes.insert(at, card);
    }

    /// "Show all 120 lines" / "Show less" at the end of a cut part
    /// (`total` 0: not cut between lines). Returns where it ends.
    pub fn more(&mut self, key: &str, open: bool, total: usize, x: f32) -> f32 {
        let look = self.s.look(11.5, self.s.c.tint);
        let words = match total {
            _ if open => "Show less".to_string(),
            0 => "Show all".to_string(),
            n => format!("Show all {n} lines"),
        };
        let h = self.pt(22.0);
        let w = self.label(x, self.y, h, self.w, &words, look, false);
        self.out.spots.push(Spot {
            at: Area::new(x - self.pt(6.0), self.y, w + self.pt(12.0), h),
            act: Act::Toggle(format!("{key}/all")),
            glow: true,
            words: "",
        });
        self.y += h;
        x + w
    }

    /// The hunks of a diff with line numbers, on their colors.
    fn hunks(&mut self, d: &Diff, key: &str, all: bool, x: f32, w: f32) {
        let l = syntax::for_path(&d.path);
        let h = self.pt(18.0);
        let (mut old, mut new) = (0usize, 0usize);
        let digits = d
            .lines
            .iter()
            .filter_map(|l| hunk_start(l))
            .map(|(a, b)| a.max(b) + d.lines.len())
            .max()
            .unwrap_or(d.lines.len())
            .to_string()
            .len()
            .max(2);
        let num = self.s.look(11.0, mix(self.s.c.bg, self.s.c.fg, 0.4));
        let gutter = text::width(&"0".repeat(digits), &num) + self.pt(10.0);
        let shown = if all { d.lines.len() } else { SHORT };
        for (i, line) in d.lines.iter().take(shown).enumerate() {
            if let Some((a, b)) = hunk_start(line) {
                (old, new) = (a, b);
                if i > 0 {
                    // Skipped lines between hunks.
                    let look = self.s.look(11.0, self.s.c.dim);
                    self.label(x + self.pt(8.0), self.y, h, w, "⋯", look, false);
                    self.y += h;
                }
                continue;
            }
            let (sign, body) = match line.chars().next() {
                Some(c @ ('+' | '-' | ' ')) => (c, &line[1..]),
                _ => (' ', line.as_str()),
            };
            let (no, tone) = match sign {
                '+' => (new, Some(self.s.added())),
                '-' => (old, Some(self.s.removed())),
                _ => (new, None),
            };
            old += usize::from(sign != '+');
            new += usize::from(sign != '-');
            let top = self.y;
            let shape_at = self.out.shapes.len();
            let (mut runs, _) = self.tokens(l, body, syntax::State::default());
            if runs.is_empty() {
                runs.push(Run::new("", self.s.look(12.0, self.s.c.fg)));
            }
            let line_at = self.out.lines.len();
            let tx = x + gutter + self.pt(18.0);
            self.lines(&runs, tx, w - (tx - x) - self.pt(8.0), h, true);
            if let Some(l) = self.out.lines.get_mut(line_at) {
                l.gap = false;
            }
            let ny = no.to_string();
            let nx = x + gutter - text::width(&ny, &num);
            self.label(nx, top, h, gutter, &ny, num.clone(), false);
            if let Some(t) = tone {
                let look = self.s.look(12.0, t);
                self.label(
                    x + gutter + self.pt(6.0),
                    top,
                    h,
                    w,
                    &sign.to_string(),
                    look,
                    false,
                );
                let bar = Shape::Bar {
                    at: Area::new(x, top, w, self.y - top),
                    color: mix(self.s.card(), t, 0.16),
                };
                self.out.shapes.insert(shape_at, bar);
            }
        }
        if d.lines.len() > SHORT {
            self.more(key, all, d.lines.len(), x + self.pt(10.0));
        }
    }

    /// Plain output, cut to its first lines until opened.
    fn output(&mut self, out: &str, key: &str, all: bool, x: f32, w: f32) {
        let look = self.s.look(12.0, self.s.soft());
        let total = out.lines().count();
        let shown = if all { total } else { SHORT };
        let h = self.pt(18.0);
        for (i, line) in out.lines().take(shown).enumerate() {
            let at = self.out.lines.len();
            // One endless line (minified code) isn't worth its height.
            let mut line: String = line.chars().take(2000).collect();
            line.retain(|c| c == '\t' || !c.is_control());
            self.lines(&[Run::new(line, look.clone())], x, w, h, true);
            if let Some(l) = self.out.lines.get_mut(at) {
                l.gap = i == 0;
            }
        }
        if total > SHORT {
            self.more(key, all, total, x);
        }
    }

    /// `+4 −1` ending at `right`; returns where it starts.
    pub fn counts(&mut self, right: f32, y: f32, h: f32, added: usize, removed: usize) -> f32 {
        let mut x = right;
        for (n, sign, color) in [
            (removed, '−', self.s.removed()),
            (added, '+', self.s.added()),
        ] {
            if n == 0 {
                continue;
            }
            let t = format!("{sign}{n}");
            let look = self.s.look(12.0, color);
            x -= text::width(&t, &look);
            self.label(x, y, h, right, &t, look, false);
            x -= self.pt(6.0);
        }
        x
    }

    /// A tool call: its icon, verb, target and counts; below it what it
    /// did, when open.
    pub fn tool(&mut self, id: &str, t: &Tool, x: f32, open: bool, all: bool) {
        let (h, top) = (self.pt(26.0), self.y);
        let w = self.w - x;
        let dim = self.s.c.dim;
        let icon_y = top + (h - self.pt(13.0)) / 2.0;
        let color = match t.status {
            Status::Failed => self.s.removed(),
            _ => dim,
        };
        self.symbol(tools::symbol(t.kind), "•", x + self.pt(4.0), icon_y, color);
        let mut at = x + self.pt(25.0);
        let mut right = x + w - self.pt(6.0);
        // What can open has a chevron.
        let body = !t.output.trim().is_empty() || !t.diffs.is_empty();
        if body {
            let (name, mark) = if open {
                ("chevron.down", "⌄")
            } else {
                ("chevron.right", "›")
            };
            right -= self.pt(9.0);
            self.out.symbols.push(Symbol {
                name,
                mark,
                x: right,
                y: top + (h - self.pt(9.0)) / 2.0,
                size: self.pt(9.0),
                color: dim,
                hover: !open,
            });
            right -= self.pt(8.0);
            self.out.spots.push(Spot {
                at: Area::new(x, top, w, h),
                act: Act::Toggle(id.to_string()),
                glow: true,
                words: "",
            });
        }
        let (added, removed) = t
            .diffs
            .iter()
            .fold((0, 0), |(a, r), d| (a + d.added, r + d.removed));
        right = self.counts(right, top, h, added, removed);
        let note = match t.status {
            Status::Failed => "failed",
            Status::Stopped => "stopped",
            _ if t.ms >= 1000 => &duration(t.ms),
            _ => "",
        };
        if !note.is_empty() {
            let look = self.s.look(11.0, color);
            right -= text::width(note, &look);
            self.label(right, top, h, w, note, look, false);
            right -= self.pt(8.0);
        }
        let verb = tools::verb(t);
        let verb = if verb.is_empty() {
            t.name.as_str()
        } else {
            verb
        };
        let look = self.s.look(12.5, dim);
        at += self.label(at, top, h, right - at, verb, look, false) + self.pt(7.0);
        let (words, tail) = match t.kind {
            // What a command is for says more than the command.
            ToolKind::Run if !t.about.is_empty() => (t.about.as_str(), false),
            ToolKind::Read | ToolKind::Edit | ToolKind::List => (t.target.as_str(), true),
            _ => (t.target.as_str(), false),
        };
        let first = words.lines().next().unwrap_or("");
        if right > at {
            let look = self.s.look(12.5, self.s.soft());
            self.label(at, top, h, right - at, first, look, tail);
        }
        self.y += h;
        if !(open && body) {
            return;
        }
        self.y += self.pt(2.0);
        let (bx, bw) = (x + self.pt(25.0), w - self.pt(25.0));
        if t.kind == ToolKind::Agent {
            let (soft, room) = (self.s.soft(), bw);
            self.markdown(&t.output, bx, room, soft);
            self.y += self.pt(8.0);
            return;
        }
        let (card_top, shape_at) = (self.y, self.out.shapes.len());
        let pad = self.pt(10.0);
        self.y += self.pt(8.0);
        for (i, d) in t.diffs.iter().enumerate() {
            if t.diffs.len() > 1 {
                let look = self.s.look(11.5, self.s.soft());
                let hh = self.pt(20.0);
                self.label(bx + pad, self.y, hh, bw - 2.0 * pad, &d.path, look, true);
                self.y += hh;
            }
            self.hunks(d, &format!("{id}/{i}"), all, bx + 1.0, bw - 2.0);
        }
        if t.diffs.is_empty() || t.status == Status::Failed {
            if t.kind == ToolKind::Run {
                let mut runs = vec![Run::new("$ ", self.s.look(12.0, self.s.c.tint))];
                runs.push(Run::new(t.target.clone(), self.s.look(12.0, self.s.c.fg)));
                let line = self.pt(18.0);
                self.lines(&runs, bx + pad, bw - 2.0 * pad, line, true);
                self.y += self.pt(4.0);
            }
            self.output(t.output.trim_end(), id, all, bx + pad, bw - 2.0 * pad);
        }
        self.y += self.pt(8.0);
        self.out.shapes.insert(
            shape_at,
            Shape::Box {
                at: Area::new(bx, card_top, bw, self.y - card_top),
                radius: self.pt(8.0),
                fill: self.s.card(),
                edge: Some(self.s.edge()),
            },
        );
        self.y += self.pt(6.0);
    }

    /// What a permission is asked for: the command or the change.
    pub fn asked(&mut self, kind: ToolKind, target: &str, why: &str, diffs: &[Diff], all: bool) {
        let (w, pad) = (self.w, self.pt(10.0));
        if !why.is_empty() {
            let look = self.s.look(12.0, self.s.c.dim);
            let h = self.pt(18.0);
            self.lines(&[Run::new(why, look)], 0.0, w, h, false);
            self.y += self.pt(6.0);
        }
        let (top, shape_at) = (self.y, self.out.shapes.len());
        self.y += self.pt(8.0);
        if diffs.is_empty() {
            let h = self.pt(18.0);
            if kind == ToolKind::Run {
                let l = language("sh");
                let mut state = syntax::State::default();
                let total = target.lines().count();
                let shown = if all { total } else { SHORT };
                for line in target.lines().take(shown) {
                    let (runs, next) = self.tokens(l, line, state);
                    state = next;
                    self.lines(&runs, pad, w - 2.0 * pad, h, true);
                }
                if total > SHORT {
                    self.more("ask", all, total, pad);
                }
            } else {
                let look = self.s.look(12.0, self.s.c.fg);
                self.lines(&[Run::new(target, look)], pad, w - 2.0 * pad, h, true);
            }
        }
        for d in diffs {
            let look = self.s.look(11.5, self.s.soft());
            let h = self.pt(20.0);
            let right = self.counts(w - pad, self.y, h, d.added, d.removed);
            self.label(pad, self.y, h, right - 2.0 * pad, &d.path, look, true);
            self.y += h + self.pt(2.0);
            self.hunks(d, "ask", all, 1.0, w - 2.0);
        }
        self.y += self.pt(8.0);
        let card = Shape::Box {
            at: Area::new(0.0, top, w, self.y - top),
            radius: self.pt(8.0),
            fill: mix(self.s.c.bg, self.s.c.fg, 0.03),
            edge: Some(self.s.edge()),
        };
        self.out.shapes.insert(shape_at, card);
    }

    /// Changed files: a card with a row per file.
    pub fn files(&mut self, key: &str, card: &Card, open: &dyn Fn(&str) -> bool) {
        let (top, pad, w) = (self.y, self.pt(12.0), self.w);
        let h = self.pt(34.0);
        let diffs = card.diffs;
        let icon_y = top + (h - self.pt(13.0)) / 2.0;
        let tint = if card.undone {
            self.s.c.dim
        } else {
            self.s.c.tint
        };
        self.symbol("doc.badge.plus", "±", pad, icon_y, tint);
        let mut right = w - self.pt(7.0);
        let room = if card.undo.is_some() { 260.0 } else { 200.0 };
        let first = diffs.first().filter(|_| self.local && w > self.pt(room));
        if let Some(d) = first {
            let turn = card.turn.as_deref().map(Rc::from);
            let act = Act::Review(d.path.as_str().into(), turn);
            right = self.button(right, top, h, "Review", act) - self.pt(6.0);
        }
        if let Some(id) = card.undo {
            let words = if card.undone { "Redo" } else { "Undo" };
            let act = Act::Undo(id.into(), !card.undone);
            right = self.button(right, top, h, words, act) - self.pt(6.0);
        }
        right -= self.pt(4.0);
        let (a, r) = diffs
            .iter()
            .fold((0, 0), |(a, r), d| (a + d.added, r + d.removed));
        if !card.undone {
            right = self.counts(right, top, h, a, r);
        }
        let x = pad + self.pt(21.0);
        let color = if card.undone {
            self.s.soft()
        } else {
            self.s.c.fg
        };
        let look = self.s.look(12.5, color).bold();
        let used = self.label(x, top, h, right - x, &card.title, look, false);
        if card.undone {
            let look = self.s.look(12.0, self.s.c.dim);
            let x = x + used + self.pt(8.0);
            self.label(x, top, h, (right - x).max(0.0), "undone", look, false);
        }
        self.y += h;
        let more = format!("{key}/more");
        // A few more fit where the row for them would be.
        let all = open(&more) || diffs.len() <= FILE_ROWS + 2;
        let shown = if all { diffs.len() } else { FILE_ROWS };
        for (i, d) in diffs.iter().take(shown).enumerate() {
            self.file_row(&format!("{key}/{i}"), d, open);
        }
        let row = self.pt(28.0);
        if diffs.len() > FILE_ROWS + 2 {
            let words = match all {
                true => "Show fewer".to_string(),
                false => format!("Show {} more", diffs.len() - shown),
            };
            self.line_above();
            let look = self.s.look(12.0, self.s.c.tint);
            self.label(x, self.y, row, w - x, &words, look, false);
            self.out.spots.push(Spot {
                at: Area::new(1.0, self.y + 1.0, w - 2.0, row - 1.0),
                act: Act::Toggle(more),
                glow: true,
                words: "",
            });
            self.y += row;
        }
        if card.more > 0 && all {
            self.line_above();
            let words = format!("and {} more files", card.more);
            let look = self.s.look(12.0, self.s.c.dim);
            self.label(x, self.y, row, w - x, &words, look, false);
            self.y += row;
        }
        if !card.left.is_empty() {
            self.line_above();
            self.y += self.pt(6.0);
            let icon = self.y + self.pt(2.5);
            self.symbol("exclamationmark.triangle", "!", pad, icon, self.s.c.dim);
            let look = self.s.look(12.0, self.s.soft());
            let line = self.pt(18.0);
            let many = card.left.len().saturating_sub(FILE_ROWS);
            for (path, why) in card.left.iter().take(FILE_ROWS) {
                let words = format!("{path} stays as it is: {why}");
                self.lines(
                    &[Run::new(words, look.clone())],
                    x,
                    w - x - pad,
                    line,
                    false,
                );
            }
            if many > 0 {
                let words = format!("{many} more stay as they are");
                self.lines(&[Run::new(words, look)], x, w - x - pad, line, false);
            }
            self.y += self.pt(6.0);
        }
        self.out.shapes.insert(
            0,
            Shape::Box {
                at: Area::new(0.0, top, w, self.y - top),
                radius: self.pt(10.0),
                fill: self.s.card(),
                edge: Some(self.s.edge()),
            },
        );
    }

    /// Pull requests: a card with a row for each. A click on a row shows
    /// it in Ringmaster.
    pub fn pulls(&mut self, all: &[&Shown]) {
        let (top, pad, w, h) = (self.y, self.pt(12.0), self.w, self.pt(34.0));
        for (i, s) in all.iter().enumerate() {
            let (y, url, on) = (self.y, s.url(), s.service());
            let brief = match &s.found {
                Found::Pr(b) => Some(b),
                _ => None,
            };
            let p = &self.s.theme.palette;
            let tone = match brief.map(|b| b.tone) {
                Some(Tone::Bad) => p[9],
                Some(Tone::Busy) => p[11],
                Some(Tone::Good) => p[10],
                Some(Tone::Quiet) | None => self.s.c.dim,
            };
            let number = match (brief, &s.pull) {
                (Some(b), _) => b.number.to_string(),
                (None, Pull::Opened(url)) => pulls::number(url).to_string(),
                (None, Pull::Pushed { .. }) => String::new(),
            };
            if i > 0 {
                self.line_above();
            }
            if self.local {
                // Its address: the number alone may be another one's, when
                // it is of another repository.
                self.out.spots.push(Spot {
                    at: Area::new(1.0, y + 1.0, w - 2.0, h - 2.0),
                    act: Act::Pull(url.into()),
                    glow: true,
                    words: "",
                });
            }
            let icon = y + (h - self.pt(13.0)) / 2.0;
            self.symbol("arrow.triangle.pull", "⇄", pad, icon, tone);
            let mut right = w - self.pt(7.0);
            if !url.is_empty() {
                right -= self.pt(ICON);
                let face = Face {
                    name: "arrow.up.right",
                    mark: "↗",
                    words: match on {
                        Service::GitHub => "Open on GitHub",
                        Service::GitLab => "Open on GitLab",
                    },
                    color: self.s.c.dim,
                    hover: false,
                };
                let (bh, y) = (self.pt(ICON), y + self.pt(5.0));
                self.icon(right, y, bh, face, Act::Link(url.into()));
                right -= self.pt(4.0);
            }
            if self.local && url.is_empty() {
                let act = Act::Pull("".into());
                right = self.button(right, y, h, "Create…", act) - self.pt(6.0);
            }
            let broken = brief.is_some_and(|b| b.broken) && self.local && s.fix;
            if broken && s.reading {
                let look = self.s.look(12.0, self.s.c.dim);
                right -= text::width("Reading why…", &look) + self.pt(4.0);
                self.label(right, y, h, w, "Reading why…", look, false);
                right -= self.pt(8.0);
            } else if broken {
                right = self.button(right, y, h, "Fix", Act::Fix(url.into())) - self.pt(6.0);
            }
            right -= self.pt(4.0);
            if let Some(b) = brief {
                let look = self.s.look(12.0, tone);
                right -= text::width(&b.word, &look);
                self.label(right, y, h, w, &b.word, look, false);
                right -= self.pt(10.0);
                if w > self.pt(400.0) {
                    right = self.counts(right, y, h, b.added, b.removed);
                }
            }
            let mut x = pad + self.pt(21.0);
            let quiet = self.s.look(12.0, self.s.c.dim);
            let bold = self.s.look(12.5, self.s.c.fg).bold();
            let title = match (brief, &s.pull) {
                (Some(b), _) => b.title.as_str(),
                (None, Pull::Opened(_)) => on.title(),
                (None, Pull::Pushed { branch, .. }) => branch,
            };
            if !number.is_empty() {
                let n = on.numbered(number);
                x += self.label(x, y, h, right - x, &n, quiet.clone(), false) + self.pt(7.0);
            }
            x += self.label(x, y, h, (right - x).max(0.0), title, bold, false) + self.pt(8.0);
            if url.is_empty() && right - x > self.pt(60.0) {
                let none = format!("no {} yet", on.request());
                self.label(x, y, h, right - x, &none, quiet, false);
            }
            self.y += h;
        }
        if self.y > top {
            self.out.shapes.insert(
                0,
                Shape::Box {
                    at: Area::new(0.0, top, w, self.y - top),
                    radius: self.pt(10.0),
                    fill: self.s.card(),
                    edge: Some(self.s.edge()),
                },
            );
        }
    }

    /// The edge between two rows of a card.
    fn line_above(&mut self) {
        self.out.shapes.push(Shape::Bar {
            at: Area::new(1.0, self.y, self.w - 2.0, self.pt(1.0).max(1.0)),
            color: self.s.edge(),
        });
    }

    /// A file of a card: a click on its name opens it, one beside it shows
    /// its changes.
    fn file_row(&mut self, k: &str, d: &Diff, open: &dyn Fn(&str) -> bool) {
        let (pad, w, y) = (self.pt(12.0), self.w, self.y);
        let row = self.pt(28.0);
        self.line_above();
        let shown = open(k) && !d.lines.is_empty();
        if !d.lines.is_empty() {
            let (name, mark) = if shown {
                ("chevron.down", "⌄")
            } else {
                ("chevron.right", "›")
            };
            self.out.symbols.push(Symbol {
                name,
                mark,
                x: pad + self.pt(2.0),
                y: y + (row - self.pt(9.0)) / 2.0,
                size: self.pt(9.0),
                color: self.s.c.dim,
                hover: false,
            });
            self.out.spots.push(Spot {
                at: Area::new(1.0, y + 1.0, w - 2.0, row - 1.0),
                act: Act::Toggle(k.to_string()),
                glow: true,
                words: "",
            });
        }
        let mut right = self.counts(w - pad, y, row, d.added, d.removed);
        if !d.note.is_empty() {
            let look = self.s.look(11.5, self.s.c.dim);
            right -= text::width(&d.note, &look);
            self.label(right, y, row, w, &d.note, look, false);
            right -= self.pt(6.0);
        }
        let look = self.s.look(12.0, self.s.soft());
        let px = pad + self.pt(21.0);
        let pw = self.label(px, y, row, right - px - pad, &d.path, look, true);
        if self.local {
            self.out.spots.push(Spot {
                at: Area::new(px, y, pw, row),
                act: Act::File(d.path.as_str().into()),
                glow: false,
                words: "",
            });
        }
        self.y += row;
        if shown {
            let all = open(&format!("{k}/all"));
            self.hunks(d, k, all, 1.0, w - 2.0);
            self.y += self.pt(6.0);
        }
    }
}

/// Where a hunk starts: (old line, new line).
fn hunk_start(l: &str) -> Option<(usize, usize)> {
    let rest = l.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let no = |s: &str| s.split([',', ' ']).next()?.parse::<usize>().ok();
    Some((no(old)?, no(rest)?))
}

/// The highlighter for a code block's language name.
fn language(lang: &str) -> &'static syntax::Lang {
    let l = lang.to_lowercase();
    let ext = match l.as_str() {
        "rust" => "rs",
        "python" | "py3" => "py",
        "typescript" => "ts",
        "javascript" | "node" => "js",
        "shell" | "bash" | "zsh" | "console" | "shellsession" => "sh",
        "c++" => "cpp",
        "markdown" => "md",
        "yml" => "yaml",
        "golang" => "go",
        "csharp" | "c#" => "cs",
        "ruby" => "rb",
        "kotlin" => "kt",
        other => other,
    };
    syntax::for_path(&format!("x.{ext}"))
}

/// What copying the lines `from..=to` gives, with chars cut at the ends.
pub fn copied(lines: &[(&Line, usize, usize)]) -> String {
    let mut out = String::new();
    for (i, (l, a, b)) in lines.iter().enumerate() {
        if i > 0 {
            if l.cell {
                out.push('\t');
            } else {
                match lines[i - 1].0.row.join {
                    Join::Break if l.gap => out.push_str("\n\n"),
                    Join::Break => out.push('\n'),
                    Join::Space => out.push(' '),
                    Join::Word => {}
                }
            }
        }
        out.extend(l.row.text().chars().skip(*a).take(b.saturating_sub(*a)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(w: f32, f: impl FnOnce(&mut Builder)) -> Block {
        let theme = Theme::ringmaster();
        let s = Style {
            c: Colors::of(&theme),
            theme: &theme,
            u: 2.0,
        };
        let mut b = Builder::new(s, w, "/nowhere", true);
        f(&mut b);
        b.finish()
    }

    fn all(b: &Block) -> String {
        let lines: Vec<(&Line, usize, usize)> = b
            .lines
            .iter()
            .filter(|l| l.real)
            .map(|l| (l, 0, usize::MAX))
            .collect();
        copied(&lines)
    }

    #[test]
    fn copied_text_is_the_message_without_its_marks() {
        let t = "One **bold** line that is long enough to wrap around here.\n\n- a\n- b\n\n```rs\nfn a() {\n    1\n}\n```\n| x | y |\n|---|---|\n| 1 | 2 |";
        let b = build(500.0, |b| b.markdown(t, 0.0, 500.0, 0xffffff));
        assert!(b.lines.iter().filter(|l| l.real).count() > 9, "it wrapped");
        assert_eq!(
            all(&b),
            "One bold line that is long enough to wrap around here.\n\na\n\nb\n\nfn a() {\n    1\n}\n\nx\ty\n1\t2"
        );
    }

    #[test]
    fn everything_stays_inside_the_width() {
        let t = "# A long heading that goes on and on and on\n> quoted `some/very/long/path/to/a/file.rs`\n\n| a very wide column with words | another wide column |\n|--|--|\n| x | yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy |";
        let b = build(420.0, |b| b.markdown(t, 0.0, 420.0, 0xffffff));
        for l in &b.lines {
            assert!(l.x + l.row.w <= 421.0, "{:?} at {}", l.row.text(), l.x);
            assert!(l.y + l.h <= b.h + 0.5);
        }
    }

    fn card(diffs: &[Diff]) -> Card<'_> {
        Card {
            title: format!("{} files changed", diffs.len()),
            diffs,
            more: 0,
            undone: false,
            undo: None,
            turn: Some("a..b".into()),
            left: &[],
        }
    }

    #[test]
    fn changed_files_can_be_undone() {
        let d = |n: usize| Diff {
            path: format!("a/rather/long/path/to/the/file{n}.rs"),
            lines: vec!["@@ -1,1 +1,1 @@".into(), "+x".into()],
            added: 12,
            removed: 3,
            note: "executable now".into(),
        };
        let diffs: Vec<Diff> = (0..40).map(d).collect();
        let left = [("b.rs".to_string(), "it was changed again since".to_string())];
        for (w, undone) in [
            (300.0, false),
            (420.0, true),
            (840.0, false),
            (1800.0, true),
        ] {
            let full = Card {
                undo: Some("e1"),
                undone,
                more: 60,
                left: &left,
                ..card(&diffs)
            };
            let draw = |all: bool| {
                build(w, |b| {
                    b.local = true;
                    b.files("f", &full, &|k| all && k == "f/more");
                })
            };
            let b = draw(false);
            let act = Act::Undo("e1".into(), !undone);
            let button = b.spots.iter().find(|s| s.act == act).unwrap();
            for l in &b.lines {
                assert!(l.x + l.row.w <= w + 1.0, "{w}: {:?}", l.row.text());
                let head = l.y < button.at.y + button.at.h;
                let words = l.row.text();
                let title = words.contains("files") || words == "undone";
                if head && title {
                    let end = l.x + l.row.w;
                    assert!(end <= button.at.x, "{w}: {words} over the button");
                }
            }
            let rows = |b: &Block| {
                let row = |s: &&Spot| matches!(s.act, Act::File(_));
                b.spots.iter().filter(row).count()
            };
            let said = |b: &Block, t: &str| b.lines.iter().any(|l| l.row.text().contains(t));
            assert_eq!(rows(&b), FILE_ROWS);
            assert!(said(&b, "Show 32 more") && !said(&b, "60 more files"));
            // Wherever this font breaks the line.
            let all: Vec<String> = b.lines.iter().map(|l| l.row.text()).collect();
            let all = all.join(" ");
            let words: Vec<&str> = all.split_whitespace().collect();
            assert!(words.join(" ").contains("b.rs stays as it is"), "{all}");
            let b = draw(true);
            assert_eq!(rows(&b), 40);
            assert!(said(&b, "Show fewer") && said(&b, "60 more files"));
        }
    }

    #[test]
    fn changed_files_can_be_reviewed() {
        let d = |path: &str| Diff {
            path: path.into(),
            added: 12,
            removed: 3,
            ..Diff::default()
        };
        let diffs = [d("src/a/rather/long/path/to/the/file.rs"), d("b.rs")];
        for w in [340.0, 520.0, 840.0, 1800.0] {
            let b = build(w, |b| {
                b.local = true;
                b.files("f", &card(&diffs), &|_| false);
            });
            for l in &b.lines {
                assert!(l.x + l.row.w <= w + 1.0, "{w}: {:?}", l.row.text());
            }
            let button = b.spots.iter().find(|s| matches!(s.act, Act::Review(..)));
            // Too narrow for it: the names say more.
            assert_eq!(button.is_some(), w > 400.0, "{w}");
            let Some(s) = button else { continue };
            let first = diffs[0].path.as_str().into();
            assert_eq!(s.act, Act::Review(first, Some("a..b".into())));
            let head: Vec<_> = b.lines.iter().filter(|l| l.y < s.at.y + s.at.h).collect();
            let at = |t: &str| head.iter().find(|l| l.row.text() == t).map(|l| l.x);
            assert!(
                at("+24") < at("\u{2212}6") && at("\u{2212}6") < at("Review"),
                "{w}"
            );
        }
        // Not on another computer.
        let far = build(900.0, |b| {
            b.local = false;
            b.files("f", &card(&diffs), &|_| false);
        });
        assert!(far.spots.iter().all(|s| !matches!(s.act, Act::Review(..))));
    }

    #[test]
    fn long_outputs_are_cut_until_opened() {
        let t = Tool {
            name: "Bash".into(),
            kind: ToolKind::Run,
            target: "seq 100".into(),
            status: Status::Done,
            output: (1..=100).map(|n| format!("{n}\n")).collect(),
            ..Tool::default()
        };
        let closed = build(900.0, |b| b.tool("t", &t, 0.0, false, false));
        let open = build(900.0, |b| b.tool("t", &t, 0.0, true, false));
        let full = build(900.0, |b| b.tool("t", &t, 0.0, true, true));
        assert!(closed.h < open.h && open.h < full.h);
        assert!(!all(&open).contains("\n50"));
        assert!(all(&full).ends_with("99\n100"));
        let toggles = |b: &Block| {
            b.spots
                .iter()
                .filter(|s| s.act == Act::Toggle("t/all".into()))
                .count()
        };
        assert_eq!((toggles(&closed), toggles(&open)), (0, 1));
    }

    #[test]
    fn numbers_read_well() {
        assert_eq!(duration(400), "0.4s");
        assert_eq!(duration(65_000), "1m 05s");
        assert_eq!(count(41_379), "41.4k");
        assert_eq!(count(1_000_000), "1M");
        assert_eq!(hunk_start("@@ -4,2 +7,3 @@ fn"), Some((4, 7)));
        assert_eq!(hunk_start("+@@ -1"), None);
    }
}
