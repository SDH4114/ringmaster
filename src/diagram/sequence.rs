//! Mermaid's sequence diagrams: who tells whom what, from top to bottom.
//! Syntax: https://mermaid.js.org/syntax/sequenceDiagram.html

use std::collections::HashMap;

use super::graph::{self, Tip};
use super::mermaid::{self, Source};
use super::shape::{Ink, Item, Label, P, Pen, Picture, Side, arc, curve};
use crate::chat::page::Area;
use crate::engine::render::mix;

const PEOPLE: usize = 30;
const STEPS: usize = 400;
const DEEP: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Head {
    None,
    Full,
    Open,
    Cross,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Left,
    Right,
    Over,
}

#[derive(Clone, Debug, PartialEq)]
enum Step {
    Say {
        from: usize,
        to: usize,
        text: String,
        dotted: bool,
        both: bool,
        head: Head,
        /// `+` and `-` after the arrow.
        on: bool,
        off: bool,
    },
    Note(Place, usize, usize, String),
    /// `loop`, `alt`..., and what is written beside it.
    Open(String, String),
    /// `rect`: only a background.
    Rect,
    Else(String),
    Close,
    On(usize),
    Off(usize),
    /// Numbers from here on: the next one and the step; None = no more.
    Count(Option<(f64, f64)>),
}

#[derive(Clone, Debug, Default)]
struct Person {
    name: String,
    figure: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Sequence {
    pub title: String,
    people: Vec<Person>,
    steps: Vec<Step>,
    /// `box`: a title around the people from one to another.
    boxes: Vec<(String, usize, usize)>,
}

struct Parser {
    s: Sequence,
    ids: HashMap<String, usize>,
    /// What `end` closes; the box is "box".
    open: Vec<String>,
    awake: Vec<usize>,
}

pub fn parse(source: &Source) -> Option<Sequence> {
    let mut lines = source.lines.iter().map(|l| l.trim());
    let first = lines.next()?.trim_end_matches(';');
    if first != "sequenceDiagram" {
        return None;
    }
    let mut p = Parser {
        s: Sequence::default(),
        ids: HashMap::new(),
        open: Vec::new(),
        awake: Vec::new(),
    };
    for l in lines {
        p.line(l)?;
        if p.s.steps.len() > STEPS || p.s.people.len() > PEOPLE || p.open.len() > DEEP {
            return None;
        }
    }
    (p.open.is_empty() && !p.s.people.is_empty()).then_some(p.s)
}

/// `rgb(1, 2, 3) Title` → `Title`
fn after_color(s: &str) -> &str {
    let low = s.to_lowercase();
    if ["rgb(", "rgba(", "hsl(", "hsla("]
        .iter()
        .any(|p| low.starts_with(p))
    {
        return s.split_once(')').map_or("", |(_, t)| t.trim());
    }
    let (first, rest) = mermaid::word(s);
    match first.eq_ignore_ascii_case("transparent") || mermaid::color(first).is_some() {
        true => rest,
        false => s,
    }
}

const ARROWS: [(&str, bool, bool, Head); 10] = [
    ("<<-->>", true, true, Head::Full),
    ("<<->>", false, true, Head::Full),
    ("-->>", true, false, Head::Full),
    ("->>", false, false, Head::Full),
    ("-->", true, false, Head::None),
    ("->", false, false, Head::None),
    ("--x", true, false, Head::Cross),
    ("-x", false, false, Head::Cross),
    ("--)", true, false, Head::Open),
    ("-)", false, false, Head::Open),
];

impl Parser {
    fn person(&mut self, id: &str) -> Option<usize> {
        let id = id.trim();
        let bad = |c: char| "+<>:,;(){}\"".contains(c);
        if id.is_empty() || id.len() > 200 || id.contains(bad) {
            return None;
        }
        if let Some(n) = self.ids.get(id) {
            return Some(*n);
        }
        let n = self.s.people.len();
        self.s.people.push(Person {
            name: mermaid::label(id)?,
            figure: false,
        });
        self.ids.insert(id.into(), n);
        Some(n)
    }

