//! Color emoji on Linux: Noto Color Emoji (or whatever fontconfig calls
//! "emoji") keeps each emoji as a PNG inside the font (CBDT); ttf-parser
//! hands it over, `png` decodes it, and it's scaled into the cell box.
//! Sequences (ZWJ families, flags, skin tones) are shaped with rustybuzz,
//! which picks the font's ligature glyph. Characters no bundled font has
//! come from the font fontconfig picks for them (`rasterize_fallback`).

use crate::fc;

/// Premultiplied 0xAARRGGBB pixels, `w`×`h`.
pub struct Bitmap {
    pub w: usize,
    pub h: usize,
    pub pixels: Vec<u32>,
}

pub struct Emoji {
    face: Option<(fc::Face, std::sync::Arc<Vec<u8>>)>,
}

/// Whether to draw `c` as a color emoji (when the text fonts lack it).
pub fn is_emoji(c: char) -> bool {
    matches!(c as u32,
        0x1F000..=0x1FAFF // emoticons, pictographs, transport, flags...
        | 0x2600..=0x27BF // misc symbols, dingbats
        | 0x2B00..=0x2BFF
        | 0x1FC00..=0x1FFFF)
}

/// Straight RGBA, `w`×`h`.
struct Rgba {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

fn decode_png(data: &[u8]) -> Option<Rgba> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(data));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width as usize, info.height as usize);
    let px = match info.color_type {
        png::ColorType::Rgba => buf[..w * h * 4].to_vec(),
        png::ColorType::Rgb => buf[..w * h * 3]
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf[..w * h * 2]
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => buf[..w * h].iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None,
    };
    Some(Rgba { w, h, px })
}

