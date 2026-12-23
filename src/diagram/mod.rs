//! Diagrams and charts in agents' answers: Mermaid's flowcharts, sequence
//! and state diagrams, pies and xy charts, and charts written as a small
//! JSON (`chart` blocks). Text in, a `Picture` of boxes, lines and words
//! out, the same for the same text; `paint` puts it on the screen. What
//! isn't known here gives no picture: then the code is shown.

mod chart;
mod flow;
mod graph;
mod layered;
mod mermaid;
mod sequence;
mod shape;
mod state;

use std::cell::RefCell;
use std::rc::Rc;

pub use shape::{Ink, Picture};

use crate::chat::page::Area;
use crate::chat::{text, view};
use crate::chrome::Painter;
use crate::engine::layout::Rect;
use shape::{Item, Piece};

/// Longer texts, and those with more lines, stay code.
const TEXT: usize = 20_000;
const LINES: usize = 1200;
/// Bigger pictures than this many points on a side say nothing.
const SIDE: f32 = 12_000.0;
/// A picture wider than its place gets smaller, but not less than this:
/// then it can be moved sideways.
const SMALLEST: f32 = 0.7;

enum Drawing {
    Graph(graph::Graph),
    Sequence(sequence::Sequence),
    Chart(chart::Chart),
    Pie(chart::Pie),
}

/// Whether code of this language may be a picture.
pub fn is_drawn(lang: &str) -> bool {
    matches!(kind(lang).as_str(), "mermaid" | "chart")
}

fn kind(lang: &str) -> String {
    let word = lang.split_whitespace().next().unwrap_or("");
    word.to_lowercase()
}

/// The drawing, and the title that stands before a Mermaid diagram.
fn parse(lang: &str, text: &str) -> Option<(Drawing, String)> {
    if text.len() > TEXT || text.lines().count() > LINES {
        return None;
    }
    if kind(lang) == "chart" {
        let drawing = match chart::json(text)? {
            chart::Any::Chart(c) => Drawing::Chart(c),
            chart::Any::Pie(p) => Drawing::Pie(p),
        };
        return Some((drawing, String::new()));
    }
    if kind(lang) != "mermaid" {
        return None;
    }
    let mut s = mermaid::source(text)?;
    let (word, _) = mermaid::word(s.lines.first()?);
    Some(match word.trim_end_matches(';') {
        "graph" | "flowchart" | "flowchart-elk" => (Drawing::Graph(flow::parse(&s)?), s.title),
        "stateDiagram" | "stateDiagram-v2" => (Drawing::Graph(state::parse(&s)?), s.title),
        "sequenceDiagram" => {
            let d = sequence::parse(&s)?;
            if !d.title.is_empty() {
                s.title = d.title.clone();
            }
            (Drawing::Sequence(d), s.title)
        }
        // These have a title of their own.
        "pie" => (Drawing::Pie(chart::pie(&s)?), String::new()),
        "xychart" | "xychart-beta" => (Drawing::Chart(chart::xy(&s)?), String::new()),
        _ => return None,
    })
}

fn draw(d: &Drawing, title: &str, ink: Ink, room: f32) -> Option<Picture> {
    let p = match d {
        Drawing::Graph(g) => g.draw(ink)?,
        Drawing::Sequence(s) => s.draw(ink),
        Drawing::Chart(c) => c.draw(ink, room),
        Drawing::Pie(p) => p.draw(ink, room),
    };
    let most = SIDE * ink.u;
    let fine = |v: f32| v.is_finite() && v > 0.0 && v <= most;
    if !fine(p.w) || !fine(p.h) {
        return None;
    }
    let l = ink.label(title, 13.0, ink.fg, true, p.w.max(ink.pt(260.0)));
    if l.h == 0.0 {
        return Some(p);
    }
    let mut p = p;
    let mut pen = shape::Pen::new(ink);
    pen.text(&l, p.w / 2.0, -l.h - ink.pt(12.0), shape::Side::Center);
    pen.items.append(&mut p.items);
    Some(Picture::of(pen.items))
}

#[derive(Clone, PartialEq)]
struct Key {
    lang: String,
    text: String,
    /// The room in pixels, the size of a point, colors and font.
    look: (u32, u32, [u32; 3], [u32; 16], u64),
}

/// So many pictures are kept, also what gave none.
const KEPT: usize = 48;

type Kept = Vec<(Key, Option<Rc<Picture>>)>;

thread_local! {
    static KEEP: RefCell<Kept> = const { RefCell::new(Vec::new()) };
}

