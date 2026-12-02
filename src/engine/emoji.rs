//! Color emoji: Apple Color Emoji drawn by CoreText into an RGBA bitmap
//! (fontdue only rasterizes outlines into alpha masks, so emoji would come
//! out as gray shapes or not at all).

use std::ptr::NonNull;

use objc2_core_foundation::{CFRetained, CFString, CGPoint, CGRect};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetData, CGColorSpace, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use objc2_core_text::{CTFont, CTFontOrientation};

/// Premultiplied 0xAARRGGBB pixels, `w`×`h`.
pub struct Bitmap {
    pub w: usize,
    pub h: usize,
    pub pixels: Vec<u32>,
}

pub struct Emoji {
    font: CFRetained<CTFont>,
}

/// Whether to draw `c` as a color emoji (when the text fonts lack it).
pub fn is_emoji(c: char) -> bool {
    matches!(c as u32,
        0x1F000..=0x1FAFF // emoticons, pictographs, transport, flags...
        | 0x2600..=0x27BF // misc symbols, dingbats
        | 0x2B00..=0x2BFF
        | 0x1FC00..=0x1FFFF)
}

impl Emoji {
    pub fn new() -> Emoji {
        let name = CFString::from_static_str("Apple Color Emoji");
        // SAFETY: null matrix = identity.
        let font = unsafe { CTFont::with_name(&name, 64.0, std::ptr::null()) };
        Emoji { font }
    }

    fn glyph(&self, c: char) -> Option<u16> {
        let mut utf16 = [0u16; 2];
        let units = c.encode_utf16(&mut utf16).len();
        let mut glyphs = [0u16; 2];
        // SAFETY: both arrays hold `units.len()` (≤ 2) elements.
        let ok = unsafe {
            self.font.glyphs_for_characters(
                NonNull::from(&mut utf16[0]),
                NonNull::from(&mut glyphs[0]),
                units as isize,
            )
        };
        (ok && glyphs[0] != 0).then_some(glyphs[0])
    }

    /// `c` drawn to fit (centered) in a `w`×`h` box, or None if Apple
    /// Color Emoji doesn't have it.
    pub fn rasterize(&self, c: char, w: usize, h: usize) -> Option<Bitmap> {
        if w == 0 || h == 0 {
            return None;
        }
        let mut glyph = self.glyph(c)?;
        let bounds = |font: &CTFont, glyph: &mut u16| -> CGRect {
            let mut rect = CGRect::default();
            // SAFETY: one glyph, one rect.
            unsafe {
                font.bounding_rects_for_glyphs(
                    CTFontOrientation::Default,
                    NonNull::from(glyph),
                    &mut rect,
                    1,
                );
            }
            rect
        };
        let b = bounds(&self.font, &mut glyph);
        if b.size.width <= 0.0 || b.size.height <= 0.0 {
            return None;
        }
        let fit = (w as f64 * 0.95 / b.size.width).min(h as f64 * 0.9 / b.size.height);
        let size = 64.0 * fit;
        // SAFETY: font copy at a new size.
        let font = unsafe { CTFont::with_name(&self.font.family_name(), size, std::ptr::null()) };
        let b = bounds(&font, &mut glyph);

        let space = CGColorSpace::new_device_rgb()?;
        let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
        // SAFETY: null data = CoreGraphics owns the buffer; sizes are ours.
        let ctx = unsafe {
            CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, w * 4, Some(&space), info)
        }?;
        let mut pos = CGPoint::new(
            (w as f64 - b.size.width) / 2.0 - b.origin.x,
            (h as f64 - b.size.height) / 2.0 - b.origin.y,
        );
        // SAFETY: one glyph at one position into a live context.
        unsafe {
            font.draw_glyphs(NonNull::from(&mut glyph), NonNull::from(&mut pos), 1, &ctx);
        }
        let data = CGBitmapContextGetData(Some(&ctx)) as *const u32;
        if data.is_null() {
            return None;
        }
        // SAFETY: the context's buffer is w*h 32-bit pixels, rows top-down
        // in memory, alive while `ctx` is.
        let pixels = unsafe { std::slice::from_raw_parts(data, w * h) }.to_vec();
        Some(Bitmap { w, h, pixels })
    }
}

