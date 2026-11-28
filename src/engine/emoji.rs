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
}
