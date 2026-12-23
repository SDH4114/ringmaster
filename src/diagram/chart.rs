//! Bars, lines and pies: from Mermaid (`pie`, `xychart-beta`) or from a
//! small JSON in a `chart` block:
//! `{"type":"bar","title":"…","labels":["a","b"],
//!   "series":[{"name":"…","values":[1,2]}]}` (`bar`, `line`, `pie`).
//! Syntax of Mermaid's: https://mermaid.js.org/syntax/pie.html and
//! https://mermaid.js.org/syntax/xyChart.html

use serde::Deserialize;

use super::mermaid::{self, Source};
use super::shape::{Ink, Label, P, Pen, Picture, Side, arc};
use crate::chat::page::Area;

const SERIES: usize = 12;
const POINTS: usize = 400;
const SLICES: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Bar,
    Line,
}

#[derive(Clone, Debug, PartialEq)]
struct Series {
    kind: Kind,
    name: String,
    /// None = nothing is known there.
    values: Vec<Option<f64>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chart {
    title: String,
    x_title: String,
    y_title: String,
    labels: Vec<String>,
    series: Vec<Series>,
    range: Option<(f64, f64)>,
    /// Bars that go from left to right.
    lying: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pie {
    title: String,
    slices: Vec<(String, f64)>,
    /// The numbers beside the names, too.
    values: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Json {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    labels: Vec<Name>,
    series: Vec<JsonSeries>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonSeries {
    #[serde(default)]
    name: String,
    values: Vec<Option<f64>>,
}

/// A label may be written as a number.
#[derive(Deserialize)]
#[serde(untagged)]
enum Name {
    Text(String),
    Number(serde_json::Number),
}

pub enum Any {
    Chart(Chart),
    Pie(Pie),
}

pub fn json(text: &str) -> Option<Any> {
    let j: Json = serde_json::from_str(text).ok()?;
    let labels: Option<Vec<String>> = j
        .labels
        .iter()
        .map(|l| match l {
            Name::Text(t) => plain(t),
            Name::Number(n) => Some(n.to_string()),
        })
        .collect();
    let (labels, title) = (labels?, plain(&j.title)?);
    if j.kind == "pie" {
        let [s] = &j.series[..] else { return None };
        if s.values.len() != labels.len() {
            return None;
        }
        let values: Option<Vec<f64>> = s.values.iter().copied().collect();
        return Pie {
            title,
            slices: labels.into_iter().zip(values?).collect(),
            values: true,
        }
        .checked()
        .map(Any::Pie);
    }
    let kind = match j.kind.as_str() {
        "bar" => Kind::Bar,
        "line" => Kind::Line,
        _ => return None,
    };
    let series: Option<Vec<Series>> = j
        .series
        .into_iter()
        .map(|s| {
            Some(Series {
                kind,
                name: plain(&s.name)?,
                values: s.values,
            })
        })
        .collect();
    Chart {
        title,
        labels,
        series: series?,
        ..Chart::default()
    }
    .checked()
    .map(Any::Chart)
}

fn plain(s: &str) -> Option<String> {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    (s.chars().count() <= 200).then_some(s)
}

pub fn pie(s: &Source) -> Option<Pie> {
    let mut lines = s.lines.iter().map(|l| l.trim());
    let mut head = lines.next()?.strip_prefix("pie")?.trim();
    let mut p = Pie {
        title: s.title.clone(),
        ..Pie::default()
    };
    // The title may stand on the first line or on one of its own.
    let told = |p: &mut Pie, l: &str| -> Option<()> {
        let mut l = l;
        if let Some(rest) = l.strip_prefix("showData") {
            (p.values, l) = (true, rest.trim());
        }
        match l.strip_prefix("title") {
            Some(t) => p.title = mermaid::label(t)?,
            None if !l.is_empty() => return None,
            None => {}
        }
        Some(())
    };
    head = head.trim_end_matches(';');
    told(&mut p, head)?;
    for l in lines {
        if l.starts_with("accTitle") || l.starts_with("accDescr:") {
            continue;
        }
        if !l.starts_with('"') {
            told(&mut p, l)?;
            continue;
        }
        let (name, value) = l[1..].split_once('"')?;
        let value = value.trim().strip_prefix(':')?.trim();
        p.slices.push((mermaid::label(name)?, number(value)?));
    }
    p.checked()
}

fn number(s: &str) -> Option<f64> {
    let s = s.trim();
    let plain = s.chars().all(|c| c.is_ascii_digit() || "+-.eE".contains(c));
    s.parse::<f64>().ok().filter(|v| plain && v.is_finite())
}

/// Names and numbers of a list in brackets, split at commas outside quotes.
fn list(s: &str) -> Option<Vec<String>> {
    let inner = s.trim().strip_prefix('[')?.strip_suffix(']')?;
    let mut out = vec![String::new()];
    let mut quoted = false;
    for c in inner.chars() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                out.push(String::new());
                continue;
            }
            '[' | ']' if !quoted => return None,
            _ => {}
        }
        out.last_mut()?.push(c);
    }
    (!quoted).then_some(out)
}

/// A title in quotes or of one word, and the rest.
fn titled(s: &str) -> Option<(String, &str)> {
    let s = s.trim();
    if let Some(t) = s.strip_prefix('"') {
        let (t, rest) = t.split_once('"')?;
        return Some((mermaid::label(t)?, rest.trim()));
    }
    let starts =
        s.starts_with('[') || s.starts_with(|c: char| c.is_ascii_digit() || "+-.".contains(c));
    if s.is_empty() || starts {
        return Some((String::new(), s));
    }
    let at = s.find([' ', '[']).unwrap_or(s.len());
    Some((mermaid::label(&s[..at])?, s[at..].trim()))
}

fn range(s: &str) -> Option<(f64, f64)> {
    let (a, b) = s.split_once("-->")?;
    let (a, b) = (number(a)?, number(b)?);
    (a < b).then_some((a, b))
}

pub fn xy(s: &Source) -> Option<Chart> {
    let mut lines = s
        .lines
        .iter()
        .map(|l| l.trim().trim_end_matches(';').trim());
    let (kind, how) = mermaid::word(lines.next()?);
    if !matches!(kind, "xychart-beta" | "xychart") {
        return None;
    }
    let mut c = Chart {
        title: s.title.clone(),
        lying: match how {
            "" | "vertical" => false,
            "horizontal" => true,
            _ => return None,
        },
        ..Chart::default()
    };
    let mut along = None;
    for l in lines {
        let (what, rest) = mermaid::word(l);
        // `bar[1, 2]`
        let (what, rest) = match what.split_once('[') {
            Some((w, _)) => (w, l[w.len()..].trim()),
            None => (what, rest),
        };
        match what {
            "title" => c.title = mermaid::label(rest)?,
            "x-axis" => {
                let (title, rest) = titled(rest)?;
                c.x_title = title;
                if rest.starts_with('[') {
                    let all: Option<Vec<_>> =
                        list(rest)?.iter().map(|t| mermaid::label(t)).collect();
                    c.labels = all?;
                } else if !rest.is_empty() {
                    along = Some(range(rest)?);
                }
            }
            "y-axis" => {
                let (title, rest) = titled(rest)?;
                c.y_title = title;
                if !rest.is_empty() {
                    c.range = Some(range(rest)?);
                }
            }
            "bar" | "line" => {
                let (name, rest) = titled(rest)?;
                let kind = if what == "bar" { Kind::Bar } else { Kind::Line };
                let values: Option<Vec<_>> =
                    list(rest)?.iter().map(|v| number(v).map(Some)).collect();
                c.series.push(Series {
                    kind,
                    name,
                    values: values?,
                });
            }
            "accTitle:" | "accDescr:" => {}
            _ => return None,
        }
    }
    if let Some((a, b)) = along {
        let n = c.series.first()?.values.len();
        let at = |i: usize| a + (b - a) * i as f64 / (n.max(2) - 1) as f64;
        c.labels = (0..n)
            .map(|i| written((at(i) * 100.0).round() / 100.0))
            .collect();
    }
    c.checked()
}

/// 1234567 → "1.23M", 12345 → "12,345", 0.5 → "0.5"
pub fn written(v: f64) -> String {
    let a = v.abs();
    let short = |v: f64, digits: usize| {
        let s = format!("{v:.digits$}");
        match s.contains('.') {
            true => s.trim_end_matches('0').trim_end_matches('.').to_string(),
            false => s,
        }
    };
    let s = match a {
        a if a >= 1e15 || (a > 0.0 && a < 1e-4) => return format!("{v:.2e}"),
        a if a >= 1e12 => short(v / 1e12, 2) + "T",
        a if a >= 1e9 => short(v / 1e9, 2) + "B",
        a if a >= 1e6 => short(v / 1e6, 2) + "M",
        a if a >= 1000.0 => {
            let s = short(v, 1);
            let (whole, part) = s
                .split_once('.')
                .map_or((s.as_str(), None), |(a, b)| (a, Some(b)));
            let (sign, digits) = match whole.strip_prefix('-') {
                Some(d) => ("-", d),
                None => ("", whole),
            };
            let at = digits.len().saturating_sub(3);
            let part = part.map(|p| format!(".{p}")).unwrap_or_default();
            format!("{sign}{},{}{part}", &digits[..at], &digits[at..])
        }
        a if a >= 1.0 => short(v, 2),
        _ => short(v, 4),
    };
    if s == "-0" { "0".into() } else { s }
}

/// Round steps that cover a range: the first, the last, the step.
fn ticks(lo: f64, hi: f64, most: usize) -> (f64, f64, f64) {
    let raw = (hi - lo) / most.max(1) as f64;
    let ten = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0]
        .iter()
        .map(|s| s * ten)
        .find(|s| *s >= raw * 0.999)
        .unwrap_or(10.0 * ten);
    (
        (lo / step).floor() * step,
        (hi / step - 1e-9).ceil() * step,
        step,
    )
}

