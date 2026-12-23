//! `ring view <file>`: pictures and PDFs in a pane. AppKit decodes the
//! picture (PNG, JPEG, HEIC, GIF, WebP, TIFF, BMP...), CoreGraphics draws
//! PDF pages (Linux: `linux/cg.rs`, with ImageMagick and poppler); the result goes to the terminal as a kitty graphics image
//! (raw RGBA, zlib). The pages at the current scale are cut into tiles
//! sent once each; scrolling only moves their placements, so it is
//! smooth and pixel by pixel (Ringmaster sends the wheel in pixels:
//! private mode 7503).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

#[cfg(not(target_os = "macos"))]
use crate::cg::{CFRetained, CGContext, CGImage, CGPoint, CGRect, CGSize, Source, bitmap};
#[cfg(target_os = "macos")]
use objc2::msg_send;
#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2::runtime::{AnyClass, AnyObject};
#[cfg(target_os = "macos")]
use objc2_core_foundation::{CFRetained, CFString, CFURL, CFURLPathStyle, CGPoint, CGRect, CGSize};
#[cfg(target_os = "macos")]
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGBitmapContextGetData, CGColorSpace,
    CGContext, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, CGInterpolationQuality, CGPDFBox,
    CGPDFDocument, CGPDFPage,
};
#[cfg(target_os = "macos")]
use objc2_foundation::NSString;

use crate::editor::keys::{Decoder, Event, K, MouseKind, m};
use crate::editor::{LEAVE, RESIZED, raw_mode, term_size, wait_input};

pub const HELP: &str = "ring view: pictures and PDFs in the terminal

Usage: ring view <file> [page]

Pictures: PNG, JPEG, HEIC, GIF, WebP, TIFF, BMP (what macOS opens).
PDFs scroll as one long column of pages, like Preview, and open where
you left them. Needs a terminal with kitty graphics (Ringmaster, kitty,
Ghostty).

Keys:
  ↑ ↓  j k  wheel, drag         scroll (Shift+wheel, h l, Shift+← →: sideways)
  Space  Shift+Space  PgUp PgDn a screen down / up (pictures: next / previous)
  ← →  n p                      previous / next page (pictures: in the folder)
  Home End  g G  ⌘↑ ⌘↓          first / last page
  12 Enter                      go to page 12
  + -  ⌘= ⌘-  ⌘/Ctrl+wheel      zoom in, out (at the mouse with the wheel)
  w  f (⌘9)  ⌘0  0              fit width, whole page, actual size, default
  t                             page thumbnails (click one to go there)
  i                             night: light ink on dark paper
  o                             open in Preview
  q  Esc  Ctrl+Q                quit
";

/// Extensions `ring view` shows (the Files panel opens these in it).
pub fn handles(path: &Path) -> bool {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "pdf"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "heic"
            | "heif"
            | "tif"
            | "tiff"
            | "bmp"
            | "ico"
            | "icns"
    )
}

fn is_pdf(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

#[cfg(target_os = "macos")]
enum Source {
    Picture {
        // Kept alive: `cg` belongs to it.
        _image: Retained<AnyObject>,
        cg: *const CGImage,
        w: f64,
        h: f64,
    },
    Pdf {
        doc: CFRetained<CGPDFDocument>,
        pages: usize,
    },
}

#[cfg(target_os = "macos")]
impl Source {
    fn open(path: &Path) -> Result<Source, String> {
        if is_pdf(path) {
            let s = CFString::from_str(&path.to_string_lossy());
            let url = CFURL::with_file_system_path(
                None,
                Some(&s),
                CFURLPathStyle::CFURLPOSIXPathStyle,
                false,
            )
            .ok_or("bad path")?;
            let doc = CGPDFDocument::with_url(Some(&url)).ok_or("not a PDF macOS can open")?;
            let pages = CGPDFDocument::number_of_pages(Some(&doc));
            if pages == 0 {
                return Err("the PDF has no pages".into());
            }
            return Ok(Source::Pdf { doc, pages });
        }
        let class = AnyClass::get(c"NSImage").ok_or("no AppKit")?;
        let name = NSString::from_str(&path.to_string_lossy());
        // SAFETY: NSImage's documented initializer; nil when it can't read it.
        let image: Option<Retained<AnyObject>> =
            unsafe { msg_send![msg_send![class, alloc], initWithContentsOfFile: &*name] };
        let image = image.ok_or("not a picture macOS can open")?;
        let null_rect: *mut CGRect = std::ptr::null_mut();
        let none: Option<&AnyObject> = None;
        // SAFETY: the CGImage belongs to `image`, kept alive in Source.
        let cg: *const CGImage = unsafe {
            msg_send![&*image, CGImageForProposedRect: null_rect, context: none, hints: none]
        };
        // SAFETY: null or a valid CGImage.
        let r = unsafe { cg.as_ref() }.ok_or("the picture has no pixels")?;
        let (w, h) = (
            CGImage::width(Some(r)) as f64,
            CGImage::height(Some(r)) as f64,
        );
        if w < 1.0 || h < 1.0 {
            return Err("the picture is empty".into());
        }
        Ok(Source::Picture {
            _image: image,
            cg,
            w,
            h,
        })
    }

    fn pages(&self) -> usize {
        match self {
            Source::Picture { .. } => 1,
            Source::Pdf { pages, .. } => *pages,
        }
    }

    /// Size in its own units (pixels, PDF points) of page `n` (from 1),
    /// turned as the page asks.
    fn size(&self, n: usize) -> (f64, f64) {
        match self {
            Source::Picture { w, h, .. } => (*w, *h),
            Source::Pdf { doc, .. } => {
                let Some(page) = CGPDFDocument::page(Some(doc), n) else {
                    return (612.0, 792.0);
                };
                let r = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox);
                let turned = CGPDFPage::rotation_angle(Some(&page)).rem_euclid(180) == 90;
                if turned {
                    (r.size.height, r.size.width)
                } else {
                    (r.size.width, r.size.height)
                }
            }
        }
    }

    /// Draws page `n` (from 1) with its top-left corner at `origin`
    /// (CoreGraphics coordinates: y up, so the corner is the page's
    /// bottom-left after the flip done by the caller) at `scale`.
    fn draw(&self, ctx: &CGContext, n: usize, origin: CGPoint, scale: f64) {
        let (pw, ph) = self.size(n);
        let (sw, sh) = (pw * scale, ph * scale);
        match self {
            Source::Picture { cg, .. } => {
                // SAFETY: kept alive by Source.
                if let Some(cg) = unsafe { cg.as_ref() } {
                    CGContext::set_interpolation_quality(Some(ctx), CGInterpolationQuality::High);
                    CGContext::draw_image(
                        Some(ctx),
                        CGRect::new(origin, CGSize::new(sw, sh)),
                        Some(cg),
                    );
                }
            }
            Source::Pdf { doc, .. } => {
                let Some(page) = CGPDFDocument::page(Some(doc), n) else {
                    return;
                };
                CGContext::save_g_state(Some(ctx));
                // Paper is white.
                CGContext::set_rgb_fill_color(Some(ctx), 1.0, 1.0, 1.0, 1.0);
                CGContext::fill_rect(Some(ctx), CGRect::new(origin, CGSize::new(sw, sh)));
                CGContext::clip_to_rect(Some(ctx), CGRect::new(origin, CGSize::new(sw, sh)));
                let r = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox);
                let angle = CGPDFPage::rotation_angle(Some(&page)).rem_euclid(360);
                CGContext::translate_ctm(Some(ctx), origin.x, origin.y);
                CGContext::scale_ctm(Some(ctx), scale, scale);
                // A turned page: turn the drawing (clockwise, as PDF asks).
                match angle {
                    90 => {
                        CGContext::translate_ctm(Some(ctx), 0.0, r.size.width);
                        CGContext::rotate_ctm(Some(ctx), -std::f64::consts::FRAC_PI_2);
                    }
                    180 => {
                        CGContext::translate_ctm(Some(ctx), r.size.width, r.size.height);
                        CGContext::rotate_ctm(Some(ctx), std::f64::consts::PI);
                    }
                    270 => {
                        CGContext::translate_ctm(Some(ctx), r.size.height, 0.0);
                        CGContext::rotate_ctm(Some(ctx), std::f64::consts::FRAC_PI_2);
                    }
                    _ => {}
                }
                CGContext::translate_ctm(Some(ctx), -r.origin.x, -r.origin.y);
                CGContext::draw_pdf_page(Some(ctx), Some(&page));
                CGContext::restore_g_state(Some(ctx));
            }
        }
    }

    /// Page `n` drawn whole at `scale`, as an image to blit while
    /// scrolling (None when it would be too big to keep).
    fn picture_of(&self, n: usize, scale: f64) -> Option<CFRetained<CGImage>> {
        let (pw, ph) = self.size(n);
        let (w, h) = ((pw * scale).ceil() as usize, (ph * scale).ceil() as usize);
        if w == 0 || h == 0 || w * h > CACHE_MAX_PIXELS {
            return None;
        }
        let ctx = bitmap(w, h)?;
        self.draw(&ctx, n, CGPoint::new(0.0, h as f64 - ph * scale), scale);
        CGBitmapContextCreateImage(Some(&ctx))
    }
}

impl Source {
    /// RGBA pixels of the part `view` (pixels of the page drawn at
    /// `scale`, origin top left) of page `n`.
    #[cfg(test)]
    fn render(&self, n: usize, scale: f64, view: (f64, f64, usize, usize)) -> Option<Vec<u8>> {
        let (vx, vy, vw, vh) = view;
        let ctx = bitmap(vw, vh)?;
        let (_, ph) = self.size(n);
        // CoreGraphics counts y from the bottom: the page's top-left
        // corner sits at (-vx, vh + vy - sh).
        self.draw(
            &ctx,
            n,
            CGPoint::new(-vx, vh as f64 + vy - ph * scale),
            scale,
        );
        pixels(&ctx, vw, vh, false)
    }
}