impl Emoji {
    /// An emoji sequence (ZWJ family, flag, skin tone, keycap) shaped by
    /// CoreText into one picture, fit (centered) in `w`×`h`. None if
    /// Apple Color Emoji draws nothing for it.
    pub fn rasterize_text(&self, text: &str, w: usize, h: usize) -> Option<Bitmap> {
        use objc2_core_foundation::{CFAttributedString, CFDictionary, CFType};
        use objc2_core_text::{CTLine, kCTFontAttributeName};
        if w == 0 || h == 0 || text.is_empty() {
            return None;
        }
        let line_at = |size: f64| -> Option<CFRetained<CTLine>> {
            // SAFETY: null matrix = identity.
            let font =
                unsafe { CTFont::with_name(&self.font.family_name(), size, std::ptr::null()) };
            // SAFETY: a static CoreText key.
            let key: &CFString = unsafe { kCTFontAttributeName };
            let attrs: CFRetained<CFDictionary<CFString, CFType>> =
                CFDictionary::from_slices(&[key], &[font.as_ref() as &CFType]);
            let string = CFString::from_str(text);
            // SAFETY: valid string and attribute dictionary.
            let attributed =
                unsafe { CFAttributedString::new(None, Some(&string), Some(attrs.as_opaque())) }?;
            // SAFETY: a valid attributed string.
            Some(unsafe { CTLine::with_attributed_string(&attributed) })
        };
        let line = line_at(64.0)?;
        // SAFETY: bounds of a live line (no context needed).
        let b = unsafe { line.image_bounds(None) };
        if b.size.width <= 0.0 || b.size.height <= 0.0 {
            return None;
        }
        let fit = (w as f64 * 0.95 / b.size.width).min(h as f64 * 0.9 / b.size.height);
        let line = line_at(64.0 * fit)?;
        // SAFETY: as above.
        let b = unsafe { line.image_bounds(None) };
        let space = CGColorSpace::new_device_rgb()?;
        let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
        // SAFETY: null data = CoreGraphics owns the buffer; sizes are ours.
        let ctx = unsafe {
            CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, w * 4, Some(&space), info)
        }?;
        let x = (w as f64 - b.size.width) / 2.0 - b.origin.x;
        let y = (h as f64 - b.size.height) / 2.0 - b.origin.y;
        objc2_core_graphics::CGContext::set_text_position(Some(&ctx), x, y);
        // SAFETY: a live line into a live context.
        unsafe { line.draw(&ctx) };
        let data = CGBitmapContextGetData(Some(&ctx)) as *const u32;
        if data.is_null() {
            return None;
        }
        // SAFETY: the context's buffer is w*h 32-bit pixels, alive while
        // `ctx` is.
        let pixels = unsafe { std::slice::from_raw_parts(data, w * h) }.to_vec();
        pixels
            .iter()
            .any(|p| p >> 24 != 0)
            .then_some(Bitmap { w, h, pixels })
    }
}