impl Pie {
    fn checked(self) -> Option<Pie> {
        let ok = |v: f64| v.is_finite() && v >= 0.0;
        let sum: f64 = self.slices.iter().map(|s| s.1).sum();
        let fine = !self.slices.is_empty()
            && self.slices.len() <= SLICES
            && self.slices.iter().all(|s| ok(s.1) && !s.0.is_empty())
            && sum > 0.0
            && sum.is_finite();
        fine.then_some(self)
    }

    pub fn draw(&self, ink: Ink, room: f32) -> Picture {
        let mut pen = Pen::new(ink);
        let pt = |v: f32| ink.pt(v);
        let sum: f64 = self.slices.iter().map(|s| s.1).sum();
        let d = pt(176.0).min(room);
        let gap = pt(26.0);
        // Beside the pie where there is room, else under it.
        let names: Vec<Label> = self
            .slices
            .iter()
            .map(|(n, _)| ink.label(n, 12.0, ink.soft(0.9), false, pt(200.0).min(room * 0.55)))
            .collect();
        let numbers: Vec<Label> = self
            .slices
            .iter()
            .map(|(_, v)| {
                let part = v / sum * 100.0;
                let part = match part {
                    p if p > 0.0 && p < 1.0 => "<1%".into(),
                    p => format!("{p:.0}%"),
                };
                let t = match self.values {
                    true => format!("{} · {part}", written(*v)),
                    false => part,
                };
                ink.label(&t, 12.0, ink.soft(0.6), false, f32::MAX)
            })
            .collect();
        let widest = |l: &[Label]| l.iter().map(|l| l.w).fold(0.0, f32::max);
        let swatch = pt(10.0);
        let wide = swatch + pt(8.0) + widest(&names) + pt(16.0) + widest(&numbers);
        let beside = d + gap + wide <= room;
        let row = |i: usize| names[i].h.max(numbers[i].h) + pt(6.0);
        let high: f32 = (0..names.len()).map(row).sum::<f32>() - pt(6.0);
        let title = heading(&self.title, ink, room);
        let top = if title.h > 0.0 {
            title.h + pt(12.0)
        } else {
            0.0
        };
        let (pie, list) = match beside {
            true => {
                let h = d.max(high);
                let at = (d + gap, top + (h - high) / 2.0);
                ((d / 2.0, top + h / 2.0), at)
            }
            false => {
                let w = d.max(wide);
                (
                    (w / 2.0, top + d / 2.0),
                    ((w - wide) / 2.0, top + d + pt(16.0)),
                )
            }
        };
        let turn = std::f32::consts::TAU;
        let mut from = -turn / 4.0;
        let r = d / 2.0;
        let mut cuts = Vec::new();
        for (i, (_, v)) in self.slices.iter().enumerate().filter(|(_, s)| s.1 > 0.0) {
            let part = (v / sum) as f32;
            let to = from + part * turn;
            let mut around = arc(pie, r, r, from, to);
            if part < 0.9999 {
                around.push(pie);
                cuts.push(from);
            }
            let color = ink.series(i);
            pen.fill(around, color);
            if part >= 0.07 {
                let mid = (from + to) / 2.0;
                let far = if part > 0.9999 { 0.0 } else { r * 0.66 };
                let l = ink.label(
                    &format!("{:.0}%", part * 100.0),
                    11.0,
                    ink.on(color),
                    true,
                    f32::MAX,
                );
                pen.centered(&l, pie.0 + far * mid.cos(), pie.1 + far * mid.sin());
            }
            from = to;
        }
        for a in cuts {
            let end = (
                pie.0 + (r + pt(1.0)) * a.cos(),
                pie.1 + (r + pt(1.0)) * a.sin(),
            );
            pen.line(vec![pie, end], pt(1.5), ink.bg, None);
        }
        // Labels over the cuts.
        pen.items
            .sort_by_key(|i| matches!(i, super::shape::Item::Text { .. }));
        let mut y = list.1;
        for i in 0..names.len() {
            let line = names[i].h / names[i].rows.len().max(1) as f32;
            let at = Area::new(
                list.0.round(),
                (y + (line - swatch) / 2.0).round(),
                swatch,
                swatch,
            );
            pen.card(at, pt(3.0), ink.series(i), None);
            pen.text(&names[i], list.0 + swatch + pt(8.0), y, Side::Left);
            pen.text(&numbers[i], list.0 + wide, y, Side::Right);
            y += row(i);
        }
        let all = if beside { d + gap + wide } else { d.max(wide) };
        pen.text(&title, all / 2.0, 0.0, Side::Center);
        Picture::of(pen.items)
    }
}

