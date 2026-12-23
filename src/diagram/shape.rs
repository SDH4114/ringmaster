//! What a drawn diagram is made of: boxes, bars, paths and rows of text at
//! fixed places, in pixels from its top-left corner. Slanted and curved
//! lines become small masks with smooth edges, which the GPU and the CPU
//! renderer draw alike; a mask is made when it is first seen.

use std::cell::OnceCell;
use std::sync::Arc;

use crate::chat::page::Area;
use crate::chat::text::{self, Look, Row, Run};
use crate::config::Theme;
use crate::engine::render::mix;
use crate::engine::scene::Mask;

pub type P = (f32, f32);

/// Masks are cut into squares of this size, so a long line doesn't take a
/// big, nearly empty part of the GPU's atlas.
const TILE: i32 = 64;

/// A part of a rasterized path.
pub enum Piece {
    /// Wholly covered.
    Full {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    },
    Mask {
        x: i32,
        y: i32,
        mask: Arc<Mask>,
    },
}

/// A filled outline, or lines drawn with a round pen.
pub struct Path {
    lines: Vec<Vec<P>>,
    /// Width of the pen; None = the closed outlines are filled.
    pen: Option<f32>,
    pub color: u32,
    pieces: OnceCell<Vec<Piece>>,
}

fn segment_distance(p: P, a: P, b: P) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let long = dx * dx + dy * dy;
    let t = match long {
        l if l <= f32::EPSILON => 0.0,
        l => (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l).clamp(0.0, 1.0),
    };
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

impl Path {
    pub fn fill(outline: Vec<P>, color: u32) -> Path {
        Path::new(vec![outline], None, color)
    }

    pub fn stroke(lines: Vec<Vec<P>>, width: f32, color: u32) -> Path {
        Path::new(lines, Some(width), color)
    }

    fn new(lines: Vec<Vec<P>>, pen: Option<f32>, color: u32) -> Path {
        Path {
            lines,
            pen,
            color,
            pieces: OnceCell::new(),
        }
    }

    fn shift(&mut self, dx: f32, dy: f32) {
        for p in self.lines.iter_mut().flatten() {
            *p = (p.0 + dx, p.1 + dy);
        }
        self.pieces = OnceCell::new();
    }

    /// The box it is in.
    pub fn area(&self) -> Area {
        let mut all = self.lines.iter().flatten();
        let Some(&(x, y)) = all.next() else {
            return Area::default();
        };
        let (mut x0, mut y0, mut x1, mut y1) = (x, y, x, y);
        for &(x, y) in all {
            (x0, y0) = (x0.min(x), y0.min(y));
            (x1, y1) = (x1.max(x), y1.max(y));
        }
        let r = self.pen.unwrap_or(0.0) / 2.0 + 1.0;
        Area::new(x0 - r, y0 - r, x1 - x0 + 2.0 * r, y1 - y0 + 2.0 * r)
    }

    pub fn pieces(&self) -> &[Piece] {
        self.pieces.get_or_init(|| self.raster())
    }