/// Biggest page picture kept for scrolling (4096 x 4096).
#[cfg(target_os = "macos")]
const CACHE_MAX_PIXELS: usize = 4096 * 4096;

/// A transparent RGBA bitmap context (premultiplied, top row first in
/// memory).
#[cfg(target_os = "macos")]
fn bitmap(w: usize, h: usize) -> Option<CFRetained<CGContext>> {
    let space = CGColorSpace::new_device_rgb()?;
    let info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
    // SAFETY: null data = CoreGraphics owns the buffer; sizes are ours.
    unsafe { CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, w * 4, Some(&space), info) }
}

/// The context's pixels as straight-alpha RGBA; `night` turns opaque
/// pixels (paper, ink) to their negative.
#[cfg(not(target_os = "macos"))]
fn pixels(ctx: &CGContext, _w: usize, _h: usize, night: bool) -> Option<Vec<u8>> {
    let mut out = unpremultiply(&ctx.data());
    if night {
        invert_opaque(&mut out);
    }
    Some(out)
}

#[cfg(target_os = "macos")]
fn pixels(ctx: &CGContext, w: usize, h: usize, night: bool) -> Option<Vec<u8>> {
    let data = CGBitmapContextGetData(Some(ctx)) as *const u8;
    if data.is_null() {
        return None;
    }
    // SAFETY: w*h*4 bytes owned by `ctx`, alive here.
    let px = unsafe { std::slice::from_raw_parts(data, w * h * 4) };
    let mut out = unpremultiply(px);
    if night {
        invert_opaque(&mut out);
    }
    Some(out)
}

/// Night reading: black paper, light ink. Only opaque pixels turn, so
/// the page shadow stays a shadow.
fn invert_opaque(px: &mut [u8]) {
    for p in px.chunks_exact_mut(4) {
        if p[3] == 255 {
            // A soft negative: white paper becomes a dark gray, not pure
            // black, and black ink a light gray.
            for c in &mut p[..3] {
                *c = 236 - (*c as u32 * 212 / 255) as u8;
            }
        }
    }
}

/// Kitty wants straight alpha; CoreGraphics draws premultiplied.
fn unpremultiply(px: &[u8]) -> Vec<u8> {
    let mut out = px.to_vec();
    for p in out.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    out
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// The kitty graphics commands that send `rgba` (w x h) with the keys
/// `keys` (action, id, placement), quietly (`q=2`).
fn kitty_send(rgba: &[u8], w: usize, h: usize, keys: &str) -> Vec<u8> {
    let packed = miniz_oxide::deflate::compress_to_vec_zlib(rgba, 1);
    let data = base64(&packed);
    let mut out = Vec::with_capacity(data.len() + 64);
    let chunks: Vec<&[u8]> = data.as_bytes().chunks(4096).collect();
    for (i, c) in chunks.iter().enumerate() {
        let more = u8::from(i + 1 < chunks.len());
        if i == 0 {
            out.extend_from_slice(
                format!("\x1b_G{keys},f=32,o=z,s={w},v={h},q=2,m={more};").as_bytes(),
            );
        } else {
            out.extend_from_slice(format!("\x1b_Gm={more};").as_bytes());
        }
        out.extend_from_slice(c);
        out.extend_from_slice(b"\x1b\\");
    }
    out
}

const DELETE_IMAGES: &[u8] = b"\x1b_Ga=d,d=A,q=2\x1b\\";

/// Pictures in the same folder, sorted, for ← and →.
fn siblings(path: &Path) -> Vec<PathBuf> {
    let Some(dir) = path.parent() else {
        return vec![path.to_path_buf()];
    };
    let mut list: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|r| {
            r.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && handles(p) && !is_pdf(p))
                .collect()
        })
        .unwrap_or_default();
    list.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    if list.is_empty() {
        list.push(path.to_path_buf());
    }
    list
}

/// How big the pages are drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fit {
    /// The widest page fills the pane's width (PDFs start here).
    Width,
    /// The current page fits whole (pictures start here).
    Page,
    /// Pixels per unit (PDF point, picture pixel).
    Scale(f64),
}

impl Fit {
    fn save(self) -> String {
        match self {
            Fit::Width => "w".into(),
            Fit::Page => "p".into(),
            Fit::Scale(s) => format!("s{s}"),
        }
    }

    fn load(t: &str) -> Option<Fit> {
        match t {
            "w" => Some(Fit::Width),
            "p" => Some(Fit::Page),
            _ => t
                .strip_prefix('s')?
                .parse::<f64>()
                .ok()
                .filter(|s| s.is_finite() && *s > 0.0)
                .map(Fit::Scale),
        }
    }
}

const MIN_SCALE: f64 = 0.02;
const MAX_SCALE: f64 = 40.0;
/// Room around each PDF page, in points (pictures have none).
const PAGE_GAP: f64 = 10.0;

/// Pages stacked top to bottom with a gap around each, like Preview's
/// continuous scroll; units are the source's (points, pixels).
#[derive(Debug)]
struct Pages {
    sizes: Vec<(f64, f64)>,
    tops: Vec<f64>,
    gap: f64,
    width: f64,
    height: f64,
}

impl Pages {
    fn new(sizes: Vec<(f64, f64)>, gap: f64) -> Pages {
        let mut tops = Vec::with_capacity(sizes.len());
        let mut y = gap;
        let mut width: f64 = 0.0;
        for &(w, h) in &sizes {
            tops.push(y);
            y += h + gap;
            width = width.max(w);
        }
        Pages {
            sizes,
            tops,
            gap,
            width: width + 2.0 * gap,
            height: y,
        }
    }

    fn len(&self) -> usize {
        self.sizes.len()
    }

    /// Index of the page at height `y` (a gap belongs to the page above).
    fn at(&self, y: f64) -> usize {
        self.tops.partition_point(|&t| t <= y).saturating_sub(1)
    }

    /// Left edge of page `i` (pages are centered in the widest).
    fn left(&self, i: usize) -> f64 {
        (self.width - self.sizes[i].0) / 2.0
    }
}

/// The pane in pixels: `side` = the thumbnail strip at the left, the
/// pages get the `aw` x `ah` rest (the last row is the status line).
#[derive(Clone, Copy, Debug)]
struct Geo {
    cols: usize,
    rows: usize,
    cw: usize,
    ch: usize,
    side: usize,
    aw: f64,
    ah: f64,
}

impl Geo {
    /// Device pixels per point: 2 on a Retina screen. The pane reports
    /// only its cell size, and no font is drawn under ~12 px a cell at 1x.
    fn dpr(&self) -> f64 {
        if self.ch >= 24 { 2.0 } else { 1.0 }
    }
}

/// Pane size in cells and in pixels (cell size from TIOCGWINSZ).
fn pixel_size() -> (usize, usize, usize, usize) {
    let (cols, rows) = term_size();
    // SAFETY: TIOCGWINSZ fills a winsize.
    let (pw, ph) = unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws);
        (ws.ws_xpixel as usize, ws.ws_ypixel as usize)
    };
    // Without pixel sizes: a common 2:1 cell.
    let (cw, ch) = if pw > 0 && ph > 0 {
        (pw / cols.max(1), ph / rows.max(1))
    } else {
        (10, 20)
    };
    (cols, rows, cw.max(1), ch.max(1))
}

/// Whole pages kept as pictures while scrolling at one scale.
const CACHE_PAGES: usize = 12;

struct View {
    path: PathBuf,
    src: Source,
    pages: Pages,
    fit: Fit,
    /// Middle of the view in page units, so zooming and resizing keep
    /// the place.
    cx: f64,
    cy: f64,
    /// The page thumbnail strip (PDFs with more than one page).
    thumbs: bool,
    /// Light ink on dark paper.
    night: bool,
    /// A page number being typed; Enter goes there.
    typed: String,
    note: Option<String>,
    /// Pages drawn whole at `cache_scale`, oldest first.
    cache: Vec<(usize, CFRetained<CGImage>)>,
    cache_scale: f64,
    /// Thumbnails `thumb_w` pixels wide, by page index.
    thumb_cache: HashMap<usize, CFRetained<CGImage>>,
    thumb_w: f64,
    /// Scroll of the strip in pixels, and the page it last followed (so
    /// it scrolls itself only when the page changes).
    thumb_y: f64,
    thumb_follow: Option<usize>,
    /// Mouse drag in the pages: start cell and the middle then.
    drag: Option<(usize, usize, f64, f64)>,
    /// What the terminal holds: tiles, the strip, the whole-pane picture.
    tiles: Tiles,
    /// Last zoom step: until it settles, frames are one whole picture.
    zoomed_at: Option<Instant>,
}

/// Side of a tile in pixels. The pages drawn at the current scale are cut
/// into squares that go to the terminal once each; a scroll only moves
/// their placements (a few bytes a frame). Over 512, so in Ringmaster
/// each tile is its own GPU texture and never fills the shared atlas.
const TILE: usize = 1024;
/// Tiles kept in the terminal besides those on screen (prefetched ones
/// and ones just scrolled past).
const SPARE_TILES: usize = 6;
/// Kitty image ids: the whole pane (while zooming), the thumbnail strip,
/// then tiles.
const WHOLE_ID: u32 = 1;
const STRIP_ID: u32 = 2;
const FIRST_TILE_ID: u32 = 16;
/// Zooming redraws everything each step; tiles come back once it rests.
const ZOOM_SETTLE: Duration = Duration::from_millis(180);

/// Images in the terminal, so they are sent once and deleted when stale.
#[derive(Default)]
struct Tiles {
    /// Scale and night mode the tiles were drawn for (NaN = none yet).
    scale: f64,
    night: bool,
    /// (tile column, tile row) -> image id, least recently shown first.
    ids: Vec<((usize, usize), u32)>,
    next: u32,
    /// Tiles on screen in the last frame, and the ones just above and
    /// below them, worth sending ahead.
    shown: Vec<(usize, usize)>,
    ahead: Vec<(usize, usize)>,
    /// What the strip image shows (None = no strip image).
    strip: Option<(u64, usize, usize, usize, bool)>,
    /// The whole-pane picture is in the terminal.
    whole: bool,
}

