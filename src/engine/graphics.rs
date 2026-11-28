//! Kitty graphics protocol (the part programs use to show pictures):
//! `ESC _ G <key=value,...> ; <base64 payload> ESC \`.
//!
//! Supported: transmit (`a=t`), transmit + display (`a=T`), display
//! (`a=p`), delete (`a=d`), query (`a=q`); formats PNG (`f=100`), RGBA
//! (`f=32`), RGB (`f=24`); direct data, a file or a temp file (`t=d/f/t`);
//! chunked payloads (`m=1`); sizes in cells (`c`, `r`).
//! Not supported: shared memory (`t=s`), compression (`o=z`), animation,
//! relative placements, unicode placeholders.

use std::collections::HashMap;

use super::grid::base64_decode;

/// Images kept per terminal before the oldest are dropped.
const MAX_BYTES: usize = 256 * 1024 * 1024;
/// A single image's size limit (width × height).
const MAX_PIXELS: usize = 10_000 * 10_000;

/// A decoded image: premultiplied 0xAARRGGBB pixels.
#[derive(Debug)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub pixels: Vec<u32>,
    /// Bumped on every (re)transmit, so renderers know to drop scaled copies.
    pub serial: u64,
}

/// An image shown on the grid, anchored at an absolute line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub image: u32,
    pub placement: u32,
    /// Absolute line (scrollback + screen) of the top row.
    pub line: usize,
    pub col: usize,
    pub cols: usize,
    pub rows: usize,
    /// Placed on the alternate screen.
    pub alt: bool,
}

#[derive(Default)]
pub struct Graphics {
    pub images: HashMap<u32, Image>,
    pub placements: Vec<Placement>,
    /// Transmission order, oldest first (for eviction).
    order: Vec<u32>,
    /// A chunked transmission in progress: its keys and base64 so far.
    pending: Option<(Command, String)>,
    next_id: u32,
    serial: u64,
}

/// Parsed control keys.
#[derive(Clone, Debug, Default)]
pub struct Command {
    keys: HashMap<char, String>,
}

impl Command {
    fn parse(control: &str) -> Command {
        let keys = control
            .split(',')
            .filter_map(|kv| {
                let (k, v) = kv.split_once('=')?;
                let mut chars = k.chars();
                let k = chars.next()?;
                chars.next().is_none().then(|| (k, v.to_string()))
            })
            .collect();
        Command { keys }
    }

    fn char(&self, k: char, default: char) -> char {
        self.keys
            .get(&k)
            .and_then(|v| v.chars().next())
            .unwrap_or(default)
    }

    fn num(&self, k: char) -> u32 {
        self.keys.get(&k).and_then(|v| v.parse().ok()).unwrap_or(0)
    }
}

/// What the terminal must do after a graphics command.
#[derive(Debug, Default, PartialEq)]
pub struct Effect {
    /// Reply for the program (`ESC _ G ... ESC \`).
    pub reply: Option<String>,
    /// A new placement.
    pub placed: Option<Placement>,
    /// Move the cursor past the placement (unless `C=1`).
    pub move_cursor: bool,
}

/// Where a placement goes: cursor position and cell size in pixels.
pub struct Cursor {
    pub line: usize,
    pub col: usize,
    pub cell_w: usize,
    pub cell_h: usize,
    pub alt: bool,
}

impl Graphics {
    /// Handles one APC payload (without the leading `G`).
    pub fn command(&mut self, data: &[u8], cursor: &Cursor) -> Effect {
        let text = String::from_utf8_lossy(data);
        let (control, payload) = text.split_once(';').unwrap_or((&text, ""));
        let mut cmd = Command::parse(control);
        let mut payload = payload.to_string();

        // Chunks after the first carry only `m` (and maybe `q`).
        if let Some((first, mut so_far)) = self.pending.take() {
            so_far.push_str(&payload);
            if cmd.num('m') == 1 {
                self.pending = Some((first, so_far));
                return Effect::default();
            }
            let quiet = cmd.num('q');
            cmd = first;
            cmd.keys.insert('q', quiet.max(cmd.num('q')).to_string());
            payload = so_far;
        } else if cmd.num('m') == 1 {
            self.pending = Some((cmd, payload));
            return Effect::default();
        }

        let action = cmd.char('a', 't');
        let result = match action {
            't' | 'T' | 'q' => self.transmit(&cmd, &payload, action == 'q'),
            'p' => Ok(cmd.num('i')),
            'd' => {
                self.delete(&cmd);
                return Effect::default();
            }
            _ => Err("EINVAL:unsupported action".to_string()),
        };
        let mut effect = Effect::default();
        let id = match result {
            Ok(id) => id,
            Err(e) => {
                effect.reply = reply(&cmd, cmd.num('i'), &e);
                return effect;
            }
        };
        if action == 'T' || action == 'p' {
            match self.place(&cmd, id, cursor) {
                Ok(p) => {
                    effect.placed = Some(p);
                    effect.move_cursor = cmd.num('C') != 1;
                }
                Err(e) => {
                    effect.reply = reply(&cmd, id, &e);
                    return effect;
                }
            }
        }
        effect.reply = reply(&cmd, id, "OK");
        effect
    }

