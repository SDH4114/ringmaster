//! Text for the chat: runs of styled words wrapped to a width and drawn
//! character by character from a small glyph cache. (The interface's own
//! labels draw whole strings: a page of prose would fill the GPU's glyph
//! atlas with words that show once.)

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use crate::engine::emoji::{Emoji, is_emoji};
use crate::engine::grapheme;
use crate::engine::layout::Rect;
use crate::engine::scene::{Frame, Pic};
use crate::uifont::{self, Line as Glyph, Weight};

/// How a run of text looks.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub px: f64,
    pub weight: Weight,
    pub color: u32,
    /// Behind the text (inline code).
    pub back: Option<u32>,
    pub strike: bool,
    pub underline: bool,
    /// Opens this when clicked.
    pub link: Option<Rc<str>>,
}

impl Look {
    pub fn new(px: f64, color: u32) -> Look {
        Look {
            px,
            weight: Weight::Regular,
            color,
            back: None,
            strike: false,
            underline: false,
            link: None,
        }
    }

    pub fn bold(mut self) -> Look {
        self.weight = Weight::Bold;
        self
    }
}

/// Text in one look, before wrapping.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    pub look: Look,
}

impl Run {
    pub fn new(text: impl Into<String>, look: Look) -> Run {
        Run {
            text: text.into(),
            look,
        }
    }
}

/// A piece of a wrapped line.
#[derive(Clone, Debug, PartialEq)]
pub struct Seg {
    pub x: f32,
    pub w: f32,
    pub text: String,
    pub look: Look,
}

/// How a line joins the next one when copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Join {
    /// A line break of the text.
    Break,
    /// Wrapped at a space.
    Space,
    /// Wrapped inside a word.
    Word,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub segs: Vec<Seg>,
    pub w: f32,
    pub join: Join,
}

impl Row {
    pub fn text(&self) -> String {
        self.segs.iter().map(|s| s.text.as_str()).collect()
    }
}

type GlyphKey = (char, u32, Weight);

#[derive(Default)]
struct Cache {
    epoch: u64,
    advance: HashMap<GlyphKey, f32>,
    glyphs: HashMap<GlyphKey, Option<Rc<Glyph>>>,
    /// Whole pieces that need shaping (Arabic, Devanagari, marks).
    shaped: HashMap<(String, u32, Weight), Option<Rc<Glyph>>>,
    emoji: HashMap<(String, u32), Option<Arc<Pic>>>,
    font: Option<Emoji>,
    /// Ascent (baseline from the top) and height of a line, per size.
    lines: HashMap<(u32, Weight), (f32, f32)>,
}

const MAX_GLYPHS: usize = 6000;

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

fn size_key(px: f64) -> u32 {
    (px * 4.0).round() as u32
}

/// Runs `f` with a cache of the current font.
fn cached<T>(f: impl FnOnce(&mut Cache) -> T) -> T {
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let epoch = uifont::epoch();
        if c.epoch != epoch || c.glyphs.len() > MAX_GLYPHS || c.shaped.len() > MAX_GLYPHS {
            let font = c.font.take();
            *c = Cache {
                epoch,
                font,
                ..Cache::default()
            };
        }
        f(&mut c)
    })
}

/// Characters whose shape or place depends on their neighbors.
fn needs_shaping(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0590..=0x08FF | 0x0900..=0x0DFF | 0x0E00..=0x0FFF
        | 0x1000..=0x109F | 0x1780..=0x17FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF)
}

/// Whether a cluster is drawn as a color picture.
fn pictured(cluster: &str) -> bool {
    let Some(first) = cluster.chars().next() else {
        return false;
    };
    cluster.contains('\u{FE0F}')
        || matches!(first as u32, 0x1F000..=0x1FAFF)
        || (is_emoji(first)
            && matches!(
                first,
                '✅' | '❌' | '❗' | '❓' | '⭐' | '⚡' | '⛔' | '✨' | '⏳' | '⌛' | '➕' | '➖'
            ))
}

