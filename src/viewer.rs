//! `ring view <file>`: pictures and PDFs in a pane. AppKit decodes the
//! picture (PNG, JPEG, HEIC, GIF, WebP, TIFF, BMP...), CoreGraphics draws
//! PDF pages; the result goes to the terminal as a kitty graphics image
//! (raw RGBA, zlib), drawn only as big as the pane shows it.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2_core_foundation::{CFRetained, CFString, CFURL, CFURLPathStyle, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetData, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo, CGPDFBox, CGPDFDocument, CGPDFPage,
};
use objc2_foundation::NSString;

use crate::editor::keys::{Decoder, Event, K, MouseKind, m};
use crate::editor::{LEAVE, RESIZED, raw_mode, term_size, wait_input};

pub const HELP: &str = "ring view: pictures and PDFs in the terminal

Usage: ring view <file> [page]

Pictures: PNG, JPEG, HEIC, GIF, WebP, TIFF, BMP (what macOS opens).
Needs a terminal with kitty graphics (Ringmaster, kitty, Ghostty).

Keys:
  ← →  PageUp PageDown  Space   previous / next page (PDF) or picture in the folder
  Home End  g G                 first / last
  + - 0  (⌘= ⌘- ⌘0)             zoom in, out, fit
  ↑ ↓ (j k), Shift+← →, wheel   move around a zoomed page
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

    /// RGBA pixels of the part `view` (pixels of the page drawn at
    /// `scale`, origin top left) of page `n`.
    fn render(&self, n: usize, scale: f64, view: (f64, f64, usize, usize)) -> Option<Vec<u8>> {
        let (vx, vy, vw, vh) = view;
        let space = CGColorSpace::new_device_rgb()?;
        let info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
        // SAFETY: null data = CoreGraphics owns the buffer; sizes are ours.
        let ctx = unsafe {
            CGBitmapContextCreate(std::ptr::null_mut(), vw, vh, 8, vw * 4, Some(&space), info)
        }?;
        let (pw, ph) = self.size(n);
        let (sw, sh) = (pw * scale, ph * scale);
        // CoreGraphics counts y from the bottom: the page's top-left
        // corner sits at (-vx, vh + vy - sh).
        let origin = CGPoint::new(-vx, vh as f64 + vy - sh);
        match self {
            Source::Picture { cg, .. } => {
                // SAFETY: kept alive by Source.
                let cg = unsafe { cg.as_ref() }?;
                CGContext::draw_image(
                    Some(&ctx),
                    CGRect::new(origin, CGSize::new(sw, sh)),
                    Some(cg),
                );
            }
            Source::Pdf { doc, .. } => {
                let page = CGPDFDocument::page(Some(doc), n)?;
                // Paper is white.
                CGContext::set_rgb_fill_color(Some(&ctx), 1.0, 1.0, 1.0, 1.0);
                CGContext::fill_rect(Some(&ctx), CGRect::new(origin, CGSize::new(sw, sh)));
                let r = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox);
                let angle = CGPDFPage::rotation_angle(Some(&page)).rem_euclid(360);
                CGContext::translate_ctm(Some(&ctx), origin.x, origin.y);
                CGContext::scale_ctm(Some(&ctx), scale, scale);
                // A turned page: turn the drawing (clockwise, as PDF asks).
                match angle {
                    90 => {
                        CGContext::translate_ctm(Some(&ctx), 0.0, r.size.width);
                        CGContext::rotate_ctm(Some(&ctx), -std::f64::consts::FRAC_PI_2);
                    }
                    180 => {
                        CGContext::translate_ctm(Some(&ctx), r.size.width, r.size.height);
                        CGContext::rotate_ctm(Some(&ctx), std::f64::consts::PI);
                    }
                    270 => {
                        CGContext::translate_ctm(Some(&ctx), r.size.height, 0.0);
                        CGContext::rotate_ctm(Some(&ctx), std::f64::consts::FRAC_PI_2);
                    }
                    _ => {}
                }
                CGContext::translate_ctm(Some(&ctx), -r.origin.x, -r.origin.y);
                CGContext::draw_pdf_page(Some(&ctx), Some(&page));
            }
        }
        let data = CGBitmapContextGetData(Some(&ctx)) as *const u8;
        if data.is_null() {
            return None;
        }
        // SAFETY: vw*vh*4 bytes owned by `ctx`, alive here.
        let px = unsafe { std::slice::from_raw_parts(data, vw * vh * 4) };
        Some(unpremultiply(px))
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