    /// Decodes and stores an image; returns its id. `query` only checks.
    fn transmit(&mut self, cmd: &Command, payload: &str, query: bool) -> Result<u32, String> {
        if cmd.keys.contains_key(&'o') {
            return Err("EINVAL:compression is not supported".into());
        }
        let raw = base64_decode(payload).ok_or("EINVAL:bad base64")?;
        let bytes = match cmd.char('t', 'd') {
            'd' => raw,
            't' | 'f' => read_file(&raw, cmd.char('t', 'd') == 't')?,
            _ => return Err("EINVAL:unsupported transmission medium".into()),
        };
        let (w, h, pixels) = decode(cmd, &bytes)?;
        if query {
            return Ok(cmd.num('i'));
        }
        let id = match cmd.num('i') {
            0 => {
                // Image number (`I`) or none: pick a free id.
                loop {
                    self.next_id = self.next_id.wrapping_add(1).max(1) | 0x8000_0000;
                    if !self.images.contains_key(&self.next_id) {
                        break self.next_id;
                    }
                }
            }
            id => id,
        };
        self.serial += 1;
        self.images.insert(
            id,
            Image {
                w,
                h,
                pixels,
                serial: self.serial,
            },
        );
        self.order.retain(|&i| i != id);
        self.order.push(id);
        self.evict();
        Ok(id)
    }

    /// Drops the oldest images while over the memory limit.
    fn evict(&mut self) {
        let mut total: usize = self.images.values().map(|i| i.pixels.len() * 4).sum();
        while total > MAX_BYTES && self.order.len() > 1 {
            let id = self.order.remove(0);
            if let Some(img) = self.images.remove(&id) {
                total -= img.pixels.len() * 4;
            }
            self.placements.retain(|p| p.image != id);
        }
    }

    fn place(&mut self, cmd: &Command, id: u32, at: &Cursor) -> Result<Placement, String> {
        let img = self.images.get(&id).ok_or("ENOENT:no such image")?;
        let cw = at.cell_w.max(1);
        let ch = at.cell_h.max(1);
        let (mut cols, mut rows) = (cmd.num('c') as usize, cmd.num('r') as usize);
        match (cols, rows) {
            (0, 0) => {
                cols = img.w.div_ceil(cw);
                rows = img.h.div_ceil(ch);
            }
            // One side given: keep the aspect ratio.
            (0, r) => cols = (r * ch * img.w).div_ceil(img.h.max(1) * cw),
            (c, 0) => rows = (c * cw * img.h).div_ceil(img.w.max(1) * ch),
            _ => {}
        }
        let p = Placement {
            image: id,
            placement: cmd.num('p'),
            line: at.line,
            col: at.col,
            cols: cols.max(1),
            rows: rows.max(1),
            alt: at.alt,
        };
        // Same image + placement id replaces the old one.
        if p.placement != 0 {
            self.placements
                .retain(|q| !(q.image == id && q.placement == p.placement));
        }
        self.placements.push(p);
        Ok(p)
    }

    fn delete(&mut self, cmd: &Command) {
        let d = cmd.char('d', 'a');
        let also_images = d.is_ascii_uppercase();
        match d.to_ascii_lowercase() {
            'a' => {
                self.placements.clear();
                if also_images {
                    self.images.clear();
                    self.order.clear();
                }
            }
            'i' => {
                let id = cmd.num('i');
                let pid = cmd.num('p');
                self.placements
                    .retain(|p| !(p.image == id && (pid == 0 || p.placement == pid)));
                if also_images {
                    self.images.remove(&id);
                    self.order.retain(|&i| i != id);
                }
            }
            _ => {}
        }
    }