/// The picture of a block of code in a place `room` pixels wide; it may be
/// wider when it wouldn't be readable else. None: show the code.
pub fn picture(lang: &str, text: &str, ink: Ink, room: f32) -> Option<Rc<Picture>> {
    if !is_drawn(lang) {
        return None;
    }
    let key = Key {
        lang: kind(lang),
        text: text.into(),
        look: (
            room.to_bits(),
            ink.u.to_bits(),
            [ink.bg, ink.fg, ink.tint],
            ink.palette,
            crate::uifont::epoch(),
        ),
    };
    let found = KEEP.with(|k| {
        let mut k = k.borrow_mut();
        let at = k.iter().position(|(o, _)| *o == key)?;
        // The last used ones are at the end.
        let one = k.remove(at);
        let p = one.1.clone();
        k.push(one);
        Some(p)
    });
    if let Some(p) = found {
        return p;
    }
    let p = made(lang, text, ink, room).map(Rc::new);
    KEEP.with(|k| {
        let mut k = k.borrow_mut();
        if k.len() >= KEPT {
            k.remove(0);
        }
        k.push((key, p.clone()));
    });
    p
}

fn made(lang: &str, text: &str, ink: Ink, room: f32) -> Option<Picture> {
    let (d, title) = parse(lang, text)?;
    let p = draw(&d, &title, ink, room)?;
    if p.w <= room {
        return Some(p);
    }
    let less = (room / p.w * 0.985).max(SMALLEST);
    let ink = Ink {
        u: ink.u * less,
        ..ink
    };
    draw(&d, &title, ink, room)
}