    fn line(&mut self, l: &str) -> Option<()> {
        let l = match l.strip_suffix(';') {
            Some(t) if !mermaid::ends_in_code(t) => t.trim(),
            _ => l,
        };
        let (first, rest) = mermaid::word(l);
        let first = first.to_lowercase();
        // Two statements on a line would be read as one.
        if let Some((_, after)) = l.split_once(';')
            && !mermaid::ends_in_code(l.split(';').next()?)
            && after.contains(':')
            && after.contains("->")
        {
            return None;
        }
        // "end" and the rest are words only when nothing is said there.
        if let Some(said) = self.said(l) {
            return said;
        }
        match first.as_str() {
            "participant" | "actor" => return self.declare(rest, first == "actor"),
            "note" => return self.note(rest),
            "activate" => {
                let p = self.person(rest)?;
                self.awake.push(p);
                self.s.steps.push(Step::On(p));
            }
            "deactivate" => {
                let p = self.person(rest)?;
                self.sleep(p)?;
                self.s.steps.push(Step::Off(p));
            }
            "loop" | "alt" | "opt" | "par" | "critical" | "break" => {
                let text = mermaid::label(rest)?;
                self.s.steps.push(Step::Open(first.clone(), text));
                self.open.push(first);
            }
            "rect" => {
                self.s.steps.push(Step::Rect);
                self.open.push(first);
            }
            "else" | "and" | "option" => {
                let of = match first.as_str() {
                    "else" => "alt",
                    "and" => "par",
                    _ => "critical",
                };
                if self.open.last().is_none_or(|o| o != of) {
                    return None;
                }
                self.s.steps.push(Step::Else(mermaid::label(rest)?));
            }
            "box" => {
                if self.open.iter().any(|o| o == "box") {
                    return None;
                }
                let n = self.s.people.len();
                let title = mermaid::label(after_color(rest))?;
                self.s.boxes.push((title, n, n));
                self.open.push(first);
            }
            "end" if rest.is_empty() => match self.open.pop()?.as_str() {
                "box" => {
                    let n = self.s.people.len();
                    let b = self.s.boxes.last_mut()?;
                    if b.1 == n {
                        self.s.boxes.pop();
                    } else {
                        b.2 = n - 1;
                    }
                }
                _ => self.s.steps.push(Step::Close),
            },
            "autonumber" => {
                let mut n = rest.split_whitespace();
                let (a, b) = (n.next(), n.next());
                if n.next().is_some() {
                    return None;
                }
                let count = match a {
                    Some("off") => None,
                    _ => {
                        let read = |s: Option<&str>| match s {
                            None => Some(1.0),
                            Some(s) => s.parse::<f64>().ok().filter(|v| v.abs() < 1e6),
                        };
                        Some((read(a)?, read(b)?))
                    }
                };
                self.s.steps.push(Step::Count(count));
            }
            "title" | "title:" => self.s.title = mermaid::label(rest)?,
            // Links of people, and texts for screen readers.
            "link" | "links" | "acctitle:" | "accdescr:" => {}
            _ => return None,
        }
        Some(())
    }

    fn sleep(&mut self, p: usize) -> Option<()> {
        let at = self.awake.iter().rposition(|x| *x == p)?;
        self.awake.remove(at);
        Some(())
    }

    fn declare(&mut self, rest: &str, figure: bool) -> Option<()> {
        let (id, name) = match rest.split_once(" as ") {
            Some((id, name)) => (id.trim(), Some(name.trim().to_string())),
            None => (rest, None),
        };
        // A@{ "type": "database", "alias": "The Database" }
        let (id, told) = match id.split_once("@{") {
            Some((id, told)) => {
                let told: serde_json::Value = serde_json::from_str(&format!("{{{told}")).ok()?;
                (id, told["alias"].as_str().map(String::from))
            }
            None => (id, None),
        };
        let boxed = self.open.last().is_some_and(|o| o == "box");
        if boxed && self.ids.contains_key(id.trim()) {
            return None;
        }
        let n = self.person(id)?;
        if let Some(name) = name.or(told) {
            self.s.people[n].name = mermaid::label(&name)?;
        }
        self.s.people[n].figure = figure;
        Some(())
    }