/// The parts of tiles that show in the pages' area: (tile, source
/// rectangle inside the tile, where it lands in the area). `left`/`top`
/// = the drawn pages' pixel at the area's top-left corner; `canvas` =
/// the size of all pages drawn.
type TilePart = ((usize, usize), (usize, usize, usize, usize), (usize, usize));

fn tile_parts(left: i64, top: i64, area: (usize, usize), canvas: (usize, usize)) -> Vec<TilePart> {
    let (aw, ah) = (area.0 as i64, area.1 as i64);
    let (cw, ch) = (canvas.0 as i64, canvas.1 as i64);
    let (x0, x1) = (left.max(0), (left + aw).min(cw));
    let (y0, y1) = (top.max(0), (top + ah).min(ch));
    if x1 <= x0 || y1 <= y0 {
        return Vec::new();
    }
    let t = TILE as i64;
    let mut out = Vec::new();
    for ty in y0 / t..=(y1 - 1) / t {
        for tx in x0 / t..=(x1 - 1) / t {
            let (sx0, sy0) = ((tx * t).max(x0), (ty * t).max(y0));
            let (sx1, sy1) = ((tx * t + t).min(x1), (ty * t + t).min(y1));
            out.push((
                (tx as usize, ty as usize),
                (
                    (sx0 - tx * t) as usize,
                    (sy0 - ty * t) as usize,
                    (sx1 - sx0) as usize,
                    (sy1 - sy0) as usize,
                ),
                ((sx0 - left) as usize, (sy0 - top) as usize),
            ));
        }
    }
    out
}

/// Deletes an image and frees its data (uppercase `I`).
fn kitty_delete(id: u32) -> String {
    format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
}

/// Shows part `src` of image `id` with its top-left corner at pixel
/// (`x`, `y`) of the pane: a cell plus an offset inside it. Under text.
fn kitty_place(id: u32, src: (usize, usize, usize, usize), x: usize, y: usize, g: &Geo) -> String {
    let (sx, sy, sw, sh) = src;
    format!(
        "\x1b[{};{}H\x1b_Ga=p,i={id},p=1,x={sx},y={sy},w={sw},h={sh},X={},Y={},C=1,z=-1,q=2\x1b\\",
        y / g.ch + 1,
        x / g.cw + 1,
        x % g.cw,
        y % g.ch,
    )
}

impl View {
    fn new(path: PathBuf, src: Source) -> View {
        let mut v = View {
            path,
            src,
            pages: Pages::new(Vec::new(), 0.0),
            fit: Fit::Page,
            cx: 0.0,
            cy: 0.0,
            thumbs: false,
            night: false,
            typed: String::new(),
            note: None,
            cache: Vec::new(),
            cache_scale: 0.0,
            thumb_cache: HashMap::new(),
            thumb_w: 0.0,
            thumb_y: 0.0,
            thumb_follow: None,
            drag: None,
            tiles: Tiles {
                scale: f64::NAN,
                next: FIRST_TILE_ID,
                ..Tiles::default()
            },
            zoomed_at: None,
        };
        v.reset();
        v
    }

    /// Fresh layout for the current source.
    fn reset(&mut self) {
        let picture = self.picture();
        let sizes = (1..=self.src.pages()).map(|n| self.src.size(n)).collect();
        self.pages = Pages::new(sizes, if picture { 0.0 } else { PAGE_GAP });
        self.fit = if picture { Fit::Page } else { Fit::Width };
        self.cx = self.pages.width / 2.0;
        // The first page's top: clamp() moves it into the view.
        self.cy = 0.0;
        self.cache.clear();
        self.thumb_cache.clear();
        self.thumb_y = 0.0;
        self.thumb_follow = None;
        self.drag = None;
        // Another source: every tile and the strip are stale.
        self.tiles.scale = f64::NAN;
        self.tiles.strip = None;
    }

    fn picture(&self) -> bool {
        matches!(self.src, Source::Picture { .. })
    }

    fn geo(&self) -> Geo {
        let (cols, rows, cw, ch) = pixel_size();
        self.geo_for(cols, rows, cw, ch)
    }

    fn geo_for(&self, cols: usize, rows: usize, cw: usize, ch: usize) -> Geo {
        let text_rows = rows.saturating_sub(1).max(1);
        let side_cols = if self.thumbs && self.pages.len() > 1 && cols >= 40 {
            (cols / 5).clamp(12, 28)
        } else {
            0
        };
        Geo {
            cols,
            rows,
            cw,
            ch,
            side: side_cols * cw,
            aw: ((cols - side_cols) * cw) as f64,
            ah: (text_rows * ch) as f64,
        }
    }

    /// The page in the middle of the view (from 0).
    fn current(&self) -> usize {
        self.pages.at(self.cy)
    }

    /// Pixels per unit at 100 %: a picture's pixel is a screen pixel, a
    /// PDF point is a screen point.
    fn unit(&self, g: &Geo) -> f64 {
        if self.picture() { 1.0 } else { g.dpr() }
    }

    fn scale(&self, g: &Geo) -> f64 {
        let gap = self.pages.gap;
        let fitted = match self.fit {
            Fit::Width => g.aw / self.pages.width,
            Fit::Page => {
                let (w, h) = self.pages.sizes[self.current()];
                (g.aw / (w + 2.0 * gap)).min(g.ah / (h + 2.0 * gap))
            }
            Fit::Scale(s) => return s.clamp(MIN_SCALE, MAX_SCALE),
        };
        // A small picture isn't blown up to fit.
        let fitted = if self.picture() {
            fitted.min(self.unit(g))
        } else {
            fitted
        };
        fitted.clamp(MIN_SCALE, MAX_SCALE)
    }

    /// Keeps the view on the pages: centered where they're smaller than
    /// the pane.
    fn clamp(&mut self, g: &Geo) {
        let s = self.scale(g);
        let (hw, hh) = (g.aw / (2.0 * s), g.ah / (2.0 * s));
        let (w, h) = (self.pages.width, self.pages.height);
        self.cx = if w <= 2.0 * hw {
            w / 2.0
        } else {
            self.cx.clamp(hw, w - hw)
        };
        self.cy = if h <= 2.0 * hh {
            h / 2.0
        } else {
            self.cy.clamp(hh, h - hh)
        };
    }

    /// Shows page `n` (from 1): whole and centered when it fits, else
    /// from its top.
    fn go(&mut self, n: usize, g: &Geo) {
        let i = n.clamp(1, self.pages.len()) - 1;
        let top = self.pages.tops[i];
        self.cy = top;
        let s = self.scale(g);
        let (_, h) = self.pages.sizes[i];
        let gap = self.pages.gap;
        self.cy = if (h + 2.0 * gap) * s <= g.ah {
            top + h / 2.0
        } else {
            top - gap + g.ah / (2.0 * s)
        };
        self.clamp(g);
    }

    /// ← / →: a page in a PDF, else the next picture in the folder.
    fn step(&mut self, forward: bool, g: &Geo) {
        if self.pages.len() > 1 {
            let at = self.current() + 1;
            let n = if forward {
                at + 1
            } else {
                at.saturating_sub(1)
            };
            self.go(n, g);
            return;
        }
        let list = siblings(&self.path);
        let at = list.iter().position(|p| *p == self.path).unwrap_or(0);
        let next = if forward {
            (at + 1) % list.len()
        } else {
            (at + list.len() - 1) % list.len()
        };
        let path = list[next].clone();
        match Source::open(&path) {
            Ok(src) => {
                self.path = path;
                self.src = src;
                self.reset();
                self.note = None;
            }
            Err(e) => self.note = Some(e),
        }
    }

    /// Moves the view by pixels.
    fn scroll(&mut self, dx: f64, dy: f64, g: &Geo) {
        let s = self.scale(g);
        self.cx += dx / s;
        self.cy += dy / s;
        self.clamp(g);
    }

    /// Zooms by `f` keeping the point at `at` (pixels in the pages'
    /// area; the middle by default) where it is.
    fn zoom(&mut self, f: f64, at: Option<(f64, f64)>, g: &Geo) {
        let s = self.scale(g);
        let (mx, my) = at.unwrap_or((g.aw / 2.0, g.ah / 2.0));
        let (ox, oy) = (mx - g.aw / 2.0, my - g.ah / 2.0);
        let (px, py) = (self.cx + ox / s, self.cy + oy / s);
        let ns = (s * f).clamp(MIN_SCALE, MAX_SCALE);
        self.fit = Fit::Scale(ns);
        self.zoomed_at = Some(Instant::now());
        self.cx = px - ox / ns;
        self.cy = py - oy / ns;
        self.clamp(g);
    }

    fn set_fit(&mut self, fit: Fit, g: &Geo) {
        let cur = self.current();
        self.fit = fit;
        if fit == Fit::Page {
            self.go(cur + 1, g);
        } else {
            self.clamp(g);
        }
    }

    fn default_fit(&self) -> Fit {
        if self.picture() {
            Fit::Page
        } else {
            Fit::Width
        }
    }

    fn frame(&mut self, g: &Geo) -> Vec<u8> {
        self.clamp(g);
        let s = self.scale(g);
        let mut out = Vec::new();
        // ED 2 also takes every placement off the screen (images stay).
        out.extend_from_slice(b"\x1b[?2026h\x1b[2J");
        if self.zoomed_at.is_some_and(|t| t.elapsed() < ZOOM_SETTLE) {
            self.whole_frame(g, s, &mut out);
        } else {
            self.zoomed_at = None;
            self.tiled_frame(g, s, &mut out);
        }
        out.extend_from_slice(self.status(g, s).as_bytes());
        out.extend_from_slice(b"\x1b[?2026l");
        out
    }