/// The kitty graphics commands that show `rgba` (w x h) at the cursor,
/// replacing the earlier picture (id 1); the cursor doesn't move.
fn kitty_image(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    let packed = miniz_oxide::deflate::compress_to_vec_zlib(rgba, 1);
    let data = base64(&packed);
    let mut out = Vec::with_capacity(data.len() + 64);
    let chunks: Vec<&[u8]> = data.as_bytes().chunks(4096).collect();
    for (i, c) in chunks.iter().enumerate() {
        let more = u8::from(i + 1 < chunks.len());
        if i == 0 {
            out.extend_from_slice(
                format!("\x1b_Ga=T,f=32,o=z,s={w},v={h},i=1,q=2,C=1,m={more};").as_bytes(),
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

struct View {
    path: PathBuf,
    src: Source,
    page: usize,
    /// 1 = fit the pane.
    zoom: f64,
    /// Top-left of the shown part, in drawn pixels.
    x: f64,
    y: f64,
    note: Option<String>,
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

impl View {
    /// Drawn scale at this zoom for a `aw` x `ah` pixel area. A picture
    /// never grows past its own size when fitted.
    fn scale(&self, aw: f64, ah: f64) -> f64 {
        let (w, h) = self.src.size(self.page);
        let mut fit = (aw / w).min(ah / h);
        if matches!(self.src, Source::Picture { .. }) {
            fit = fit.min(1.0);
        }
        fit * self.zoom
    }

    fn clamp(&mut self, aw: f64, ah: f64) {
        let s = self.scale(aw, ah);
        let (w, h) = self.src.size(self.page);
        self.x = self.x.clamp(0.0, (w * s - aw).max(0.0));
        self.y = self.y.clamp(0.0, (h * s - ah).max(0.0));
    }

    fn frame(&mut self) -> Vec<u8> {
        let (cols, rows, cw, ch) = pixel_size();
        let text_rows = rows.saturating_sub(1).max(1);
        let (aw, ah) = ((cols * cw) as f64, (text_rows * ch) as f64);
        self.clamp(aw, ah);
        let s = self.scale(aw, ah);
        let (w, h) = self.src.size(self.page);
        let (sw, sh) = (w * s, h * s);
        let vw = (sw.min(aw).floor() as usize).max(1);
        let vh = (sh.min(ah).floor() as usize).max(1);
        let mut out = Vec::new();
        out.extend_from_slice(b"\x1b[?2026h\x1b[2J");
        out.extend_from_slice(DELETE_IMAGES);
        // Centered in the area, on whole cells.
        let col = ((aw - vw as f64) / 2.0 / cw as f64).floor() as usize;
        let row = ((ah - vh as f64) / 2.0 / ch as f64).floor() as usize;
        match self.src.render(self.page, s, (self.x, self.y, vw, vh)) {
            Some(rgba) => {
                out.extend_from_slice(format!("\x1b[{};{}H", row + 1, col + 1).as_bytes());
                out.extend_from_slice(&kitty_image(&rgba, vw, vh));
            }
            None => self.note = Some("couldn't draw this page".into()),
        }
        out.extend_from_slice(self.status(cols, rows, sw, sh, aw, ah).as_bytes());
        out.extend_from_slice(b"\x1b[?2026l");
        out
    }

    fn status(&self, cols: usize, rows: usize, sw: f64, sh: f64, aw: f64, ah: f64) -> String {
        let name = self
            .path
            .file_name()
            .map_or(String::new(), |n| n.to_string_lossy().into_owned());
        let (w, h) = self.src.size(self.page);
        let mut left = format!(" {name}");
        match self.src {
            Source::Pdf { pages, .. } => {
                left.push_str(&format!("   page {} of {pages}", self.page))
            }
            Source::Picture { .. } => left.push_str(&format!("   {}×{}", w as usize, h as usize)),
        }
        left.push_str(&format!("   {:.0}%", self.scale(aw, ah) * 100.0));
        if sw > aw + 0.5 || sh > ah + 0.5 {
            left.push_str("   ↑↓←→ move");
        }
        if let Some(n) = &self.note {
            left.push_str("   ");
            left.push_str(n);
        }
        let right = "+ - 0 zoom  o Preview  q quit ";
        let lw = left.chars().count();
        let rw = right.chars().count();
        let line = if lw + rw < cols {
            format!("{left}{}{right}", " ".repeat(cols - lw - rw))
        } else {
            left.chars().take(cols).collect::<String>()
        };
        let pad = cols.saturating_sub(line.chars().count());
        format!("\x1b[{rows};1H\x1b[0;7m{line}{}\x1b[0m", " ".repeat(pad))
    }

    fn go(&mut self, n: usize) {
        self.page = n.clamp(1, self.src.pages());
        self.x = 0.0;
        self.y = 0.0;
    }

    /// ← / →: a page in a PDF, else the next picture in the folder.
    fn step(&mut self, forward: bool) {
        if self.src.pages() > 1 {
            let n = if forward {
                self.page + 1
            } else {
                self.page.saturating_sub(1)
            };
            self.go(n);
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
                self.zoom = 1.0;
                self.go(1);
                self.note = None;
            }
            Err(e) => self.note = Some(e),
        }
    }

    fn zoom_by(&mut self, f: f64) {
        let (cols, rows, cw, ch) = pixel_size();
        let (aw, ah) = ((cols * cw) as f64, (rows.saturating_sub(1) * ch) as f64);
        // Keep the middle of the view where it is.
        let old = self.scale(aw, ah);
        let (mx, my) = (self.x + aw / 2.0, self.y + ah / 2.0);
        self.zoom = if f == 0.0 {
            1.0
        } else {
            (self.zoom * f).clamp(0.1, 16.0)
        };
        let k = self.scale(aw, ah) / old;
        self.x = mx * k - aw / 2.0;
        self.y = my * k - ah / 2.0;
    }

    /// Moves the view by a share of the pane; past a page's end in a PDF
    /// (fitted), turns the page.
    fn pan(&mut self, dx: f64, dy: f64) {
        let (cols, rows, cw, ch) = pixel_size();
        let (aw, ah) = ((cols * cw) as f64, (rows.saturating_sub(1) * ch) as f64);
        let (w, h) = self.src.size(self.page);
        let s = self.scale(aw, ah);
        let fits = h * s <= ah + 0.5;
        if fits && dx == 0.0 && self.src.pages() > 1 {
            self.step(dy > 0.0);
            return;
        }
        self.x += dx * aw;
        self.y += dy * ah;
        let _ = w;
    }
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
    let page = args.get(1).and_then(|p| p.parse().ok()).unwrap_or(1);
    let mut v = View {
        path,
        src,
        page: 1,
        zoom: 1.0,
        x: 0.0,
        y: 0.0,
        note: None,
    };
    v.go(page);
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
        let _ = out.write_all(LEAVE.as_bytes());
        let _ = out.flush();
        // SAFETY: restoring the attributes read at start.
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &saved);
        }
        default_hook(info);
    }));
    let code = event_loop(&mut v);
    let mut out = std::io::stdout();
    let _ = out.write_all(DELETE_IMAGES);
    let _ = out.flush();
    drop(restore);
    code
}