/// `src` scaled (area average, premultiplied) to fit `w*0.95`×`h*0.9`,
/// centered in a `w`×`h` bitmap.
fn fit(src: &Rgba, w: usize, h: usize) -> Option<Bitmap> {
    if src.w == 0 || src.h == 0 || w == 0 || h == 0 {
        return None;
    }
    let k = (w as f64 * 0.95 / src.w as f64).min(h as f64 * 0.9 / src.h as f64);
    let (dw, dh) = (
        ((src.w as f64 * k).round() as usize).clamp(1, w),
        ((src.h as f64 * k).round() as usize).clamp(1, h),
    );
    let (ox, oy) = ((w - dw) / 2, (h - dh) / 2);
    let mut pixels = vec![0u32; w * h];
    for y in 0..dh {
        let (sy0, sy1) = (
            y * src.h / dh,
            ((y + 1) * src.h / dh).max(y * src.h / dh + 1),
        );
        for x in 0..dw {
            let (sx0, sx1) = (
                x * src.w / dw,
                ((x + 1) * src.w / dw).max(x * src.w / dw + 1),
            );
            let (mut r, mut g, mut b, mut a, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
            for sy in sy0..sy1.min(src.h) {
                for sx in sx0..sx1.min(src.w) {
                    let p = &src.px[(sy * src.w + sx) * 4..][..4];
                    let pa = p[3] as u32;
                    r += p[0] as u32 * pa / 255;
                    g += p[1] as u32 * pa / 255;
                    b += p[2] as u32 * pa / 255;
                    a += pa;
                    n += 1;
                }
            }
            let n = n.max(1);
            pixels[(oy + y) * w + ox + x] =
                ((a / n) << 24) | ((r / n) << 16) | ((g / n) << 8) | (b / n);
        }
    }
    pixels
        .iter()
        .any(|p| p >> 24 != 0)
        .then_some(Bitmap { w, h, pixels })
}

impl Emoji {
    pub fn new() -> Emoji {
        let face = fc::family("emoji")
            .or_else(|| fc::family("Noto Color Emoji"))
            .and_then(|f| Some((f.clone(), fc::bytes(&f)?)));
        Emoji { face }
    }

    /// The PNG of glyph `gid` at its largest size.
    fn glyph_png(face: &ttf_parser::Face, gid: ttf_parser::GlyphId) -> Option<Rgba> {
        let img = face.glyph_raster_image(gid, u16::MAX)?;
        if img.format != ttf_parser::RasterImageFormat::PNG {
            return None;
        }
        decode_png(img.data)
    }

    /// `c` drawn to fit (centered) in a `w`×`h` box, or None if the emoji
    /// font doesn't have it (or there is none).
    pub fn rasterize(&self, c: char, w: usize, h: usize) -> Option<Bitmap> {
        let (f, bytes) = self.face.as_ref()?;
        let face = ttf_parser::Face::parse(bytes, f.index).ok()?;
        let gid = face.glyph_index(c)?;
        fit(&Self::glyph_png(&face, gid)?, w, h)
    }

    /// A sequence (ZWJ, flags, keycaps, skin tones) shaped into the font's
    /// glyphs, side by side, fit in `w`×`h`.
    pub fn rasterize_text(&self, text: &str, w: usize, h: usize) -> Option<Bitmap> {
        let (f, bytes) = self.face.as_ref()?;
        let face = ttf_parser::Face::parse(bytes, f.index).ok()?;
        let shaper = rustybuzz::Face::from_slice(bytes, f.index)?;
        let mut buf = rustybuzz::UnicodeBuffer::new();
        buf.push_str(text);
        let shaped = rustybuzz::shape(&shaper, &[], buf);
        let parts: Vec<Rgba> = shaped
            .glyph_infos()
            .iter()
            .filter_map(|g| Self::glyph_png(&face, ttf_parser::GlyphId(g.glyph_id as u16)))
            .collect();
        match parts.len() {
            0 => None,
            1 => fit(&parts[0], w, h),
            _ => {
                // Side by side on one row, as tall as the tallest.
                let ph = parts.iter().map(|p| p.h).max()?;
                let pw: usize = parts.iter().map(|p| p.w).sum();
                let mut row = Rgba {
                    w: pw,
                    h: ph,
                    px: vec![0; pw * ph * 4],
                };
                let mut x0 = 0;
                for p in &parts {
                    for y in 0..p.h {
                        let dst = (y * pw + x0) * 4;
                        row.px[dst..dst + p.w * 4].copy_from_slice(&p.px[y * p.w * 4..][..p.w * 4]);
                    }
                    x0 += p.w;
                }
                fit(&row, w, h)
            }
        }
    }
}

/// Coverage, `w`×`h`, rows top-down.
pub struct Mask {
    pub w: usize,
    pub h: usize,
    pub alpha: Vec<u8>,
}

/// Any character no bundled font has (⏺ ⏵ ⎿, CJK, symbols): the font
/// fontconfig picks for it, drawn on the text baseline (`baseline` px from
/// the top) in a `w`×`h` mask, shrunk and centered if too big.
pub fn rasterize_fallback(c: char, w: usize, h: usize, px: f64, baseline: usize) -> Option<Mask> {
    if w == 0 || h == 0 || c.is_control() || c.is_whitespace() {
        return None;
    }
    let face = fc::for_char(c)?;
    let font = fc::fontdue(&face)?;
    if font.lookup_glyph_index(c) == 0 {
        return None;
    }
    let mut size = px as f32;
    let m = font.metrics(c, size);
    let wide = m.advance_width.max(m.width as f32);
    let fit = (w as f32 / wide.max(1.0)).min(h as f32 / (m.height as f32).max(1.0));
    let shrunk = fit < 1.0;
    if shrunk {
        size *= fit;
    }
    let (m, bitmap) = font.rasterize(c, size);
    let mut alpha = vec![0u8; w * h];
    let (x0, y0) = if shrunk {
        (
            (w as isize - m.width as isize) / 2,
            (h as isize - m.height as isize) / 2,
        )
    } else {
        (
            ((w as f32 - m.advance_width) / 2.0).max(0.0) as isize + m.xmin as isize,
            baseline as isize - m.ymin as isize - m.height as isize,
        )
    };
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
            let a = bitmap[gy * m.width + gx];
            let d = &mut alpha[y as usize * w + x as usize];
            *d = (*d).max(a);
        }
    }
    alpha.iter().any(|&a| a > 0).then_some(Mask { w, h, alpha })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_a_picture_into_the_box() {
        // A 4x2 opaque red picture into 20x20: 19 wide (95 %), centered.
        let src = Rgba {
            w: 4,
            h: 2,
            px: [255, 0, 0, 255].repeat(8),
        };
        let b = fit(&src, 20, 20).unwrap();
        let row: Vec<u32> = b.pixels[10 * 20..11 * 20].to_vec();
        assert_eq!(row.iter().filter(|p| **p >> 24 == 255).count(), 19);
        assert_eq!(b.pixels[0], 0, "corners stay clear");
        assert_eq!(row[10], 0xffff_0000, "premultiplied red");
    }

    #[test]
    fn knows_emoji_ranges() {
        assert!(is_emoji('😀') && !is_emoji('a'));
    }
}