    /// While zooming: the pane as one picture drawn for this frame.
    fn whole_frame(&mut self, g: &Geo, s: f64, out: &mut Vec<u8>) {
        self.drop_tiles(out);
        let (w, h) = (g.side + g.aw as usize, g.ah as usize);
        match self.image(g, s) {
            Some(rgba) => {
                out.extend_from_slice(b"\x1b[1;1H");
                out.extend_from_slice(&kitty_send(&rgba, w, h, "a=T,i=1,C=1,z=-1"));
                self.tiles.whole = true;
            }
            None => self.note = Some("couldn't draw this page".into()),
        }
    }

    /// Deletes every tile in the terminal.
    fn drop_tiles(&mut self, out: &mut Vec<u8>) {
        for (_, id) in self.tiles.ids.drain(..) {
            out.extend_from_slice(kitty_delete(id).as_bytes());
        }
        self.tiles.shown.clear();
        self.tiles.ahead.clear();
        self.tiles.scale = f64::NAN;
    }

    /// The pages as tiles the terminal already has (new ones are sent),
    /// and the strip.
    fn tiled_frame(&mut self, g: &Geo, s: f64, out: &mut Vec<u8>) {
        if self.tiles.whole {
            out.extend_from_slice(kitty_delete(WHOLE_ID).as_bytes());
            self.tiles.whole = false;
        }
        if self.tiles.scale != s || self.tiles.night != self.night {
            self.drop_tiles(out);
            self.tiles.scale = s;
            self.tiles.night = self.night;
        }
        if self.cache_scale != s {
            self.cache.clear();
            self.cache_scale = s;
        }
        let canvas = self.canvas(s);
        let left = (self.cx * s - g.aw / 2.0).round() as i64;
        let top = (self.cy * s - g.ah / 2.0).round() as i64;
        let parts = tile_parts(left, top, (g.aw as usize, g.ah as usize), canvas);
        self.tiles.shown = parts.iter().map(|p| p.0).collect();
        for (tile, src, (x, y)) in parts {
            let Some(id) = self.tile(tile, out) else {
                self.note = Some("couldn't draw this page".into());
                continue;
            };
            out.extend_from_slice(kitty_place(id, src, g.side + x, y, g).as_bytes());
        }
        // Rows just above and below the screen, sent while idle.
        self.tiles.ahead.clear();
        if let (Some(first), Some(last)) = (self.tiles.shown.first(), self.tiles.shown.last()) {
            let rows = canvas.1.div_ceil(TILE);
            let (r0, r1) = (first.1, last.1);
            for tx in first.0..=last.0 {
                if r1 + 1 < rows {
                    self.tiles.ahead.push((tx, r1 + 1));
                }
                if r0 > 0 {
                    self.tiles.ahead.push((tx, r0 - 1));
                }
            }
        }
        self.forget_tiles(out);
        self.strip_frame(g, out);
    }

    /// Size in pixels of all pages drawn at `s`.
    fn canvas(&self, s: f64) -> (usize, usize) {
        (
            (self.pages.width * s).ceil() as usize,
            (self.pages.height * s).ceil() as usize,
        )
    }

    /// The image id of a tile, sending it first when the terminal
    /// doesn't have it.
    fn tile(&mut self, tile: (usize, usize), out: &mut Vec<u8>) -> Option<u32> {
        if let Some(at) = self.tiles.ids.iter().position(|(t, _)| *t == tile) {
            let hit = self.tiles.ids.remove(at);
            self.tiles.ids.push(hit);
            return Some(hit.1);
        }
        let rgba = self.draw_tile(tile, self.tiles.scale)?;
        let id = self.tiles.next;
        self.tiles.next = if id == u32::MAX {
            FIRST_TILE_ID
        } else {
            id + 1
        };
        out.extend_from_slice(&kitty_send(&rgba, TILE, TILE, &format!("a=t,i={id}")));
        self.tiles.ids.push((tile, id));
        Some(id)
    }

    /// Deletes the least recently shown tiles past the spare count.
    fn forget_tiles(&mut self, out: &mut Vec<u8>) {
        let mut over = self
            .tiles
            .ids
            .len()
            .saturating_sub(self.tiles.shown.len() + SPARE_TILES);
        let mut i = 0;
        while over > 0 && i < self.tiles.ids.len() {
            let (tile, id) = self.tiles.ids[i];
            if self.tiles.shown.contains(&tile) {
                i += 1;
                continue;
            }
            self.tiles.ids.remove(i);
            out.extend_from_slice(kitty_delete(id).as_bytes());
            over -= 1;
        }
    }

    /// Sends one tile next to the screen while nothing else happens, so
    /// scrolling on finds it there. None = nothing left to send.
    fn send_ahead(&mut self) -> Option<Vec<u8>> {
        if self.tiles.scale.is_nan() || self.tiles.ids.len() >= self.tiles.shown.len() + SPARE_TILES
        {
            return None;
        }
        let tile = *self
            .tiles
            .ahead
            .iter()
            .find(|t| !self.tiles.ids.iter().any(|(have, _)| have == *t))?;
        let mut out = Vec::new();
        if self.tile(tile, &mut out).is_none() {
            // Not drawable: don't try it again this frame.
            self.tiles.ahead.retain(|t| *t != tile);
        }
        Some(out)
    }

    /// How long the event loop may sleep before there is work: a zoom
    /// settling, a tile to send ahead.
    fn wake_in(&self) -> Option<Duration> {
        if let Some(t) = self.zoomed_at {
            return Some(ZOOM_SETTLE.saturating_sub(t.elapsed()));
        }
        let more = self.tiles.ids.len() < self.tiles.shown.len() + SPARE_TILES
            && self
                .tiles
                .ahead
                .iter()
                .any(|t| !self.tiles.ids.iter().any(|(have, _)| have == t));
        more.then_some(Duration::ZERO)
    }

    /// One tile of the pages drawn at `s` (RGBA, TILE x TILE): pages with
    /// their shadow, transparent around them.
    fn draw_tile(&mut self, (tx, ty): (usize, usize), s: f64) -> Option<Vec<u8>> {
        let ctx = bitmap(TILE, TILE)?;
        let t = TILE as f64;
        let (x0, y0) = ((tx * TILE) as f64, (ty * TILE) as f64);
        // A shadow reaches a few pixels past its page.
        let first = self.pages.at((y0 - 8.0).max(0.0) / s);
        let last = self.pages.at((y0 + t) / s);
        let keep = CACHE_PAGES.max(last - first + 2);
        for i in first..=last {
            let (pw, ph) = self.pages.sizes[i];
            let (sw, sh) = (pw * s, ph * s);
            // Whole pixels, the same in every tile, so tiles meet exactly.
            let x = (self.pages.left(i) * s).round() - x0;
            let y = (self.pages.tops[i] * s).round() - y0;
            if x > t || y > t || x + sw < -8.0 || y + sh < -8.0 {
                continue;
            }
            if !self.picture() {
                shadow(&ctx, x, t - y - sh, sw, sh);
            }
            match self.cached(i + 1, s, keep) {
                Some(img) => {
                    let (iw, ih) = (
                        CGImage::width(Some(&img)) as f64,
                        CGImage::height(Some(&img)) as f64,
                    );
                    CGContext::draw_image(
                        Some(&ctx),
                        CGRect::new(CGPoint::new(x, t - y - ih), CGSize::new(iw, ih)),
                        Some(&img),
                    );
                }
                None => self.src.draw(&ctx, i + 1, CGPoint::new(x, t - y - sh), s),
            }
        }
        pixels(&ctx, TILE, TILE, self.night)
    }

    /// The thumbnail strip as its own image, sent again only when it
    /// shows something else.
    fn strip_frame(&mut self, g: &Geo, out: &mut Vec<u8>) {
        if g.side == 0 {
            if self.tiles.strip.take().is_some() {
                out.extend_from_slice(kitty_delete(STRIP_ID).as_bytes());
            }
            return;
        }
        self.follow_thumbs(g);
        let look = (
            self.thumb_y.to_bits(),
            self.current(),
            g.side,
            g.ah as usize,
            self.night,
        );
        if self.tiles.strip != Some(look) {
            let Some(ctx) = bitmap(g.side, g.ah as usize) else {
                return;
            };
            self.draw_thumbs(&ctx, g);
            let Some(rgba) = pixels(&ctx, g.side, g.ah as usize, self.night) else {
                return;
            };
            out.extend_from_slice(&kitty_send(&rgba, g.side, g.ah as usize, "a=t,i=2"));
            self.tiles.strip = Some(look);
        }
        out.extend_from_slice(
            kitty_place(STRIP_ID, (0, 0, g.side, g.ah as usize), 0, 0, g).as_bytes(),
        );
    }

    /// The pane's picture: pages (with a shadow on PDFs), the strip.
    fn image(&mut self, g: &Geo, s: f64) -> Option<Vec<u8>> {
        let (w, h) = (g.side + g.aw as usize, g.ah as usize);
        let ctx = bitmap(w, h)?;
        if self.cache_scale != s {
            self.cache.clear();
            self.cache_scale = s;
        }
        let left = self.cx * s - g.aw / 2.0;
        let top = self.cy * s - g.ah / 2.0;
        let first = self.pages.at(top / s);
        let last = self.pages.at((top + g.ah) / s);
        let keep = CACHE_PAGES.max(last - first + 2);
        CGContext::save_g_state(Some(&ctx));
        CGContext::clip_to_rect(
            Some(&ctx),
            CGRect::new(CGPoint::new(g.side as f64, 0.0), CGSize::new(g.aw, g.ah)),
        );
        for i in first..=last {
            let (pw, ph) = self.pages.sizes[i];
            // Whole pixels, so a cached page lands 1:1 and stays sharp.
            let x = (g.side as f64 + self.pages.left(i) * s - left).round();
            let y = (self.pages.tops[i] * s - top).round();
            let (sw, sh) = (pw * s, ph * s);
            if !self.picture() {
                shadow(&ctx, x, g.ah - y - sh, sw, sh);
            }
            match self.cached(i + 1, s, keep) {
                Some(img) => {
                    let (iw, ih) = (
                        CGImage::width(Some(&img)) as f64,
                        CGImage::height(Some(&img)) as f64,
                    );
                    CGContext::draw_image(
                        Some(&ctx),
                        CGRect::new(CGPoint::new(x, g.ah - y - ih), CGSize::new(iw, ih)),
                        Some(&img),
                    );
                }
                None => self
                    .src
                    .draw(&ctx, i + 1, CGPoint::new(x, g.ah - y - sh), s),
            }
        }
        CGContext::restore_g_state(Some(&ctx));
        if g.side > 0 {
            self.draw_thumbs(&ctx, g);
        }
        pixels(&ctx, w, h, self.night)
    }