    fn raster(&self) -> Vec<Piece> {
        let mut out = Vec::new();
        let a = self.area();
        let (x0, y0) = (a.x.floor() as i32, a.y.floor() as i32);
        let (x1, y1) = ((a.x + a.w).ceil() as i32, (a.y + a.h).ceil() as i32);
        let mut segments: Vec<(P, P)> = Vec::new();
        for l in &self.lines {
            segments.extend(l.windows(2).map(|w| (w[0], w[1])));
            match (l.first(), l.last()) {
                (Some(a), Some(z)) if self.pen.is_none() || l.len() == 1 => segments.push((*z, *a)),
                _ => {}
            }
        }
        let half = self.pen.map_or(0.0, |w| w / 2.0);
        for ty in (y0..y1).step_by(TILE as usize) {
            for tx in (x0..x1).step_by(TILE as usize) {
                let (w, h) = ((x1 - tx).min(TILE), (y1 - ty).min(TILE));
                let mid = (tx as f32 + w as f32 / 2.0, ty as f32 + h as f32 / 2.0);
                let reach = (w as f32).hypot(h as f32) / 2.0 + half + 1.0;
                let near: Vec<(P, P)> = segments
                    .iter()
                    .filter(|(a, b)| segment_distance(mid, *a, *b) <= reach)
                    .copied()
                    .collect();
                if near.is_empty() {
                    if self.pen.is_none() && inside(&segments, mid) {
                        out.push(Piece::Full { x: tx, y: ty, w, h });
                    }
                    continue;
                }
                let mut data = vec![0u8; (w * h) as usize];
                let mut any = false;
                for (i, v) in data.iter_mut().enumerate() {
                    let i = i as i32;
                    let p = ((tx + i % w) as f32 + 0.5, (ty + i / w) as f32 + 0.5);
                    let far = near
                        .iter()
                        .map(|(a, b)| segment_distance(p, *a, *b))
                        .fold(f32::MAX, f32::min);
                    let cover = match self.pen {
                        Some(w) => (half + 0.5 - far).min(w),
                        None if far > 1.0 => f32::from(u8::from(inside(&segments, p))),
                        None if inside(&segments, p) => 0.5 + far,
                        None => 0.5 - far,
                    };
                    *v = (cover.clamp(0.0, 1.0) * 255.0) as u8;
                    any |= *v > 0;
                }
                if any {
                    out.push(cropped(tx, ty, w, &data));
                }
            }
        }
        out
    }
}

/// A mask without its empty edges.
fn cropped(x: i32, y: i32, w: i32, data: &[u8]) -> Piece {
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, 0, 0);
    for (i, _) in data.iter().enumerate().filter(|(_, v)| **v > 0) {
        let (cx, cy) = (i as i32 % w, i as i32 / w);
        (x0, y0) = (x0.min(cx), y0.min(cy));
        (x1, y1) = (x1.max(cx + 1), y1.max(cy + 1));
    }
    let mut cut = Vec::with_capacity(((x1 - x0) * (y1 - y0)) as usize);
    for r in y0..y1 {
        cut.extend_from_slice(&data[(r * w + x0) as usize..(r * w + x1) as usize]);
    }
    Piece::Mask {
        x: x + x0,
        y: y + y0,
        mask: Mask::new((x1 - x0) as usize, (y1 - y0) as usize, cut),
    }
}

/// Whether a point is inside closed outlines.
fn inside(segments: &[(P, P)], p: P) -> bool {
    let mut odd = false;
    for ((ax, ay), (bx, by)) in segments {
        if (*ay > p.1) != (*by > p.1) && p.0 < (bx - ax) * (p.1 - ay) / (by - ay) + ax {
            odd = !odd;
        }
    }
    odd
}

pub enum Item {
    /// A rounded box with a thin edge.
    Card {
        at: Area,
        radius: f32,
        fill: u32,
        edge: Option<u32>,
    },
    Bar {
        at: Area,
        color: u32,
    },
    Path(Path),
    Text {
        row: Row,
        x: f32,
        y: f32,
        h: f32,
    },
}

impl Item {
    pub fn area(&self) -> Area {
        match self {
            Item::Card { at, .. } | Item::Bar { at, .. } => *at,
            Item::Path(p) => p.area(),
            Item::Text { row, x, y, h } => Area::new(*x, *y, row.w, *h),
        }
    }

    pub fn shift(&mut self, dx: f32, dy: f32) {
        match self {
            Item::Card { at, .. } | Item::Bar { at, .. } => {
                (at.x, at.y) = (at.x + dx, at.y + dy);
            }
            Item::Path(p) => p.shift(dx, dy),
            Item::Text { x, y, .. } => (*x, *y) = (*x + dx, *y + dy),
        }
    }
}

/// A laid out diagram.
#[derive(Default)]
pub struct Picture {
    pub w: f32,
    pub h: f32,
    pub items: Vec<Item>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Picture {}x{}, {}", self.w, self.h, self.items.len())
    }
}

