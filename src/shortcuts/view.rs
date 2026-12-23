//! Draws Settings > Shortcuts: a search field, what to show, then the
//! commands in groups with their keys as buttons.

use super::{Change, Filter, Line, Page, Recording, Row, built_in, label};
use crate::chrome::{Painter, Style, command_symbol};
use crate::engine::action::Action;
use crate::engine::layout::Rect;
use crate::engine::render::mix;
use crate::sidebar::Tone;
use crate::symbols::Weight;

/// The section as it is now.
pub struct List<'a> {
    pub page: &'a Page,
    pub rows: &'a [Row],
    pub shown: &'a [usize],
    pub lines: &'a [Line],
    /// What is wrong in the file with the keys.
    pub problem: Option<&'a str>,
}

/// What a click does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    Row(usize),
    /// Key `1` of row `0` gets another; past its last: one more.
    Change(usize, usize),
    Show(Filter),
    /// The next key pressed is looked up.
    LookUp,
    Clear,
    /// The key that is asked about is taken.
    Take,
    Remove,
    Restore,
    Cancel,
    OpenFile,
}

/// Draws the section; returns how many lines of the list fit.
pub fn draw<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    list: &List,
    selected: usize,
    hit: &dyn Fn(Hit) -> H,
) -> usize {
    let (c, ch, px) = (p.c, p.ch(), p.px());
    let row_h = ch + ch * 2 / 3;
    let y = search_bar(p, area, row_h, list, hit);
    let hint_h = ch + ch / 2;
    hint(
        p,
        Rect {
            y,
            h: hint_h,
            ..area
        },
        list,
        hit,
    );
    let top = y + hint_h;
    let room = ((area.y + area.h).saturating_sub(top) / row_h).max(1);
    if list.shown.is_empty() {
        let page = list.page;
        let none = match page.filter {
            _ if page.key.is_some() => "Nothing has this key",
            Filter::Changed if page.query.query.is_empty() => "No key is changed",
            _ => "No command like this",
        };
        p.label(area.x, top, row_h * 2, none, c.dim, Style::Body, area.w);
        return room;
    }
    let first = list.page.scroll.min(list.lines.len().saturating_sub(room));
    let visible = &list.lines[first..list.lines.len().min(first + room)];
    let line = |n: usize| Rect {
        y: top + n * row_h,
        h: row_h,
        ..area
    };
    // Each group's rows stand on a card of their own.
    let card = mix(c.chrome, c.fg, 0.05);
    let is_row = |l: &Line| matches!(l, Line::Row(_));
    let mut n = 0;
    for part in visible.chunk_by(|a, b| is_row(a) == is_row(b)) {
        if is_row(&part[0]) {
            let h = part.len() * row_h;
            p.round(Rect { h, ..line(n) }, px * 10, card);
        }
        n += part.len();
    }
    for (n, l) in visible.iter().enumerate() {
        match l {
            Line::Group(name) => {
                let r = line(n);
                let x = r.x + px * 2;
                p.label(x, r.y + px * 2, r.h, name, c.dim, Style::Caption, r.w);
            }
            Line::Row(i) => {
                let row = &list.rows[list.shown[*i]];
                let under = n > 0 && is_row(&visible[n - 1]);
                command(p, line(n), row, *i, *i == selected, under, list.page, hit);
            }
        }
    }
    room
}