    /// `n` lines left the top of the scrollback: shift placements up and
    /// drop the ones that went away (primary screen only).
    pub fn drop_lines(&mut self, n: usize) {
        self.placements.retain_mut(|p| {
            if p.alt {
                return true;
            }
            if p.line + p.rows <= n {
                return false;
            }
            // A partly cut image keeps its top above the first line.
            p.line = p.line.saturating_sub(n);
            true
        });
    }

    /// Content of lines `from..=to` moved up `n` lines without going to
    /// the scrollback (alt screen, scroll regions): move images with it.
    pub fn scroll_region(&mut self, from: usize, to: usize, n: usize, alt: bool) {
        self.placements.retain_mut(|p| {
            if p.alt != alt || p.line < from || p.line > to {
                return true;
            }
            if p.line < from + n {
                return false;
            }
            p.line -= n;
            true
        });
    }

    /// The screen was erased: drop images that start at or below its
    /// first line (`from`, absolute).
    pub fn clear_screen_lines(&mut self, from: usize, alt: bool) {
        self.placements
            .retain(|p| p.alt != alt || p.line + p.rows <= from);
    }

    /// Leaving the alternate screen forgets what was shown there.
    pub fn clear_alt(&mut self) {
        self.placements.retain(|p| !p.alt);
    }
}

fn reply(cmd: &Command, id: u32, msg: &str) -> Option<String> {
    let quiet = cmd.num('q');
    let ok = msg == "OK";
    // Kitty only answers commands that name an image id.
    if id == 0 || cmd.num('i') == 0 || (ok && quiet >= 1) || (!ok && quiet >= 2) {
        return None;
    }
    let mut s = format!("\x1b_Gi={id}");
    if let Some(p) = cmd.keys.get(&'p') {
        s.push_str(&format!(",p={p}"));
    }
    s.push(';');
    s.push_str(msg);
    s.push_str("\x1b\\");
    Some(s)
}

/// Reads an image from a file named by the payload. Temp files (`t=t`)
/// are deleted afterwards, but only ones that look like they're meant for
/// this protocol, as kitty does.
fn read_file(path: &[u8], temp: bool) -> Result<Vec<u8>, String> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(path));
    let meta = std::fs::metadata(path).map_err(|e| format!("EBADF:{e}"))?;
    if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
        return Err("EBADF:not a regular file".into());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("EBADF:{e}"))?;
    if temp && path.to_string_lossy().contains("tty-graphics-protocol") {
        let _ = std::fs::remove_file(path);
    }
    Ok(bytes)
}

/// Data → (width, height, premultiplied ARGB pixels).
fn decode(cmd: &Command, bytes: &[u8]) -> Result<(usize, usize, Vec<u32>), String> {
    match cmd.num('f') {
        100 => decode_png(bytes),
        f @ (0 | 24 | 32) => {
            let bpp = if f == 24 { 3 } else { 4 };
            let (w, h) = (cmd.num('s') as usize, cmd.num('v') as usize);
            if w == 0 || h == 0 || w * h > MAX_PIXELS {
                return Err("EINVAL:bad size".into());
            }
            if bytes.len() < w * h * bpp {
                return Err("ENODATA:not enough data".into());
            }
            let pixels = bytes
                .chunks_exact(bpp)
                .take(w * h)
                .map(|p| argb(p[0], p[1], p[2], if bpp == 4 { p[3] } else { 255 }))
                .collect();
            Ok((w, h, pixels))
        }
        _ => Err("EINVAL:unsupported format".into()),
    }
}