fn heading(t: &str, ink: Ink, room: f32) -> Label {
    ink.label(t, 13.0, ink.fg, true, room)
}

impl Chart {
    fn checked(mut self) -> Option<Chart> {
        let n = self.series.first()?.values.len();
        let fine = n > 0
            && n <= POINTS
            && self.series.len() <= SERIES
            && (self.labels.is_empty() || self.labels.len() == n)
            && self.series.iter().all(|s| s.values.len() == n);
        let values = || self.series.iter().flat_map(|s| s.values.iter().flatten());
        let known = values().all(|v| v.is_finite() && v.abs() < 1e18) && values().next().is_some();
        let bars = self.series.iter().all(|s| s.kind == Kind::Bar);
        if !fine || !known || (self.lying && !bars) {
            return None;
        }
        if self.labels.is_empty() {
            self.labels = (1..=n).map(|i| i.to_string()).collect();
        }
        Some(self)
    }

    /// The values the axis goes over: with zero under bars, and never
    /// shorter than the data.
    fn span(&self) -> (f64, f64) {
        let all = self.series.iter().flat_map(|s| s.values.iter().flatten());
        let (mut lo, mut hi) = all.fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
        if let Some((a, b)) = self.range {
            return (lo.min(a), hi.max(b));
        }
        let bars = self.series.iter().any(|s| s.kind == Kind::Bar);
        // Lines near zero start there, too.
        if bars || (lo > 0.0 && lo < hi * 0.4) {
            (lo, hi) = (lo.min(0.0), hi.max(0.0));
        }
        if lo == hi {
            (lo, hi) = (lo - 1.0, hi + 1.0);
        }
        (lo, hi)
    }