/// `text` as clusters: characters with their marks, emoji sequences.
fn clusters(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let first = rest.chars().next()?;
        let mut end = first.len_utf8();
        // Plain text has no clusters to look for.
        while let Some(c) = rest[end..].chars().next()
            && !c.is_ascii()
            && grapheme::joins(&rest[..end], c)
        {
            end += c.len_utf8();
        }
        let (a, b) = rest.split_at(end);
        rest = b;
        Some(a)
    })
}

fn advance_in(c: &mut Cache, ch: char, look: &Look) -> f32 {
    let key = (ch, size_key(look.px), look.weight);
    if let Some(a) = c.advance.get(&key) {
        return *a;
    }
    // Widths come rounded up to a pixel: sixteen of them round less.
    let many: String = std::iter::repeat_n(ch, 16).collect();
    let a = uifont::width(&many, look.px, look.weight) as f32 / 16.0;
    c.advance.insert(key, a);
    a
}

fn cluster_width(c: &mut Cache, cluster: &str, look: &Look) -> f32 {
    if pictured(cluster) {
        return (look.px * 1.3) as f32;
    }
    let mut chars = cluster.chars();
    match (chars.next(), chars.next()) {
        (Some('\t'), None) => 4.0 * advance_in(c, ' ', look),
        (Some(ch), None) if !needs_shaping(ch) => advance_in(c, ch, look),
        (Some(_), _) => shape(c, cluster, look).map_or(0.0, |g| g.width as f32),
        _ => 0.0,
    }
}

fn shape(c: &mut Cache, s: &str, look: &Look) -> Option<Rc<Glyph>> {
    let key = (s.to_string(), size_key(look.px), look.weight);
    if let Some(g) = c.shaped.get(&key) {
        return g.clone();
    }
    let g = uifont::line(s, look.px, look.weight);
    c.shaped.insert(key, g.clone());
    g
}

/// Width of `text` in pixels.
pub fn width(text: &str, look: &Look) -> f32 {
    cached(|c| width_in(c, text, look))
}

fn width_in(c: &mut Cache, text: &str, look: &Look) -> f32 {
    if text.chars().any(needs_shaping) {
        return shape(c, text, look).map_or(0.0, |g| g.width as f32);
    }
    clusters(text).map(|k| cluster_width(c, k, look)).sum()
}

/// The font's own line at a size: (baseline from the top, height).
pub fn font_line(look: &Look) -> (f32, f32) {
    cached(|c| {
        *c.lines
            .entry((size_key(look.px), look.weight))
            .or_insert_with(|| {
                uifont::line("Ag", look.px, look.weight)
                    .map_or((look.px as f32, look.px as f32 * 1.2), |l| {
                        (l.baseline as f32, l.mask.h as f32)
                    })
            })
    })
}

/// Wraps runs to `max` pixels. Line breaks in the text stay.
pub fn wrap(runs: &[Run], max: f32) -> Vec<Row> {
    cached(|c| Wrapper::new(c, max).all(runs))
}

struct Wrapper<'a> {
    c: &'a mut Cache,
    max: f32,
    rows: Vec<Row>,
    segs: Vec<Seg>,
    x: f32,
    /// Spaces after the last word: drawn only if another word follows on
    /// the line.
    space: Option<(String, Look, f32)>,
}