fn decode_png(bytes: &[u8]) -> Result<(usize, usize, Vec<u32>), String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| format!("EBADPNG:{e}"))?;
    let (w, h) = reader.info().size();
    let (w, h) = (w as usize, h as usize);
    if w * h > MAX_PIXELS {
        return Err("EINVAL:image too big".into());
    }
    let size = reader.output_buffer_size().ok_or("EINVAL:image too big")?;
    let mut buf = vec![0; size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("EBADPNG:{e}"))?;
    let buf = &buf[..info.buffer_size()];
    use png::ColorType::*;
    let pixels: Vec<u32> = match info.color_type {
        Rgba => buf
            .chunks_exact(4)
            .map(|p| argb(p[0], p[1], p[2], p[3]))
            .collect(),
        Rgb => buf
            .chunks_exact(3)
            .map(|p| argb(p[0], p[1], p[2], 255))
            .collect(),
        GrayscaleAlpha => buf
            .chunks_exact(2)
            .map(|p| argb(p[0], p[0], p[0], p[1]))
            .collect(),
        Grayscale => buf.iter().map(|&g| argb(g, g, g, 255)).collect(),
        Indexed => return Err("EBADPNG:indexed color not expanded".into()),
    };
    if pixels.len() < w * h {
        return Err("EBADPNG:short image".into());
    }
    Ok((w, h, pixels))
}

/// Straight RGBA → premultiplied 0xAARRGGBB.
fn argb(r: u8, g: u8, b: u8, a: u8) -> u32 {
    let pm = |c: u8| (c as u32 * a as u32 + 127) / 255;
    (a as u32) << 24 | pm(r) << 16 | pm(g) << 8 | pm(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor() -> Cursor {
        Cursor {
            line: 3,
            col: 2,
            cell_w: 10,
            cell_h: 20,
            alt: false,
        }
    }

    fn b64(bytes: &[u8]) -> String {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in bytes.chunks(3) {
            let n = (c[0] as u32) << 16
                | (*c.get(1).unwrap_or(&0) as u32) << 8
                | *c.get(2).unwrap_or(&0) as u32;
            for i in 0..4 {
                if i <= c.len() {
                    s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    s.push('=');
                }
            }
        }
        s
    }

    fn png_2x1() -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 2, 1);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[255, 0, 0, 255, 0, 0, 255, 128])
            .unwrap();
        drop(w);
        out
    }

    #[test]
    fn transmit_and_display_png() {
        let mut g = Graphics::default();
        let cmd = format!("a=T,f=100,i=7;{}", b64(&png_2x1()));
        let e = g.command(cmd.as_bytes(), &cursor());
        assert_eq!(e.reply.as_deref(), Some("\x1b_Gi=7;OK\x1b\\"));
        let img = &g.images[&7];
        assert_eq!((img.w, img.h), (2, 1));
        assert_eq!(img.pixels[0], 0xffff0000);
        // Blue at half alpha, premultiplied.
        assert_eq!(img.pixels[1], 0x80000080);
        let p = e.placed.unwrap();
        assert_eq!((p.line, p.col, p.cols, p.rows), (3, 2, 1, 1));
    }

    #[test]
    fn chunked_rgb_with_cell_size_and_quiet() {
        let mut g = Graphics::default();
        let data = b64(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        let (a, b) = data.split_at(8);
        let first = format!("a=T,f=24,s=2,v=2,i=1,c=4,q=1,m=1;{a}");
        assert_eq!(g.command(first.as_bytes(), &cursor()), Effect::default());
        let e = g.command(format!("m=0;{b}").as_bytes(), &cursor());
        assert_eq!(e.reply, None, "q=1 hides OK");
        let p = e.placed.unwrap();
        // 4 columns of 10px = 40px wide → 40px tall = 2 rows of 20px.
        assert_eq!((p.cols, p.rows), (4, 2));
        assert_eq!(g.images[&1].pixels[3], 0xff0a0b0c);
    }

    #[test]
    fn errors_and_delete() {
        let mut g = Graphics::default();
        let e = g.command(b"a=p,i=9", &cursor());
        assert!(e.reply.unwrap().starts_with("\x1b_Gi=9;ENOENT"));
        let e = g.command(b"a=T,f=24,s=1,v=1,i=2;AAAA", &cursor());
        assert!(e.placed.is_some());
        g.command(b"a=d,d=i,i=2", &cursor());
        assert!(g.placements.is_empty());
        assert!(g.images.contains_key(&2));
        g.command(b"a=d,d=A", &cursor());
        assert!(g.images.is_empty());
    }

    #[test]
    fn scrolling_shifts_and_drops() {
        let mut g = Graphics::default();
        g.command(b"a=T,f=24,s=1,v=1,i=2,r=2;AAAA", &cursor());
        g.drop_lines(2);
        assert_eq!(g.placements[0].line, 1);
        g.drop_lines(3);
        assert!(g.placements.is_empty());
    }
}