/// The search field and what to show; returns where the next line starts.
fn search_bar<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    h: usize,
    list: &List,
    hit: &dyn Fn(Hit) -> H,
) -> usize {
    let (c, cw, ch, px) = (p.c, p.cw(), p.ch(), p.px());
    let page = list.page;
    let counts = page.counts(list.rows);
    let names: Vec<String> = Filter::ALL
        .iter()
        .zip(counts)
        .map(|(f, n)| format!("{} {n}", f.label()))
        .collect();
    let widths: Vec<usize> = names
        .iter()
        .map(|n| p.label_w(n, Style::Body) + px * 20)
        .collect();
    let chips: usize = widths.iter().sum();
    // A narrow window has them on a line of their own.
    let beside = area.w >= chips + px * 10 + cw * 20;
    let field = Rect {
        w: match beside {
            true => area.w - chips - px * 10,
            false => area.w,
        },
        h,
        ..area
    };
    let fill = mix(c.chrome, c.fg, 0.08);
    p.round(field, h / 2, fill);
    let looking = matches!(&page.recording, Some(Recording { action: None, .. }));
    if looking {
        p.ring(field, h / 2, px * 2, c.tint, fill);
    }
    let s = p.symbol_px();
    p.symbol(
        "magnifyingglass",
        field.x + px * 12,
        field.y + (h - s) / 2,
        s,
        c.dim,
        Weight::Medium,
    );
    let x = field.x + px * 12 + s + px * 8;
    let size = ch + ch / 4;
    let by = field.y + (h - size) / 2;
    let bx = (field.x + field.w).saturating_sub(size + px * 8);
    let room = bx.saturating_sub(x + px * 6);
    if let Some(key) = &page.key {
        let text = label(key);
        let w = (p.label_w(&text, Style::Body) + px * 16).min(room);
        let kh = ch + px * 4;
        let r = Rect {
            x,
            y: field.y + (h - kh) / 2,
            w,
            h: kh,
        };
        p.round(r, p.radius(), mix(fill, c.fg, 0.14));
        p.label(x + px * 8, r.y, kh, &text, c.fg, Style::Body, w);
    } else {
        let query = &page.query.query;
        let cursor = page.query.cursor.min(query.len());
        if looking || query.is_empty() {
            let text = match looking {
                true => "Press the keys to look up",
                false => "Search by name or keys",
            };
            p.label(x, field.y, h, text, c.dim, Style::Body, room);
        }
        if !looking {
            // Long text shows the part before the caret.
            let starts: Vec<usize> = query[..cursor].char_indices().map(|(i, _)| i).collect();
            let skip =
                starts.partition_point(|s| p.label_w(&query[*s..cursor], Style::Body) > room);
            let from = starts.get(skip).copied().unwrap_or(cursor);
            p.label(x, field.y, h, &query[from..], c.fg, Style::Body, room);
            let caret = Rect {
                x: x + p.label_w(&query[from..cursor], Style::Body),
                y: field.y + (h - ch) / 2,
                w: px * 2,
                h: ch,
            };
            if page.recording.is_none() {
                p.fill(caret, c.tint);
            }
        }
    }
    let empty = page.key.is_none() && page.query.query.is_empty() && !looking;
    let (symbol, mark, does) = match empty {
        true => ("keyboard", "⌨", Hit::LookUp),
        false => ("xmark.circle.fill", "×", Hit::Clear),
    };
    p.icon_button(bx, by, size, symbol, mark, c.dim, hit(does));
    // What to show.
    let y = if beside { area.y } else { area.y + h + px * 4 };
    let mut x = match beside {
        true => area.x + area.w - chips,
        false => area.x,
    };
    for ((f, name), w) in Filter::ALL.iter().zip(&names).zip(widths) {
        let w = w.min((area.x + area.w).saturating_sub(x));
        let r = Rect { x, y, w, h };
        let on = page.filter == *f;
        if on {
            p.round(r, h / 2, mix(c.chrome, c.fg, 0.16));
        } else if p.hovered(r) {
            p.round(r, h / 2, c.hover);
        }
        let ink = if on { c.fg } else { c.dim };
        p.label(x + px * 10, y, h, name, ink, Style::Body, w);
        p.hit(r, hit(Hit::Show(*f)));
        x += w;
    }
    y + h
}

/// The line over the list: which keys do what, or what is wrong.
fn hint<H: Clone>(p: &mut Painter<H>, r: Rect, list: &List, hit: &dyn Fn(Hit) -> H) {
    let c = p.c;
    let alert = c.tone(Tone::Alert);
    let (text, ink) = match (&list.page.recording, list.problem) {
        (
            Some(Recording {
                asks: Some((_, clash)),
                ..
            }),
            _,
        ) => (clash.words(), alert),
        (Some(Recording { action: None, .. }), _) => ("esc cancel".into(), c.dim),
        (Some(rec), _) => {
            let mut row = list.rows.iter();
            let changed = row.any(|r| r.changed && Some(&r.action) == rec.action.as_ref());
            let does = [
                rec.old.is_some().then_some("⌫ no key"),
                changed.then_some("⇥ built-in keys"),
                Some("esc cancel"),
            ];
            let does: Vec<&str> = does.into_iter().flatten().collect();
            (does.join("\u{2003} "), c.dim)
        }
        (None, Some(problem)) => {
            p.hit(r, hit(Hit::OpenFile));
            (problem.to_string(), alert)
        }
        (None, None) => ("↵ change the key\u{2003} ⇧↵ add one more".into(), c.dim),
    };
    let px = p.px();
    p.label(r.x + px * 2, r.y, r.h, &text, ink, Style::Caption, r.w);
}