    pub fn draw(&self, ink: Ink, room: f32) -> Picture {
        let pt = |v: f32| ink.pt(v);
        let n = self.labels.len();
        let bars = self.series.iter().filter(|s| s.kind == Kind::Bar).count();
        let w = room.min(pt(560.0)).max(pt(180.0));
        let label = |t: &str, max: f32| ink.label(t, 11.0, ink.soft(0.62), false, max);
        // Names too long to stand under their bars: the bars lie down.
        let band = (w - pt(50.0)) / n as f32;
        let fits = self.labels.iter().all(|t| {
            let word = t
                .split_whitespace()
                .map(|w| label(w, f32::MAX).w)
                .fold(0.0, f32::max);
            word <= band - pt(4.0) && label(t, band - pt(4.0)).rows.len() <= 3
        });
        let only_bars = bars == self.series.len();
        let lying = self.lying || (only_bars && !fits && n <= 40);

        let mut pen = Pen::new(ink);
        let title = heading(&self.title, ink, w);
        pen.text(&title, w / 2.0, 0.0, Side::Center);
        let mut y = if title.h > 0.0 {
            title.h + pt(8.0)
        } else {
            0.0
        };
        y = self.legend(&mut pen, y, w);
        if lying {
            self.lay(&mut pen, y, w, bars);
        } else {
            self.stand(&mut pen, y, w, bars);
        }
        Picture::of(pen.items)
    }

