//! Ringmaster's own screens (`ring review`, `ring schedules`, `ring edit`...)
//! drawn like the rest of the interface: roomy rows, rounded buttons, cards
//! and highlights, in the chats' text size. The programs stay as they are:
//! they print rows of cells and set private mode 7505 (`Term.app_screen`),
//! and this turns the cells' colors into shapes. `interface = "terminal"`
//! draws the cells as any terminal does.

use crate::chat::text::{self, Look, Run};
use crate::chrome::Painter;
use crate::config::Theme;
use crate::engine::grapheme;
use crate::engine::grid::{Color, Point, Term, flags};
use crate::engine::layout::Rect;
use crate::engine::render;
use crate::uifont::{self, Weight};

/// How a pane's cells lie in its area, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub cw: usize,
    pub ch: usize,
    pub pad: usize,
}

impl Metrics {
    pub fn grid(&self, w: usize, h: usize) -> (usize, usize) {
        let n = |all: usize, cell: usize| (all.saturating_sub(2 * self.pad) / cell).max(1);
        (n(w, self.cw), n(h, self.ch))
    }

    /// A place in the area -> (column, row), clamped.
    pub fn cell_at(&self, x: f64, y: f64, cols: usize, rows: usize) -> (usize, usize) {
        let n = |v: f64, cell: usize| ((v - self.pad as f64) / cell as f64).max(0.0) as usize;
        (
            n(x, self.cw).min(cols.saturating_sub(1)),
            n(y, self.ch).min(rows.saturating_sub(1)),
        )
    }
}

/// The cell of a screen whose text is about `px` high, and the size at
/// which a character of the interface's font fills it exactly.
pub fn metrics(px: f64, scale: f64) -> (Metrics, f64) {
    type Known = (u64, u64, u64, (Metrics, f64));
    thread_local! {
        static LAST: std::cell::Cell<Option<Known>> = const { std::cell::Cell::new(None) };
    }
    let key = (px.to_bits(), scale.to_bits(), uifont::epoch());
    if let Some((a, b, c, known)) = LAST.get()
        && (a, b, c) == key
    {
        return known;
    }
    let found = measure(px, scale);
    LAST.set(Some((key.0, key.1, key.2, found)));
    found
}

fn measure(px: f64, scale: f64) -> (Metrics, f64) {
    const N: usize = 40;
    let wide = uifont::width(&"0".repeat(N), px, Weight::Regular) as f64 / N as f64;
    let cw = wide.round().max(1.0);
    let px = if wide > 0.0 { px * cw / wide } else { px };
    let m = Metrics {
        cw: cw as usize,
        ch: (px * 1.7).round().max(1.0) as usize,
        pad: (10.0 * scale).round() as usize,
    };
    (m, px)
}

/// Columns of a row with one background, and what lies on it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Patch {
    from: usize,
    to: usize,
    color: u32,
    /// Patches it lies on.
    depth: usize,
}

/// A row's backgrounds as patches lying on each other: a color that comes
/// back after another one goes on below it.
fn patches(bgs: &[u32], base: u32) -> Vec<Patch> {
    fn walk(bgs: &[u32], at: usize, base: u32, depth: usize, out: &mut Vec<Patch>) {
        let mut x = 0;
        while x < bgs.len() {
            let color = bgs[x];
            if color == base {
                x += 1;
                continue;
            }
            // Not past a place where the ground shows.
            let end = bgs[x..]
                .iter()
                .position(|c| *c == base)
                .map_or(bgs.len(), |n| x + n);
            let last = bgs[x..end].iter().rposition(|c| *c == color).unwrap_or(0);
            let to = x + last + 1;
            out.push(Patch {
                from: at + x,
                to: at + to,
                color,
                depth,
            });
            walk(&bgs[x..to], at + x, color, depth + 1, out);
            x = to;
        }
    }
    let mut out = Vec::new();
    // A filled row whose first or last button reaches the edge: the color
    // that comes back between the buttons goes on below them.
    if bgs.len() >= CARD && !bgs.contains(&base) {
        let count = |c: u32| {
            let runs = bgs.chunk_by(|a, b| a == b).filter(|r| r[0] == c);
            let runs = runs.count();
            // As often as the buttons: a bar begins with a bit of itself.
            let first = runs > 1 && c == bgs[0];
            (runs, first, bgs.iter().filter(|b| **b == c).count())
        };
        let color = bgs
            .iter()
            .copied()
            .max_by_key(|c| count(*c))
            .unwrap_or(base);
        out.push(Patch {
            from: 0,
            to: bgs.len(),
            color,
            depth: 0,
        });
        walk(bgs, 0, color, 1, &mut out);
        return out;
    }
    walk(bgs, 0, base, 0, &mut out);
    out
}