    fn note(&mut self, rest: &str) -> Option<()> {
        let (place, text) = rest.split_once(':')?;
        let low = place.to_lowercase();
        let (side, skip) = [
            ("left of ", Place::Left),
            ("right of ", Place::Right),
            ("over ", Place::Over),
        ]
        .into_iter()
        .find_map(|(w, p)| low.starts_with(w).then_some((p, w.len())))?;
        let mut of = place.get(skip..)?.split(',');
        let a = self.person(of.next()?)?;
        let b = of.next().map(|b| self.person(b));
        let b = match b {
            Some(b) => b?,
            None => a,
        };
        if of.next().is_some() || (a != b && side != Place::Over) {
            return None;
        }
        let text = mermaid::label(text)?;
        self.s
            .steps
            .push(Step::Note(side, a.min(b), a.max(b), text));
        Some(())
    }

    /// `A->>B: text`; None = it isn't a message, Some(None) = a wrong one.
    fn said(&mut self, l: &str) -> Option<Option<()>> {
        let (who, text) = l.split_once(':').unwrap_or((l, ""));
        for (i, _) in who.char_indices() {
            let here = &who[i..];
            let Some((mark, dotted, both, head)) =
                ARROWS.into_iter().find(|a| here.starts_with(a.0))
            else {
                continue;
            };
            let to = &here[mark.len()..];
            // "a-x-ray->>b": the arrow comes later.
            if to.contains(['<', '>']) || i == 0 {
                continue;
            }
            let from = &who[..i];
            let (to, on, off) = match (to.strip_prefix('+'), to.strip_prefix('-')) {
                (Some(t), _) => (t, true, false),
                (_, Some(t)) => (t, false, true),
                _ => (to, false, false),
            };
            let mut say = || {
                let (from, to) = (self.person(from)?, self.person(to)?);
                if on {
                    self.awake.push(to);
                }
                if off {
                    self.sleep(from)?;
                }
                self.s.steps.push(Step::Say {
                    from,
                    to,
                    text: mermaid::label(text)?,
                    dotted,
                    both,
                    head,
                    on,
                    off,
                });
                Some(())
            };
            return Some(say());
        }
        None
    }
}

/// An open part (`loop`, `alt`...) while drawing.
struct Frame {
    kind: String,
    text: Label,
    top: f32,
    /// What is in it, from left to right.
    from: f32,
    to: f32,
    lines: Vec<(f32, Label)>,
}

impl Sequence {
    pub fn draw(&self, ink: Ink) -> Picture {
        let pt = |v: f32| ink.pt(v);
        let heads: Vec<Label> = self
            .people
            .iter()
            .map(|p| ink.label(&p.name, 12.5, ink.fg, false, pt(130.0)))
            .collect();
        let half: Vec<f32> = heads
            .iter()
            .map(|l| (l.w / 2.0 + pt(13.0)).max(pt(30.0)))
            .collect();
        let say = |t: &str| ink.label(t, 11.5, ink.soft(0.86), false, pt(230.0));
        let small = |t: &str| ink.label(t, 11.5, ink.soft(0.8), false, pt(190.0));
        let x = self.columns(&half, ink, &say, &small);

        // Drawn in this order: backgrounds, lifelines, the rest.
        let mut under = Pen::new(ink);
        let mut bars = Pen::new(ink);
        let mut mid = Pen::new(ink);
        let mut pen = Pen::new(ink);
        let mut y = 0.0f32;
        let mut frames: Vec<Frame> = Vec::new();
        let mut rects: Vec<bool> = Vec::new();
        let mut awake: Vec<Vec<f32>> = vec![Vec::new(); x.len()];
        let mut count: Option<(f64, f64)> = None;
        let (bar, step) = (pt(4.5), pt(3.5));
        let edge = |awake: &[Vec<f32>], p: usize, right: bool| match (awake[p].len(), right) {
            (0, _) => x[p],
            (n, true) => x[p] + bar + (n - 1) as f32 * step,
            (_, false) => x[p] - bar,
        };
        let grow = |frames: &mut Vec<Frame>, a: f32, b: f32| {
            for f in frames {
                (f.from, f.to) = (f.from.min(a), f.to.max(b));
            }
        };
        let strong = ink.soft(0.55);
        for s in &self.steps {
            match s {
                Step::Say {
                    from,
                    to,
                    text,
                    dotted,
                    both,
                    head,
                    on,
                    off,
                } => {
                    let l = say(text);
                    y += pt(11.0);
                    let number = count.map(|(n, by)| {
                        count = Some((n + by, by));
                        format!("{}", (n * 100.0).round() / 100.0)
                    });
                    let back = match rects.iter().any(|r| *r) {
                        true => mix(ink.bg, ink.tint, 0.09),
                        false => ink.bg,
                    };
                    let line;
                    let at;
                    if from == to {
                        let high = l.h.max(pt(20.0));
                        if *on {
                            awake[*to].push(y);
                        }
                        let a = edge(&awake, *from, true);
                        let out = a + pt(26.0);
                        let mut points = vec![(a, y)];
                        let c = pt(10.0);
                        points.push((out - c, y));
                        let bend = (out + c * 0.35, y + high);
                        curve(
                            (out - c, y),
                            (bend.0, y),
                            (bend.0, bend.1),
                            (out - c, bend.1),
                            &mut points,
                        );
                        points.push((a, y + high));
                        line = points;
                        at = y;
                        pen.text(&l, out + pt(6.0), y + (high - l.h) / 2.0, Side::Left);
                        grow(&mut frames, x[*from], out + pt(6.0) + l.w);
                        y += high;
                    } else {
                        let right = to > from;
                        let a = edge(&awake, *from, right);
                        if *on {
                            awake[*to].push(y + l.h + pt(4.0));
                        }
                        let b = edge(&awake, *to, !right);
                        let middle = (a + b) / 2.0;
                        // Over the lifelines between them.
                        if from.abs_diff(*to) > 1 && l.w > 0.0 {
                            let r = Area::new(middle - l.w / 2.0 - pt(3.0), y, l.w + pt(6.0), l.h);
                            pen.bar(r, back);
                        }
                        pen.text(&l, middle, y, Side::Center);
                        y += l.h + pt(4.0);
                        line = vec![(a, y), (b, y)];
                        at = y;
                        let wide = l.w / 2.0;
                        grow(
                            &mut frames,
                            a.min(b).min(middle - wide),
                            a.max(b).max(middle + wide),
                        );
                    }
                    self::line(&mut pen, line, *dotted, *both, *head, strong);
                    if let Some(n) = number {
                        let l = ink.label(&n, 9.5, ink.on(strong), false, f32::MAX);
                        let r = (l.w / 2.0 + pt(3.5)).max(pt(8.0));
                        let mark = Area::new(x[*from] - r, at - pt(8.0), 2.0 * r, pt(16.0));
                        pen.card(mark, pt(8.0), strong, None);
                        pen.centered(&l, x[*from], at);
                    }
                    if *off && let Some(top) = awake[*from].pop() {
                        active(
                            &mut bars,
                            x[*from] + awake[*from].len() as f32 * step,
                            top,
                            y,
                            bar,
                        );
                    }
                    y += pt(5.0);
                }
                Step::Note(place, a, b, text) => {
                    let l = small(text);
                    y += pt(9.0);
                    let (w, h) = (l.w + pt(18.0), l.h + pt(10.0));
                    let left = match place {
                        Place::Left => edge(&awake, *a, false) - pt(8.0) - w,
                        Place::Right => edge(&awake, *a, true) + pt(8.0),
                        Place::Over => (x[*a] + x[*b] - w) / 2.0,
                    };
                    let (from, to) = match a == b {
                        true => (left, left + w),
                        false => (left.min(x[*a] - pt(18.0)), (left + w).max(x[*b] + pt(18.0))),
                    };
                    let fill = mix(ink.bg, ink.tint, 0.1);
                    let at = Area::new(from.round(), y.round(), (to - from).round(), h.round());
                    pen.card(at, pt(4.0), fill, Some(mix(ink.bg, ink.tint, 0.34)));
                    pen.centered(&l, (from + to) / 2.0, at.y + at.h / 2.0);
                    grow(&mut frames, from, to);
                    y += h + pt(3.0);
                }
                Step::Open(kind, text) => {
                    y += pt(12.0);
                    rects.push(false);
                    let l = part(text, ink);
                    let high = l.h.max(pt(16.0)) + pt(6.0);
                    frames.push(Frame {
                        kind: kind.clone(),
                        text: l,
                        top: y,
                        from: f32::MAX,
                        to: f32::MIN,
                        lines: Vec::new(),
                    });
                    y += high;
                }
                Step::Rect => {
                    y += pt(6.0);
                    rects.push(true);
                    frames.push(Frame {
                        kind: String::new(),
                        text: Label::default(),
                        top: y,
                        from: f32::MAX,
                        to: f32::MIN,
                        lines: Vec::new(),
                    });
                }
                Step::Else(text) => {
                    y += pt(9.0);
                    let l = part(text, ink);
                    let high = l.h;
                    if let Some(f) = frames.last_mut() {
                        f.lines.push((y, l));
                    }
                    y += high + pt(6.0);
                }
                Step::Close => {
                    rects.pop();
                    let Some(mut f) = frames.pop() else { continue };
                    y += pt(10.0);
                    if f.from > f.to {
                        (f.from, f.to) = (x[0], x[x.len() - 1]);
                    }
                    let (a, b) = close(&mut under, &mut mid, f, y);
                    grow(&mut frames, a, b);
                    y += pt(3.0);
                }
                Step::On(p) => awake[*p].push(y),
                Step::Off(p) => {
                    if let Some(top) = awake[*p].pop() {
                        active(
                            &mut bars,
                            x[*p] + awake[*p].len() as f32 * step,
                            top,
                            y,
                            bar,
                        );
                    }
                }
                Step::Count(c) => count = *c,
            }
        }
        y += pt(14.0);
        for (p, all) in awake.iter().enumerate() {
            for (i, top) in all.iter().enumerate() {
                active(&mut bars, x[p] + i as f32 * step, *top, y - pt(6.0), bar);
            }
        }

        let tall = y > pt(430.0);
        let high = heads.iter().map(|l| l.h).fold(0.0, f32::max) + pt(14.0);
        let figure = match self.people.iter().any(|p| p.figure) {
            true => pt(30.0),
            false => 0.0,
        };
        let mut lines = Pen::new(ink);
        let mut around = Pen::new(ink);
        for (i, p) in self.people.iter().enumerate() {
            lines.bar(
                Area::new((x[i] - 0.5).round(), 0.0, ink.pt(1.0).round().max(1.0), y),
                ink.soft(0.2),
            );
            self.head(
                &mut pen,
                p,
                &heads[i],
                (x[i], half[i]),
                -high - figure,
                high,
                figure,
            );
            if tall {
                self.head(&mut pen, p, &heads[i], (x[i], half[i]), y, high, figure);
            }
        }
        let bottom = if tall { y + high + figure } else { y };
        for (title, a, b) in &self.boxes {
            let l = ink.label(title, 11.5, ink.soft(0.66), true, pt(240.0));
            let (from, to) = (x[*a] - half[*a] - pt(9.0), x[*b] + half[*b] + pt(9.0));
            let spare = ((l.w + pt(16.0) - (to - from)) / 2.0).max(0.0);
            let top = -high - figure - l.h - pt(14.0);
            let at = Area::new(
                (from - spare).round(),
                top.round(),
                (to - from + 2.0 * spare).round(),
                (bottom - top + pt(9.0)).round(),
            );
            around.card(at, pt(8.0), ink.bg, Some(ink.soft(0.2)));
            around.text(&l, (from + to) / 2.0, top + pt(6.0), Side::Center);
        }
        let mut items: Vec<Item> = around.items;
        for mut more in [under.items, lines.items, bars.items, mid.items, pen.items] {
            items.append(&mut more);
        }
        Picture::of(items)
    }