/// Any character no bundled font has (⏺ ⏵ ⎿ ...): macOS picks a font for
/// it (CTFontCreateForString, the system cascade) and CoreText draws it.
/// Returns an alpha mask `w`×`h` with the glyph on the text baseline
/// (`baseline` px from the top), shrunk if it's wider than the cell.
/// None if only the Last Resort font (a box) has it.
pub fn rasterize_fallback(c: char, w: usize, h: usize, px: f64, baseline: usize) -> Option<Mask> {
    use objc2_core_foundation::CFRange;
    if w == 0 || h == 0 || c.is_control() || c.is_whitespace() {
        return None;
    }
    let base_name = CFString::from_static_str("Menlo");
    // SAFETY: null matrix = identity.
    let base = unsafe { CTFont::with_name(&base_name, px, std::ptr::null()) };
    let text = CFString::from_str(&c.to_string());
    let len = c.len_utf16() as isize;
    // SAFETY: the range covers the whole one-character string.
    let font = unsafe { base.for_string(&text, CFRange::new(0, len)) };
    // SAFETY: plain getter.
    let family = unsafe { font.family_name() }.to_string();
    if family.contains("LastResort") || family.contains("Last Resort") {
        return None;
    }
    let mut utf16 = [0u16; 2];
    c.encode_utf16(&mut utf16);
    let mut glyphs = [0u16; 2];
    // SAFETY: both arrays hold `len` (≤ 2) elements.
    let ok = unsafe {
        font.glyphs_for_characters(
            NonNull::from(&mut utf16[0]),
            NonNull::from(&mut glyphs[0]),
            len,
        )
    };
    if !ok || glyphs[0] == 0 {
        return None;
    }
    let mut glyph = glyphs[0];
    let mut rect = CGRect::default();
    // SAFETY: one glyph, one rect.
    let advance = unsafe {
        font.bounding_rects_for_glyphs(
            CTFontOrientation::Default,
            NonNull::from(&mut glyph),
            &mut rect,
            1,
        );
        let mut adv = objc2_core_foundation::CGSize::default();
        font.advances_for_glyphs(
            CTFontOrientation::Default,
            NonNull::from(&mut glyph),
            &mut adv,
            1,
        );
        adv.width
    };
    // Too wide or too tall for the cell: shrink it and center it.
    let fit = (w as f64 / advance.max(rect.size.width).max(1.0))
        .min(h as f64 / rect.size.height.max(1.0))
        .min(1.0);
    let (font, x, y) = if fit < 1.0 {
        // SAFETY: a copy of the font at a new size.
        let small = unsafe { font.copy_with_attributes(px * fit, std::ptr::null(), None) };
        let (bw, bh) = (rect.size.width * fit, rect.size.height * fit);
        let x = (w as f64 - bw) / 2.0 - rect.origin.x * fit;
        let y = (h as f64 - bh) / 2.0 - rect.origin.y * fit;
        (small, x, y)
    } else {
        let x = ((w as f64 - advance) / 2.0).max(0.0);
        (font, x, (h - baseline.min(h)) as f64)
    };
    let space = CGColorSpace::new_device_rgb()?;
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    // SAFETY: null data = CoreGraphics owns the buffer; sizes are ours.
    let ctx =
        unsafe { CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, w * 4, Some(&space), info) }?;
    let mut pos = CGPoint::new(x, y);
    // SAFETY: one glyph at one position into a live context.
    unsafe {
        font.draw_glyphs(NonNull::from(&mut glyph), NonNull::from(&mut pos), 1, &ctx);
    }
    let data = CGBitmapContextGetData(Some(&ctx)) as *const u32;
    if data.is_null() {
        return None;
    }
    // SAFETY: the context's buffer is w*h 32-bit pixels, alive with `ctx`.
    let pixels = unsafe { std::slice::from_raw_parts(data, w * h) };
    let alpha: Vec<u8> = pixels.iter().map(|p| (p >> 24) as u8).collect();
    alpha.iter().any(|&a| a > 0).then_some(Mask { w, h, alpha })
}

/// Coverage, `w`×`h`, rows top-down.
pub struct Mask {
    pub w: usize,
    pub h: usize,
    pub alpha: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_colored_emoji() {
        let e = Emoji::new();
        let bmp = e.rasterize('😀', 34, 37).expect("emoji");
        assert_eq!(bmp.pixels.len(), 34 * 37);
        // Some opaque pixel that isn't gray: real color.
        let colored = bmp.pixels.iter().any(|&p| {
            let (a, r, g, b) = (p >> 24, (p >> 16) & 0xff, (p >> 8) & 0xff, p & 0xff);
            a > 200 && (r as i32 - b as i32).abs() > 60 && g > 0
        });
        assert!(colored);
        assert!(e.rasterize('a', 34, 37).is_none() || !is_emoji('a'));
        assert!(is_emoji('😀') && !is_emoji('a'));
    }

    #[test]
    fn system_fallback_draws_symbols_fonts_lack() {
        // Claude Code's bullet and prompt arrows.
        for c in ['⏺', '⏵'] {
            let m = rasterize_fallback(c, 17, 37, 28.0, 28).unwrap_or_else(|| panic!("{c}"));
            assert_eq!(m.alpha.len(), 17 * 37);
        }
        assert!(rasterize_fallback(' ', 17, 37, 28.0, 28).is_none());
        // Unassigned code point: only Last Resort has it.
        assert!(rasterize_fallback('\u{0378}', 17, 37, 28.0, 28).is_none());
    }
}