/// Draws a picture with its corner at (x, y), only what is in `clip`.
pub fn paint<H: Clone>(p: &mut Painter<H>, pic: &Picture, x: f32, y: f32, clip: Rect) {
    let was = p.clip.replace(clip);
    let clip = p.whole();
    let (left, top) = (clip.x as f32, clip.y as f32);
    let (right, end) = (left + clip.w as f32, top + clip.h as f32);
    let (x, y) = (x.round(), y.round());
    for i in &pic.items {
        let a = i.area();
        let a = Area::new(x + a.x, y + a.y, a.w, a.h);
        if a.x >= right || a.y >= end || a.x + a.w <= left || a.y + a.h <= top {
            continue;
        }
        match i {
            Item::Card {
                radius, fill, edge, ..
            } => view::card(p, a, *radius, *fill, *edge),
            Item::Bar { color, .. } => view::round(p, a, 0.0, *color, 255),
            Item::Text { row, h, .. } => text::draw(p.frame, clip, row, a.x, a.y, *h),
            Item::Path(path) => {
                for piece in path.pieces() {
                    match piece {
                        Piece::Full { x: px, y: py, w, h } => {
                            let at =
                                Area::new(x + *px as f32, y + *py as f32, *w as f32, *h as f32);
                            view::round(p, at, 0.0, path.color, 255);
                        }
                        Piece::Mask { x: px, y: py, mask } => {
                            let (px, py) = (x as isize + *px as isize, y as isize + *py as isize);
                            p.frame.mask(clip, mask, px, py, path.color);
                        }
                    }
                }
            }
        }
    }
    p.clip = was;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Theme;

    fn ink() -> Ink {
        let t = Theme::ringmaster();
        Ink::new(&t, t.background, 0xd4a017, 2.0)
    }

    fn show(text: &str) -> Option<Picture> {
        made("mermaid", text, ink(), 1500.0)
    }

    const FLOW: &str = "flowchart TD\n A[Start] --> B{Is it valid?}\n B -->|yes| C[Save the order]\n\
        B -->|no| D[Show an error]\n D --> A\n subgraph Storage\n C --> E[(Database)]\n E --> F([Done])\n end\n\
        C --> C\n Storage --> G((End))";
    const SEQUENCE: &str = "sequenceDiagram\n participant A as Browser\n A->>+B: GET /cart\n\
        loop each item\n B->>B: price\n end\n B-->>-A: 200\n Note over A,B: Cached";

    /// Where the words of a picture are.
    fn words(p: &Picture) -> Vec<(String, Area)> {
        let mut out = Vec::new();
        for i in &p.items {
            if let Item::Text { row, .. } = i {
                out.push((row.text(), i.area()));
            }
        }
        out
    }

    #[test]
    fn words_never_lie_on_each_other() {
        for t in [FLOW, SEQUENCE] {
            let p = show(t).expect("a picture");
            let all = words(&p);
            assert!(all.len() > 5);
            for (i, (a, x)) in all.iter().enumerate() {
                assert!(x.x >= 0.0 && x.x + x.w <= p.w, "{a} is inside");
                for (b, y) in &all[i + 1..] {
                    let apart = x.x + x.w <= y.x
                        || y.x + y.w <= x.x
                        || x.y + x.h <= y.y
                        || y.y + y.h <= x.y;
                    assert!(apart, "{a} and {b}: {x:?} {y:?}");
                }
            }
        }
    }

    #[test]
    fn the_same_text_gives_the_same_picture() {
        let told = |p: &Picture| {
            let areas: Vec<_> = p.items.iter().map(Item::area).collect();
            format!("{} {} {areas:?} {:?}", p.w, p.h, p.words())
        };
        for t in [FLOW, SEQUENCE] {
            let (a, b) = (show(t).expect("one"), show(t).expect("two"));
            assert_eq!(told(&a), told(&b));
        }
    }

    #[test]
    fn a_wide_picture_gets_smaller_but_stays_readable() {
        let wide = made(
            "mermaid",
            "graph LR\nA[one] --> B[two] --> C[three]",
            ink(),
            4000.0,
        )
        .expect("a picture");
        let less = made(
            "mermaid",
            "graph LR\nA[one] --> B[two] --> C[three]",
            ink(),
            wide.w * 0.85,
        )
        .expect("a picture");
        assert!(less.w <= wide.w * 0.86, "{} {}", less.w, wide.w);
        let least = made(
            "mermaid",
            "graph LR\nA[one] --> B[two] --> C[three]",
            ink(),
            100.0,
        )
        .expect("a picture");
        assert!(least.w > wide.w * 0.6 && least.w < wide.w * 0.8);
    }

    #[test]
    fn other_code_is_not_drawn() {
        assert!(is_drawn("mermaid") && is_drawn("Chart") && !is_drawn("rust"));
        for t in [
            "classDiagram\nA <|-- B",
            "gantt\ntitle x",
            "erDiagram\nA ||--o{ B : has",
            "",
        ] {
            assert!(show(t).is_none(), "{t}");
        }
        let long = format!("graph TD\n{}", "A --> B\n".repeat(5000));
        assert!(show(&long).is_none());
        let many: String = (0..300).map(|i| format!("a{i} --> b{i}\n")).collect();
        assert!(show(&format!("graph TD\n{many}")).is_none());
    }

    /// Broken and mixed up texts give a picture or none, in good time.
    #[test]
    fn no_text_breaks_it() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let xy = "xychart-beta\ntitle \"T\"\nx-axis [a, b, c]\nbar [1, -2, 3]\nline [3, 2, 1]";
        let pie = "pie showData\ntitle P\n\"a\" : 3\n\"b\" : 0.01";
        let states = "stateDiagram-v2\n[*] --> A\nstate A {\n[*] --> b\nb --> [*]\n}\nA --> [*] : x\nnote right of A : n";
        let json = r#"{"type":"bar","title":"t","labels":["a","b"],"series":[{"name":"s","values":[1,null]}]}"#;
        let all = [FLOW, SEQUENCE, xy, pie, states, json];
        let odd = [
            "end",
            "-->",
            "[",
            "]",
            "{",
            "}",
            "\"",
            "|",
            ";",
            "&",
            "@{",
            "é",
            "\u{202e}",
            "%%{",
            "1e308",
            "-",
            "subgraph x\n",
            "\n",
            "loop\n",
            "<br>",
            "#35;",
            "\u{0}",
            "👩‍👩‍👧",
        ];
        let mut drawn = 0;
        for round in 0..600 {
            let lang = if round % 6 == 5 { "chart" } else { "mermaid" };
            let mut t: Vec<char> = all[round % 6].chars().collect();
            for _ in 0..next(4) {
                let (at, long) = (next(t.len()), next(12));
                match next(3) {
                    0 => drop(t.drain(at..(at + long).min(t.len()))),
                    1 => {
                        let piece: Vec<char> = odd[next(odd.len())].chars().collect();
                        t.splice(at..at, piece);
                    }
                    _ => {
                        let copy = t[at..(at + 6 * long).min(t.len())].to_vec();
                        let to = next(t.len());
                        t.splice(to..to, copy);
                    }
                }
                if t.is_empty() {
                    t.push('x');
                }
            }
            let text: String = t.into_iter().collect();
            let room = [90.0, 700.0, 1500.0][next(3)];
            drawn += usize::from(made(lang, &text, ink(), room).is_some());
        }
        assert!(drawn > 150, "some are still pictures: {drawn}");
    }

    #[test]
    fn a_big_tangle_ends_soon() {
        // Boxes in groups with links in all directions, up to the limits.
        let tangle = |groups: usize, links: usize| {
            let n = groups * 6;
            let mut t = String::from("flowchart LR\n");
            for g in 0..groups {
                t += &format!("subgraph g{g}\n");
                for i in 0..6 {
                    t += &format!("n{}[Box {i}]\n", g * 6 + i);
                }
                t += "end\n";
            }
            for i in 0..links {
                t += &format!("n{} -->|l{i}| n{}\n", i * 7 % n, (i * 31 + 5) % n);
            }
            for g in 1..groups {
                t += &format!("g{} --> g{g}\n", g - 1);
            }
            t
        };
        let start = std::time::Instant::now();
        assert!(show(&tangle(4, 30)).is_some());
        for (groups, links) in [(10, 60), (20, 150), (30, 350)] {
            let drawn = show(&tangle(groups, links)).is_some();
            eprintln!("{groups} groups: {drawn}, {:?}", start.elapsed());
        }
        assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
    }
}