impl Picture {
    /// Items anywhere, moved so that they begin at the corner.
    pub fn of(items: Vec<Item>) -> Picture {
        let mut p = Picture {
            items,
            ..Picture::default()
        };
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for a in p.items.iter().map(Item::area) {
            (x0, y0) = (x0.min(a.x), y0.min(a.y));
            (x1, y1) = (x1.max(a.x + a.w), y1.max(a.y + a.h));
        }
        if p.items.is_empty() {
            return p;
        }
        // Whole pixels, so straight lines stay sharp.
        let (dx, dy) = (-x0.floor(), -y0.floor());
        p.shift(dx, dy);
        (p.w, p.h) = ((x1 + dx).ceil(), (y1 + dy).ceil());
        p
    }

    pub fn shift(&mut self, dx: f32, dy: f32) {
        for i in &mut self.items {
            i.shift(dx, dy);
        }
    }

    /// Everything it says, in drawing order.
    #[cfg(test)]
    pub fn words(&self) -> Vec<String> {
        let mut out = Vec::new();
        for i in &self.items {
            if let Item::Text { row, .. } = i {
                out.push(row.text());
            }
        }
        out
    }
}

/// Wrapped text and its size.
#[derive(Clone, Default)]
pub struct Label {
    pub rows: Vec<Row>,
    pub w: f32,
    pub h: f32,
    line: f32,
}

/// How the text of a label stands.
#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    Left,
    Center,
    Right,
}

/// Sizes and colors of a diagram.
#[derive(Clone, Copy)]
pub struct Ink {
    /// A point of the design in pixels.
    pub u: f32,
    /// What it is drawn on.
    pub bg: u32,
    pub fg: u32,
    pub tint: u32,
    pub palette: [u32; 16],
}

fn channel(c: u32, shift: u32) -> f32 {
    ((c >> shift) & 0xff) as f32 / 255.0
}

/// Relative luminance (WCAG 2).
fn luminance(c: u32) -> f32 {
    let part = |shift| match channel(c, shift) {
        v if v <= 0.040_45 => v / 12.92,
        v => ((v + 0.055) / 1.055).powf(2.4),
    };
    0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0)
}

