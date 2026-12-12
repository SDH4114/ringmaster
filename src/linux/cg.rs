//! The viewer's drawing on Linux: the few CoreGraphics calls `viewer.rs`
//! makes (fill, clip, draw an image), with the same names and the same
//! coordinates (y up, from the bottom), on a plain RGBA buffer. Pictures
//! are decoded by the `png` crate or ImageMagick, PDF pages drawn by
//! poppler's `pdftoppm` (sizes from `pdfinfo`): no C library is linked.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;

pub type CFRetained<T> = Rc<T>;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

impl CGPoint {
    pub fn new(x: f64, y: f64) -> CGPoint {
        CGPoint { x, y }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

impl CGSize {
    pub fn new(width: f64, height: f64) -> CGSize {
        CGSize { width, height }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

impl CGRect {
    pub fn new(origin: CGPoint, size: CGSize) -> CGRect {
        CGRect { origin, size }
    }
}

/// Premultiplied RGBA, rows top-down.
pub struct CGImage {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl CGImage {
    pub fn width(img: Option<&CGImage>) -> usize {
        img.map_or(0, |i| i.w)
    }

    pub fn height(img: Option<&CGImage>) -> usize {
        img.map_or(0, |i| i.h)
    }

    /// From straight-alpha RGBA.
    fn from_straight(w: usize, h: usize, mut px: Vec<u8>) -> CGImage {
        for p in px.chunks_exact_mut(4) {
            let a = p[3] as u32;
            if a != 255 {
                for c in &mut p[..3] {
                    *c = ((*c as u32 * a + 127) / 255) as u8;
                }
            }
        }
        CGImage { w, h, px }
    }
}

/// Device pixels, x right and y down, half-open.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    x0: isize,
    y0: isize,
    x1: isize,
    y1: isize,
}

impl Area {
    fn cut(self, o: Area) -> Area {
        Area {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        }
    }

    fn empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }
}

struct State {
    fill: [f64; 4],
    clip: Area,
}

struct Ctx {
    w: usize,
    h: usize,
    px: Vec<u8>,
    state: State,
    saved: Vec<(State,)>,
}

pub struct CGContext(RefCell<Ctx>);

impl Ctx {
    /// A rect in CoreGraphics units (y up) as device pixels.
    fn area(&self, r: CGRect) -> Area {
        let top = self.h as f64 - (r.origin.y + r.size.height);
        Area {
            x0: r.origin.x.round() as isize,
            y0: top.round() as isize,
            x1: (r.origin.x + r.size.width).round() as isize,
            y1: (top + r.size.height).round() as isize,
        }
    }

    fn whole(&self) -> Area {
        Area {
            x0: 0,
            y0: 0,
            x1: self.w as isize,
            y1: self.h as isize,
        }
    }

    /// Source-over one premultiplied pixel.
    fn over(&mut self, x: usize, y: usize, src: [u32; 4]) {
        let i = (y * self.w + x) * 4;
        let d = &mut self.px[i..i + 4];
        let inv = 255 - src[3];
        for c in 0..4 {
            d[c] = (src[c] + (d[c] as u32 * inv + 127) / 255).min(255) as u8;
        }
    }
}

impl CGContext {
    pub fn save_g_state(ctx: Option<&CGContext>) {
        let Some(ctx) = ctx else { return };
        let mut c = ctx.0.borrow_mut();
        let s = State {
            fill: c.state.fill,
            clip: c.state.clip,
        };
        c.saved.push((s,));
    }

    pub fn restore_g_state(ctx: Option<&CGContext>) {
        let Some(ctx) = ctx else { return };
        let mut c = ctx.0.borrow_mut();
        if let Some((s,)) = c.saved.pop() {
            c.state = s;
        }
    }

    pub fn set_rgb_fill_color(ctx: Option<&CGContext>, r: f64, g: f64, b: f64, a: f64) {
        if let Some(ctx) = ctx {
            ctx.0.borrow_mut().state.fill = [r, g, b, a];
        }
    }

    pub fn clip_to_rect(ctx: Option<&CGContext>, r: CGRect) {
        let Some(ctx) = ctx else { return };
        let mut c = ctx.0.borrow_mut();
        let a = c.area(r);
        c.state.clip = c.state.clip.cut(a);
    }

    pub fn fill_rect(ctx: Option<&CGContext>, r: CGRect) {
        let Some(ctx) = ctx else { return };
        let mut c = ctx.0.borrow_mut();
        let a = c.area(r).cut(c.state.clip).cut(c.whole());
        if a.empty() {
            return;
        }
        let [r, g, b, al] = c.state.fill;
        let alpha = (al.clamp(0.0, 1.0) * 255.0).round() as u32;
        let pm = |v: f64| ((v.clamp(0.0, 1.0) * 255.0).round() as u32 * alpha + 127) / 255;
        let src = [pm(r), pm(g), pm(b), alpha];
        for y in a.y0..a.y1 {
            for x in a.x0..a.x1 {
                c.over(x as usize, y as usize, src);
            }
        }
    }

    /// `img` stretched into `r`: 1:1 copies when the sizes match, area
    /// averages when shrinking, bilinear when growing.
    pub fn draw_image(ctx: Option<&CGContext>, r: CGRect, img: Option<&CGImage>) {
        let (Some(ctx), Some(img)) = (ctx, img) else {
            return;
        };
        if img.w == 0 || img.h == 0 || r.size.width <= 0.0 || r.size.height <= 0.0 {
            return;
        }
        let mut c = ctx.0.borrow_mut();
        let dest = c.area(r);
        let a = dest.cut(c.state.clip).cut(c.whole());
        if a.empty() {
            return;
        }
        let (dw, dh) = ((dest.x1 - dest.x0) as f64, (dest.y1 - dest.y0) as f64);
        let (kx, ky) = (img.w as f64 / dw, img.h as f64 / dh);
        let same = dest.x1 - dest.x0 == img.w as isize && dest.y1 - dest.y0 == img.h as isize;
        for y in a.y0..a.y1 {
            for x in a.x0..a.x1 {
                let (lx, ly) = ((x - dest.x0) as f64, (y - dest.y0) as f64);
                let src = if same {
                    let i = ((ly as usize) * img.w + lx as usize) * 4;
                    let p = &img.px[i..i + 4];
                    [p[0] as u32, p[1] as u32, p[2] as u32, p[3] as u32]
                } else if kx > 1.0 || ky > 1.0 {
                    average(img, lx * kx, ly * ky, (lx + 1.0) * kx, (ly + 1.0) * ky)
                } else {
                    bilinear(img, (lx + 0.5) * kx - 0.5, (ly + 0.5) * ky - 0.5)
                };
                if src[3] != 0 {
                    c.over(x as usize, y as usize, src);
                }
            }
        }
    }

    /// The buffer: premultiplied RGBA, rows top-down.
    pub fn data(&self) -> Vec<u8> {
        self.0.borrow().px.clone()
    }
}

fn average(img: &CGImage, x0: f64, y0: f64, x1: f64, y1: f64) -> [u32; 4] {
    let (xa, xb) = (x0.floor() as usize, (x1.ceil() as usize).clamp(1, img.w));
    let (ya, yb) = (y0.floor() as usize, (y1.ceil() as usize).clamp(1, img.h));
    let mut sum = [0u32; 4];
    let mut n = 0u32;
    for y in ya.min(yb - 1)..yb {
        for x in xa.min(xb - 1)..xb {
            let p = &img.px[(y * img.w + x) * 4..][..4];
            for c in 0..4 {
                sum[c] += p[c] as u32;
            }
            n += 1;
        }
    }
    sum.map(|s| s / n.max(1))
}

fn bilinear(img: &CGImage, x: f64, y: f64) -> [u32; 4] {
    let x = x.clamp(0.0, (img.w - 1) as f64);
    let y = y.clamp(0.0, (img.h - 1) as f64);
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(img.w - 1), (y0 + 1).min(img.h - 1));
    let (fx, fy) = (x - x0 as f64, y - y0 as f64);
    let at = |x: usize, y: usize, c: usize| img.px[(y * img.w + x) * 4 + c] as f64;
    let mut out = [0u32; 4];
    for (c, o) in out.iter_mut().enumerate() {
        let top = at(x0, y0, c) * (1.0 - fx) + at(x1, y0, c) * fx;
        let bottom = at(x0, y1, c) * (1.0 - fx) + at(x1, y1, c) * fx;
        *o = (top * (1.0 - fy) + bottom * fy).round() as u32;
    }
    out
}

/// A transparent bitmap `w`×`h`.
pub fn bitmap(w: usize, h: usize) -> Option<CFRetained<CGContext>> {
    if w == 0 || h == 0 {
        return None;
    }
    let whole = Area {
        x0: 0,
        y0: 0,
        x1: w as isize,
        y1: h as isize,
    };
    Some(Rc::new(CGContext(RefCell::new(Ctx {
        w,
        h,
        px: vec![0; w * h * 4],
        state: State {
            fill: [0.0, 0.0, 0.0, 1.0],
            clip: whole,
        },
        saved: Vec::new(),
    }))))
}

#[allow(non_snake_case)]
pub fn CGBitmapContextCreateImage(ctx: Option<&CGContext>) -> Option<CFRetained<CGImage>> {
    let c = ctx?.0.borrow();
    Some(Rc::new(CGImage {
        w: c.w,
        h: c.h,
        px: c.px.clone(),
    }))
}

/// Straight-alpha RGBA from PNG bytes.
fn decode_png(data: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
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
    Some((w, h, px))
}

/// A program's stdout, or a message naming what to install.
fn run(cmd: &mut Command, package: &str) -> Result<Vec<u8>, String> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let out = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| format!("needs `{program}` ({package})"))?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err(format!("{program} couldn't read it"));
    }
    Ok(out.stdout)
}