    /// Names of the series in rows; where they end.
    fn legend(&self, pen: &mut Pen, y: f32, w: f32) -> f32 {
        let ink = pen.ink;
        let named = self.series.iter().any(|s| !s.name.is_empty());
        if !named || (self.series.len() == 1 && self.series[0].name == self.title) {
            return y;
        }
        let swatch = ink.pt(9.0);
        let mut rows: Vec<(f32, Vec<(usize, Label)>)> = vec![(0.0, Vec::new())];
        for (i, s) in self
            .series
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.name.is_empty())
        {
            let l = ink.label(&s.name, 11.5, ink.soft(0.85), false, w - ink.pt(40.0));
            let wide = swatch + ink.pt(6.0) + l.w + ink.pt(18.0);
            if rows
                .last()
                .is_some_and(|r| !r.1.is_empty() && r.0 + wide > w)
            {
                rows.push((0.0, Vec::new()));
            }
            if let Some(r) = rows.last_mut() {
                r.0 += wide;
                r.1.push((i, l));
            }
        }
        let mut y = y;
        for (wide, all) in rows {
            let mut x = (w - wide + ink.pt(18.0)) / 2.0;
            let high = all.iter().map(|l| l.1.h).fold(0.0, f32::max);
            for (i, l) in all {
                let line = l.h / l.rows.len().max(1) as f32;
                let color = ink.series(i);
                let mid = y + line / 2.0;
                match self.series[i].kind {
                    Kind::Bar => {
                        let at = Area::new(x.round(), (mid - swatch / 2.0).round(), swatch, swatch);
                        pen.card(at, ink.pt(2.5), color, None);
                    }
                    Kind::Line => {
                        let (a, b) = ((x - ink.pt(1.0), mid), (x + swatch + ink.pt(1.0), mid));
                        pen.line(vec![a, b], ink.pt(2.0), color, None);
                        pen.fill(dot((x + swatch / 2.0, mid), ink.pt(3.0)), color);
                    }
                }
                pen.text(&l, x + swatch + ink.pt(6.0), y, Side::Left);
                x += swatch + ink.pt(24.0) + l.w;
            }
            y += high + ink.pt(4.0);
        }
        y + ink.pt(6.0)
    }

    /// Values along the left side, names under the picture.
    fn stand(&self, pen: &mut Pen, top: f32, w: f32, bars: usize) {
        let ink = pen.ink;
        let pt = |v: f32| ink.pt(v);
        let n = self.labels.len();
        let small = |t: &str, max: f32| ink.label(t, 11.0, ink.soft(0.62), false, max);
        let (lo, hi) = self.span();
        let (lo, hi, step) = ticks(lo, hi, 5);
        let marks: Vec<f64> = (0..=((hi - lo) / step).round() as usize)
            .map(|i| lo + i as f64 * step)
            .collect();
        let texts: Vec<Label> = marks
            .iter()
            .map(|v| small(&written(*v), f32::MAX))
            .collect();
        let mut top = top;
        if !self.y_title.is_empty() {
            // Over the axis: turned text is hard to read.
            let l = small(&self.y_title, w);
            pen.text(&l, 0.0, top, Side::Left);
            top += l.h + pt(4.0);
        }
        top += pt(8.0);
        let left = texts.iter().map(|l| l.w).fold(0.0, f32::max) + pt(8.0);
        let high = pt(190.0);
        let y = |v: f64| top + high * (1.0 - ((v - lo) / (hi - lo)) as f32);
        for (v, l) in marks.iter().zip(&texts) {
            let at = y(*v).round();
            let zero = v.abs() < step * 1e-6;
            let color = ink.soft(if zero || (*v == lo && lo > 0.0) {
                0.3
            } else {
                0.1
            });
            pen.bar(
                Area::new(left, at, w - left, ink.pt(1.0).round().max(1.0)),
                color,
            );
            pen.text(l, left - pt(8.0), at - l.h / 2.0, Side::Right);
        }
        let band = (w - left) / n as f32;
        let mid = |i: usize| left + band * (i as f32 + 0.5);
        // Bars of a group side by side.
        let thick = (band * 0.72 / bars.max(1) as f32).min(pt(46.0));
        let zero = y(0.0f64.clamp(lo, hi)).round();
        let few = n * bars <= 14 && bars > 0;
        let all = self.series.iter().enumerate();
        let standing = all.filter(|(_, s)| s.kind == Kind::Bar);
        for (nth, (i, s)) in standing.enumerate() {
            let from = -thick * bars as f32 / 2.0 + thick * nth as f32;
            for (k, v) in s.values.iter().enumerate() {
                let Some(v) = v else { continue };
                let gap = if bars > 1 {
                    (thick * 0.08).min(pt(2.0))
                } else {
                    0.0
                };
                let x0 = (mid(k) + from + gap).round();
                let x1 = (mid(k) + from + thick - gap).round().max(x0 + 1.0);
                let end = y(*v).round();
                let (a, b) = (end.min(zero), end.max(zero));
                block(
                    pen,
                    Area::new(x0, a, x1 - x0, b - a),
                    ink.series(i),
                    *v >= 0.0,
                );
                let l = ink.label(&written(*v), 10.5, ink.soft(0.78), false, f32::MAX);
                let room = thick + if bars > 1 { 0.0 } else { pt(8.0) };
                if few && self.series.len() == bars && l.w <= room {
                    let at = if *v >= 0.0 {
                        a - l.h - pt(1.0)
                    } else {
                        b + pt(1.0)
                    };
                    pen.text(&l, (x0 + x1) / 2.0, at, Side::Center);
                }
            }
        }
        for (i, s) in self
            .series
            .iter()
            .enumerate()
            .filter(|(_, s)| s.kind == Kind::Line)
        {
            let color = ink.series(i);
            let mut parts: Vec<Vec<P>> = vec![Vec::new()];
            for (k, v) in s.values.iter().enumerate() {
                match v {
                    Some(v) => parts[0].push((mid(k), y(*v))),
                    None => parts.insert(0, Vec::new()),
                }
            }
            for p in parts {
                let dots = n <= 30 || p.len() == 1;
                if dots {
                    p.iter().for_each(|p| {
                        pen.fill(dot(*p, pt(4.4)), ink.bg);
                        pen.fill(dot(*p, pt(3.0)), color);
                    });
                }
                if p.len() > 1 {
                    let at = pen.items.len() - if dots { 2 * p.len() } else { 0 };
                    pen.line(p, pt(2.0), color, None);
                    // Under its dots.
                    if let Some(line) = pen.items.pop() {
                        pen.items.insert(at, line);
                    }
                }
            }
        }
        // Names, as many as have room.
        let below = top + high + pt(7.0);
        let wraps: Vec<Label> = self
            .labels
            .iter()
            .map(|t| small(t, band - pt(4.0)))
            .collect();
        let whole = self.labels.iter().zip(&wraps).all(|(t, l)| {
            l.rows.len() <= 3
                && t.split_whitespace()
                    .all(|w| small(w, f32::MAX).w <= band - pt(4.0))
        });
        let mut low = 0.0f32;
        if whole {
            for (i, l) in wraps.iter().enumerate() {
                pen.text(l, mid(i), below, Side::Center);
                low = low.max(l.h);
            }
        } else {
            let one: Vec<Label> = self.labels.iter().map(|t| small(t, pt(110.0))).collect();
            let widest = one.iter().map(|l| l.w).fold(0.0, f32::max) + pt(10.0);
            let every = (widest / band).ceil().max(1.0) as usize;
            for (i, l) in one.iter().enumerate().step_by(every) {
                pen.text(l, mid(i), below, Side::Center);
                low = low.max(l.h);
            }
        }
        if !self.x_title.is_empty() {
            let l = small(&self.x_title, w - left);
            pen.text(&l, (left + w) / 2.0, below + low + pt(4.0), Side::Center);
        }
    }

    /// Names at the left, bars to the right.
    fn lay(&self, pen: &mut Pen, top: f32, w: f32, bars: usize) {
        let ink = pen.ink;
        let pt = |v: f32| ink.pt(v);
        let small = |t: &str, max: f32| ink.label(t, 11.0, ink.soft(0.62), false, max);
        let names: Vec<Label> = self
            .labels
            .iter()
            .map(|t| ink.label(t, 11.5, ink.soft(0.82), false, w * 0.38))
            .collect();
        let left = names.iter().map(|l| l.w).fold(0.0, f32::max) + pt(10.0);
        let (lo, hi) = self.span();
        let (lo, hi, step) = ticks(lo, hi, if w < pt(340.0) { 3 } else { 5 });
        let count = ((hi - lo) / step).round() as usize;
        let right = w - pt(30.0);
        let x = |v: f64| left + (right - left) * ((v - lo) / (hi - lo)) as f32;
        let thick = if bars > 1 { pt(11.0) } else { pt(16.0) };
        let mut top = top;
        if !self.x_title.is_empty() {
            let l = small(&self.x_title, w);
            pen.text(&l, 0.0, top, Side::Left);
            top += l.h + pt(6.0);
        }
        let rows: Vec<f32> = names
            .iter()
            .map(|l| l.h.max(thick * bars as f32) + pt(9.0))
            .collect();
        let high: f32 = rows.iter().sum();
        for i in 0..=count {
            let v = lo + i as f64 * step;
            let at = x(v).round();
            let color = ink.soft(if v.abs() < step * 1e-6 { 0.3 } else { 0.1 });
            pen.bar(
                Area::new(at, top, ink.pt(1.0).round().max(1.0), high),
                color,
            );
            let l = small(&written(v), f32::MAX);
            pen.text(&l, at, top + high + pt(5.0), Side::Center);
        }
        let zero = x(0.0f64.clamp(lo, hi)).round();
        let mut y = top;
        for (k, row) in rows.iter().enumerate() {
            let mid = y + row / 2.0;
            pen.text(
                &names[k],
                left - pt(10.0),
                mid - names[k].h / 2.0,
                Side::Right,
            );
            for (i, s) in self.series.iter().enumerate() {
                let Some(v) = s.values[k] else { continue };
                let from = (mid - thick * bars as f32 / 2.0 + thick * i as f32).round();
                let end = x(v).round();
                let gap = if bars > 1 { pt(1.0) } else { 0.0 };
                let (a, b) = (end.min(zero), end.max(zero));
                let at = Area::new(a, from + gap, b - a, thick - 2.0 * gap);
                if at.w >= 1.0 {
                    pen.bar(at, ink.series(i));
                }
                let l = ink.label(&written(v), 10.5, ink.soft(0.78), false, f32::MAX);
                let (at, side) = match v >= 0.0 {
                    true => (b + pt(5.0), Side::Left),
                    false => (a - pt(5.0), Side::Right),
                };
                if v >= 0.0 || at - l.w > left - pt(8.0) {
                    pen.bar(
                        Area::new(if v >= 0.0 { at } else { at - l.w }, from, l.w, thick),
                        ink.bg,
                    );
                    pen.text(&l, at, from + (thick - l.h) / 2.0, side);
                }
            }
            y += row;
        }
        if !self.y_title.is_empty() {
            let l = small(&self.y_title, w - left);
            let at = top + high + pt(22.0);
            pen.text(&l, (left + right) / 2.0, at, Side::Center);
        }
    }
}