    /// Where each lifeline is: apart enough for what is said between.
    fn columns(
        &self,
        half: &[f32],
        ink: Ink,
        say: &dyn Fn(&str) -> Label,
        small: &dyn Fn(&str) -> Label,
    ) -> Vec<f32> {
        let pt = |v: f32| ink.pt(v);
        let n = half.len();
        let mut gaps: Vec<f32> = half.windows(2).map(|w| w[0] + w[1] + pt(26.0)).collect();
        for (_, a, b) in &self.boxes {
            // Room between the frames of two boxes.
            for i in [a.checked_sub(1), Some(*b)].into_iter().flatten() {
                if let Some(g) = gaps.get_mut(i) {
                    *g += pt(12.0);
                }
            }
        }
        let mut needs: Vec<(usize, usize, f32)> = Vec::new();
        for s in &self.steps {
            match s {
                Step::Say { from, to, text, .. } if from == to => {
                    needs.push((*from, from + 1, say(text).w + pt(60.0)));
                }
                Step::Say { from, to, text, .. } => {
                    let (a, b) = (from.min(to), from.max(to));
                    needs.push((*a, *b, say(text).w + pt(32.0)));
                }
                Step::Note(place, a, b, text) => {
                    let w = small(text).w + pt(18.0);
                    match place {
                        Place::Right => needs.push((*a, a + 1, w + pt(22.0))),
                        Place::Left if *a > 0 => needs.push((a - 1, *a, w + pt(22.0))),
                        Place::Left => {}
                        Place::Over if a < b => needs.push((*a, *b, w - pt(36.0))),
                        Place::Over => {
                            needs.push((*a, a + 1, w / 2.0 + pt(8.0)));
                            if *a > 0 {
                                needs.push((a - 1, *a, w / 2.0 + pt(8.0)));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        needs.retain(|(_, b, _)| *b < n);
        needs.sort_by_key(|(a, b, _)| (b - a, *a));
        for (a, b, need) in needs {
            let now: f32 = gaps[a..b].iter().sum();
            let more = (need - now).max(0.0) / (b - a) as f32;
            gaps[a..b].iter_mut().for_each(|g| *g += more);
        }
        let mut x = vec![0.0];
        for g in gaps {
            x.push((x[x.len() - 1] + g).round());
        }
        x
    }

    #[allow(clippy::too_many_arguments)]
    fn head(
        &self,
        pen: &mut Pen,
        p: &Person,
        l: &Label,
        (x, half): (f32, f32),
        y: f32,
        high: f32,
        figure: f32,
    ) {
        let ink = pen.ink;
        if !p.figure {
            let at = Area::new((x - half).round(), y + figure, (2.0 * half).round(), high);
            pen.card(at, ink.pt(5.0), ink.soft(0.09), Some(ink.soft(0.32)));
            pen.centered(l, x, at.y + high / 2.0);
            return;
        }
        // A small figure over the name.
        let (pt, color) = (|v: f32| ink.pt(v), ink.soft(0.7));
        let r = pt(5.0);
        pen.line(
            arc((x, y + r + pt(1.0)), r, r, 0.0, 6.3),
            pt(1.3),
            color,
            None,
        );
        let (neck, hip, foot) = (y + pt(11.0), y + pt(20.0), y + pt(28.0));
        for (a, b) in [
            ((x, neck), (x, hip)),
            ((x - pt(7.0), neck + pt(3.5)), (x + pt(7.0), neck + pt(3.5))),
            ((x, hip), (x - pt(5.5), foot)),
            ((x, hip), (x + pt(5.5), foot)),
        ] {
            pen.line(vec![a, b], pt(1.3), color, None);
        }
        let back = Area::new(x - l.w / 2.0 - pt(3.0), y + figure, l.w + pt(6.0), high);
        pen.bar(back, ink.bg);
        pen.centered(l, x, y + figure + high / 2.0);
    }
}

fn part(text: &str, ink: Ink) -> Label {
    match text {
        "" => Label::default(),
        t => ink.label(
            &format!("[{t}]"),
            11.5,
            ink.soft(0.66),
            false,
            ink.pt(260.0),
        ),
    }
}

/// The bar on the lifeline of somebody at work.
fn active(pen: &mut Pen, x: f32, top: f32, end: f32, half: f32) {
    let ink = pen.ink;
    let at = Area::new(
        (x - half).round(),
        top.round(),
        (2.0 * half).round(),
        (end - top).max(2.0),
    );
    let (fill, edge) = (mix(ink.bg, ink.tint, 0.28), mix(ink.bg, ink.tint, 0.6));
    pen.card(at, ink.pt(1.5), fill, Some(edge));
}

/// The frame around a part that ends at `y`. Returns its sides.
fn close(under: &mut Pen, pen: &mut Pen, f: Frame, y: f32) -> (f32, f32) {
    let ink = pen.ink;
    let pad = ink.pt(12.0);
    let (a, mut b) = ((f.from - pad).round(), (f.to + pad).round());
    let top = f.top.round();
    if f.kind.is_empty() {
        let at = Area::new(a, top, b - a, y - top);
        under.card(at, ink.pt(5.0), mix(ink.bg, ink.tint, 0.09), None);
        return (a, b);
    }
    let kind = ink.label(&f.kind, 10.5, ink.soft(0.85), true, f32::MAX);
    let (kw, kh) = (kind.w + ink.pt(14.0), ink.pt(17.0));
    let wide = f.lines.iter().map(|l| l.1.w).fold(f.text.w + kw, f32::max);
    b = b.max(a + wide + ink.pt(20.0));
    let color = ink.soft(0.3);
    let t = ink.pt(1.0).round().max(1.0);
    for at in [
        Area::new(a, top, b - a, t),
        Area::new(a, y - t, b - a, t),
        Area::new(a, top, t, y - top),
        Area::new(b - t, top, t, y - top),
    ] {
        pen.bar(at, color);
    }
    let corner = ink.pt(6.0);
    let tag = vec![
        (a, top),
        (a + kw, top),
        (a + kw, top + kh - corner),
        (a + kw - corner, top + kh),
        (a, top + kh),
    ];
    pen.fill(tag, ink.soft(0.2));
    pen.centered(&kind, a + (kw - corner / 2.0) / 2.0, top + kh / 2.0);
    // The lifelines don't run through the words.
    let plate = |pen: &mut Pen, l: &Label, x: f32, y: f32| {
        if l.w > 0.0 {
            pen.bar(
                Area::new(x - ink.pt(2.0), y, l.w + ink.pt(4.0), l.h),
                ink.bg,
            );
            pen.text(l, x, y, Side::Left);
        }
    };
    plate(pen, &f.text, a + kw + ink.pt(8.0), top + ink.pt(2.0));
    for (at, l) in &f.lines {
        let dash = Some((ink.pt(4.0), ink.pt(3.0)));
        pen.line(vec![(a, *at), (b, *at)], ink.pt(1.0), color, dash);
        plate(pen, l, a + ink.pt(8.0), at + ink.pt(3.0));
    }
    (a, b)
}

fn line(pen: &mut Pen, mut l: Vec<P>, dotted: bool, both: bool, head: Head, color: u32) {
    let ink = pen.ink;
    let kind = match head {
        Head::Full => Tip::Arrow,
        Head::Cross => Tip::Cross,
        _ => Tip::None,
    };
    let mut tips = Vec::new();
    if head == Head::Open
        && let [.., a, b] = l[..]
    {
        // An open arrow: the message isn't waited for.
        let s = if a.0 < b.0 { -1.0 } else { 1.0 };
        let (dx, dy) = (s * ink.pt(7.0), ink.pt(4.0));
        let v = vec![(b.0 + dx, b.1 - dy), b, (b.0 + dx, b.1 + dy)];
        pen.line(v, ink.pt(1.3), color, None);
    }
    tips.append(&mut graph::tip(ink, &mut l, kind, color));
    if both {
        l.reverse();
        tips.append(&mut graph::tip(ink, &mut l, kind, color));
    }
    let dash = dotted.then_some((ink.pt(4.0), ink.pt(3.0)));
    pen.line(l, ink.pt(1.2), color, dash);
    pen.items.append(&mut tips);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Option<Sequence> {
        parse(&mermaid::source(text)?)
    }

    #[test]
    fn messages_and_parts_are_read() {
        let s = read(
            "sequenceDiagram\n autonumber\n participant A as Alice\n actor web-app\n\
             A->>+web-app: Hello, how are you?\n web-app-->>-A: Great: thanks!\n\
             alt is sick\n A-xDB: no\n else well\n A--)DB: yes\n end\n\
             Note over A,DB: Both<br/>know\n note right of A: x\n A->>A: think",
        )
        .expect("read");
        let names: Vec<&str> = s.people.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Alice", "web-app", "DB"]);
        assert!(s.people[1].figure);
        let Step::Say {
            from, to, text, on, ..
        } = &s.steps[1]
        else {
            panic!("a message");
        };
        assert_eq!(
            (*from, *to, text.as_str(), *on),
            (0, 1, "Hello, how are you?", true)
        );
        assert!(
            matches!(&s.steps[2], Step::Say { dotted: true, off: true, text, .. } if text == "Great: thanks!")
        );
        assert!(matches!(
            &s.steps[4],
            Step::Say {
                head: Head::Cross,
                ..
            }
        ));
        assert_eq!(s.steps[5], Step::Else("well".into()));
        assert!(matches!(
            &s.steps[6],
            Step::Say {
                head: Head::Open,
                dotted: true,
                ..
            }
        ));
        assert_eq!(
            s.steps[8],
            Step::Note(Place::Over, 0, 2, "Both\nknow".into())
        );
    }

    #[test]
    fn people_in_a_box_and_told_types() {
        let s = read(
            "sequenceDiagram\nbox Aqua Servers\nparticipant A@{ \"type\": \"database\", \"alias\": \"Store\" }\n\
             participant B\nend\nbox rgb(1,2,3)\nactor C\nend\nA<<->>C: hi",
        )
        .expect("read");
        assert_eq!(s.boxes, [("Servers".into(), 0, 1), (String::new(), 2, 2)]);
        assert_eq!(s.people[0].name, "Store");
    }

    #[test]
    fn what_is_not_known_is_no_diagram() {
        for t in [
            "sequenceDiagram\nA->>B: hi\nloop x\nB->>A: y",
            "sequenceDiagram\nend",
            "sequenceDiagram\nA-|\\B: half",
            "sequenceDiagram\nA->>()B: center",
            "sequenceDiagram\ncreate participant C\nA->>C: hi",
            "sequenceDiagram\nelse x",
            "sequenceDiagram\nA->>B: hi\ndeactivate B",
            "sequenceDiagram\nA->>B: hi; B->>A: ho",
            "sequenceDiagram\nhello there",
            "sequenceDiagram",
        ] {
            assert!(read(t).is_none(), "{t}");
        }
    }
}