fn picture(path: &Path) -> Result<CGImage, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let (w, h, px) = match decode_png(&bytes) {
        Some(d) => d,
        None => {
            // Everything else through ImageMagick (7: magick, 6: convert);
            // `[0]` = the first frame of a GIF or a multi-page TIFF.
            let arg = format!("{}[0]", path.display());
            let png = run(Command::new("magick").args([&arg, "png:-"]), "ImageMagick")
                .or_else(|_| run(Command::new("convert").args([&arg, "png:-"]), "ImageMagick"))?;
            decode_png(&png).ok_or("not a picture ImageMagick can read")?
        }
    };
    if w == 0 || h == 0 {
        return Err("the picture is empty".into());
    }
    Ok(CGImage::from_straight(w, h, px))
}

/// What `ring view` shows: one picture, or a PDF drawn by poppler.
pub enum Source {
    Picture(CGImage),
    Pdf {
        path: PathBuf,
        /// Each page's size in points, turned as it asks.
        sizes: Vec<(f64, f64)>,
    },
}

/// Page sizes from `pdfinfo -box` (crop box, else media size; turned
/// pages swap width and height).
fn pdf_sizes(info: &str) -> Vec<(f64, f64)> {
    type Size = Option<(f64, f64)>;
    // Per page: media size, crop box, rotation.
    let mut pages: Vec<(Size, Size, i64)> = Vec::new();
    for line in info.lines() {
        let Some(rest) = line.strip_prefix("Page") else {
            continue;
        };
        let mut words = rest.split_whitespace();
        let Some(n) = words.next().and_then(|n| n.parse::<usize>().ok()) else {
            continue;
        };
        if n == 0 {
            continue;
        }
        if pages.len() < n {
            pages.resize(n, (None, None, 0));
        }
        let what = words.next().unwrap_or("");
        let nums: Vec<f64> = words.filter_map(|w| w.parse().ok()).collect();
        let page = &mut pages[n - 1];
        match what {
            "size:" if nums.len() >= 2 => page.0 = Some((nums[0], nums[1])),
            "CropBox:" if nums.len() >= 4 => {
                page.1 = Some(((nums[2] - nums[0]).abs(), (nums[3] - nums[1]).abs()))
            }
            "rot:" if !nums.is_empty() => page.2 = nums[0] as i64,
            _ => {}
        }
    }
    pages
        .into_iter()
        .map(|(size, crop, rot)| {
            let (w, h) = crop.or(size).unwrap_or((612.0, 792.0));
            if rot.rem_euclid(180) == 90 {
                (h, w)
            } else {
                (w, h)
            }
        })
        .collect()
}