impl<'a> Wrapper<'a> {
    fn new(c: &'a mut Cache, max: f32) -> Wrapper<'a> {
        Wrapper {
            c,
            max: max.max(1.0),
            rows: Vec::new(),
            segs: Vec::new(),
            x: 0.0,
            space: None,
        }
    }

    fn all(mut self, runs: &[Run]) -> Vec<Row> {
        // A word may go over several runs ("**bo**ld"): it is measured
        // and moved to the next line as one.
        let mut word: Vec<(String, Look)> = Vec::new();
        for run in runs {
            let mut rest = run.text.as_str();
            while !rest.is_empty() {
                let first = rest.chars().next().unwrap_or(' ');
                if first == '\n' {
                    self.word(&mut word);
                    self.spaces();
                    self.end(Join::Break);
                    rest = &rest[1..];
                    continue;
                }
                let blank = first == ' ' || first == '\t';
                let end = rest
                    .find(|ch: char| ch == '\n' || (ch == ' ' || ch == '\t') != blank)
                    .unwrap_or(rest.len());
                let (piece, after) = rest.split_at(end);
                rest = after;
                if blank {
                    self.word(&mut word);
                    let w = width_in(self.c, piece, &run.look);
                    match &mut self.space {
                        Some((s, _, sw)) => {
                            s.push_str(piece);
                            *sw += w;
                        }
                        None => self.space = Some((piece.to_string(), run.look.clone(), w)),
                    }
                } else {
                    word.push((piece.to_string(), run.look.clone()));
                }
            }
        }
        self.word(&mut word);
        self.spaces();
        self.end(Join::Break);
        self.rows
    }

    /// Spaces at the end of a line of the text keep their place: a caret
    /// may be after them.
    fn spaces(&mut self) {
        if let Some((s, look, w)) = self.space.take() {
            self.put(s, look, w);
        }
    }

    fn put(&mut self, text: String, look: Look, w: f32) {
        if let Some(last) = self.segs.last_mut()
            && last.look == look
        {
            last.text.push_str(&text);
            last.w += w;
        } else {
            // Room around a piece with its own background.
            let near = self.segs.last().is_some_and(|l| l.look.back.is_some());
            if near || look.back.is_some() {
                self.x += margin(&look);
            }
            self.segs.push(Seg {
                x: self.x,
                w,
                text,
                look,
            });
        }
        self.x += w;
    }

    fn end(&mut self, join: Join) {
        self.rows.push(Row {
            segs: std::mem::take(&mut self.segs),
            w: self.x,
            join,
        });
        self.x = 0.0;
    }

    fn word(&mut self, word: &mut Vec<(String, Look)>) {
        if word.is_empty() {
            return;
        }
        let pieces = std::mem::take(word);
        let widths: Vec<f32> = pieces.iter().map(|(t, l)| width_in(self.c, t, l)).collect();
        let coded = pieces.iter().filter(|(_, l)| l.back.is_some()).count();
        let extra = coded as f32 * 2.0 * margin(&pieces[0].1);
        let w: f32 = widths.iter().sum::<f32>() + extra;
        let gap = self.space.as_ref().map_or(0.0, |s| s.2);
        if self.x + gap + w > self.max && self.x > 0.0 {
            // On the next line; the space ends this one.
            let join = if self.space.take().is_some() {
                Join::Space
            } else {
                Join::Word
            };
            self.end(join);
        }
        self.spaces();
        for ((text, look), w) in pieces.into_iter().zip(widths) {
            if self.x + w <= self.max {
                self.put(text, look, w);
                continue;
            }
            // Longer than a line: broken where it ends, best after / - _
            // and the like.
            let mut part = String::new();
            let mut part_w = 0.0;
            for k in clusters(&text) {
                let kw = cluster_width(self.c, k, &look);
                if self.x + part_w + kw > self.max && !(part.is_empty() && self.x == 0.0) {
                    let cut = part
                        .rfind(['/', '-', '_', '.', ',', '&', '?', '='])
                        .map(|i| i + 1)
                        .filter(|i| *i * 3 > part.len() * 2)
                        .unwrap_or(part.len());
                    let tail = part.split_off(cut);
                    let tail_w = width_in(self.c, &tail, &look);
                    if !part.is_empty() {
                        self.put(std::mem::take(&mut part), look.clone(), part_w - tail_w);
                    }
                    self.end(Join::Word);
                    part = tail;
                    part_w = tail_w;
                }
                part.push_str(k);
                part_w += kw;
            }
            if !part.is_empty() {
                self.put(part, look, part_w);
            }
        }
    }
}

/// `text` cut with "…" to `max` pixels; `tail` keeps its end instead (a
/// path's file name).
pub fn fit(text: &str, look: &Look, max: f32, tail: bool) -> String {
    cached(|c| {
        if width_in(c, text, look) <= max {
            return text.to_string();
        }
        let dots = advance_in(c, '…', look);
        let parts: Vec<&str> = clusters(text).collect();
        let mut w = dots;
        let mut n = 0;
        let order: Box<dyn Iterator<Item = &&str>> = if tail {
            Box::new(parts.iter().rev())
        } else {
            Box::new(parts.iter())
        };
        for k in order {
            w += cluster_width(c, k, look);
            if w > max {
                break;
            }
            n += 1;
        }
        if n == 0 {
            return String::new();
        }
        if tail {
            format!("…{}", parts[parts.len() - n..].concat())
        } else {
            format!("{}…", parts[..n].concat().trim_end())
        }
    })
}

/// X of the character `at` (a char index into the row's text).
pub fn x_of(row: &Row, at: usize) -> f32 {
    cached(|c| {
        let mut left = at;
        for s in &row.segs {
            let n = s.text.chars().count();
            if left >= n {
                left -= n;
                continue;
            }
            let i = s
                .text
                .char_indices()
                .nth(left)
                .map_or(s.text.len(), |(i, _)| i);
            return s.x + width_in(c, &s.text[..i], &s.look);
        }
        row.w
    })
}

/// The caret position (a char index into the row's text) nearest to `x`.
pub fn at_x(row: &Row, x: f32) -> usize {
    cached(|c| {
        let mut chars = 0;
        for s in &row.segs {
            if x >= s.x + s.w {
                chars += s.text.chars().count();
                continue;
            }
            let mut cx = s.x;
            for k in clusters(&s.text) {
                let w = cluster_width(c, k, &s.look);
                if x < cx + w / 2.0 {
                    return chars;
                }
                cx += w;
                chars += k.chars().count();
            }
        }
        chars
    })
}

/// Draws a row with its top-left at (`x`, `y`) in a line `h` pixels high.
pub fn draw(frame: &mut Frame, clip: Rect, row: &Row, x: f32, y: f32, h: f32) {
    for s in &row.segs {
        draw_seg(frame, clip, s, x + s.x, y, h);
    }
}

fn draw_seg(frame: &mut Frame, clip: Rect, s: &Seg, x: f32, y: f32, h: f32) {
    let (base, fh) = font_line(&s.look);
    // The font's line box centered in the row.
    let baseline = y + (h - fh) / 2.0 + base;
    let bar = |frame: &mut Frame, at: f32| {
        let t = (s.look.px / 14.0).round().max(1.0) as usize;
        frame.fill(
            clip,
            x.max(0.0) as usize,
            at.max(0.0) as usize,
            s.w.ceil() as usize,
            t,
            s.look.color,
        );
    };
    if s.look.underline {
        bar(frame, baseline + s.look.px as f32 * 0.14);
    }
    let put = |frame: &mut Frame, g: &Glyph, x: f32| {
        frame.mask(
            clip,
            &g.mask,
            x.round() as isize - 1,
            (baseline - g.baseline as f32).round() as isize,
            s.look.color,
        );
    };
    if s.text.chars().any(needs_shaping) {
        if let Some(g) = cached(|c| shape(c, &s.text, &s.look)) {
            put(frame, &g, x);
        }
    } else {
        let mut cx = x;
        for k in clusters(&s.text) {
            let w = cached(|c| cluster_width(c, k, &s.look));
            if k != " " && k != "\t" {
                if pictured(k)
                    && let Some(pic) = cached(|c| picture(c, k, &s.look))
                {
                    let top = y + (h - pic.h as f32) / 2.0;
                    let left = cx + (w - pic.w as f32) / 2.0;
                    frame.pic(
                        clip,
                        &pic,
                        (0, 0, pic.w, pic.h),
                        left.round() as isize,
                        top.round() as isize,
                    );
                } else if let Some(g) = cached(|c| glyph(c, k, &s.look)) {
                    put(frame, &g, cx);
                }
            }
            cx += w;
        }
    }
    if s.look.strike {
        bar(frame, baseline - s.look.px as f32 * 0.28);
    }
}

/// Room beside inline code, so its background doesn't touch the words.
fn margin(look: &Look) -> f32 {
    (look.px * 0.27) as f32
}

fn glyph(c: &mut Cache, k: &str, look: &Look) -> Option<Rc<Glyph>> {
    let mut chars = k.chars();
    let (Some(ch), None) = (chars.next(), chars.next()) else {
        return shape(c, k, look);
    };
    let key = (ch, size_key(look.px), look.weight);
    if let Some(g) = c.glyphs.get(&key) {
        return g.clone();
    }
    let g = uifont::line(k, look.px, look.weight);
    c.glyphs.insert(key, g.clone());
    g
}

fn picture(c: &mut Cache, k: &str, look: &Look) -> Option<Arc<Pic>> {
    let key = (k.to_string(), size_key(look.px));
    if let Some(p) = c.emoji.get(&key) {
        return p.clone();
    }
    let size = (look.px * 1.2).round() as usize;
    let made = c
        .font
        .get_or_insert_with(Emoji::new)
        .rasterize_text(k, size, size)
        .map(|b| Pic::new(b.w, b.h, b.pixels));
    c.emoji.insert(key, made.clone());
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(t: &str) -> Run {
        Run::new(t, Look::new(26.0, 0xffffff))
    }

    fn texts(rows: &[Row]) -> Vec<String> {
        rows.iter().map(Row::text).collect()
    }

    #[test]
    fn wraps_at_spaces_and_keeps_line_breaks() {
        let look = Look::new(26.0, 0);
        let max = width("hello brave", &look) + 1.0;
        let rows = wrap(&[run("hello brave new\nworld")], max);
        assert_eq!(texts(&rows), ["hello brave", "new", "world"]);
        assert_eq!(rows[0].join, Join::Space);
        assert_eq!(rows[1].join, Join::Break);
        assert!(rows.iter().all(|r| r.w <= max));
        // An empty line stays a line.
        assert_eq!(texts(&wrap(&[run("a\n\nb")], max)), ["a", "", "b"]);
    }

    #[test]
    fn long_words_break_inside() {
        let look = Look::new(26.0, 0);
        let max = width("0123456789", &look) + 1.0;
        let rows = wrap(&[run("xx src/engine/keyboard/input.rs")], max);
        assert!(rows.iter().all(|r| r.w <= max), "{:?}", texts(&rows));
        let all: String = texts(&rows).concat();
        assert_eq!(all, "xxsrc/engine/keyboard/input.rs", "nothing lost");
        assert!(rows.iter().any(|r| r.join == Join::Word));
    }

    #[test]
    fn a_word_in_two_looks_moves_as_one() {
        let look = Look::new(26.0, 0);
        let max = width("aaaa bbbb", &look);
        let bold = Run::new("bbb", look.clone().bold());
        let rows = wrap(&[run("aaaa "), bold, run("bbbb")], max);
        assert_eq!(texts(&rows), ["aaaa", "bbbbbbb"]);
    }

    #[test]
    fn carets_find_their_character() {
        let rows = wrap(&[run("привет мир")], 10_000.0);
        let r = &rows[0];
        for i in 0..=10 {
            assert_eq!(at_x(r, x_of(r, i)), i, "at {i}");
        }
        assert_eq!(at_x(r, -5.0), 0);
        assert_eq!(at_x(r, 9_999.0), 10);
    }

    #[test]
    fn cuts_with_dots_at_either_end() {
        let look = Look::new(26.0, 0);
        let max = width("0123456789", &look);
        let a = fit("src/engine/keyboard.rs", &look, max, false);
        assert!(a.ends_with('…') && a.starts_with("src"), "{a}");
        let b = fit("src/engine/keyboard.rs", &look, max, true);
        assert!(b.starts_with('…') && b.ends_with(".rs"), "{b}");
        assert_eq!(fit("short", &look, max, true), "short");
    }

    #[test]
    fn emoji_are_one_cluster() {
        let k: Vec<&str> = clusters("a👩\u{200D}💻e\u{301}b").collect();
        assert_eq!(k, ["a", "👩\u{200D}💻", "e\u{301}", "b"]);
        assert!(pictured("👩\u{200D}💻") && !pictured("a") && !pictured("→"));
    }
}