/// Alt screen, kitty keys (⌘ keys come too), mouse wheel; no cursor.
const ENTER: &str = "\x1b[?1049h\x1b[>29u\x1b[?7502h\x1b[?1002h\x1b[?1006h\x1b[?25l\x1b[2J";

fn event_loop(v: &mut View) -> i32 {
    let mut out = std::io::stdout();
    let mut stdin = std::io::stdin();
    let _ = out.write_all(ENTER.as_bytes());
    let mut decoder = Decoder::default();
    let mut buf = vec![0u8; 16 * 1024];
    let mut dirty = true;
    loop {
        if dirty {
            let f = v.frame();
            if out.write_all(&f).and_then(|_| out.flush()).is_err() {
                return 1;
            }
            dirty = false;
        }
        if RESIZED.swap(false, Ordering::Relaxed) {
            dirty = true;
            continue;
        }
        let timeout = if decoder.pending() {
            Duration::from_millis(25)
        } else {
            Duration::from_secs(5)
        };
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
        for e in events {
            let before = (
                v.page,
                v.zoom.to_bits(),
                v.x.to_bits(),
                v.y.to_bits(),
                v.path.clone(),
            );
            match e {
                Event::Key(k) => {
                    let cmd = k.mods & m::SUPER != 0;
                    let shift = k.mods & m::SHIFT != 0;
                    match (&k.key, k.text.as_deref()) {
                        (K::Esc, _) => return 0,
                        (K::Char('q'), _) if k.mods & (m::CTRL | m::SUPER) != 0 || k.mods == 0 => {
                            return 0;
                        }
                        (K::Char('w'), _) if cmd => return 0,
                        (K::Char('o'), _) if k.mods == 0 => {
                            let _ = std::process::Command::new("/usr/bin/open")
                                .arg("-a")
                                .arg("Preview")
                                .arg(&v.path)
                                .spawn();
                            v.note = Some("opened in Preview".into());
                            dirty = true;
                        }
                        (K::Char('=' | '+'), _) | (_, Some("+")) => v.zoom_by(1.25),
                        (K::Char('-' | '_'), _) => v.zoom_by(0.8),
                        (K::Char('0'), _) => v.zoom_by(0.0),
                        (K::Left, _) if shift => v.pan(-0.1, 0.0),
                        (K::Right, _) if shift => v.pan(0.1, 0.0),
                        (K::Left | K::PageUp, _) | (K::Char('p'), _) => v.step(false),
                        (K::Right | K::PageDown, _) | (K::Char('n'), _) => v.step(true),
                        (K::Char(' '), _) => v.step(!shift),
                        (K::Up | K::Char('k'), _) => v.pan(0.0, -0.1),
                        (K::Down | K::Char('j'), _) => v.pan(0.0, 0.1),
                        (K::Char('h'), _) => v.pan(-0.1, 0.0),
                        (K::Char('l'), _) => v.pan(0.1, 0.0),
                        (K::Home | K::Char('g'), _) => v.go(1),
                        (K::End | K::Char('G'), _) => v.go(v.src.pages()),
                        _ => {}
                    }
                }
                Event::Mouse { kind, mods, .. } => {
                    let fine = mods & m::SHIFT != 0;
                    match kind {
                        MouseKind::WheelUp if mods & m::CTRL != 0 => v.zoom_by(1.1),
                        MouseKind::WheelDown if mods & m::CTRL != 0 => v.zoom_by(1.0 / 1.1),
                        MouseKind::WheelUp if fine => v.pan(-0.05, 0.0),
                        MouseKind::WheelDown if fine => v.pan(0.05, 0.0),
                        MouseKind::WheelUp => v.pan(0.0, -0.05),
                        MouseKind::WheelDown => v.pan(0.0, 0.05),
                        MouseKind::WheelLeft => v.pan(-0.05, 0.0),
                        MouseKind::WheelRight => v.pan(0.05, 0.0),
                        _ => {}
                    }
                }
                Event::Paste(_) => {}
            }
            let after = (
                v.page,
                v.zoom.to_bits(),
                v.x.to_bits(),
                v.y.to_bits(),
                v.path.clone(),
            );
            dirty |= before != after;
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