impl Source {
    pub fn open(path: &Path) -> Result<Source, String> {
        let pdf = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
        if !pdf {
            return picture(path).map(Source::Picture);
        }
        let info = run(
            Command::new("pdfinfo")
                .args(["-box", "-f", "1", "-l", "100000"])
                .arg(path),
            "poppler-utils",
        )?;
        let sizes = pdf_sizes(&String::from_utf8_lossy(&info));
        if sizes.is_empty() {
            return Err("the PDF has no pages".into());
        }
        Ok(Source::Pdf {
            path: path.to_path_buf(),
            sizes,
        })
    }

    pub fn pages(&self) -> usize {
        match self {
            Source::Picture(_) => 1,
            Source::Pdf { sizes, .. } => sizes.len(),
        }
    }

    pub fn size(&self, n: usize) -> (f64, f64) {
        match self {
            Source::Picture(img) => (img.w as f64, img.h as f64),
            Source::Pdf { sizes, .. } => sizes
                .get(n.saturating_sub(1))
                .copied()
                .unwrap_or((612.0, 792.0)),
        }
    }

    /// Draws page `n` with its bottom-left corner at `origin` (y up) at
    /// `scale`. A PDF page is drawn by pdftoppm only where the context
    /// shows it (`-x -y -W -H`), so a deep zoom stays cheap.
    pub fn draw(&self, ctx: &CGContext, n: usize, origin: CGPoint, scale: f64) {
        let (pw, ph) = self.size(n);
        let (sw, sh) = (pw * scale, ph * scale);
        let rect = CGRect::new(origin, CGSize::new(sw, sh));
        let Source::Pdf { path, .. } = self else {
            if let Source::Picture(img) = self {
                CGContext::draw_image(Some(ctx), rect, Some(img));
            }
            return;
        };
        // Paper is white.
        CGContext::save_g_state(Some(ctx));
        CGContext::set_rgb_fill_color(Some(ctx), 1.0, 1.0, 1.0, 1.0);
        CGContext::fill_rect(Some(ctx), rect);
        let (page, shown) = {
            let c = ctx.0.borrow();
            let page = c.area(rect);
            (page, page.cut(c.state.clip).cut(c.whole()))
        };
        CGContext::restore_g_state(Some(ctx));
        if shown.empty() {
            return;
        }
        let (x, y) = (shown.x0 - page.x0, shown.y0 - page.y0);
        let (w, h) = (shown.x1 - shown.x0, shown.y1 - shown.y0);
        let png = run(
            Command::new("pdftoppm")
                .args([
                    "-png",
                    "-singlefile",
                    "-cropbox",
                    "-aa",
                    "yes",
                    "-aaVector",
                    "yes",
                ])
                .args(["-f", &n.to_string(), "-l", &n.to_string()])
                .args(["-r", &format!("{:.4}", 72.0 * scale)])
                .args(["-x", &x.to_string(), "-y", &y.to_string()])
                .args(["-W", &w.to_string(), "-H", &h.to_string()])
                .arg(path),
            "poppler-utils",
        );
        let Some((iw, ih, px)) = png.ok().and_then(|p| decode_png(&p)) else {
            return;
        };
        let img = CGImage::from_straight(iw, ih, px);
        let c_h = ctx.0.borrow().h as f64;
        // Back to y up for draw_image: the shown part's bottom-left.
        let at = CGRect::new(
            CGPoint::new(shown.x0 as f64, c_h - shown.y0 as f64 - ih as f64),
            CGSize::new(iw as f64, ih as f64),
        );
        CGContext::draw_image(Some(ctx), at, Some(&img));
    }