    fn cached(&mut self, n: usize, s: f64, keep: usize) -> Option<CFRetained<CGImage>> {
        if let Some(at) = self.cache.iter().position(|(p, _)| *p == n) {
            let hit = self.cache.remove(at);
            let img = hit.1.clone();
            self.cache.push(hit);
            return Some(img);
        }
        let img = self.src.picture_of(n, s)?;
        self.cache.push((n, img.clone()));
        while self.cache.len() > keep {
            self.cache.remove(0);
        }
        Some(img)
    }

    /// Thumbnail slots in the strip before scrolling: (top, width,
    /// height) in pixels, and the strip's padding.
    fn thumb_slots(&self, g: &Geo) -> (f64, Vec<(f64, f64, f64)>) {
        let pad = (g.ch as f64 / 2.0).max(4.0);
        let tw = (g.side as f64 - 2.0 * pad).max(8.0);
        let mut y = pad;
        let slots = self
            .pages
            .sizes
            .iter()
            .map(|&(w, h)| {
                let k = (tw / w).min(tw * 1.5 / h);
                let (sw, sh) = ((w * k).round(), (h * k).round());
                let slot = (y, sw, sh);
                y += sh + pad;
                slot
            })
            .collect();
        (pad, slots)
    }

    /// Scrolls the strip to the current page when that changed, and
    /// keeps it inside its length.
    fn follow_thumbs(&mut self, g: &Geo) {
        let (pad, slots) = self.thumb_slots(g);
        let cur = self.current();
        let total = slots.last().map_or(0.0, |&(t, _, h)| t + h + pad);
        if self.thumb_follow != Some(cur) {
            let (t, _, h) = slots[cur];
            if t - pad < self.thumb_y {
                self.thumb_y = t - pad;
            } else if t + h + pad > self.thumb_y + g.ah {
                self.thumb_y = t + h + pad - g.ah;
            }
            self.thumb_follow = Some(cur);
        }
        self.thumb_y = self.thumb_y.clamp(0.0, (total - g.ah).max(0.0));
    }

    fn draw_thumbs(&mut self, ctx: &CGContext, g: &Geo) {
        let (pad, slots) = self.thumb_slots(g);
        let side = g.side as f64;
        let tw = side - 2.0 * pad;
        if self.thumb_w != tw {
            self.thumb_cache.clear();
            self.thumb_w = tw;
        }
        let cur = self.current();
        self.follow_thumbs(g);
        // A faint strip with an edge line, like Preview's sidebar.
        CGContext::set_rgb_fill_color(Some(ctx), 0.5, 0.5, 0.5, 0.12);
        CGContext::fill_rect(
            Some(ctx),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(side, g.ah)),
        );
        CGContext::set_rgb_fill_color(Some(ctx), 0.5, 0.5, 0.5, 0.3);
        CGContext::fill_rect(
            Some(ctx),
            CGRect::new(CGPoint::new(side - 1.0, 0.0), CGSize::new(1.0, g.ah)),
        );
        for (i, &(t, w, h)) in slots.iter().enumerate() {
            let y = t - self.thumb_y;
            if y + h < 0.0 || y > g.ah {
                continue;
            }
            let x = (pad + (tw - w) / 2.0).round();
            let cg_y = (g.ah - y - h).round();
            if i == cur {
                // Ringmaster's gold around the current page.
                CGContext::set_rgb_fill_color(Some(ctx), 0.83, 0.66, 0.22, 1.0);
                let b = (pad / 2.0).clamp(2.0, 5.0);
                CGContext::fill_rect(
                    Some(ctx),
                    CGRect::new(
                        CGPoint::new(x - b, cg_y - b),
                        CGSize::new(w + 2.0 * b, h + 2.0 * b),
                    ),
                );
            } else {
                shadow(ctx, x, cg_y, w, h);
            }
            let img = match self.thumb_cache.get(&i) {
                Some(img) => Some(img.clone()),
                None => {
                    let k = w / self.pages.sizes[i].0;
                    let img = self.src.picture_of(i + 1, k);
                    if let Some(img) = &img {
                        self.thumb_cache.insert(i, img.clone());
                    }
                    img
                }
            };
            if let Some(img) = img {
                CGContext::draw_image(
                    Some(ctx),
                    CGRect::new(CGPoint::new(x, cg_y), CGSize::new(w, h)),
                    Some(&img),
                );
            }
        }
    }

    /// The thumbnail under a cell, if the strip is shown there.
    fn thumb_at(&self, col: usize, row: usize, g: &Geo) -> Option<usize> {
        if g.side == 0 || col * g.cw >= g.side {
            return None;
        }
        let (pad, slots) = self.thumb_slots(g);
        let y = (row * g.ch) as f64 + g.ch as f64 / 2.0 + self.thumb_y;
        slots
            .iter()
            .position(|&(t, _, h)| y >= t - pad / 2.0 && y < t + h + pad / 2.0)
    }

    fn status(&self, g: &Geo, s: f64) -> String {
        let name = self
            .path
            .file_name()
            .map_or(String::new(), |n| n.to_string_lossy().into_owned());
        let mut left = format!(" {name}");
        if self.picture() {
            let (w, h) = self.pages.sizes[0];
            left.push_str(&format!("   {}×{}", w as usize, h as usize));
        } else {
            left.push_str(&format!(
                "   page {} of {}",
                self.current() + 1,
                self.pages.len()
            ));
        }
        left.push_str(&format!("   {:.0}%", s / self.unit(g) * 100.0));
        match self.fit {
            Fit::Width => left.push_str(" fit width"),
            Fit::Page if !self.picture() => left.push_str(" whole page"),
            _ => {}
        }
        if self.night {
            left.push_str("   night");
        }
        if !self.typed.is_empty() {
            left.push_str(&format!("   go to page: {}▏ Enter", self.typed));
        }
        if let Some(n) = &self.note {
            left.push_str("   ");
            left.push_str(n);
        }
        let right = if self.picture() {
            "←→ next  + - zoom  o Preview  q quit "
        } else {
            "t pages  i night  w f fit  + - zoom  o Preview  q quit "
        };
        let cols = g.cols;
        let lw = left.chars().count();
        let rw = right.chars().count();
        let line = if lw + rw < cols {
            format!("{left}{}{right}", " ".repeat(cols - lw - rw))
        } else {
            left.chars().take(cols).collect::<String>()
        };
        let pad = cols.saturating_sub(line.chars().count());
        format!(
            "\x1b[{};1H\x1b[0;7m{line}{}\x1b[0m",
            g.rows,
            " ".repeat(pad)
        )
    }

    /// One event; None = quit, else whether the view changed.
    fn handle(&mut self, e: Event, g: &Geo) -> Option<bool> {
        let line = g.ch as f64 * 3.0;
        let screen = (g.ah - 2.0 * g.ch as f64).max(g.ch as f64);
        match e {
            Event::Focus(_) | Event::Osc(_) => {}
            Event::Key(k) => {
                let cmd = k.mods & m::SUPER != 0;
                let shift = k.mods & m::SHIFT != 0;
                let plain = k.mods & !m::SHIFT == 0;
                match (&k.key, k.text.as_deref()) {
                    (K::Esc, _) if !self.typed.is_empty() => self.typed.clear(),
                    (K::Esc, _) => return None,
                    (K::Char('q'), _) if k.mods & (m::CTRL | m::SUPER) != 0 || k.mods == 0 => {
                        return None;
                    }
                    (K::Char('w'), _) if cmd => return None,
                    (K::Enter, _) if !self.typed.is_empty() => {
                        let n = self.typed.parse().unwrap_or(1);
                        self.typed.clear();
                        self.go(n, g);
                    }
                    (K::Backspace, _) if !self.typed.is_empty() => {
                        self.typed.pop();
                    }
                    (K::Char('0'), _) if cmd => {
                        let unit = self.unit(g);
                        self.set_fit(Fit::Scale(unit), g);
                    }
                    (K::Char('9'), _) if cmd => self.set_fit(Fit::Page, g),
                    (K::Char('0'), _) if k.mods == 0 && self.typed.is_empty() => {
                        self.set_fit(self.default_fit(), g)
                    }
                    (K::Char(c @ '0'..='9'), _) if k.mods == 0 && !self.picture() => {
                        if self.typed.len() < 6 {
                            self.typed.push(*c);
                        }
                    }
                    (K::Char('o'), _) if k.mods == 0 => {
                        let mut open = crate::os::open_command();
                        if cfg!(target_os = "macos") {
                            open.args(["-a", "Preview"]);
                        }
                        let _ = open.arg(&self.path).spawn();
                        self.note = Some("opened in Preview".into());
                    }
                    (K::Char('t'), _) if k.mods == 0 => {
                        if self.pages.len() > 1 {
                            self.thumbs = !self.thumbs;
                            self.thumb_follow = None;
                        } else {
                            self.note = Some("one page: no thumbnails".into());
                        }
                    }
                    (K::Char('i'), _) if k.mods == 0 => self.night = !self.night,
                    (K::Char('w'), _) if k.mods == 0 => self.set_fit(Fit::Width, g),
                    (K::Char('f'), _) if k.mods == 0 => self.set_fit(Fit::Page, g),
                    (K::Char('=' | '+'), _) | (_, Some("+")) => self.zoom(1.25, None, g),
                    (K::Char('-' | '_'), _) => self.zoom(0.8, None, g),
                    (K::Left, _) if shift => self.scroll(-g.aw / 10.0, 0.0, g),
                    (K::Right, _) if shift => self.scroll(g.aw / 10.0, 0.0, g),
                    (K::Left, _) | (K::Char('p'), _) if !cmd => self.step(false, g),
                    (K::Right, _) | (K::Char('n'), _) if !cmd => self.step(true, g),
                    (K::PageUp, _) => self.scroll(0.0, -screen, g),
                    (K::PageDown, _) => self.scroll(0.0, screen, g),
                    (K::Char(' '), _) if self.picture() => self.step(!shift, g),
                    (K::Char(' '), _) => self.scroll(0.0, if shift { -screen } else { screen }, g),
                    (K::Up, _) if cmd => self.go(1, g),
                    (K::Down, _) if cmd => self.go(self.pages.len(), g),
                    (K::Up | K::Char('k'), _) if plain => self.scroll(0.0, -line, g),
                    (K::Down | K::Char('j'), _) if plain => self.scroll(0.0, line, g),
                    (K::Char('h'), _) if plain => self.scroll(-line, 0.0, g),
                    (K::Char('l'), _) if plain => self.scroll(line, 0.0, g),
                    (K::Home | K::Char('g'), _) => self.go(1, g),
                    (K::End | K::Char('G'), _) => self.go(self.pages.len(), g),
                    _ => return Some(false),
                }
            }
            Event::Mouse {
                kind,
                col,
                row,
                mods,
                px,
                ..
            } => {
                let in_strip = g.side > 0 && col * g.cw < g.side;
                let at = (
                    (col * g.cw + g.cw / 2) as f64 - g.side as f64,
                    (row * g.ch + g.ch / 2) as f64,
                );
                // A notch scrolls two rows; with mode 7503 the terminal
                // says how many pixels (a trackpad: a few per event).
                let wheel = if px > 0 { px as f64 } else { g.ch as f64 * 2.0 };
                let zoom_by = if px > 0 {
                    (px as f64 * 0.002).min(0.5).exp()
                } else {
                    1.1
                };
                let zooming = mods & (m::CTRL | m::SUPER) != 0;
                match kind {
                    MouseKind::WheelUp if zooming => self.zoom(zoom_by, Some(at), g),
                    MouseKind::WheelDown if zooming => self.zoom(1.0 / zoom_by, Some(at), g),
                    MouseKind::WheelUp | MouseKind::WheelDown if in_strip => {
                        let d = if kind == MouseKind::WheelUp {
                            -wheel
                        } else {
                            wheel
                        };
                        self.thumb_y += d;
                        // Scrolling the strip by hand: don't snap back.
                        self.thumb_follow = Some(self.current());
                    }
                    MouseKind::WheelUp if mods & m::SHIFT != 0 => self.scroll(-wheel, 0.0, g),
                    MouseKind::WheelDown if mods & m::SHIFT != 0 => self.scroll(wheel, 0.0, g),
                    MouseKind::WheelUp => self.scroll(0.0, -wheel, g),
                    MouseKind::WheelDown => self.scroll(0.0, wheel, g),
                    MouseKind::WheelLeft => self.scroll(-wheel, 0.0, g),
                    MouseKind::WheelRight => self.scroll(wheel, 0.0, g),
                    MouseKind::Press if in_strip => match self.thumb_at(col, row, g) {
                        Some(i) => self.go(i + 1, g),
                        None => return Some(false),
                    },
                    MouseKind::Press => {
                        self.drag = Some((col, row, self.cx, self.cy));
                        return Some(false);
                    }
                    MouseKind::Drag => {
                        let Some((c0, r0, cx, cy)) = self.drag else {
                            return Some(false);
                        };
                        let s = self.scale(g);
                        self.cx = cx - (col as f64 - c0 as f64) * g.cw as f64 / s;
                        self.cy = cy - (row as f64 - r0 as f64) * g.ch as f64 / s;
                        self.clamp(g);
                    }
                    MouseKind::Release => {
                        self.drag = None;
                        return Some(false);
                    }
                }
            }
            Event::Paste(_) => return Some(false),
        }
        Some(true)
    }
}