/// Patches over one or more rows.
#[derive(Clone, Debug, PartialEq)]
struct Shape {
    patch: Patch,
    top: usize,
    /// The first row below it.
    end: usize,
}

/// Narrower ones are buttons: two of them below each other stay two.
const CARD: usize = 24;

fn shapes(rows: &[Vec<Patch>], cols: usize) -> Vec<Shape> {
    let mut out: Vec<Shape> = Vec::new();
    for (y, row) in rows.iter().enumerate() {
        for p in row {
            let wide = p.to - p.from >= CARD.min(cols);
            let above = out
                .iter_mut()
                .rev()
                .find(|s| wide && s.end == y && s.patch == *p);
            match above {
                Some(s) => s.end = y + 1,
                None => out.push(Shape {
                    patch: *p,
                    top: y,
                    end: y + 1,
                }),
            }
        }
    }
    out
}

/// A list or a field over the rows: the same columns in one color for some
/// rows, maybe with lit lines between.
#[derive(Clone, Debug, PartialEq)]
struct Card {
    from: usize,
    to: usize,
    top: usize,
    end: usize,
    color: u32,
}

/// Finds the cards, whatever lies below them.
fn cards(grid: &[Vec<u32>]) -> Vec<Card> {
    let mut out: Vec<Card> = Vec::new();
    for (y, row) in grid.iter().enumerate() {
        let mut from = 0;
        for run in row.chunk_by(|a, b| a == b) {
            let (at, to) = (from, from + run.len());
            from = to;
            // What touches an edge is a part of the screen, not over it.
            let over = at > 0 && to < row.len() && run.len() >= CARD;
            let known = |c: &Card| c.top <= y && y < c.end && at < c.to && c.from < to;
            if !over || out.iter().any(known) {
                continue;
            }
            let edges = |r: &Vec<u32>| r.len() > to && r[at - 1] != r[at] && r[to - 1] != r[to];
            let mut end = y + 1;
            for (n, r) in grid.iter().enumerate().skip(y + 1) {
                if r.len() > to && r[at..to].iter().all(|c| *c == run[0]) {
                    end = n + 1;
                } else if !edges(r) {
                    break;
                }
            }
            if end - y >= 3 {
                out.push(Card {
                    from: at,
                    to,
                    top: y,
                    end,
                    color: run[0],
                });
            }
        }
    }
    out
}

pub struct Opts<'a> {
    pub theme: &'a crate::config::Theme,
    pub focused: bool,
    pub cursor: bool,
    pub bold_is_bright: bool,
    /// Which match of the search a cell is in: Some(the current one).
    pub found: &'a dyn Fn(Point) -> Option<bool>,
}

struct Ch {
    text: String,
    wide: bool,
    fg: u32,
    flags: u8,
}

/// A switch the screen shows as "● On" or "○ Off": whether it is on, and
/// its cells.
fn switch_at(row: &[Ch], x: usize) -> Option<(bool, usize)> {
    [("● On", true), ("○ Off", false)]
        .into_iter()
        .find_map(|(words, on)| {
            let n = words.chars().count();
            let same = words.chars().enumerate().all(|(i, c)| {
                let there = row.get(x + i).map(|c| c.text.as_str());
                match c {
                    ' ' => there == Some(""),
                    c => there.is_some_and(|t| t.chars().eq([c])),
                }
            });
            let ends = row.get(x + n).is_none_or(|c| c.text.is_empty());
            (same && ends).then_some((on, n))
        })
}