/// The contrast of two colors, 1 to 21.
pub fn contrast(a: u32, b: u32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn apart(a: u32, b: u32) -> f32 {
    [16, 8, 0]
        .map(|s| (channel(a, s) - channel(b, s)).powi(2))
        .iter()
        .sum::<f32>()
        .sqrt()
}

impl Ink {
    pub fn new(theme: &Theme, bg: u32, tint: u32, u: f32) -> Ink {
        Ink {
            u,
            bg,
            fg: theme.foreground,
            tint,
            palette: theme.palette,
        }
    }

    /// Points in pixels.
    pub fn pt(&self, v: f32) -> f32 {
        v * self.u
    }

    /// The text color, so much of it.
    pub fn soft(&self, t: f32) -> u32 {
        mix(self.bg, self.fg, t)
    }

    fn look(&self, size: f32, color: u32, bold: bool) -> Look {
        let look = Look::new(f64::from(size * self.u), color);
        if bold { look.bold() } else { look }
    }

    /// Text wrapped to `max` pixels.
    pub fn label(&self, t: &str, size: f32, color: u32, bold: bool, max: f32) -> Label {
        if t.trim().is_empty() {
            return Label::default();
        }
        let rows = text::wrap(&[Run::new(t, self.look(size, color, bold))], max);
        let line = (size * 1.36 * self.u).round();
        Label {
            w: rows.iter().map(|r| r.w).fold(0.0, f32::max).ceil(),
            h: line * rows.len() as f32,
            line,
            rows,
        }
    }

    /// The color of series `n`: the accent, then the theme's colors that
    /// can be told apart, each readable on the background.
    pub fn series(&self, n: usize) -> u32 {
        let p = &self.palette;
        let mut all: Vec<u32> = Vec::new();
        for c in [
            self.tint, p[4], p[2], p[5], p[6], p[1], p[3], p[12], p[10], p[13],
        ] {
            let c = self.seen(c);
            if all.iter().all(|o| apart(*o, c) > 0.2) {
                all.push(c);
            }
        }
        let c = all[n % all.len()];
        match n / all.len() {
            0 => c,
            1 => self.seen(mix(self.bg, c, 0.6)),
            _ => self.seen(mix(self.fg, c, 0.55)),
        }
    }

    /// `c`, nearer to the text color until it stands out.
    fn seen(&self, c: u32) -> u32 {
        (0..10)
            .map(|i| mix(c, self.fg, i as f32 * 0.1))
            .find(|c| contrast(*c, self.bg) >= 2.6)
            .unwrap_or(self.fg)
    }

    /// Text on a fill.
    pub fn on(&self, fill: u32) -> u32 {
        match contrast(fill, 0x16130c) >= contrast(fill, 0xffffff) {
            true => 0x16130c,
            false => 0xffffff,
        }
    }
}

/// Collects items.
pub struct Pen {
    pub ink: Ink,
    pub items: Vec<Item>,
}

impl Pen {
    pub fn new(ink: Ink) -> Pen {
        Pen {
            ink,
            items: Vec::new(),
        }
    }

    pub fn card(&mut self, at: Area, radius: f32, fill: u32, edge: Option<u32>) {
        self.items.push(Item::Card {
            at,
            radius,
            fill,
            edge,
        });
    }

    pub fn bar(&mut self, at: Area, color: u32) {
        self.items.push(Item::Bar { at, color });
    }

    pub fn fill(&mut self, outline: Vec<P>, color: u32) {
        self.items.push(Item::Path(Path::fill(outline, color)));
    }

    /// An outline filled and drawn around.
    pub fn shape(&mut self, outline: Vec<P>, fill: u32, edge: u32) {
        let mut around = outline.clone();
        around.extend(outline.first().copied());
        self.fill(outline, fill);
        self.line(around, self.ink.pt(0.8), edge, None);
    }

    /// A line; `dash` = (drawn, left out).
    pub fn line(&mut self, points: Vec<P>, width: f32, color: u32, dash: Option<(f32, f32)>) {
        if let (None, [a, b]) = (dash, &points[..]) {
            // Straight ones are bars on whole pixels.
            let t = width.round().max(1.0);
            let from = |v: f32| (v - t / 2.0).round();
            let bar = if (a.0 - b.0).abs() < 0.01 {
                let (y0, y1) = (a.1.min(b.1), a.1.max(b.1));
                Some(Area::new(from(a.0), y0, t, y1 - y0))
            } else if (a.1 - b.1).abs() < 0.01 {
                let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
                Some(Area::new(x0, from(a.1), x1 - x0, t))
            } else {
                None
            };
            if let Some(at) = bar {
                return self.bar(at, color);
            }
        }
        let lines = match dash {
            Some((on, off)) => dashes(&points, on, off),
            None => vec![points],
        };
        self.items
            .push(Item::Path(Path::stroke(lines, width, color)));
    }

    /// A label with its first line's top at `y`; `x` is its left, middle
    /// or right.
    pub fn text(&mut self, l: &Label, x: f32, y: f32, side: Side) {
        for (i, row) in l.rows.iter().enumerate() {
            let x = match side {
                Side::Left => x,
                Side::Center => x - row.w / 2.0,
                Side::Right => x - row.w,
            };
            self.items.push(Item::Text {
                row: row.clone(),
                x,
                y: y + i as f32 * l.line,
                h: l.line,
            });
        }
    }

    /// A label around a middle point.
    pub fn centered(&mut self, l: &Label, x: f32, y: f32) {
        self.text(l, x, y - l.h / 2.0, Side::Center);
    }
}

/// A line cut into dashes (at most a few thousand).
fn dashes(points: &[P], on: f32, off: f32) -> Vec<Vec<P>> {
    let (on, off) = (on.max(0.5), off.max(0.5));
    let mut out = vec![Vec::new()];
    let (mut draws, mut left) = (true, on);
    out[0].extend(points.first().copied());
    for w in points.windows(2) {
        let (mut a, b) = (w[0], w[1]);
        loop {
            let far = (b.0 - a.0).hypot(b.1 - a.1);
            if far <= left || out.len() > 4000 {
                left -= far;
                if draws && let Some(l) = out.last_mut() {
                    l.push(b);
                }
                break;
            }
            let t = left / far;
            a = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
            if draws {
                if let Some(l) = out.last_mut() {
                    l.push(a);
                }
                left = off;
            } else {
                out.push(vec![a]);
                left = on;
            }
            draws = !draws;
        }
    }
    out.retain(|l| l.len() > 1);
    out
}

/// Points of a cubic curve without its first one.
pub fn curve(a: P, c1: P, c2: P, b: P, out: &mut Vec<P>) {
    let far = (b.0 - a.0).abs() + (b.1 - a.1).abs();
    let n = (far / 6.0).clamp(14.0, 60.0) as usize;
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let s = 1.0 - t;
        let (p, q, r, v) = (s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t);
        out.push((
            p * a.0 + q * c1.0 + r * c2.0 + v * b.0,
            p * a.1 + q * c1.1 + r * c2.1 + v * b.1,
        ));
    }
}