fn dot(mid: P, r: f32) -> Vec<P> {
    arc(mid, r, r, 0.0, std::f32::consts::TAU)
}

/// A bar with its far corners rounded.
fn block(pen: &mut Pen, at: Area, color: u32, up: bool) {
    let r = pen.ink.pt(3.0).round().min((at.w / 2.0).floor()).min(at.h);
    if at.h < 1.0 {
        return;
    }
    pen.card(at, r, color, None);
    let y = if up { at.y + at.h - r } else { at.y };
    pen.bar(Area::new(at.x, y, at.w, r), color);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chart(text: &str) -> Option<Chart> {
        xy(&mermaid::source(text)?)
    }

    #[test]
    fn mermaid_charts_are_read() {
        let c = chart(
            "xychart-beta\n title \"Sales Revenue\"\n x-axis [jan, \"feb, 2\", mar]\n\
             y-axis \"Revenue (in $)\" 4000 --> 11000\n bar [5000, 6000, 7500]\n line \"avg\" [+1.3, .6, -2]",
        )
        .expect("read");
        assert_eq!(c.labels, ["jan", "feb, 2", "mar"]);
        assert_eq!(
            (c.y_title.as_str(), c.range),
            ("Revenue (in $)", Some((4000.0, 11000.0)))
        );
        assert_eq!(c.series[1].values, [Some(1.3), Some(0.6), Some(-2.0)]);
        assert_eq!(c.span(), (-2.0, 11000.0), "nothing is cut off");
        let c = chart("xychart-beta\nx-axis Hours 0 --> 10\nline [1, 2, 3]").expect("read");
        assert_eq!(
            (c.x_title.as_str(), c.labels.join(" ")),
            ("Hours", "0 5 10".into())
        );
        let p = pie(
            &mermaid::source("pie showData title Pets\n\"Dogs\" : 386\n\"Cats\": 85.5").unwrap(),
        )
        .expect("read");
        assert_eq!(
            (p.title.as_str(), p.values, p.slices.len()),
            ("Pets", true, 2)
        );
    }

    #[test]
    fn json_charts_are_read() {
        let j = |t: &str| json(t);
        let Some(Any::Chart(c)) = j(
            r#"{"type":"line","title":"T","labels":[2024,"b"],"series":[{"name":"s","values":[1,null]}]}"#,
        ) else {
            panic!("a chart");
        };
        assert_eq!(c.labels, ["2024", "b"]);
        assert_eq!(c.series[0].values, [Some(1.0), None]);
        assert!(matches!(
            j(r#"{"type":"pie","labels":["a","b"],"series":[{"values":[1,2]}]}"#),
            Some(Any::Pie(_))
        ));
        for t in [
            r#"{"type":"radar","labels":["a"],"series":[{"values":[1]}]}"#,
            r#"{"type":"bar","stacked":true,"labels":["a"],"series":[{"values":[1]}]}"#,
            r#"{"type":"bar","labels":["a"],"series":[{"values":[1,2]}]}"#,
            r#"{"type":"bar","labels":[],"series":[]}"#,
            r#"{"type":"pie","labels":["a"],"series":[{"values":[-1]}]}"#,
            r#"{"type":"bar","labels":["a"],"series":[{"values":[1e300]}]}"#,
            "not json",
        ] {
            assert!(j(t).is_none(), "{t}");
        }
    }

    #[test]
    fn what_is_not_known_is_no_chart() {
        for t in [
            "xychart-beta\nscatter [1, 2]",
            "xychart-beta\nbar [1, x]",
            "xychart-beta\nbar [1, 2]\nline [1]",
            "xychart-beta horizontal\nline [1]",
            "xychart-beta",
        ] {
            assert!(chart(t).is_none(), "{t}");
        }
        for t in [
            "pie\nDogs : 3",
            "pie\n\"Dogs\" : -3",
            "pie\n\"a\" : 0",
            "pie",
        ] {
            assert!(pie(&mermaid::source(t).unwrap()).is_none(), "{t}");
        }
    }

    #[test]
    fn numbers_are_short() {
        let all = [0.0, 0.25, 12.5, 11000.0, 1234.5, 1_234_567.0, -4200.0, 2e9].map(written);
        assert_eq!(
            all,
            [
                "0", "0.25", "12.5", "11,000", "1,234.5", "1.23M", "-4,200", "2B"
            ]
        );
        assert_eq!(ticks(0.0, 97.0, 5), (0.0, 100.0, 20.0));
        assert_eq!(ticks(-3.0, 45.0, 5), (-10.0, 50.0, 10.0));
    }
}