/// Draws a screen's cells into `area`; `px` = the text size (`metrics`).
pub fn draw<H: Clone>(p: &mut Painter<H>, area: Rect, term: &Term, m: Metrics, px: f64, o: &Opts) {
    let theme: &Theme = o.theme;
    let was = p.clip.replace(area);
    p.fill(area, theme.background);
    let (cols, rows) = (term.cols(), term.rows());
    let (cw, ch, px1) = (m.cw, m.ch, p.px());
    let (x0, y0) = (area.x + m.pad, area.y + m.pad);
    let mut chars: Vec<Vec<Ch>> = Vec::with_capacity(rows);
    let mut grounds = Vec::with_capacity(rows);
    for y in 0..rows {
        let (row, line) = (term.view_row(y), term.view_to_line(y));
        let mut bgs = Vec::with_capacity(cols);
        let mut cs = Vec::with_capacity(cols);
        for x in 0..cols {
            let cell = row.cells.get(x).copied().unwrap_or_default();
            let (mut fg, mut bg) = render::resolve_colors(&cell, theme, o.bold_is_bright);
            if cell.flags & flags::WIDE_SPACER != 0 {
                // It belongs to the character before it.
                bg = bgs.last().copied().unwrap_or(bg);
            } else if let Some(current) = (o.found)(Point { line, col: x }) {
                fg = theme.background;
                bg = if current {
                    theme.cursor
                } else {
                    theme.palette[3]
                };
            }
            if term.is_selected(line, x) {
                (fg, bg) = (theme.selection_foreground, theme.selection_background);
            }
            // The theme's gray is for terminals; the interface has its own.
            if cell.fg == Color::Indexed(8) && fg == theme.indexed(8) {
                fg = p.c.dim;
            }
            let blank = cell.flags & (flags::HIDDEN | flags::WIDE_SPACER) != 0;
            let text = match grapheme::cluster(cell.c) {
                _ if blank || cell.c == ' ' => String::new(),
                Some(t) => t.to_string(),
                None => cell.c.to_string(),
            };
            let wide = row
                .cells
                .get(x + 1)
                .is_some_and(|c| c.flags & flags::WIDE_SPACER != 0);
            bgs.push(bg);
            cs.push(Ch {
                text,
                wide,
                fg,
                flags: cell.flags,
            });
        }
        grounds.push(bgs);
        chars.push(cs);
    }
    let radius = (ch as f64 * 0.24).round() as usize;
    // The rows go on below the cards; each card is a ground of its own.
    let over = cards(&grounds);
    let mut below = grounds.clone();
    for c in &over {
        for row in &mut below[c.top..c.end] {
            // Not the cell beside it: that may be a button.
            let color = row[0];
            row[c.from..c.to].fill(color);
        }
    }
    let at = |s: &Shape| Rect {
        x: x0 + s.patch.from * cw,
        y: y0 + s.top * ch,
        w: (s.patch.to - s.patch.from) * cw,
        h: (s.end - s.top) * ch,
    };
    let paint = |p: &mut Painter<H>, s: &Shape| {
        let Patch {
            from, to, color, ..
        } = s.patch;
        let whole = from == 0 && to == cols;
        let mut r = at(s);
        // A button has room around its words; colored text has none.
        let words = |x: usize| !chars[s.top][x].text.is_empty();
        let one = s.end - s.top == 1;
        let button = !whole && one && to - from >= 3 && !words(from) && !words(to - 1);
        if whole {
            // Reaches a bit past the text on both sides.
            let more = m.pad * 6 / 10;
            (r.x, r.w) = (r.x - more, r.w + 2 * more);
        } else if button {
            let gap = ch / 10;
            (r.y, r.h) = (r.y + gap, r.h - 2 * gap);
        }
        let small = to - from < 3 && !button;
        p.round(r, if small { radius / 2 } else { radius }, color);
    };
    let rows_of = |grid: &[Vec<u32>], base: u32| -> Vec<Vec<Patch>> {
        grid.iter().map(|r| patches(r, base)).collect()
    };
    for s in shapes(&rows_of(&below, theme.background), cols) {
        paint(p, &s);
    }
    for c in &over {
        let card = Shape {
            patch: Patch {
                from: c.from,
                to: c.to,
                color: c.color,
                depth: 0,
            },
            top: c.top,
            end: c.end,
        };
        let r = at(&card);
        p.shadow(r, radius * 2);
        let edge = render::mix(c.color, theme.foreground, 0.14);
        p.ring(r, radius * 2, px1, edge, c.color);
        let inside: Vec<Vec<u32>> = grounds[c.top..c.end]
            .iter()
            .map(|r| r[c.from..c.to].to_vec())
            .collect();
        for mut s in shapes(&rows_of(&inside, c.color), c.to - c.from) {
            (s.patch.from, s.patch.to) = (s.patch.from + c.from, s.patch.to + c.from);
            (s.top, s.end) = (s.top + c.top, s.end + c.top);
            paint(p, &s);
        }
    }
    let clip = p.whole();
    let plain = Look::new(px, 0);
    let even = (text::width("iiii", &plain) - text::width("MMMM", &plain)).abs() < 1.0;
    for (y, row) in chars.iter().enumerate() {
        let top = y0 + y * ch;
        let mut x = 0;
        while x < cols {
            let c = &row[x];
            if c.text.is_empty() {
                x += 1;
                continue;
            }
            let left = x0 + x * cw;
            let cell = Rect {
                x: left,
                y: top,
                w: cw,
                h: ch,
            };
            if c.text == "▌" {
                // The mark of the row that keys work on.
                let bar = Rect {
                    w: (cw / 3).max(2),
                    y: top + ch / 6,
                    h: ch - ch / 3,
                    ..cell
                };
                p.round(bar, bar.w / 2, c.fg);
                x += 1;
                continue;
            }
            if let Some((on, taken)) = switch_at(row, x) {
                let h = ch * 11 / 20;
                let track = Rect {
                    x: left,
                    y: top + (ch - h) / 2,
                    w: (h * 17 / 10).min(taken * cw),
                    h,
                };
                p.switch(track, on);
                x += taken;
                continue;
            }
            let chevron = match c.text.as_str() {
                "▸" => "chevron.right",
                "▾" => "chevron.down",
                _ => "",
            };
            if !chevron.is_empty() {
                let size = cw * 11 / 10;
                let at = (left, top + (ch - size) / 2);
                let weight = crate::symbols::Weight::Semibold;
                if p.symbol(chevron, at.0, at.1, size, c.fg, weight) {
                    x += 1;
                    continue;
                }
            }
            let one = c.text.chars().next().unwrap_or(' ');
            if render::draw_special(p.frame, clip, one, cell, px1, c.fg, theme.background) {
                x += 1;
                continue;
            }
            let mut look = Look::new(px, c.fg);
            if c.flags & flags::BOLD != 0 {
                look = look.bold();
            }
            look.underline = c.flags & flags::UNDERLINE != 0;
            look.strike = c.flags & flags::STRIKE != 0;
            // Characters that fill their cell exactly are drawn as one
            // piece, others on their own, so columns stay columns. In a font
            // whose letters differ in width a word is one piece.
            let fills = |c: &Ch| {
                let letter = c.text.chars().all(char::is_alphanumeric);
                let off = (text::width(&c.text, &look) - cw as f32).abs();
                !c.wide && (off < 0.3 || (!even && (letter || c.text.is_ascii())))
            };
            let mut words = c.text.clone();
            let mut end = x + 1;
            if fills(c) {
                while let Some(n) = row.get(end).filter(|n| {
                    !n.text.is_empty()
                        && (n.fg, n.flags) == (c.fg, c.flags)
                        && n.text != "▌"
                        && fills(n)
                        && !render::is_special(n.text.chars().next().unwrap_or(' '))
                }) {
                    words.push_str(&n.text);
                    end += 1;
                }
            }
            for line in text::wrap(&[Run::new(words, look)], f32::MAX) {
                text::draw(p.frame, clip, &line, left as f32, top as f32, ch as f32);
            }
            x = end;
        }
    }
    if o.cursor
        && let Some((x, y)) = term.cursor_on_screen()
    {
        let bar = Rect {
            x: x0 + x * cw,
            y: y0 + y * ch + ch / 7,
            w: (px1 * 2).max(2),
            h: ch - 2 * (ch / 7),
        };
        let color = match o.focused {
            true => theme.cursor,
            false => render::mix(theme.background, theme.cursor, 0.4),
        };
        p.round(bar, bar.w / 2, color);
    }
    p.clip = was;
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::engine::parser::Parser;
    use crate::engine::render::Renderer;
    use crate::engine::scene::Frame;

    /// What a screen's rows look like in a pane; `RING_SNAPSHOT_DIR` keeps
    /// the picture.
    pub fn picture(name: &str, rows: &[String], w: usize) -> Vec<u32> {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        r.app_zoom = Some(1.2);
        let mut term = Term::new(w, rows.len(), 0);
        let mut bytes = String::from("\x1b[?1049h\x1b[?7505h\x1b[?25l");
        for (i, row) in rows.iter().enumerate() {
            bytes.push_str(&format!("\x1b[{};1H{row}", i + 1));
        }
        Parser::new().advance(&mut term, bytes.as_bytes());
        let (m, px) = r.app_metrics(&term).expect("drawn as interface");
        let (pw, ph) = (w * m.cw + 2 * m.pad, rows.len() * m.ch + 2 * m.pad);
        assert_eq!(m.grid(pw, ph), (w, rows.len()));
        let mut buf = vec![0u32; pw * ph];
        let theme = Theme::ringmaster();
        let mut frame = Frame::pixels(&mut buf, pw, ph);
        let mut p: Painter<()> = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: crate::chrome::Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let area = Rect {
            x: 0,
            y: 0,
            w: pw,
            h: ph,
        };
        let look = Opts {
            theme: &theme,
            focused: true,
            cursor: true,
            bold_is_bright: false,
            found: &|_| None,
        };
        draw(&mut p, area, &term, m, px, &look);
        crate::chrome::tests::snapshot(name, &buf, pw, ph);
        buf
    }

    /// With `RING_SNAPSHOT_DIR`: a picture of the last thing each test of a
    /// screen drew, under the test's name.
    pub fn keep(rows: &[String], w: usize) {
        if std::env::var_os("RING_SNAPSHOT_DIR").is_none() || w < 60 {
            return;
        }
        let t = std::thread::current();
        let name = t.name().unwrap_or("screen").replace("::", "-");
        crate::uifont::set_font("JetBrains Mono");
        picture(&format!("app-{name}"), rows, w);
    }

    fn patch(from: usize, to: usize, color: u32, depth: usize) -> Patch {
        Patch {
            from,
            to,
            color,
            depth,
        }
    }

    #[test]
    fn a_button_lies_on_its_row() {
        // A lit row with two buttons, then one on the bare ground.
        let row = [1, 1, 2, 2, 1, 2, 2, 1, 0, 3, 3];
        let want = vec![
            patch(0, 8, 1, 0),
            patch(2, 4, 2, 1),
            patch(5, 7, 2, 1),
            patch(9, 11, 3, 0),
        ];
        assert_eq!(patches(&row, 0), want);
    }

    #[test]
    fn a_bar_goes_on_below_a_button_at_its_edge() {
        let mut row = [1; 40];
        row[30..].fill(2);
        assert_eq!(patches(&row, 0), [patch(0, 40, 1, 0), patch(30, 40, 2, 1)]);
        // Also when the buttons take most of it.
        let mut row = [2; 40];
        for gap in [0, 13, 26] {
            row[gap] = 1;
        }
        let got = patches(&row, 0);
        assert_eq!(got[0], patch(0, 40, 1, 0));
        assert_eq!(got.len(), 4);
    }

    #[test]
    fn a_list_is_one_card_over_anything() {
        let row = |ground: u32, card: u32| {
            let mut r = vec![ground; 80];
            r[10..60].fill(card);
            r
        };
        // Over bare ground, a filled row and a colored one, with a lit line.
        let grid = [
            vec![0; 80],
            row(0, 1),
            row(5, 1),
            row(6, 2),
            row(0, 1),
            vec![0; 80],
        ];
        let want = Card {
            from: 10,
            to: 60,
            top: 1,
            end: 5,
            color: 1,
        };
        assert_eq!(cards(&grid), [want]);
        // Half of a screen is no card.
        let mut half = vec![0; 80];
        half[40..].fill(3);
        assert_eq!(cards(&[half.clone(), half.clone(), half]), []);
    }

    #[test]
    fn buttons_below_each_other_stay_apart() {
        let rows = [vec![patch(3, 9, 1, 0)], vec![patch(3, 9, 1, 0)]];
        assert_eq!(shapes(&rows, 80).len(), 2);
    }

    #[test]
    fn a_click_finds_the_cell_it_is_drawn_in() {
        let (m, _) = metrics(30.0, 2.0);
        let at = |x: usize, y: usize| {
            let mid = |n: usize, cell: usize| (m.pad + n * cell + cell / 2) as f64;
            m.cell_at(mid(x, m.cw), mid(y, m.ch), 80, 24)
        };
        assert_eq!(at(0, 0), (0, 0));
        assert_eq!(at(41, 17), (41, 17));
        assert_eq!(m.cell_at(1e6, 1e6, 80, 24), (79, 23));
    }

    #[test]
    fn only_our_screens_and_only_when_asked() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let mut term = Term::new(80, 24, 0);
        Parser::new().advance(&mut term, b"\x1b[?1049h");
        r.app_zoom = Some(1.0);
        assert!(r.app_metrics(&term).is_none());
        Parser::new().advance(&mut term, b"\x1b[?7505h");
        assert!(r.app_metrics(&term).is_some());
        r.app_zoom = None;
        assert_eq!(r.cell_of(&term), (r.cell_w, r.cell_h, r.padding_px()));
    }
}