/// A command: its symbol, name and keys.
#[allow(clippy::too_many_arguments)]
fn command<H: Clone>(
    p: &mut Painter<H>,
    r: Rect,
    row: &Row,
    at: usize,
    selected: bool,
    under: bool,
    page: &Page,
    hit: &dyn Fn(Hit) -> H,
) {
    let (c, cw, ch, px) = (p.c, p.cw(), p.ch(), p.px());
    let hovered = p.hovered(r);
    if selected {
        p.round_alpha(r, px * 10, c.fg, 18);
    } else if hovered {
        p.round_alpha(r, px * 10, c.fg, 9);
    }
    if under {
        let line = Rect {
            x: r.x + px * 14,
            w: r.w.saturating_sub(px * 28),
            h: px,
            ..r
        };
        p.fill(line, mix(c.chrome, c.fg, 0.1));
    }
    p.hit(r, hit(Hit::Row(at)));
    let s = p.symbol_px();
    let x = r.x + px * 12;
    let ink = if row.keys.is_empty() { c.dim } else { c.fg };
    let sy = r.y + (r.h - s) / 2;
    p.symbol(command_symbol(&row.title), x, sy, s, c.dim, Weight::Regular);
    let x = x + s + px * 10;
    let mut right = r.x + r.w - px * 10;
    let recording = page.recording.as_ref();
    let recording = recording.filter(|rec| rec.action.as_deref() == Some(&row.action));
    let plain = mix(c.chrome, c.fg, 0.15);
    let least = x + cw * 6;
    let mut capsule = |p: &mut Painter<H>, text: &str, colors: (u32, u32), does: Option<Hit>| {
        right = capsule_at(p, r, least..right, text, colors, does.map(hit));
    };
    if let Some(rec) = recording {
        capsule(p, "Cancel", (plain, c.fg), Some(Hit::Cancel));
        match &rec.asks {
            Some((change, clash)) => {
                let strong = (c.tint, c.on_tint);
                if clash.can_take() {
                    capsule(p, "Use It Here", strong, Some(Hit::Take));
                }
                let keys = match change {
                    Change::Key(k) => label(k),
                    _ => builtin_label(&row.action),
                };
                let alert = c.tone(Tone::Alert);
                capsule(p, &keys, (mix(c.chrome, alert, 0.25), alert), None);
            }
            None => {
                if row.changed {
                    capsule(p, "Built-in", (plain, c.fg), Some(Hit::Restore));
                }
                if rec.old.is_some() {
                    capsule(p, "No Key", (plain, c.fg), Some(Hit::Remove));
                }
                let soft = mix(c.chrome, c.tint, 0.3);
                capsule(p, "Press the new keys", (soft, c.fg), None);
            }
        }
    } else {
        // One more key: its room is kept, so nothing jumps under the mouse.
        let size = ch + ch / 4;
        right = right.saturating_sub(size);
        let more = (!row.keys.is_empty() && (selected || hovered)).then_some(right);
        right = right.saturating_sub(px * 4);
        let mut button = |p: &mut Painter<H>, text: &str, does: Hit| {
            right = capsule_at(p, r, least..right, text, (plain, c.fg), Some(hit(does)));
        };
        for (n, b) in row.keys.iter().enumerate().rev() {
            let global = if b.prefix.contains("global:") {
                " everywhere"
            } else {
                ""
            };
            let text = format!("{}{global}", label(&b.keys));
            button(p, &text, Hit::Change(at, n));
        }
        if row.keys.is_empty() {
            if selected || hovered {
                button(p, "Set a Key", Hit::Change(at, 0));
            } else if let Some((key, does)) = row.lost.first() {
                let text = format!("{key} is now {does}");
                let w = p.label_w(&text, Style::Caption);
                if right > least + w {
                    p.label(right - w, r.y, r.h, &text, c.dim, Style::Caption, w + 1);
                    right -= w + px * 6;
                }
            }
        }
        if let Some(x) = more {
            let y = r.y + (r.h - size) / 2;
            let add = hit(Hit::Change(at, row.keys.len()));
            p.icon_button(x, y, size, "plus", "+", c.dim, add);
        }
    }
    let mut x = x;
    if row.changed {
        let d = px * 6;
        let dot = Rect {
            x,
            y: r.y + (r.h - d) / 2,
            w: d,
            h: d,
        };
        p.round(dot, d / 2, c.tint);
        x += d + px * 6;
    }
    let room = right.saturating_sub(x);
    p.label(x, r.y, r.h, &row.title, ink, Style::Body, room);
}