    /// Page `n` drawn whole at `scale` (None when too big to keep).
    pub fn picture_of(&self, n: usize, scale: f64) -> Option<CFRetained<CGImage>> {
        let max_pixels = 4096 * 4096;
        let (pw, ph) = self.size(n);
        let (w, h) = ((pw * scale).ceil() as usize, (ph * scale).ceil() as usize);
        if w == 0 || h == 0 || w * h > max_pixels {
            return None;
        }
        let ctx = bitmap(w, h)?;
        self.draw(&ctx, n, CGPoint::new(0.0, h as f64 - ph * scale), scale);
        CGBitmapContextCreateImage(Some(&ctx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_and_draws_with_y_up_and_clipping() {
        let ctx = bitmap(4, 4).unwrap();
        CGContext::set_rgb_fill_color(Some(&ctx), 1.0, 0.0, 0.0, 1.0);
        // The bottom row in CoreGraphics units is the last row in memory.
        CGContext::fill_rect(
            Some(&ctx),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(4.0, 1.0)),
        );
        let px = ctx.data();
        assert_eq!(&px[12 * 4..12 * 4 + 4], &[255, 0, 0, 255]);
        assert_eq!(px[3], 0, "top row untouched");
        // A clip keeps a 2x2 image to its left half.
        let img = CGImage::from_straight(2, 2, [0, 0, 255, 255].repeat(4));
        CGContext::save_g_state(Some(&ctx));
        CGContext::clip_to_rect(
            Some(&ctx),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1.0, 4.0)),
        );
        CGContext::draw_image(
            Some(&ctx),
            CGRect::new(CGPoint::new(0.0, 2.0), CGSize::new(2.0, 2.0)),
            Some(&img),
        );
        CGContext::restore_g_state(Some(&ctx));
        let px = ctx.data();
        assert_eq!(&px[0..4], &[0, 0, 255, 255]);
        assert_eq!(px[4 + 3], 0, "clipped");
        // Shrinking averages: a 2x2 checker into one pixel is gray.
        let checker = CGImage::from_straight(
            2,
            2,
            [
                [0, 0, 0, 255],
                [255, 255, 255, 255],
                [255, 255, 255, 255],
                [0, 0, 0, 255],
            ]
            .concat(),
        );
        let one = bitmap(1, 1).unwrap();
        CGContext::draw_image(
            Some(&one),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1.0, 1.0)),
            Some(&checker),
        );
        assert_eq!(&one.data()[..], &[127, 127, 127, 255]);
    }

    #[test]
    fn reads_page_sizes_from_pdfinfo() {
        let info = "Pages:          2\n\
            Page    1 size: 612 x 792 pts (letter)\n\
            Page    1 rot:  0\n\
            Page    1 MediaBox:     0.00     0.00   612.00   792.00\n\
            Page    1 CropBox:     10.00    10.00   510.00   710.00\n\
            Page    2 size: 612 x 792 pts (letter)\n\
            Page    2 rot:  90\n";
        assert_eq!(pdf_sizes(info), vec![(500.0, 700.0), (792.0, 612.0)]);
    }
}