/// A soft shadow under a page (CoreGraphics coordinates: y up).
fn shadow(ctx: &CGContext, x: f64, y: f64, w: f64, h: f64) {
    CGContext::set_rgb_fill_color(Some(ctx), 0.0, 0.0, 0.0, 0.10);
    CGContext::fill_rect(
        Some(ctx),
        CGRect::new(
            CGPoint::new(x - 2.0, y - 4.0),
            CGSize::new(w + 4.0, h + 5.0),
        ),
    );
    CGContext::set_rgb_fill_color(Some(ctx), 0.0, 0.0, 0.0, 0.16);
    CGContext::fill_rect(
        Some(ctx),
        CGRect::new(
            CGPoint::new(x - 1.0, y - 2.0),
            CGSize::new(w + 2.0, h + 3.0),
        ),
    );
}

/// Where each PDF was left: `fit<TAB>cx<TAB>cy<TAB>path` lines, newest
/// last, in Ringmaster's state folder.
fn places_file() -> PathBuf {
    crate::session::state_dir().join("viewer-places.txt")
}

const PLACES_KEPT: usize = 300;

fn find_place(text: &str, path: &Path) -> Option<(Fit, f64, f64)> {
    let want = path.to_string_lossy();
    text.lines().rev().find_map(|l| {
        let mut f = l.splitn(4, '\t');
        let (fit, cx, cy, p) = (f.next()?, f.next()?, f.next()?, f.next()?);
        if p != want {
            return None;
        }
        let (cx, cy) = (cx.parse::<f64>().ok()?, cy.parse::<f64>().ok()?);
        (cx.is_finite() && cy.is_finite()).then_some((Fit::load(fit)?, cx, cy))
    })
}

fn put_place(text: &str, path: &Path, fit: Fit, cx: f64, cy: f64) -> String {
    let want = path.to_string_lossy();
    let mut lines: Vec<&str> = text
        .lines()
        .filter(|l| l.splitn(4, '\t').nth(3).is_some_and(|p| p != want))
        .collect();
    let new = format!("{}\t{cx:.2}\t{cy:.2}\t{want}", fit.save());
    lines.push(&new);
    let from = lines.len().saturating_sub(PLACES_KEPT);
    let mut out = lines[from..].join("\n");
    out.push('\n');
    out
}

fn load_place(path: &Path) -> Option<(Fit, f64, f64)> {
    find_place(&std::fs::read_to_string(places_file()).ok()?, path)
}

fn save_place(v: &View) {
    if v.picture() {
        return;
    }
    let file = places_file();
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&file, put_place(&text, &v.path, v.fit, v.cx, v.cy));
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return i32::from(args.is_empty());
    }
    let path = PathBuf::from(&args[0]);
    let path = if path.is_absolute() {
        path
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let src = match Source::open(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("ring view: {}: {e}", path.display());
            return 1;
        }
    };
    let mut v = View::new(path, src);
    match args.get(1).and_then(|p| p.parse::<usize>().ok()) {
        Some(page) => {
            let g = v.geo();
            v.go(page, &g);
        }
        // A PDF opens where it was left.
        None if !v.picture() => {
            if let Some((fit, cx, cy)) = load_place(&v.path) {
                v.fit = fit;
                v.cx = cx;
                v.cy = cy;
            }
        }
        None => {}
    }
    let restore = match raw_mode() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("ring view: {e}");
            return 1;
        }
    };
    let saved = restore.termios;
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let mut out = std::io::stdout();
        let _ = out.write_all(DELETE_IMAGES);
        let _ = out.write_all(PIXEL_WHEEL_OFF.as_bytes());
        let _ = out.write_all(LEAVE.as_bytes());
        let _ = out.flush();
        // SAFETY: restoring the attributes read at start.
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &saved);
        }
        default_hook(info);
    }));
    let code = event_loop(&mut v);
    save_place(&v);
    let mut out = std::io::stdout();
    let _ = out.write_all(DELETE_IMAGES);
    let _ = out.write_all(PIXEL_WHEEL_OFF.as_bytes());
    let _ = out.flush();
    drop(restore);
    code
}

/// Alt screen, kitty keys, the ⌘ keys for zoom and first/last page (the
/// others stay Ringmaster's), mouse buttons, drags and wheel (in pixels
/// where the terminal can: 7503); no cursor.
const ENTER: &str = "\x1b[?1049h\x1b[>29u\
    \x1b]7502;super+= super+shift+= super++ super+- super+0 super+arrow_up super+arrow_down\x1b\\\
    \x1b[?7503h\x1b[?1002h\x1b[?1006h\x1b[?25l\x1b[2J";
/// The editor's LEAVE doesn't know 7503.
const PIXEL_WHEEL_OFF: &str = "\x1b[?7503l";

