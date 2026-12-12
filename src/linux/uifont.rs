//! Interface text on Linux: the same family as the terminal (`set_font`),
//! drawn by fontdue into an alpha mask, one glyph after another (no
//! kerning). Characters the family lacks come from the font fontconfig
//! picks for them. "system" (or a family that can't be found) is the
//! desktop's sans-serif.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use crate::engine::scene::Mask;
use crate::fc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Bold,
}

/// One line of text, ready to draw: its coverage and where its baseline is.
pub struct Line {
    pub mask: Arc<Mask>,
    /// Advance width in pixels (where the next text would start).
    pub width: usize,
    /// From the mask's top to the baseline.
    pub baseline: usize,
}

type Key = (String, u32, Weight);

/// The interface's faces: regular and bold.
struct Body {
    regular: Rc<fontdue::Font>,
    bold: Option<Rc<fontdue::Font>>,
}

const MAX_LINES: usize = 4096;

thread_local! {
    static LINES: RefCell<HashMap<Key, Option<Rc<Line>>>> = RefCell::new(HashMap::new());
    static FAMILY: RefCell<String> = const { RefCell::new(String::new()) };
    static BODY: RefCell<Option<Option<Rc<Body>>>> = const { RefCell::new(None) };
}

fn parse(data: &crate::engine::fonts::FontData) -> Option<Rc<fontdue::Font>> {
    fontdue::Font::from_bytes(
        data.bytes.as_slice(),
        fontdue::FontSettings {
            collection_index: data.index,
            ..fontdue::FontSettings::default()
        },
    )
    .ok()
    .map(Rc::new)
}

fn load(family: &str) -> Option<Rc<Body>> {
    let named = match family.to_lowercase().as_str() {
        "" | "system" | "sf pro" => None,
        _ => crate::engine::fonts::resolve(family).ok(),
    };
    if let Some(f) = named {
        return Some(Rc::new(Body {
            regular: parse(&f.regular)?,
            bold: f.bold.as_ref().and_then(parse),
        }));
    }
    let regular = fc::fontdue(&fc::family("sans-serif")?)?;
    let bold = fc::family("sans-serif:bold").and_then(|f| fc::fontdue(&f));
    Some(Rc::new(Body { regular, bold }))
}

fn body() -> Option<Rc<Body>> {
    if let Some(b) = BODY.with(|b| b.borrow().clone()) {
        return b;
    }
    let family = FAMILY.with(|f| f.borrow().clone());
    let made = load(&family).or_else(|| load(""));
    BODY.with(|b| *b.borrow_mut() = Some(made.clone()));
    made
}

/// Sets the interface's family (the terminal's `font_family`).
pub fn set_font(family: &str) {
    let family = family.trim().to_string();
    if FAMILY.with(|f| *f.borrow() == family) && BODY.with(|b| b.borrow().is_some()) {
        return;
    }
    FAMILY.with(|f| *f.borrow_mut() = family);
    BODY.with(|b| *b.borrow_mut() = None);
    LINES.with(|c| c.borrow_mut().clear());
}

/// Width of `s` in pixels (no drawing).
pub fn width(s: &str, px: f64, weight: Weight) -> usize {
    if s.is_empty() {
        return 0;
    }
    line(s, px, weight).map_or(0, |l| l.width)
}

/// `s` drawn at `px` (the font's size in pixels), cached.
pub fn line(s: &str, px: f64, weight: Weight) -> Option<Rc<Line>> {
    let key = (s.to_string(), (px * 4.0).round() as u32, weight);
    if let Some(hit) = LINES.with(|c| c.borrow().get(&key).cloned()) {
        return hit;
    }
    let made = rasterize(s, px as f32, weight).map(Rc::new);
    LINES.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= MAX_LINES {
            c.clear();
        }
        c.insert(key, made.clone());
    });
    made
}

fn rasterize(s: &str, px: f32, weight: Weight) -> Option<Line> {
    let body = body()?;
    let main = match weight {
        Weight::Bold => body.bold.clone().unwrap_or_else(|| body.regular.clone()),
        Weight::Regular => body.regular.clone(),
    };
    let lm = main.horizontal_line_metrics(px)?;
    let ascent = lm.ascent.ceil();
    let descent = (-lm.descent).ceil();
    // The font for each character: the body, else fontconfig's pick.
    let glyphs: Vec<(char, Rc<fontdue::Font>)> = s
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| {
            let f = if main.lookup_glyph_index(c) != 0 || c == ' ' {
                main.clone()
            } else {
                fc::for_char(c)
                    .and_then(|f| fc::fontdue(&f))
                    .unwrap_or_else(|| main.clone())
            };
            (c, f)
        })
        .collect();
    let advance: f32 = glyphs
        .iter()
        .map(|(c, f)| f.metrics(*c, px).advance_width)
        .sum();
    let width = advance.ceil().max(0.0) as usize;
    let w = width + 2;
    let h = (ascent + descent) as usize + 2;
    let baseline = ascent as usize + 1;
    let mut alpha = vec![0u8; w * h];
    let mut pen = 1.0f32;
    for (c, f) in &glyphs {
        let (m, bitmap) = f.rasterize(*c, px);
        let x0 = (pen + m.xmin as f32).round() as isize;
        let y0 = baseline as isize - m.ymin as isize - m.height as isize;
        for gy in 0..m.height {
            let y = y0 + gy as isize;
            if y < 0 || y >= h as isize {
                continue;
            }
            for gx in 0..m.width {
                let x = x0 + gx as isize;
                if x < 0 || x >= w as isize {
                    continue;
                }
                let d = &mut alpha[y as usize * w + x as usize];
                *d = (*d).max(bitmap[gy * m.width + gx]);
            }
        }
        pen += m.advance_width;
    }
    Some(Line {
        mask: Mask::new(w, h, alpha),
        width,
        baseline,
    })
}

/// The longest start of `s` that fits in `max` pixels, with "…" when cut.
pub fn fit(s: &str, px: f64, weight: Weight, max: usize) -> String {
    if s.chars().count() <= 1 || width(s, px, weight) <= max {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let cut: String = chars[..mid].iter().collect::<String>() + "…";
        if width(&cut, px, weight) <= max {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo == 0 {
        return String::new();
    }
    chars[..lo]
        .iter()
        .collect::<String>()
        .trim_end()
        .to_string()
        + "…"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_and_measures_in_the_terminal_family() {
        set_font("JetBrains Mono");
        let l = line("Spaces", 26.0, Weight::Regular).expect("drawn");
        assert!(l.mask.data.iter().any(|&a| a > 200), "ink");
        assert!(l.baseline > 10 && l.baseline < l.mask.h);
        assert_eq!(
            width("iiii", 26.0, Weight::Regular),
            width("MMMM", 26.0, Weight::Regular),
            "monospace"
        );
        assert!(width("Spaces", 26.0, Weight::Bold) >= l.width);
        assert_eq!(width("", 26.0, Weight::Regular), 0);
        let cut = fit("a fairly long space name", 26.0, Weight::Regular, 120);
        assert!(cut.ends_with('…'));
        assert!(width(&cut, 26.0, Weight::Regular) <= 120);
    }
}