/// Points on an ellipse from one angle to another (0 = right, clockwise).
pub fn arc(mid: P, rx: f32, ry: f32, from: f32, to: f32) -> Vec<P> {
    let long = (to - from).abs() * rx.max(ry);
    let n = (long / 4.0).clamp(4.0, 180.0) as usize;
    let at = |i: usize| from + (to - from) * i as f32 / n as f32;
    let point = |a: f32| (mid.0 + rx * a.cos(), mid.1 + ry * a.sin());
    (0..=n).map(|i| point(at(i))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cover(p: &Path) -> f32 {
        let part = |p: &Piece| match p {
            Piece::Full { w, h, .. } => (w * h) as f32,
            Piece::Mask { mask, .. } => {
                mask.data.iter().map(|v| f32::from(*v)).sum::<f32>() / 255.0
            }
        };
        p.pieces().iter().map(part).sum()
    }

    #[test]
    fn paths_cover_what_they_should() {
        // A big square turned by 45°: whole tiles inside, smooth edges.
        let d = Path::fill(
            vec![(200.0, 0.0), (400.0, 200.0), (200.0, 400.0), (0.0, 200.0)],
            0,
        );
        assert!((cover(&d) - 80_000.0).abs() < 200.0, "{}", cover(&d));
        assert!(d.pieces().iter().any(|p| matches!(p, Piece::Full { .. })));
        // A slanted line 3 wide and 500 long, with round ends.
        let l = Path::stroke(vec![vec![(10.0, 10.0), (310.0, 410.0)]], 3.0, 0);
        assert!((cover(&l) - 1507.0).abs() < 30.0, "{}", cover(&l));
        let taken: usize = l
            .pieces()
            .iter()
            .map(|p| match p {
                Piece::Mask { mask, .. } => mask.data.len(),
                Piece::Full { .. } => 0,
            })
            .sum();
        assert!(taken < 300 * 400 / 3, "only squares along it: {taken}");
        assert!(Path::stroke(vec![], 1.0, 0).pieces().is_empty());
    }

    #[test]
    fn a_dashed_line_keeps_its_length() {
        let d = dashes(&[(0.0, 0.0), (50.0, 0.0), (50.0, 50.0)], 6.0, 4.0);
        let long: f32 = d
            .iter()
            .flat_map(|l| l.windows(2))
            .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
            .sum();
        assert_eq!(d.len(), 10);
        assert!((long - 60.0).abs() < 0.01, "{long}");
    }

    #[test]
    fn series_are_told_apart_in_every_theme() {
        for name in crate::config::BUILTIN_THEMES {
            let theme = Theme::builtin(name).expect("built in");
            let tint = theme.accent.unwrap_or(0x0a84ff);
            let ink = Ink::new(&theme, theme.background, tint, 2.0);
            for i in 0..4 {
                let c = ink.series(i);
                assert!(contrast(c, ink.bg) >= 2.0, "{name} {i}: {c:06x}");
                for k in 0..i {
                    assert!(apart(c, ink.series(k)) > 0.15, "{name}: {i} and {k}");
                }
            }
        }
    }
}