fn event_loop(v: &mut View) -> i32 {
    let mut out = std::io::stdout();
    let mut stdin = std::io::stdin();
    let _ = out.write_all(ENTER.as_bytes());
    let mut decoder = Decoder::default();
    let mut buf = vec![0u8; 16 * 1024];
    let mut dirty = true;
    loop {
        if dirty {
            let g = v.geo();
            let f = v.frame(&g);
            if out.write_all(&f).and_then(|_| out.flush()).is_err() {
                return 1;
            }
            dirty = false;
        }
        if RESIZED.swap(false, Ordering::Relaxed) {
            dirty = true;
            continue;
        }
        let mut timeout = if decoder.pending() {
            Duration::from_millis(25)
        } else {
            Duration::from_secs(5)
        };
        if v.zoomed_at.is_some_and(|t| t.elapsed() >= ZOOM_SETTLE) {
            // The zoom rested: draw it as tiles.
            dirty = true;
            continue;
        }
        if let Some(t) = v.wake_in() {
            timeout = timeout.min(t);
        }
        if timeout.is_zero() && !wait_input(Some(Duration::ZERO)) {
            // Idle: send a tile next to the screen ahead of scrolling.
            match v.send_ahead() {
                Some(bytes) => {
                    if out.write_all(&bytes).and_then(|_| out.flush()).is_err() {
                        return 1;
                    }
                    continue;
                }
                None => timeout = Duration::from_secs(5),
            }
        }
        let events = if wait_input(Some(timeout)) {
            match stdin.read(&mut buf) {
                Ok(0) => return 0,
                Ok(n) => decoder.feed(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => Vec::new(),
                Err(_) => return 1,
            }
        } else {
            decoder.flush()
        };
        if RESIZED.swap(false, Ordering::Relaxed) {
            dirty = true;
        }
        // Every event of a read, then one frame: a fast wheel doesn't
        // queue a frame per step.
        let g = v.geo();
        for e in events {
            match v.handle(e, &g) {
                None => return 0,
                Some(changed) => dirty |= changed,
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    /// A PDF with blank pages of the given sizes (points), made by hand.
    fn pdf_with(path: &Path, sizes: &[(u32, u32)]) {
        // 1 catalog, 2 pages, 3 an empty content stream, 4.. the pages.
        let mut objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            String::new(),
            "<< /Length 0 >>\nstream\n\nendstream".to_string(),
        ];
        let mut kids = Vec::new();
        for (i, (w, h)) in sizes.iter().enumerate() {
            kids.push(format!("{} 0 R", i + 4));
            objs.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Resources << >> /Contents 3 0 R >>"
            ));
        }
        objs[1] = format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            sizes.len()
        );
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes(),
        );
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objs.len() + 1
            )
            .as_bytes(),
        );
        std::fs::write(path, out).unwrap();
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ring-view-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn pages_stack_with_gaps() {
        let p = Pages::new(vec![(100.0, 200.0), (50.0, 100.0)], 10.0);
        assert_eq!(p.tops, vec![10.0, 220.0]);
        assert_eq!(p.width, 120.0);
        assert_eq!(p.height, 330.0);
        assert_eq!(p.at(0.0), 0);
        assert_eq!(p.at(215.0), 0, "the gap belongs to the page above");
        assert_eq!(p.at(220.0), 1);
        assert_eq!(p.at(9999.0), 1);
        assert_eq!(p.left(1), 35.0);
    }

    #[test]
    fn a_pdf_scrolls_as_one_column() {
        let dir = temp("column");
        let pdf = dir.join("book.pdf");
        pdf_with(&pdf, &[(600, 800), (600, 800), (600, 800)]);
        let mut v = View::new(pdf, Source::open(&dir.join("book.pdf")).unwrap());
        assert_eq!(v.fit, Fit::Width);
        // 62 x 41 cells of 10 x 20 px: pages get 620 x 800 px.
        let g = v.geo_for(62, 41, 10, 20);
        v.clamp(&g);
        assert_eq!(v.current(), 0, "opens at the top");
        let s = v.scale(&g);
        assert!((s - 1.0).abs() < 1e-9, "fit width: 620 pt + gaps in 640 px");
        v.go(2, &g);
        assert_eq!(v.current(), 1);
        // The page is taller than the pane: its top shows, after the gap.
        let top = v.cy - g.ah / (2.0 * s);
        assert!((top - (v.pages.tops[1] - PAGE_GAP)).abs() < 1e-9);
        // Scrolling far down stops at the end.
        v.scroll(0.0, 1e9, &g);
        assert_eq!(v.current(), 2);
        assert!((v.cy + g.ah / (2.0 * s) - v.pages.height).abs() < 1e-9);
        // Right arrow from the last page stays on it; left goes back.
        v.step(true, &g);
        assert_eq!(v.current(), 2);
        v.step(false, &g);
        assert_eq!(v.current(), 1);
        // Whole page fits one page in the pane, centered.
        v.set_fit(Fit::Page, &g);
        assert_eq!(v.current(), 1);
        let s = v.scale(&g);
        assert!(820.0 * s <= g.ah + 1e-9);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tiles_cover_the_area_once() {
        // Area 600 x 900 at (-50, 1000) of a 1500 x 5000 canvas: the
        // pages start 50 px in; rows 0 and 1 of tiles show.
        let parts = tile_parts(-50, 1000, (600, 900), (1500, 5000));
        assert_eq!(
            parts,
            vec![
                ((0, 0), (0, 1000, 550, 24), (50, 0)),
                ((0, 1), (0, 0, 550, 876), (50, 24)),
            ]
        );
        // Across a column edge, and nothing outside the canvas.
        let parts = tile_parts(1000, 0, (100, 10), (1100, 5));
        assert_eq!(
            parts,
            vec![
                ((0, 0), (1000, 0, 24, 5), (0, 0)),
                ((1, 0), (0, 0, 76, 5), (24, 0))
            ]
        );
        assert!(tile_parts(0, 6000, (100, 100), (1100, 5000)).is_empty());
    }

    #[test]
    fn scrolling_moves_tiles_instead_of_sending_pictures() {
        let dir = temp("tiles");
        let pdf = dir.join("t.pdf");
        pdf_with(&pdf, &[(600, 800), (600, 800), (600, 800)]);
        let mut v = View::new(pdf.clone(), Source::open(&pdf).unwrap());
        let g = v.geo_for(62, 41, 10, 20);
        let text = |b: Vec<u8>| String::from_utf8_lossy(&b).into_owned();
        let first = text(v.frame(&g));
        assert!(
            first.contains("a=t,i=16") && first.contains("a=p,i=16"),
            "{}",
            &first[..200]
        );
        assert!(!first.contains("a=T"), "no whole-pane picture");
        // A few pixels down: the same tiles, only placed again.
        v.scroll(0.0, 7.0, &g);
        let next = text(v.frame(&g));
        assert!(!next.contains("a=t"), "nothing sent again");
        assert!(next.contains("a=p,i=16") && next.len() < 2000, "{next}");
        // Idle: the tile below is sent ahead, then nothing more.
        assert!(v.wake_in().is_some());
        let ahead = text(v.send_ahead().unwrap());
        assert!(ahead.contains("a=t,i="), "{}", &ahead[..60]);
        // Night mode draws the tiles again (the old ones are deleted).
        v.night = true;
        let night = text(v.frame(&g));
        assert!(night.contains("a=d,d=I,i=16") && night.contains("a=t,i="));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// What Ringmaster draws for the tiles equals what it draws for the
    /// same view sent as one picture (the old way), pixel for pixel.
    #[test]
    fn the_terminal_draws_tiles_like_the_whole_picture() {
        use crate::engine::grid::{CursorShape, Term};
        use crate::engine::layout::Rect;
        use crate::engine::parser::Parser;
        use crate::engine::render::{DrawOptions, Renderer};
        use crate::engine::scene::Frame;
        let dir = temp("e2e");
        let pdf = dir.join("e.pdf");
        pdf_with(&pdf, &[(600, 800), (400, 300), (600, 800)]);
        let r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).unwrap();
        let (cw, ch) = (r.cell_w, r.cell_h);
        let (cols, rows) = (1300 / cw, 1500 / ch);
        let theme = crate::config::Theme::builtin("ringmaster").unwrap();
        let opts = DrawOptions {
            theme: &theme,
            cursor_shape: CursorShape::Block,
            focused: false,
            opacity: 1.0,
            bold_is_bright: false,
            matches: &[],
            current_match: None,
            cursor_blink_off: true,
            ligatures: false,
            link: None,
        };
        let shot = |bytes: &[u8]| {
            let mut term = Term::new(cols, rows, 100);
            let mut parser = Parser::new();
            parser.advance(&mut term, b"\x1b[?1049h\x1b[?25l");
            parser.advance(&mut term, bytes);
            let mut buf = vec![0u32; cols * cw * rows * ch];
            let mut frame = Frame::pixels(&mut buf, cols * cw, rows * ch);
            let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).unwrap();
            r.draw(
                &mut frame,
                Rect {
                    x: 0,
                    y: 0,
                    w: cols * cw,
                    h: rows * ch,
                },
                &term,
                &opts,
            );
            // The status row differs in nothing that matters here; drop it.
            buf.truncate(cols * cw * (rows - 1) * ch);
            buf
        };
        for (thumbs, down) in [(false, 0.0), (false, 1333.0), (true, 777.0)] {
            let mut v = View::new(pdf.clone(), Source::open(&pdf).unwrap());
            v.thumbs = thumbs;
            let g = v.geo_for(cols, rows, cw, ch);
            v.clamp(&g);
            v.scroll(0.0, down, &g);
            let mut tiled = v.frame(&g);
            // Tiles sent ahead are part of what the terminal holds.
            while let Some(more) = v.send_ahead() {
                tiled.extend(more);
            }
            tiled.extend(v.frame(&g));
            let mut whole = Vec::new();
            v.whole_frame(&g, v.scale(&g), &mut whole);
            let (a, b) = (shot(&tiled), shot(&whole));
            let differ = a.iter().zip(&b).filter(|(x, y)| x != y).count();
            assert_eq!(differ, 0, "thumbs {thumbs}, {down} px down");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_zoom_draws_one_picture_until_it_rests() {
        let dir = temp("zoomframe");
        let pdf = dir.join("z.pdf");
        pdf_with(&pdf, &[(600, 800), (600, 800)]);
        let mut v = View::new(pdf.clone(), Source::open(&pdf).unwrap());
        let g = v.geo_for(62, 41, 10, 20);
        let text = |b: Vec<u8>| String::from_utf8_lossy(&b).into_owned();
        let _ = v.frame(&g);
        v.zoom(1.5, None, &g);
        let zooming = text(v.frame(&g));
        assert!(zooming.contains("a=T,i=1,") && zooming.contains("a=d,d=I,i=16"));
        v.zoomed_at = Some(Instant::now() - ZOOM_SETTLE);
        let rested = text(v.frame(&g));
        assert!(rested.contains("a=d,d=I,i=1,") && rested.contains("a=p,i="));
        assert!(v.zoomed_at.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_wheel_scrolls_by_its_pixels() {
        let dir = temp("wheel");
        let pdf = dir.join("w.pdf");
        pdf_with(&pdf, &[(600, 800), (600, 800)]);
        let mut v = View::new(pdf.clone(), Source::open(&pdf).unwrap());
        let g = v.geo_for(62, 41, 10, 20);
        v.clamp(&g);
        let (s, cy) = (v.scale(&g), v.cy);
        let wheel = |px| Event::Mouse {
            kind: MouseKind::WheelDown,
            button: 1,
            col: 30,
            row: 10,
            mods: 0,
            px,
        };
        v.handle(wheel(3), &g);
        assert!((v.cy - (cy + 3.0 / s)).abs() < 1e-9);
        // A notch (no distance) is two rows.
        v.handle(wheel(0), &g);
        assert!((v.cy - (cy + 43.0 / s)).abs() < 1e-9);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn zoom_keeps_the_point_under_the_mouse() {
        let dir = temp("zoom");
        let pdf = dir.join("z.pdf");
        pdf_with(&pdf, &[(600, 800), (600, 800)]);
        let mut v = View::new(pdf.clone(), Source::open(&pdf).unwrap());
        let g = v.geo_for(64, 41, 10, 20);
        v.go(1, &g);
        let at = (100.0, 300.0);
        let point = |v: &View| {
            let s = v.scale(&g);
            (
                v.cx + (at.0 - g.aw / 2.0) / s,
                v.cy + (at.1 - g.ah / 2.0) / s,
            )
        };
        let before = point(&v);
        v.zoom(2.0, Some(at), &g);
        assert!(matches!(v.fit, Fit::Scale(_)));
        let after = point(&v);
        assert!((before.0 - after.0).abs() < 1e-6 && (before.1 - after.1).abs() < 1e-6);
        // Zooming far out centers the pages.
        v.zoom(0.0001, None, &g);
        assert_eq!(v.cx, v.pages.width / 2.0);
        assert_eq!(v.cy, v.pages.height / 2.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn page_numbers_are_typed_then_entered() {
        let dir = temp("typed");
        let pdf = dir.join("t.pdf");
        pdf_with(&pdf, &[(300, 400); 20]);
        let mut v = View::new(pdf.clone(), Source::open(&pdf).unwrap());
        let g = v.geo_for(64, 41, 10, 20);
        let key = |c: K| {
            Event::Key(crate::editor::keys::Key {
                key: c,
                mods: 0,
                text: None,
            })
        };
        v.handle(key(K::Char('1')), &g);
        v.handle(key(K::Char('2')), &g);
        assert_eq!(v.typed, "12");
        assert_eq!(v.current(), 0);
        v.handle(key(K::Enter), &g);
        assert_eq!(v.current(), 11);
        assert!(v.typed.is_empty());
        // Esc first drops what's typed, then quits.
        v.handle(key(K::Char('3')), &g);
        assert_eq!(v.handle(key(K::Esc), &g), Some(true));
        assert!(v.typed.is_empty());
        assert_eq!(v.handle(key(K::Esc), &g), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn thumbnails_follow_the_page_and_take_clicks() {
        let dir = temp("thumbs");
        let pdf = dir.join("th.pdf");
        pdf_with(&pdf, &[(300, 400); 30]);
        let mut v = View::new(pdf.clone(), Source::open(&pdf).unwrap());
        v.thumbs = true;
        let g = v.geo_for(100, 41, 10, 20);
        assert_eq!(g.side, 200, "a fifth of the pane");
        assert_eq!(g.aw, 800.0);
        v.go(25, &g);
        let px = v.image(&g, v.scale(&g)).unwrap();
        assert_eq!(px.len(), 1000 * 800 * 4);
        let (pad, slots) = v.thumb_slots(&g);
        let (t, _, h) = slots[24];
        assert!(
            t - pad >= v.thumb_y && t + h + pad <= v.thumb_y + g.ah,
            "page 25 shown"
        );
        // Clicking the middle of its thumbnail goes there.
        v.go(1, &g);
        let row = ((t + h / 2.0 - v.thumb_y) / 20.0) as usize;
        assert_eq!(v.thumb_at(3, row, &g), Some(24));
        assert_eq!(v.thumb_at(50, row, &g), None, "the pages, not the strip");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `RING_SNAPSHOT_DIR=dir RING_VIEW_PDF=file.pdf cargo test viewer`
    /// writes what the pane shows (thumbnails, page 2, night) as PNGs.
    #[test]
    fn snapshots_of_a_real_pdf() {
        let (Some(dir), Some(pdf)) = (
            std::env::var_os("RING_SNAPSHOT_DIR"),
            std::env::var_os("RING_VIEW_PDF"),
        ) else {
            return;
        };
        let pdf = PathBuf::from(pdf);
        let mut v = View::new(pdf.clone(), Source::open(&pdf).unwrap());
        let write = |v: &mut View, g: &Geo, name: &str| {
            let px = v.image(g, v.scale(g)).unwrap();
            let (w, h) = (g.side + g.aw as usize, g.ah as usize);
            let f = std::fs::File::create(Path::new(&dir).join(name)).unwrap();
            let mut e = ::png::Encoder::new(f, w as u32, h as u32);
            e.set_color(::png::ColorType::Rgba);
            e.set_depth(::png::BitDepth::Eight);
            e.write_header().unwrap().write_image_data(&px).unwrap();
        };
        v.thumbs = true;
        let g = v.geo_for(160, 50, 16, 32);
        v.go(2, &g);
        v.scroll(0.0, 300.0, &g);
        write(&mut v, &g, "view-thumbs.png");
        v.thumbs = false;
        v.night = true;
        let g = v.geo_for(160, 50, 16, 32);
        v.set_fit(Fit::Page, &g);
        write(&mut v, &g, "view-night-page.png");
    }

    #[test]
    fn places_are_remembered_per_file() {
        let a = Path::new("/x/a.pdf");
        let b = Path::new("/x/b b.pdf");
        let t = put_place("", a, Fit::Width, 1.0, 2.0);
        let t = put_place(&t, b, Fit::Scale(1.5), 3.0, 4.0);
        let t = put_place(&t, a, Fit::Page, 5.0, 6.0);
        assert_eq!(t.lines().count(), 2);
        assert_eq!(find_place(&t, a), Some((Fit::Page, 5.0, 6.0)));
        assert_eq!(find_place(&t, b), Some((Fit::Scale(1.5), 3.0, 4.0)));
        assert_eq!(find_place(&t, Path::new("/x/c.pdf")), None);
        assert_eq!(find_place("garbage\nw\tx\t1\t/x/a.pdf\n", a), None);
        let mut many = String::new();
        for i in 0..PLACES_KEPT + 5 {
            many = put_place(
                &many,
                Path::new(&format!("/f{i}.pdf")),
                Fit::Width,
                0.0,
                0.0,
            );
        }
        assert_eq!(many.lines().count(), PLACES_KEPT);
        assert!(
            find_place(&many, Path::new("/f0.pdf")).is_none(),
            "oldest dropped"
        );
    }

    #[test]
    fn night_turns_only_opaque_pixels() {
        let mut px = vec![255, 255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 40];
        invert_opaque(&mut px);
        assert_eq!(&px[..4], &[24, 24, 24, 255]);
        assert_eq!(&px[4..8], &[236, 236, 236, 255]);
        assert_eq!(&px[8..], &[0, 0, 0, 40], "the shadow stays");
    }

    #[test]
    fn knows_pictures_and_pdfs() {
        assert!(handles(Path::new("a/B.JPG")));
        assert!(handles(Path::new("doc.pdf")));
        assert!(!handles(Path::new("main.rs")));
    }

    #[test]
    fn draws_a_picture_and_a_pdf_page() {
        let dir = std::env::temp_dir().join(format!("ring-view-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A 2x1 PNG: red, transparent.
        let png = dir.join("a.png");
        {
            let f = std::fs::File::create(&png).unwrap();
            let mut e = ::png::Encoder::new(f, 2, 1);
            e.set_color(::png::ColorType::Rgba);
            e.set_depth(::png::BitDepth::Eight);
            let mut w = e.write_header().unwrap();
            w.write_image_data(&[255, 0, 0, 255, 0, 0, 0, 0]).unwrap();
        }
        let src = Source::open(&png).unwrap();
        assert_eq!(src.size(1), (2.0, 1.0));
        let px = src.render(1, 1.0, (0.0, 0.0, 2, 1)).unwrap();
        assert_eq!(&px[..4], &[255, 0, 0, 255]);
        assert_eq!(px[7], 0, "transparent stays transparent");
        // A one-page PDF from macOS's own tool.
        let pdf = dir.join("p.pdf");
        let made = std::process::Command::new("/usr/bin/sips")
            .args(["-s", "format", "pdf"])
            .arg(&png)
            .arg("--out")
            .arg(&pdf)
            .output()
            .is_ok_and(|o| o.status.success());
        if made {
            let src = Source::open(&pdf).unwrap();
            assert_eq!(src.pages(), 1);
            let (w, h) = src.size(1);
            assert!(w > 0.0 && h > 0.0);
            assert!(src.render(1, 1.0, (0.0, 0.0, 4, 4)).is_some());
        }
        assert!(Source::open(&dir.join("missing.png")).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
