//! Interface text in the system font (SF Pro), drawn by CoreText into an
//! alpha mask. The terminal keeps its own monospaced font; only Ringmaster's
//! interface (sidebar, tab row, menus, settings) uses this. CoreText picks
//! fallback fonts for symbols SF Pro lacks.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use objc2_core_foundation::{CFAttributedString, CFDictionary, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetData, CGContext, CGImageAlphaInfo,
};
use objc2_core_text::{CTFont, CTFontUIFontType, CTLine, kCTFontAttributeName};

use crate::engine::scene::Mask;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    /// Section headings, the current item, buttons.
    Bold,
}

/// One line of text, ready to draw: its coverage and where its baseline is.
pub struct Line {
    pub mask: Rc<Mask>,
    /// Advance width in pixels (where the next text would start).
    pub width: usize,
    /// From the mask's top to the baseline.
    pub baseline: usize,
}

type Key = (String, u32, Weight);

thread_local! {
    static LINES: RefCell<HashMap<Key, Option<Rc<Line>>>> = RefCell::new(HashMap::new());
    static FONTS: RefCell<HashMap<(u32, Weight), CFRetained<CTFont>>> = RefCell::new(HashMap::new());
}

/// Lines kept before the cache starts over (labels change slowly; clocks
/// and spinners make new ones every second).
const MAX_LINES: usize = 4000;

fn font(px: f64, weight: Weight) -> Option<CFRetained<CTFont>> {
    let key = ((px * 4.0).round() as u32, weight);
    FONTS.with(|f| {
        if let Some(font) = f.borrow().get(&key) {
            return Some(font.clone());
        }
        let kind = match weight {
            Weight::Regular => CTFontUIFontType::System,
            Weight::Bold => CTFontUIFontType::EmphasizedSystem,
        };
        // SAFETY: a plain constructor; None language = the user's.
        let font = unsafe { CTFont::new_ui_font_for_language(kind, px, None) }?;
        f.borrow_mut().insert(key, font.clone());
        Some(font)
    })
}

fn ct_line(s: &str, px: f64, weight: Weight) -> Option<CFRetained<CTLine>> {
    let font = font(px, weight)?;
    // SAFETY: a static CoreText key.
    let key: &CFString = unsafe { kCTFontAttributeName };
    let attrs: CFRetained<CFDictionary<CFString, CFType>> =
        CFDictionary::from_slices(&[key], &[font.as_ref() as &CFType]);
    let string = CFString::from_str(s);
    // SAFETY: valid string and attribute dictionary.
    let attributed =
        unsafe { CFAttributedString::new(None, Some(&string), Some(attrs.as_opaque())) }?;
    // SAFETY: a valid attributed string.
    Some(unsafe { CTLine::with_attributed_string(&attributed) })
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
    let made = rasterize(s, px, weight).map(Rc::new);
    LINES.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= MAX_LINES {
            c.clear();
        }
        c.insert(key, made.clone());
    });
    made
}

fn rasterize(s: &str, px: f64, weight: Weight) -> Option<Line> {
    let line = ct_line(s, px, weight)?;
    let (mut ascent, mut descent, mut leading) = (0.0, 0.0, 0.0);
    // SAFETY: three valid out pointers.
    let advance = unsafe { line.typographic_bounds(&mut ascent, &mut descent, &mut leading) };
    let width = advance.ceil().max(0.0) as usize;
    // One pixel of room on each side for antialiasing that overhangs.
    let w = width + 2;
    let h = (ascent + descent).ceil() as usize + 2;
    if w == 0 || h == 0 {
        return None;
    }
    // SAFETY: null data = CoreGraphics owns the buffer; one byte a pixel.
    let ctx = unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            w,
            h,
            8,
            w,
            None,
            CGImageAlphaInfo::Only.0,
        )
    }?;
    CGContext::set_should_antialias(Some(&ctx), true);
    CGContext::set_should_smooth_fonts(Some(&ctx), false);
    CGContext::set_gray_fill_color(Some(&ctx), 0.0, 1.0);
    let base_from_bottom = descent.ceil() + 1.0;
    CGContext::set_text_position(Some(&ctx), 1.0, base_from_bottom);
    // SAFETY: a live line into a live context.
    unsafe { line.draw(&ctx) };
    let data = CGBitmapContextGetData(Some(&ctx)) as *const u8;
    if data.is_null() {
        return None;
    }
    // SAFETY: the context's buffer is w*h bytes, rows top-down, alive
    // while `ctx` is.
    let alpha = unsafe { std::slice::from_raw_parts(data, w * h) }.to_vec();
    Some(Line {
        mask: Mask::new(w, h, alpha),
        width,
        baseline: h - base_from_bottom as usize,
    })
}

/// The longest start of `s` that fits in `max` pixels, with "…" when cut.
pub fn fit(s: &str, px: f64, weight: Weight, max: usize) -> String {
    // One mark (−, +, ×, a spinner) is never cut: it is its own label.
    if s.chars().count() <= 1 || width(s, px, weight) <= max {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    // Binary search on how many characters stay.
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
    fn draws_and_measures_sf_text() {
        let l = line("Spaces", 26.0, Weight::Regular).expect("drawn");
        assert!(
            l.width > 40 && l.width < 26 * 6,
            "proportional: {}",
            l.width
        );
        assert!(l.mask.data.iter().any(|&a| a > 200), "ink");
        assert!(l.baseline > 10 && l.baseline < l.mask.h);
        let bold = width("Spaces", 26.0, Weight::Bold);
        assert!(bold >= l.width, "bold is no narrower");
        assert!(width("iiii", 26.0, Weight::Regular) < width("MMMM", 26.0, Weight::Regular));
        assert_eq!(width("", 26.0, Weight::Regular), 0);
    }

    #[test]
    fn fits_with_an_ellipsis() {
        let s = "a fairly long space name";
        assert_eq!(fit(s, 26.0, Weight::Regular, 10_000), s);
        let cut = fit(s, 26.0, Weight::Regular, 120);
        assert!(cut.ends_with('…') && cut.len() < s.len(), "{cut}");
        assert!(width(&cut, 26.0, Weight::Regular) <= 120);
        assert_eq!(fit(s, 26.0, Weight::Regular, 1), "");
        assert_eq!(fit("−", 26.0, Weight::Regular, 1), "−", "one mark stays");
    }
}