/// A button (or, without `does`, a label) in row `r` that ends where `room`
/// ends; left out when it needs more. Returns where the next one ends.
fn capsule_at<H: Clone>(
    p: &mut Painter<H>,
    r: Rect,
    room: std::ops::Range<usize>,
    text: &str,
    (fill, ink): (u32, u32),
    does: Option<H>,
) -> usize {
    let (ch, px) = (p.ch(), p.px());
    let w = p.label_w(text, Style::Body) + px * 16;
    if room.end < room.start + w {
        return room.end;
    }
    let h = ch + px * 4;
    let b = Rect {
        x: room.end - w,
        y: r.y + (r.h - h) / 2,
        w,
        h,
    };
    let over = does.is_some() && p.hovered(b);
    let fill = if over { mix(fill, p.c.fg, 0.15) } else { fill };
    p.round(b, p.radius(), fill);
    p.label(b.x + px * 8, b.y, h, text, ink, Style::Body, w);
    if let Some(does) = does {
        p.hit(b, does);
    }
    b.x.saturating_sub(px * 6)
}

fn builtin_label(action: &str) -> String {
    let keys = Action::parse(action)
        .map(|a| built_in(&a))
        .unwrap_or_default();
    keys.iter().map(|k| label(k)).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::Colors;
    use crate::config::Theme;
    use crate::engine::keybind::parse_keys;
    use crate::engine::render::{Frame, Renderer};
    use crate::shortcuts::{Clash, Files, lines, rows};

    /// ⌘T clears the screen instead of opening a tab.
    fn changed() -> Vec<Row> {
        let commands: Vec<(String, Action)> = crate::palette::entries()
            .into_iter()
            .map(|(t, a)| (t.to_string(), a))
            .collect();
        let mut files = Files::default();
        files.change("clear_screen", None, Some(&parse_keys("super+t").unwrap()));
        rows(&commands, &files)
    }

    /// What can be clicked, drawn `columns` wide; nothing leaves the area.
    fn drawn(name: &str, rows: &[Row], page: &Page, selected: usize, columns: usize) -> Vec<Hit> {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * columns, r.ui_h * 30);
        let mut buf = vec![0u32; w * h];
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&Theme::ringmaster()),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let shown = page.shown(rows);
        let list = List {
            page,
            rows,
            shown: &shown,
            lines: &lines(rows, &shown),
            problem: None,
        };
        let area = Rect {
            x: 20,
            y: 20,
            w: w - 40,
            h: h - 40,
        };
        let room = draw(&mut p, area, &list, selected, &|h| h);
        assert!(room > 5, "{room} lines");
        for (r, hit) in &p.hits {
            let inside = r.x >= area.x && r.x + r.w <= area.x + area.w;
            assert!(inside && r.y + r.h <= area.y + area.h, "{hit:?} {r:?}");
        }
        let hits = p.hits.iter().map(|h| h.1).collect();
        crate::chrome::tests::snapshot(name, &buf, w, h);
        hits
    }

    #[test]
    fn rows_have_a_button_for_each_key_and_one_more() {
        let rows = changed();
        let page = Page::default();
        let at = |action: &str| rows.iter().position(|r| r.action == action).unwrap();
        let hits = drawn("shortcuts", &rows, &page, at("new_window"), 90);
        for want in [
            Hit::LookUp,
            Hit::Show(Filter::Changed),
            Hit::Row(at("new_window")),
            Hit::Change(at("new_window"), 0),
            Hit::Change(at("new_window"), 1),
        ] {
            assert!(hits.contains(&want), "{want:?}");
        }
        // Buttons lie over their row.
        let place = |h: Hit| hits.iter().position(|x| *x == h).unwrap();
        let row = place(Hit::Row(at("new_window")));
        assert!(place(Hit::Change(at("new_window"), 0)) > row);
        // One that lost its key can get another.
        let hits = drawn("shortcuts_lost", &rows, &page, at("new_tab"), 90);
        assert!(hits.contains(&Hit::Change(at("new_tab"), 0)));
        drawn("shortcuts_narrow", &rows, &page, at("new_tab"), 40);
    }

    #[test]
    fn a_taken_key_is_only_used_after_a_yes() {
        let rows = changed();
        let new_window = rows.iter().position(|r| r.action == "new_window").unwrap();
        let recording = |asks| Page {
            recording: Some(Recording {
                action: Some("new_window".into()),
                old: Some(parse_keys("super+n").unwrap()),
                asks,
            }),
            ..Page::default()
        };
        let hits = drawn("shortcuts_record", &rows, &recording(None), new_window, 90);
        assert!(hits.contains(&Hit::Cancel) && hits.contains(&Hit::Remove));
        assert!(!hits.contains(&Hit::Take));
        let clash = Clash::Has {
            key: "⌘T".into(),
            title: "Clear Screen".into(),
        };
        let change = Change::Key(parse_keys("super+t").unwrap());
        let asked = recording(Some((change, clash)));
        let hits = drawn("shortcuts_taken", &rows, &asked, new_window, 90);
        assert!(hits.contains(&Hit::Take) && hits.contains(&Hit::Cancel));
    }
}
