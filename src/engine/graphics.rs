//! Kitty graphics protocol (as Ghostty supports it):
//! `ESC _ G <key=value,...> ; <base64 payload> ESC \`.
//!
//! Actions: transmit (`a=t`), transmit + display (`a=T`), display
//! (`a=p`), query (`a=q`), delete (`a=d`, every `d=` target), animation
//! frames (`a=f`), animation control (`a=a`) and frame composition
//! (`a=c`). Formats PNG (`f=100`), RGBA (`f=32`), RGB (`f=24`); zlib
//! compression (`o=z`); data sent directly, in a file, a temp file or
//! POSIX shared memory (`t=d/f/t/s`, with `S=` size and `O=` offset);
//! chunked payloads (`m=1`); image numbers (`I=`); placements with a
//! source rectangle (`x y w h`), pixel offsets (`X Y`), a size in cells
//! (`c r`), layers (`z`: below or above text), no cursor movement
//! (`C=1`), virtual placements for unicode placeholders (`U=1`) and
//! relative placements (`P Q H V`).
//!
//! Frames are composed eagerly into full-size buffers (Ghostty's model):
//! every frame is ready to draw, there are no reference chains.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use super::grid::base64_decode;

/// Images kept per terminal before the oldest are dropped.
const MAX_BYTES: usize = 320 * 1024 * 1024;
/// A single image's size limit (width × height).
const MAX_PIXELS: usize = 10_000 * 10_000;
/// A command's payload (one chunk set) may not grow past this.
const MAX_PAYLOAD: usize = 400 * 1024 * 1024;
/// Gap of a new frame when `z` is not given (kitty's default).
const DEFAULT_GAP_MS: u32 = 40;
/// `z` below this draws under cell backgrounds too.
pub const BELOW_BACKGROUND: i32 = -1_073_741_824;
/// SIXEL and iTerm2 images kept per terminal, however small.
const MAX_INLINE: usize = 4096;

/// A number no other state of an image has, in any terminal: panes share
/// the renderer, whose ready pictures are found by it.
fn next_serial() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// One frame of an image: premultiplied 0xAARRGGBB pixels, full size.
#[derive(Debug, Clone)]
pub struct Frame {
    pub pixels: Vec<u32>,
    /// Milliseconds shown before the next frame; 0 = gapless (skipped).
    pub gap: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Play {
    /// Frames change only with `a=a,c=N`.
    #[default]
    Stopped,
    /// Advances and waits on the last frame for more (`s=2`).
    Loading,
    /// Advances and loops (`s=3`).
    Running,
}

/// A decoded image and its animation.
#[derive(Debug)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    /// Its image number (`I=`), if it was sent with one.
    pub number: u32,
    /// Frame 1 is the image itself; more come with `a=f`.
    pub frames: Vec<Frame>,
    /// SIXEL or iTerm2 (see `Placement::inline`).
    pub inline: bool,
    /// The frame shown (0-based).
    pub current: usize,
    pub play: Play,
    /// Loops to play (0 = forever).
    pub max_loops: u32,
    pub loops_done: u32,
    /// When the current frame was shown (ms on the caller's clock).
    shown_at: Option<u64>,
    /// Bumped on every change of any frame's pixels, so renderers know
    /// to drop scaled copies.
    pub serial: u64,
}

impl Image {
    /// The pixels to draw now.
    pub fn pixels(&self) -> &[u32] {
        &self.frames[self.current.min(self.frames.len() - 1)].pixels
    }

    fn bytes(&self) -> usize {
        self.frames.len() * self.w * self.h * 4
    }
}

/// An image shown on the grid, anchored at an absolute line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub image: u32,
    pub placement: u32,
    /// Absolute line (scrollback + screen) of the top row.
    pub line: usize,
    pub col: usize,
    /// Cells covered (for deletes, scrolling and the cursor).
    pub cols: usize,
    pub rows: usize,
    /// Size asked for in cells (`c`, `r`); 0 = from the image.
    pub fit_cols: u32,
    pub fit_rows: u32,
    /// Source rectangle in image pixels (`x y w h`; 0 size = to the edge).
    pub src: (u32, u32, u32, u32),
    /// Pixel offset inside the first cell (`X`, `Y`).
    pub offset: (u32, u32),
    /// Layer: < 0 under text, < BELOW_BACKGROUND under cell colors too.
    pub z: i32,
    /// Placed on the alternate screen.
    pub alt: bool,
    /// Shown only through unicode placeholder cells (`U=1`).
    pub virtual_: bool,
    /// Placed relative to another placement: (image, placement, H, V).
    pub parent: Option<(u32, u32, i32, i32)>,
    /// A SIXEL or iTerm2 image: it belongs to its cells. What is written
    /// or erased there takes its part of the image away, and the image
    /// goes with its only placement.
    pub inline: bool,
}

impl Placement {
    /// The source rectangle clipped to an image of `w`×`h`.
    pub fn source(&self, w: usize, h: usize) -> (usize, usize, usize, usize) {
        let x = (self.src.0 as usize).min(w);
        let y = (self.src.1 as usize).min(h);
        let sw = match self.src.2 as usize {
            0 => w - x,
            n => n.min(w - x),
        };
        let sh = match self.src.3 as usize {
            0 => h - y,
            n => n.min(h - y),
        };
        (x, y, sw, sh)
    }

    /// Drawn size in pixels for cells of `cw`×`ch`: the asked cells, one
    /// side keeping the aspect ratio, or the image's own pixels.
    pub fn size_px(&self, src_w: usize, src_h: usize, cw: usize, ch: usize) -> (usize, usize) {
        let (c, r) = (self.fit_cols as usize, self.fit_rows as usize);
        let (sw, sh) = (src_w.max(1), src_h.max(1));
        match (c, r) {
            (0, 0) => (src_w, src_h),
            (c, 0) => (c * cw, (c * cw * sh).div_ceil(sw)),
            (0, r) => ((r * ch * sw).div_ceil(sh), r * ch),
            (c, r) => (c * cw, r * ch),
        }
    }

    /// Sets the cells it covers with cells of `cell` pixels.
    fn cover(&mut self, (w, h): (usize, usize), (cw, ch): (usize, usize)) {
        let (_, _, sw, sh) = self.source(w, h);
        let (pw, ph) = self.size_px(sw, sh, cw, ch);
        self.cols = (pw + self.offset.0 as usize).div_ceil(cw).max(1);
        self.rows = (ph + self.offset.1 as usize).div_ceil(ch).max(1);
    }

    /// An inline image without its first or last `n` rows of cells. False
    /// if nothing is left.
    fn cut_rows(&mut self, n: usize, top: bool, ch: usize) -> bool {
        let px = (n * ch).min(self.src.3 as usize) as u32;
        if n >= self.rows || px == self.src.3 {
            return false;
        }
        if top {
            self.src.1 += px;
            self.src.3 -= px;
        } else {
            let left = ((self.rows - n) * ch) as u32;
            self.src.3 = self.src.3.min(left);
        }
        self.rows -= n;
        true
    }
}

pub struct Graphics {
    pub images: HashMap<u32, Image>,
    pub placements: Vec<Placement>,
    /// Transmission order, oldest first (for eviction and `I=` lookups).
    order: Vec<u32>,
    /// A chunked transmission in progress: its keys and base64 so far.
    pending: Option<(Command, String)>,
    next_id: u32,
    /// Cell size in pixels.
    cell: (usize, usize),
    /// No inline image reaches this line or one below it.
    inline_to: usize,
    /// A program asked whether kitty graphics work, and nothing was
    /// printed since.
    pub asked: bool,
}

impl Default for Graphics {
    fn default() -> Self {
        Graphics {
            images: HashMap::new(),
            placements: Vec::new(),
            order: Vec::new(),
            pending: None,
            next_id: 0,
            cell: (10, 20),
            inline_to: 0,
            asked: false,
        }
    }
}

/// Parsed control keys.
#[derive(Clone, Debug, Default)]
pub struct Command {
    keys: HashMap<char, String>,
}

impl Command {
    pub fn parse(control: &str) -> Command {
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

    fn int(&self, k: char) -> i32 {
        self.keys
            .get(&k)
            .and_then(|v| v.parse::<i64>().ok())
            .map_or(0, |n| n.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
    }

    fn has(&self, k: char) -> bool {
        self.keys.contains_key(&k)
    }

    /// The keys back as `k=v,...` (sorted, for stable output).
    fn control(&self, skip: &[char]) -> String {
        let mut keys: Vec<(&char, &String)> = self
            .keys
            .iter()
            .filter(|(k, _)| !skip.contains(k))
            .collect();
        keys.sort();
        keys.iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(",")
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

/// Where a command acts: cursor position, screen and cell size.
pub struct Cursor {
    /// Absolute line of the cursor.
    pub line: usize,
    pub col: usize,
    /// Absolute line of the screen's top row.
    pub screen_top: usize,
    pub rows: usize,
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
            if so_far.len() + payload.len() > MAX_PAYLOAD {
                return Effect {
                    reply: reply(&first, first.num('i'), "EFBIG:image too large"),
                    ..Effect::default()
                };
            }
            so_far.push_str(&payload);
            if cmd.num('m') == 1 {
                self.pending = Some((first, so_far));
                return Effect::default();
            }
            let quiet = cmd.num('q');
            cmd = first;
            cmd.keys.insert('q', quiet.max(cmd.num('q')).to_string());
            payload = so_far;
        } else if cmd.num('m') == 1 && matches!(cmd.char('a', 't'), 't' | 'T' | 'q' | 'f') {
            self.pending = Some((cmd, payload));
            return Effect::default();
        }

        let action = cmd.char('a', 't');
        let mut effect = Effect::default();
        match action {
            't' | 'T' | 'q' => {
                self.asked |= action == 'q';
                let id = match self.transmit(&cmd, &payload, action == 'q') {
                    Ok(id) => id,
                    Err(e) => {
                        effect.reply = reply(&cmd, cmd.num('i'), &e);
                        return effect;
                    }
                };
                if action == 'T' {
                    match self.place(&cmd, id, cursor) {
                        Ok(p) => {
                            effect.move_cursor =
                                cmd.num('C') != 1 && !p.virtual_ && p.parent.is_none();
                            effect.placed = Some(p);
                        }
                        Err(e) => {
                            effect.reply = reply_for(&cmd, id, &e);
                            return effect;
                        }
                    }
                }
                effect.reply = reply_for(&cmd, id, "OK");
            }
            'p' => {
                let Some(id) = self.resolve(&cmd) else {
                    effect.reply = reply(&cmd, cmd.num('i'), "ENOENT:no such image");
                    return effect;
                };
                match self.place(&cmd, id, cursor) {
                    Ok(p) => {
                        effect.move_cursor = cmd.num('C') != 1 && !p.virtual_ && p.parent.is_none();
                        effect.placed = Some(p);
                        effect.reply = reply_for(&cmd, id, "OK");
                    }
                    Err(e) => effect.reply = reply_for(&cmd, id, &e),
                }
            }
            'd' => self.delete(&cmd, cursor),
            'f' => effect.reply = self.frame(&cmd, &payload),
            'a' => effect.reply = self.control_animation(&cmd),
            'c' => effect.reply = self.compose(&cmd),
            // Ringmaster's own, from a snapshot: this one is inline.
            'N' => self.mark_inline(cmd.num('i')),
            _ => effect.reply = reply(&cmd, cmd.num('i'), "EINVAL:unsupported action"),
        }
        effect
    }

    /// The image a command names: `i=`, else the newest with `I=`.
    fn resolve(&self, cmd: &Command) -> Option<u32> {
        match (cmd.num('i'), cmd.num('I')) {
            (0, 0) => None,
            (0, n) => self
                .order
                .iter()
                .rev()
                .find(|id| self.images.get(id).is_some_and(|i| i.number == n))
                .copied(),
            (id, _) => self.images.contains_key(&id).then_some(id),
        }
    }

    /// Decodes and stores an image; returns its id. `query` only checks.
    fn transmit(&mut self, cmd: &Command, payload: &str, query: bool) -> Result<u32, String> {
        if cmd.num('i') != 0 && cmd.num('I') != 0 {
            return Err("EINVAL:both i and I given".into());
        }
        let bytes = load(cmd, payload)?;
        let (w, h, pixels) = decode(cmd, &bytes)?;
        if query {
            return Ok(cmd.num('i'));
        }
        let id = match cmd.num('i') {
            0 => self.free_id(),
            id => id,
        };
        // A new image under an old id replaces it and its placements.
        if self.images.remove(&id).is_some() {
            self.placements.retain(|p| p.image != id);
        }
        self.images.insert(
            id,
            Image {
                w,
                h,
                // `N` is Ringmaster's own key: a snapshot restoring a number
                // together with the id (`i` with `I` is an error).
                number: cmd.num('I').max(cmd.num('N')),
                frames: vec![Frame { pixels, gap: 0 }],
                inline: false,
                current: 0,
                play: Play::Stopped,
                max_loops: 0,
                loops_done: 0,
                shown_at: None,
                serial: next_serial(),
            },
        );
        self.order.retain(|&i| i != id);
        self.order.push(id);
        self.evict();
        Ok(id)
    }

    fn free_id(&mut self) -> u32 {
        loop {
            self.next_id = self.next_id.wrapping_add(1).max(1) | 0x8000_0000;
            if !self.images.contains_key(&self.next_id) {
                return self.next_id;
            }
        }
    }

    /// Drops the oldest images while over the memory limit.
    fn evict(&mut self) {
        let mut total: usize = self.images.values().map(Image::bytes).sum();
        while total > MAX_BYTES && self.order.len() > 1 {
            let id = self.order.remove(0);
            if let Some(img) = self.images.remove(&id) {
                total -= img.bytes();
            }
            self.placements.retain(|p| p.image != id);
        }
    }

    fn place(&mut self, cmd: &Command, id: u32, at: &Cursor) -> Result<Placement, String> {
        let img = self.images.get(&id).ok_or("ENOENT:no such image")?;
        let cw = at.cell_w.max(1);
        let ch = at.cell_h.max(1);
        let mut p = Placement {
            image: id,
            placement: cmd.num('p'),
            line: at.line,
            col: at.col,
            cols: 1,
            rows: 1,
            fit_cols: cmd.num('c'),
            fit_rows: cmd.num('r'),
            src: (cmd.num('x'), cmd.num('y'), cmd.num('w'), cmd.num('h')),
            offset: (cmd.num('X'), cmd.num('Y')),
            z: cmd.int('z'),
            alt: at.alt,
            virtual_: cmd.num('U') != 0,
            parent: None,
            inline: false,
        };
        p.cover((img.w, img.h), (cw, ch));
        if cmd.has('P') {
            let parent = (cmd.num('P'), cmd.num('Q'));
            if parent.0 == id && (parent.1 == p.placement || p.placement == 0) {
                return Err("EINVAL:a placement can't be its own parent".into());
            }
            let found = self
                .placements
                .iter()
                .find(|q| q.image == parent.0 && (parent.1 == 0 || q.placement == parent.1))
                .copied()
                .ok_or("ENOPARENT:no such parent placement")?;
            // A chain back to this placement would be a cycle.
            let mut walk = Some(found);
            let mut depth = 0;
            while let Some(q) = walk {
                if q.image == id && q.placement == p.placement && p.placement != 0 {
                    return Err("ECYCLE:placement cycle".into());
                }
                depth += 1;
                if depth > 8 {
                    return Err("ETOODEEP:too many nested placements".into());
                }
                walk = q.parent.and_then(|(i, pl, _, _)| self.find(i, pl));
            }
            p.parent = Some((parent.0, found.placement, cmd.int('H'), cmd.int('V')));
            p.alt = found.alt;
        }
        // Same image + placement id replaces the old one.
        if p.placement != 0 {
            self.placements
                .retain(|q| !(q.image == id && q.placement == p.placement));
        }
        self.placements.push(p);
        Ok(p)
    }

    fn find(&self, image: u32, placement: u32) -> Option<Placement> {
        self.placements
            .iter()
            .find(|q| q.image == image && q.placement == placement)
            .copied()
    }

    /// Where a placement is now: (line, col), following relative
    /// placements to their parent. None if its parent is gone or the
    /// offset puts it before the first line or column.
    pub fn position(&self, p: &Placement) -> Option<(usize, usize)> {
        self.position_at(p, 0)
    }

    fn position_at(&self, p: &Placement, depth: usize) -> Option<(usize, usize)> {
        let Some((img, pl, h, v)) = p.parent else {
            return Some((p.line, p.col));
        };
        if depth > 8 {
            return None;
        }
        let parent = self.find(img, pl)?;
        let (line, col) = self.position_at(&parent, depth + 1)?;
        let line = line as isize + v as isize;
        let col = col as isize + h as isize;
        (line >= 0 && col >= 0).then_some((line as usize, col as usize))
    }

    /// Removes placements whose parent placement went away (and theirs),
    /// and inline images without a placement.
    fn remove_orphans(&mut self) {
        self.drop_unparented();
        self.sweep_inline();
    }

    fn drop_unparented(&mut self) {
        loop {
            let gone: Vec<usize> = (0..self.placements.len())
                .filter(|&i| {
                    self.placements[i]
                        .parent
                        .is_some_and(|(img, pl, _, _)| self.find(img, pl).is_none())
                })
                .collect();
            if gone.is_empty() {
                return;
            }
            for i in gone.into_iter().rev() {
                self.placements.remove(i);
            }
        }
    }

    /// Frees images (of `ids`) that no placement shows any more.
    fn free_unused(&mut self, ids: &[u32]) {
        for id in ids {
            if !self.placements.iter().any(|p| p.image == *id) {
                self.images.remove(id);
                self.order.retain(|i| i != id);
            }
        }
    }

    fn delete(&mut self, cmd: &Command, at: &Cursor) {
        let d = cmd.char('d', 'a');
        let free = d.is_ascii_uppercase();
        let visible = |p: &Placement| {
            p.alt == at.alt
                && !p.virtual_
                && p.line + p.rows > at.screen_top
                && p.line < at.screen_top + at.rows
        };
        // Placements to drop.
        let hits = |p: &Placement, line: usize, col: usize| {
            p.alt == at.alt
                && !p.virtual_
                && (p.line..p.line + p.rows).contains(&line)
                && (p.col..p.col + p.cols).contains(&col)
        };
        let cell_line = |y: u32| at.screen_top + (y.max(1) as usize - 1);
        let cell_col = |x: u32| x.max(1) as usize - 1;
        let mut touched: Vec<u32> = Vec::new();
        let mut drop_where = |g: &mut Graphics, f: &dyn Fn(&Placement) -> bool| {
            g.placements.retain(|p| {
                if f(p) {
                    touched.push(p.image);
                    false
                } else {
                    true
                }
            });
        };
        match d.to_ascii_lowercase() {
            'a' => drop_where(self, &|p| visible(p) && p.parent.is_none()),
            'i' | 'n' => {
                let Some(id) = (if d.eq_ignore_ascii_case(&'i') {
                    Some(cmd.num('i'))
                } else {
                    self.resolve(&Command::parse(&format!("I={}", cmd.num('I'))))
                }) else {
                    return;
                };
                let pid = cmd.num('p');
                drop_where(self, &|p| p.image == id && (pid == 0 || p.placement == pid));
                if free && pid == 0 {
                    touched.push(id);
                }
            }
            'c' => {
                let (line, col) = (at.line, at.col);
                drop_where(self, &|p| hits(p, line, col));
            }
            'p' => {
                let (line, col) = (cell_line(cmd.num('y')), cell_col(cmd.num('x')));
                drop_where(self, &|p| hits(p, line, col));
            }
            'q' => {
                let (line, col, z) = (
                    cell_line(cmd.num('y')),
                    cell_col(cmd.num('x')),
                    cmd.int('z'),
                );
                drop_where(self, &|p| hits(p, line, col) && p.z == z);
            }
            'x' => {
                let col = cell_col(cmd.num('x'));
                drop_where(self, &|p| {
                    p.alt == at.alt && !p.virtual_ && (p.col..p.col + p.cols).contains(&col)
                });
            }
            'y' => {
                let line = cell_line(cmd.num('y'));
                drop_where(self, &|p| {
                    p.alt == at.alt && !p.virtual_ && (p.line..p.line + p.rows).contains(&line)
                });
            }
            'z' => {
                let z = cmd.int('z');
                drop_where(self, &|p| p.alt == at.alt && !p.virtual_ && p.z == z);
            }
            'r' => {
                let (first, last) = (cmd.num('x'), cmd.num('y'));
                drop_where(self, &|p| (first..=last).contains(&p.image));
                if free {
                    touched.extend(self.images.keys().filter(|i| (first..=last).contains(*i)));
                }
            }
            'f' => {
                self.delete_frame(cmd, free);
                return;
            }
            _ => return,
        }
        self.remove_orphans();
        if free {
            touched.sort_unstable();
            touched.dedup();
            self.free_unused(&touched);
        }
    }

    /// `d=f/F`: deletes frame `r` (clamped; 0 = the first) of an image.
    /// An image without more frames goes away with `F`.
    fn delete_frame(&mut self, cmd: &Command, free: bool) {
        let Some(id) = self.resolve(cmd) else { return };
        let img = self.images.get_mut(&id).expect("resolved");
        if img.frames.len() < 2 {
            if free {
                self.images.remove(&id);
                self.order.retain(|&i| i != id);
                self.placements.retain(|p| p.image != id);
                self.remove_orphans();
            }
            return;
        }
        let n = (cmd.num('r') as usize).clamp(1, img.frames.len());
        img.frames.remove(n - 1);
        if img.current >= img.frames.len() || img.current == n - 1 {
            img.current = img.current.min(img.frames.len() - 1);
            img.shown_at = None;
        } else if img.current > n - 1 {
            img.current -= 1;
        }
        img.serial = next_serial();
    }

    /// `a=f`: a new frame, or changes to one, from transmitted pixels.
    fn frame(&mut self, cmd: &Command, payload: &str) -> Option<String> {
        let Some(id) = self.resolve(cmd) else {
            return reply(cmd, cmd.num('i'), "ENOENT:image not found");
        };
        let ok = |n: usize| reply_frame(cmd, id, n, "OK");
        let fail = |e: &str| reply_frame(cmd, id, cmd.num('r') as usize, e);
        let bytes = match load(cmd, payload) {
            Ok(b) => b,
            Err(e) => return fail(&e),
        };
        let (fw, fh, data) = match decode(cmd, &bytes) {
            Ok(d) => d,
            Err(e) => return fail(&e),
        };
        let img = self.images.get_mut(&id).expect("resolved");
        if fw > img.w || fh > img.h {
            return fail("EINVAL:frame dimensions exceed image");
        }
        let count = img.frames.len();
        let r = cmd.num('r') as usize;
        let number = if r == 0 || r > count + 1 {
            count + 1
        } else {
            r
        };
        let mode = Mode::from(cmd.num('X'));
        let (x, y) = (cmd.num('x') as usize, cmd.num('y') as usize);
        let gap = cmd.int('z');
        if number == count + 1 {
            let base = cmd.num('c') as usize;
            let mut canvas = if base > 0 {
                match img.frames.get(base - 1) {
                    Some(f) => f.pixels.clone(),
                    None => return fail("EINVAL:base frame not found"),
                }
            } else {
                let [r, g, b, a] = cmd.num('Y').to_be_bytes();
                vec![argb(r, g, b, a); img.w * img.h]
            };
            compose_rect(&mut canvas, img.w, img.h, &data, fw, fh, x, y, mode);
            img.frames.push(Frame {
                pixels: canvas,
                gap: match gap {
                    g if g > 0 => g as u32,
                    g if g < 0 => 0,
                    _ => DEFAULT_GAP_MS,
                },
            });
        } else {
            let frame = &mut img.frames[number - 1];
            if gap != 0 {
                frame.gap = gap.max(0) as u32;
            }
            compose_rect(&mut frame.pixels, img.w, img.h, &data, fw, fh, x, y, mode);
            if number - 1 == img.current {
                img.shown_at = None;
            }
        }
        img.serial = next_serial();
        self.evict();
        ok(number)
    }

    /// `a=a`: playback state, current frame, gaps, loops. Never answers
    /// on success.
    fn control_animation(&mut self, cmd: &Command) -> Option<String> {
        let Some(id) = self.resolve(cmd) else {
            return reply(cmd, cmd.num('i'), "ENOENT:image not found");
        };
        let img = self.images.get_mut(&id).expect("resolved");
        let count = img.frames.len();
        let (r, z) = (cmd.num('r') as usize, cmd.int('z'));
        if r != 0 && r <= count && z != 0 {
            img.frames[r - 1].gap = z.max(0) as u32;
        }
        let c = cmd.num('c') as usize;
        if c != 0 && c <= count && c - 1 != img.current {
            img.current = c - 1;
            img.shown_at = None;
            img.serial = next_serial();
        }
        let state = match cmd.num('s') {
            1 => Some(Play::Stopped),
            2 => Some(Play::Loading),
            3 => Some(Play::Running),
            _ => None,
        };
        if let Some(s) = state {
            if img.play == Play::Stopped && s != Play::Stopped {
                img.shown_at = None;
            }
            img.play = s;
            img.loops_done = 0;
        }
        if cmd.num('v') != 0 {
            img.max_loops = cmd.num('v') - 1;
        }
        None
    }

    /// `a=c`: copies a rectangle from frame `r` onto frame `c`.
    fn compose(&mut self, cmd: &Command) -> Option<String> {
        let Some(id) = self.resolve(cmd) else {
            return reply(cmd, cmd.num('i'), "ENOENT:image not found");
        };
        let img = self.images.get_mut(&id).expect("resolved");
        let (src, dst) = (cmd.num('r') as usize, cmd.num('c') as usize);
        let count = img.frames.len();
        if src == 0 || src > count {
            return reply(cmd, id, "ENOENT:source frame not found");
        }
        if dst == 0 || dst > count {
            return reply(cmd, id, "ENOENT:destination frame not found");
        }
        let w = match cmd.num('w') as usize {
            0 => img.w,
            n => n,
        };
        let h = match cmd.num('h') as usize {
            0 => img.h,
            n => n,
        };
        let (dx, dy) = (cmd.num('x') as usize, cmd.num('y') as usize);
        let (sx, sy) = (cmd.num('X') as usize, cmd.num('Y') as usize);
        if dx + w > img.w || dy + h > img.h {
            return reply(cmd, id, "EINVAL:destination rectangle out of bounds");
        }
        if sx + w > img.w || sy + h > img.h {
            return reply(cmd, id, "EINVAL:source rectangle out of bounds");
        }
        if src == dst && sx.max(dx) < sx.min(dx) + w && sy.max(dy) < sy.min(dy) + h {
            return reply(cmd, id, "EINVAL:source and destination rectangles overlap");
        }
        let mode = Mode::from(cmd.num('C'));
        let from = img.frames[src - 1].pixels.clone();
        let iw = img.w;
        let to = &mut img.frames[dst - 1].pixels;
        for row in 0..h {
            for col in 0..w {
                let s = from[(sy + row) * iw + sx + col];
                let d = &mut to[(dy + row) * iw + dx + col];
                *d = mode.put(*d, s);
            }
        }
        img.serial = next_serial();
        reply(cmd, id, "OK")
    }

    /// Plays animations: moves running ones to the frame due at `now_ms`.
    /// Returns whether a shown frame changed and when the next one is due.
    pub fn tick(&mut self, now_ms: u64) -> (bool, Option<u64>) {
        let mut changed = false;
        let mut next: Option<u64> = None;
        for img in self.images.values_mut() {
            if img.play == Play::Stopped || img.frames.len() < 2 {
                continue;
            }
            let shown = *img.shown_at.get_or_insert(now_ms);
            let mut at = shown;
            let mut moved = false;
            // Bounded: a pass over every frame at most a few times.
            for _ in 0..img.frames.len() * 2 + 2 {
                let gap = img.frames[img.current].gap as u64;
                if gap > 0 && now_ms < at + gap {
                    break;
                }
                let last = img.current + 1 == img.frames.len();
                if last {
                    match img.play {
                        Play::Loading => break,
                        Play::Running => {
                            img.loops_done += 1;
                            if img.max_loops > 0 && img.loops_done >= img.max_loops {
                                img.play = Play::Stopped;
                                break;
                            }
                            img.current = 0;
                        }
                        Play::Stopped => break,
                    }
                } else {
                    img.current += 1;
                }
                at += gap;
                moved = true;
            }
            if moved {
                img.shown_at = Some(at.min(now_ms));
                changed = true;
            }
            if img.play != Play::Stopped {
                let gap = img.frames[img.current].gap as u64;
                let due = img.shown_at.unwrap_or(now_ms) + gap.max(1);
                next = Some(next.map_or(due, |n| n.min(due)));
            }
        }
        (changed, next)
    }

    /// Whether any animation is playing (the window keeps ticking).
    pub fn animating(&self) -> bool {
        self.images
            .values()
            .any(|i| i.play != Play::Stopped && i.frames.len() > 1)
    }

    /// `n` lines left the top of the scrollback: shift placements up and
    /// drop the ones that went away (primary screen only).
    pub fn drop_lines(&mut self, n: usize) {
        let ch = self.cell.1;
        self.placements.retain_mut(|p| {
            if p.alt || p.virtual_ || p.parent.is_some() {
                return true;
            }
            if p.line + p.rows <= n {
                return false;
            }
            if p.inline && p.line < n && !p.cut_rows(n - p.line, true, ch) {
                return false;
            }
            // A partly cut image keeps its top above the first line.
            p.line = p.line.saturating_sub(n);
            true
        });
        self.inline_to = self.inline_to.saturating_sub(n);
        self.remove_orphans();
    }

    /// Content of lines `from..=to` moved up `n` lines without going to
    /// the scrollback (alt screen, scroll regions): move images with it.
    pub fn scroll_region(&mut self, from: usize, to: usize, n: usize, alt: bool) {
        let ch = self.cell.1;
        self.placements.retain_mut(|p| {
            if p.alt != alt || p.virtual_ || p.parent.is_some() || p.line < from || p.line > to {
                return true;
            }
            if p.line < from + n {
                let gone = from + n - p.line;
                p.line = from;
                return p.inline && p.cut_rows(gone, true, ch);
            }
            p.line -= n;
            true
        });
        self.remove_orphans();
    }

    /// The other way: content of lines `from..=to` moved down `n` lines.
    pub fn scroll_region_down(&mut self, from: usize, to: usize, n: usize, alt: bool) {
        let ch = self.cell.1;
        self.placements.retain_mut(|p| {
            if p.alt != alt || p.virtual_ || p.parent.is_some() || p.line < from || p.line > to {
                return true;
            }
            p.line += n;
            if p.line > to {
                return false;
            }
            let over = (p.line + p.rows).saturating_sub(to + 1);
            !p.inline || over == 0 || p.cut_rows(over, false, ch)
        });
        self.remove_orphans();
        self.find_inline_end();
    }

    /// The screen was erased: drop images that start at or below its
    /// first line (`from`, absolute).
    pub fn clear_screen_lines(&mut self, from: usize, alt: bool) {
        self.placements.retain(|p| {
            // An inline one lost its cells already (`wipe`); what is in the
            // scrollback stays.
            p.inline || p.alt != alt || p.virtual_ || p.parent.is_some() || p.line + p.rows <= from
        });
        self.remove_orphans();
    }

    /// Leaving the alternate screen forgets what was shown there.
    pub fn clear_alt(&mut self) {
        self.placements.retain(|p| !p.alt);
        self.remove_orphans();
    }

    /// Reflow moved lines: `map(old line, old col)` gives the new place.
    pub fn reflow(&mut self, map: &dyn Fn(usize, usize) -> Option<(usize, usize)>) {
        self.placements.retain_mut(|p| {
            if p.alt || p.virtual_ || p.parent.is_some() {
                return true;
            }
            match map(p.line, p.col) {
                Some((line, col)) => {
                    p.line = line;
                    p.col = col;
                    true
                }
                None => false,
            }
        });
        self.remove_orphans();
        self.find_inline_end();
    }

    // ---- SIXEL and iTerm2 images ---------------------------------------

    /// Cells are `cell` pixels large now.
    pub fn set_cell(&mut self, cell: (usize, usize)) {
        let cell = (cell.0.max(1), cell.1.max(1));
        if cell == self.cell {
            return;
        }
        self.cell = cell;
        for p in &mut self.placements {
            if let Some(img) = self.images.get(&p.image) {
                p.cover((img.w, img.h), cell);
            }
        }
        self.find_inline_end();
    }

    /// Shows `w`×`h` pixels, one to one, from (line, col) on. An older
    /// inline image they cover becomes part of the new one, so a film
    /// drawn in one place is one image.
    pub fn add_inline(
        &mut self,
        (w, h): (usize, usize),
        mut pixels: Vec<u32>,
        (line, col): (usize, usize),
        alt: bool,
    ) {
        if w == 0 || h == 0 || pixels.len() != w * h {
            return;
        }
        let (cw, ch) = self.cell;
        let mut covered = Vec::new();
        for (i, p) in self.placements.iter().enumerate() {
            let Some(img) = self.images.get(&p.image) else {
                continue;
            };
            let (sx, sy, sw, sh) = p.source(img.w, img.h);
            if !p.inline || p.alt != alt || p.line < line || p.col < col {
                continue;
            }
            let (x, y) = ((p.col - col) * cw, (p.line - line) * ch);
            if x + sw > w || y + sh > h {
                continue;
            }
            covered.push(i);
            let old = img.pixels();
            for row in 0..sh {
                let under = &old[(sy + row) * img.w + sx..][..sw];
                let top = &mut pixels[(y + row) * w + x..][..sw];
                for (t, &u) in top.iter_mut().zip(under) {
                    *t = over(u, *t);
                }
            }
        }
        for i in covered.into_iter().rev() {
            self.placements.remove(i);
        }
        let id = self.free_id();
        self.images.insert(
            id,
            Image {
                w,
                h,
                number: 0,
                frames: vec![Frame { pixels, gap: 0 }],
                inline: true,
                current: 0,
                play: Play::Stopped,
                max_loops: 0,
                loops_done: 0,
                shown_at: None,
                serial: next_serial(),
            },
        );
        self.order.push(id);
        let mut p = Placement {
            image: id,
            placement: 0,
            line,
            col,
            cols: 1,
            rows: 1,
            fit_cols: 0,
            fit_rows: 0,
            src: (0, 0, w as u32, h as u32),
            offset: (0, 0),
            z: 0,
            alt,
            virtual_: false,
            parent: None,
            inline: true,
        };
        p.cover((w, h), self.cell);
        self.placements.push(p);
        if self.placements.iter().filter(|p| p.inline).count() > MAX_INLINE
            && let Some(i) = self.placements.iter().position(|p| p.inline)
        {
            self.placements.remove(i);
        }
        self.sweep_inline();
        self.find_inline_end();
        self.evict();
    }

    /// Whether an inline image may be on this line or below it.
    pub fn inline_at(&self, line: usize) -> bool {
        line < self.inline_to
    }

    /// Cells `from..to` of a line were written or erased: the inline
    /// images lose what they showed there.
    pub fn wipe(&mut self, line: usize, from: usize, to: usize, alt: bool) {
        let (cw, ch) = self.cell;
        let mut lost = false;
        for p in &mut self.placements {
            let hit = p.inline
                && p.alt == alt
                && (p.line..p.line + p.rows).contains(&line)
                && from < p.col + p.cols
                && to > p.col;
            if !hit {
                continue;
            }
            let Some(img) = self.images.get_mut(&p.image) else {
                continue;
            };
            let (sx, sy, sw, sh) = p.source(img.w, img.h);
            let row = |r: usize| (sy + (r * ch).min(sh))..(sy + ((r + 1) * ch).min(sh));
            let (x0, x1) = (
                (from.saturating_sub(p.col) * cw).min(sw),
                ((to - p.col) * cw).min(sw),
            );
            let (w, frame) = (img.w, img.current.min(img.frames.len() - 1));
            let pixels = &mut img.frames[frame].pixels;
            for y in row(line - p.line) {
                pixels[y * w + sx + x0..y * w + sx + x1].fill(0);
            }
            img.serial = next_serial();
            // Rows without anything left, once a side of it is reached.
            if x0 > 0 && x1 < sw {
                continue;
            }
            let blank = |r: usize| {
                row(r).all(|y| pixels[y * w + sx..y * w + sx + sw].iter().all(|&p| p == 0))
            };
            if !blank(line - p.line) {
                continue;
            }
            let top = (0..p.rows).take_while(|&r| blank(r)).count();
            if top == p.rows {
                p.rows = 0;
                lost = true;
                continue;
            }
            let bottom = (0..p.rows).rev().take_while(|&r| blank(r)).count();
            p.cut_rows(bottom, false, ch);
            p.cut_rows(top, true, ch);
            p.line += top;
        }
        if lost {
            self.placements.retain(|p| p.rows > 0);
            self.sweep_inline();
        }
        self.find_inline_end();
    }

    /// Forgets inline images that nothing shows any more.
    fn sweep_inline(&mut self) {
        let shown = self.placements.iter().filter(|p| p.inline).count();
        if shown == self.images.values().filter(|i| i.inline).count() {
            return;
        }
        let shown: std::collections::HashSet<u32> =
            self.placements.iter().map(|p| p.image).collect();
        self.images.retain(|id, i| !i.inline || shown.contains(id));
        self.order.retain(|id| self.images.contains_key(id));
    }

    fn find_inline_end(&mut self) {
        let ends = self.placements.iter().filter(|p| p.inline);
        self.inline_to = ends.map(|p| p.line + p.rows).max().unwrap_or(0);
    }

    fn mark_inline(&mut self, id: u32) {
        let mut mine = self.placements.iter_mut().filter(|p| p.image == id);
        // Only one that is shown one to one in one place.
        if let (Some(p), None) = (mine.next(), mine.next())
            && let Some(img) = self.images.get_mut(&id)
            && (p.fit_cols, p.fit_rows, p.offset) == (0, 0, (0, 0))
            && !p.virtual_
            && p.parent.is_none()
        {
            let (x, y, w, h) = p.source(img.w, img.h);
            p.src = (x as u32, y as u32, w as u32, h as u32);
            p.inline = true;
            img.inline = true;
            self.find_inline_end();
        }
    }

    /// Commands that make the images of a snapshot inline ones again,
    /// after its text (which would take their cells).
    pub fn inline_marks(&self) -> Vec<u8> {
        let inline = self.placements.iter().filter(|p| p.inline);
        inline
            .flat_map(|p| apc(&format!("a=N,i={},q=2", p.image)))
            .collect()
    }

    /// The topmost image in a cell.
    pub fn at(&self, line: usize, col: usize, alt: bool) -> Option<u32> {
        let mut found: Option<&Placement> = None;
        for p in self
            .placements
            .iter()
            .filter(|p| !p.virtual_ && p.alt == alt)
        {
            let Some((l, c)) = self.position(p) else {
                continue;
            };
            if (l..l + p.rows).contains(&line)
                && (c..c + p.cols).contains(&col)
                && found.is_none_or(|f| p.z >= f.z)
            {
                found = Some(p);
            }
        }
        found.map(|p| p.image)
    }

    /// An image as a PNG file.
    pub fn png(&self, id: u32) -> Option<Vec<u8>> {
        let img = self.images.get(&id)?;
        let rgba: Vec<u8> = img
            .pixels()
            .iter()
            .flat_map(|&p| straight_rgba(p))
            .collect();
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, img.w as u32, img.h as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().ok()?;
        w.write_image_data(&rgba).ok()?;
        w.finish().ok()?;
        Some(out)
    }

    /// Commands that rebuild every image, frame and animation in a fresh
    /// terminal (compressed RGBA, quiet). Placements are separate
    /// (`placement_command`), sent where their row is drawn.
    pub fn snapshot_images(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for id in &self.order {
            let Some(img) = self.images.get(id) else {
                continue;
            };
            for (n, frame) in img.frames.iter().enumerate() {
                let rgba: Vec<u8> = frame
                    .pixels
                    .iter()
                    .flat_map(|&p| straight_rgba(p))
                    .collect();
                let packed = miniz_oxide::deflate::compress_to_vec_zlib(&rgba, 1);
                let head = if n == 0 {
                    let number = if img.number != 0 {
                        format!(",N={}", img.number)
                    } else {
                        String::new()
                    };
                    format!("a=t,f=32,o=z,s={},v={},i={id}{number},q=2", img.w, img.h)
                } else {
                    format!(
                        "a=f,f=32,o=z,s={},v={},i={id},r={},z={},q=2",
                        img.w,
                        img.h,
                        n + 1,
                        if frame.gap == 0 { -1 } else { frame.gap as i64 }
                    )
                };
                out.extend(chunked(&head, &super::grid::base64_encode(&packed)));
            }
            if img.frames.len() > 1 {
                if img.frames[0].gap > 0 {
                    out.extend(apc(&format!("a=a,i={id},r=1,z={},q=2", img.frames[0].gap)));
                }
                let s = match img.play {
                    Play::Stopped => 1,
                    Play::Loading => 2,
                    Play::Running => 3,
                };
                out.extend(apc(&format!(
                    "a=a,i={id},c={},s={s},v={},q=2",
                    img.current + 1,
                    img.max_loops + 1
                )));
            }
        }
        out
    }
}

/// Kitty's row/column diacritics for unicode placeholders: the n-th
/// mark means index n (from the protocol's rowcolumn-diacritics table).
const DIACRITICS: [u32; 297] = [
    0x0305, 0x030D, 0x030E, 0x0310, 0x0312, 0x033D, 0x033E, 0x033F, 0x0346, 0x034A, 0x034B, 0x034C,
    0x0350, 0x0351, 0x0352, 0x0357, 0x035B, 0x0363, 0x0364, 0x0365, 0x0366, 0x0367, 0x0368, 0x0369,
    0x036A, 0x036B, 0x036C, 0x036D, 0x036E, 0x036F, 0x0483, 0x0484, 0x0485, 0x0486, 0x0487, 0x0592,
    0x0593, 0x0594, 0x0595, 0x0597, 0x0598, 0x0599, 0x059C, 0x059D, 0x059E, 0x059F, 0x05A0, 0x05A1,
    0x05A8, 0x05A9, 0x05AB, 0x05AC, 0x05AF, 0x05C4, 0x0610, 0x0611, 0x0612, 0x0613, 0x0614, 0x0615,
    0x0616, 0x0617, 0x0657, 0x0658, 0x0659, 0x065A, 0x065B, 0x065D, 0x065E, 0x06D6, 0x06D7, 0x06D8,
    0x06D9, 0x06DA, 0x06DB, 0x06DC, 0x06DF, 0x06E0, 0x06E1, 0x06E2, 0x06E4, 0x06E7, 0x06E8, 0x06EB,
    0x06EC, 0x0730, 0x0732, 0x0733, 0x0735, 0x0736, 0x073A, 0x073D, 0x073F, 0x0740, 0x0741, 0x0743,
    0x0745, 0x0747, 0x0749, 0x074A, 0x07EB, 0x07EC, 0x07ED, 0x07EE, 0x07EF, 0x07F0, 0x07F1, 0x07F3,
    0x0816, 0x0817, 0x0818, 0x0819, 0x081B, 0x081C, 0x081D, 0x081E, 0x081F, 0x0820, 0x0821, 0x0822,
    0x0823, 0x0825, 0x0826, 0x0827, 0x0829, 0x082A, 0x082B, 0x082C, 0x082D, 0x0951, 0x0953, 0x0954,
    0x0F82, 0x0F83, 0x0F86, 0x0F87, 0x135D, 0x135E, 0x135F, 0x17DD, 0x193A, 0x1A17, 0x1A75, 0x1A76,
    0x1A77, 0x1A78, 0x1A79, 0x1A7A, 0x1A7B, 0x1A7C, 0x1B6B, 0x1B6D, 0x1B6E, 0x1B6F, 0x1B70, 0x1B71,
    0x1B72, 0x1B73, 0x1CD0, 0x1CD1, 0x1CD2, 0x1CDA, 0x1CDB, 0x1CE0, 0x1DC0, 0x1DC1, 0x1DC3, 0x1DC4,
    0x1DC5, 0x1DC6, 0x1DC7, 0x1DC8, 0x1DC9, 0x1DCB, 0x1DCC, 0x1DD1, 0x1DD2, 0x1DD3, 0x1DD4, 0x1DD5,
    0x1DD6, 0x1DD7, 0x1DD8, 0x1DD9, 0x1DDA, 0x1DDB, 0x1DDC, 0x1DDD, 0x1DDE, 0x1DDF, 0x1DE0, 0x1DE1,
    0x1DE2, 0x1DE3, 0x1DE4, 0x1DE5, 0x1DE6, 0x1DFE, 0x20D0, 0x20D1, 0x20D4, 0x20D5, 0x20D6, 0x20D7,
    0x20DB, 0x20DC, 0x20E1, 0x20E7, 0x20E9, 0x20F0, 0x2CEF, 0x2CF0, 0x2CF1, 0x2DE0, 0x2DE1, 0x2DE2,
    0x2DE3, 0x2DE4, 0x2DE5, 0x2DE6, 0x2DE7, 0x2DE8, 0x2DE9, 0x2DEA, 0x2DEB, 0x2DEC, 0x2DED, 0x2DEE,
    0x2DEF, 0x2DF0, 0x2DF1, 0x2DF2, 0x2DF3, 0x2DF4, 0x2DF5, 0x2DF6, 0x2DF7, 0x2DF8, 0x2DF9, 0x2DFA,
    0x2DFB, 0x2DFC, 0x2DFD, 0x2DFE, 0x2DFF, 0xA66F, 0xA67C, 0xA67D, 0xA6F0, 0xA6F1, 0xA8E0, 0xA8E1,
    0xA8E2, 0xA8E3, 0xA8E4, 0xA8E5, 0xA8E6, 0xA8E7, 0xA8E8, 0xA8E9, 0xA8EA, 0xA8EB, 0xA8EC, 0xA8ED,
    0xA8EE, 0xA8EF, 0xA8F0, 0xA8F1, 0xAAB0, 0xAAB2, 0xAAB3, 0xAAB7, 0xAAB8, 0xAABE, 0xAABF, 0xAAC1,
    0xFE20, 0xFE21, 0xFE22, 0xFE23, 0xFE24, 0xFE25, 0xFE26, 0x10A0F, 0x10A38, 0x1D185, 0x1D186,
    0x1D187, 0x1D188, 0x1D189, 0x1D1AA, 0x1D1AB, 0x1D1AC, 0x1D1AD, 0x1D242, 0x1D243, 0x1D244,
];

/// The index a placeholder diacritic stands for.
fn diacritic(c: char) -> Option<u32> {
    DIACRITICS.binary_search(&(c as u32)).ok().map(|i| i as u32)
}

/// What one unicode placeholder cell says: image id (low 24 bits from
/// its color, high 8 from the third mark), row and column if given.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placeholder {
    pub image: u32,
    pub row: Option<u32>,
    pub col: Option<u32>,
}

impl Placeholder {
    /// `text`: the cell's cluster (U+10EEEE and its marks); `color`: its
    /// foreground as a 24-bit id (palette index or RGB).
    pub fn parse(text: &str, color: u32) -> Option<Placeholder> {
        let mut chars = text.chars();
        if chars.next()? != super::grapheme::PLACEHOLDER {
            return None;
        }
        let marks: Vec<Option<u32>> = chars.take(3).map(diacritic).collect();
        let high = marks
            .get(2)
            .copied()
            .flatten()
            .filter(|h| *h < 256)
            .unwrap_or(0);
        Some(Placeholder {
            image: (color & 0xff_ffff) | high << 24,
            row: marks.first().copied().flatten(),
            col: marks.get(1).copied().flatten(),
        })
    }

    /// Fills a missing row/column from the placeholder to its left, as
    /// kitty does (a run of cells continues the same row).
    pub fn after(self, left: Option<(Placeholder, u32, u32)>) -> (u32, u32) {
        match left {
            Some((l, row, col)) if l.image == self.image && self.row.is_none_or(|r| r == row) => {
                (row, self.col.unwrap_or(col + 1))
            }
            _ => (self.row.unwrap_or(0), self.col.unwrap_or(0)),
        }
    }
}

impl Graphics {
    /// The virtual placement placeholder cells of `image` show (the
    /// newest), and its grid in cells for cells of `cw`×`ch`.
    pub fn virtual_target(
        &self,
        image: u32,
        cw: usize,
        ch: usize,
    ) -> Option<(Placement, usize, usize)> {
        let img = self.images.get(&image)?;
        let p = *self
            .placements
            .iter()
            .rev()
            .find(|p| p.image == image && p.virtual_)?;
        let cols = match p.fit_cols as usize {
            0 => img.w.div_ceil(cw.max(1)),
            n => n,
        };
        let rows = match p.fit_rows as usize {
            0 => img.h.div_ceil(ch.max(1)),
            n => n,
        };
        Some((p, cols.max(1), rows.max(1)))
    }
}

/// `a=p` that puts `p` back at the cursor (which the caller placed at
/// the placement's cell), without moving the cursor.
pub fn placement_command(p: &Placement) -> Vec<u8> {
    let mut keys = format!("a=p,i={},C=1,q=2", p.image);
    if p.placement != 0 {
        keys.push_str(&format!(",p={}", p.placement));
    }
    for (k, v) in [
        ('c', p.fit_cols),
        ('r', p.fit_rows),
        ('x', p.src.0),
        ('y', p.src.1),
        ('w', p.src.2),
        ('h', p.src.3),
        ('X', p.offset.0),
        ('Y', p.offset.1),
    ] {
        if v != 0 {
            keys.push_str(&format!(",{k}={v}"));
        }
    }
    if p.z != 0 {
        keys.push_str(&format!(",z={}", p.z));
    }
    if p.virtual_ {
        keys.push_str(",U=1");
    }
    if let Some((img, pl, h, v)) = p.parent {
        keys.push_str(&format!(",P={img},Q={pl},H={h},V={v}"));
    }
    apc(&keys)
}

fn apc(keys: &str) -> Vec<u8> {
    format!("\x1b_G{keys}\x1b\\").into_bytes()
}

/// A transmission split into kitty's 4096-byte chunks.
fn chunked(head: &str, b64: &str) -> Vec<u8> {
    const CHUNK: usize = 4096;
    let mut out = Vec::new();
    if b64.len() <= CHUNK {
        out.extend(format!("\x1b_G{head};{b64}\x1b\\").into_bytes());
        return out;
    }
    let parts: Vec<&str> = b64
        .as_bytes()
        .chunks(CHUNK)
        .map(|c| std::str::from_utf8(c).unwrap_or(""))
        .collect();
    for (i, part) in parts.iter().enumerate() {
        let more = u8::from(i + 1 < parts.len());
        if i == 0 {
            out.extend(format!("\x1b_G{head},m=1;{part}\x1b\\").into_bytes());
        } else {
            out.extend(format!("\x1b_Gm={more};{part}\x1b\\").into_bytes());
        }
    }
    out
}

/// How new pixels combine with old ones.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Blend,
    Replace,
}

impl Mode {
    fn from(v: u32) -> Mode {
        if v == 1 { Mode::Replace } else { Mode::Blend }
    }

    fn put(self, dst: u32, src: u32) -> u32 {
        match self {
            Mode::Replace => src,
            Mode::Blend => over(dst, src),
        }
    }
}

/// Premultiplied `src` over `dst`.
fn over(dst: u32, src: u32) -> u32 {
    let sa = src >> 24;
    if sa == 255 {
        return src;
    }
    if sa == 0 {
        return dst;
    }
    let inv = 255 - sa;
    let ch = |shift: u32| {
        let s = (src >> shift) & 0xff;
        let d = (dst >> shift) & 0xff;
        (s + (d * inv + 127) / 255).min(255) << shift
    };
    ch(24) | ch(16) | ch(8) | ch(0)
}

/// Puts a `fw`×`fh` block at (x, y) of a `w`×`h` canvas, clipped.
#[allow(clippy::too_many_arguments)]
fn compose_rect(
    canvas: &mut [u32],
    w: usize,
    h: usize,
    data: &[u32],
    fw: usize,
    fh: usize,
    x: usize,
    y: usize,
    mode: Mode,
) {
    for row in 0..fh {
        if y + row >= h {
            break;
        }
        for col in 0..fw {
            if x + col >= w {
                break;
            }
            let d = &mut canvas[(y + row) * w + x + col];
            *d = mode.put(*d, data[row * fw + col]);
        }
    }
}

fn reply(cmd: &Command, id: u32, msg: &str) -> Option<String> {
    reply_full(cmd, id, None, msg)
}

/// A reply that names the image the way the program did (`i` and/or
/// `I`): with `I=` the assigned id goes back too.
fn reply_for(cmd: &Command, id: u32, msg: &str) -> Option<String> {
    reply_full(cmd, id, None, msg)
}

fn reply_frame(cmd: &Command, id: u32, frame: usize, msg: &str) -> Option<String> {
    reply_full(cmd, id, Some(frame), msg)
}

fn reply_full(cmd: &Command, id: u32, frame: Option<usize>, msg: &str) -> Option<String> {
    let quiet = cmd.num('q');
    let ok = msg == "OK";
    // Kitty only answers commands that name an image (id or number).
    let named = cmd.num('i') != 0 || cmd.num('I') != 0;
    if !named || (ok && quiet >= 1) || (!ok && quiet >= 2) {
        return None;
    }
    let mut s = String::from("\x1b_G");
    let mut parts = Vec::new();
    if id != 0 {
        parts.push(format!("i={id}"));
    }
    if cmd.num('I') != 0 {
        parts.push(format!("I={}", cmd.num('I')));
    }
    if cmd.num('p') != 0 {
        parts.push(format!("p={}", cmd.num('p')));
    }
    if let Some(f) = frame.filter(|f| *f != 0) {
        parts.push(format!("r={f}"));
    }
    s.push_str(&parts.join(","));
    s.push(';');
    s.push_str(msg);
    s.push_str("\x1b\\");
    Some(s)
}

/// The image bytes a command carries: decoded base64, or read from the
/// file / temp file / shared memory it names (`S` size, `O` offset),
/// then decompressed (`o=z`).
pub fn load(cmd: &Command, payload: &str) -> Result<Vec<u8>, String> {
    let raw = base64_decode(payload).ok_or("EINVAL:bad base64")?;
    let bytes = match cmd.char('t', 'd') {
        'd' => raw,
        t @ ('t' | 'f') => read_file(&raw, t == 't', cmd.num('O'), cmd.num('S'))?,
        's' => read_shm(&raw, cmd.num('O'), cmd.num('S'))?,
        _ => return Err("EINVAL:unsupported transmission medium".into()),
    };
    match cmd.char('o', ' ') {
        ' ' => Ok(bytes),
        'z' => miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&bytes, MAX_PAYLOAD)
            .map_err(|_| "EINVAL:bad zlib data".to_string()),
        _ => Err("EINVAL:unsupported compression".into()),
    }
}

/// Reads an image from a file named by the payload. Temp files (`t=t`)
/// are deleted afterwards, but only ones that look like they're meant for
/// this protocol, as kitty does.
fn read_file(path: &[u8], temp: bool, offset: u32, size: u32) -> Result<Vec<u8>, String> {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::ffi::OsStrExt;
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(path));
    let meta = std::fs::metadata(path).map_err(|e| format!("EBADF:{e}"))?;
    if !meta.is_file() || meta.len() > MAX_PAYLOAD as u64 {
        return Err("EBADF:not a regular file".into());
    }
    let mut f = std::fs::File::open(path).map_err(|e| format!("EBADF:{e}"))?;
    f.seek(SeekFrom::Start(offset as u64))
        .map_err(|e| format!("EBADF:{e}"))?;
    let mut bytes = Vec::new();
    let read = if size > 0 {
        f.take(size as u64).read_to_end(&mut bytes)
    } else {
        f.read_to_end(&mut bytes)
    };
    read.map_err(|e| format!("EBADF:{e}"))?;
    if temp && path.to_string_lossy().contains("tty-graphics-protocol") {
        let _ = std::fs::remove_file(path);
    }
    Ok(bytes)
}

/// Reads (and unlinks, as the protocol says) a POSIX shared memory
/// object named by the payload.
fn read_shm(name: &[u8], offset: u32, size: u32) -> Result<Vec<u8>, String> {
    let name = std::ffi::CString::new(name.to_vec()).map_err(|_| "EINVAL:bad name")?;
    // SAFETY: plain libc calls on a NUL-terminated name; the mapping is
    // copied out and unmapped before returning.
    unsafe {
        let fd = libc::shm_open(name.as_ptr(), libc::O_RDONLY, 0);
        if fd < 0 {
            return Err(format!("EBADF:{}", std::io::Error::last_os_error()));
        }
        let mut st: libc::stat = std::mem::zeroed();
        let len = if libc::fstat(fd, &mut st) == 0 {
            st.st_size as usize
        } else {
            0
        };
        let start = (offset as usize).min(len);
        let want = if size > 0 {
            (size as usize).min(len - start)
        } else {
            len - start
        };
        let result = if len == 0 || want == 0 || len > MAX_PAYLOAD {
            Err("EBADF:empty shared memory".to_string())
        } else {
            let map = libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fd,
                0,
            );
            if map == libc::MAP_FAILED {
                Err(format!("EBADF:{}", std::io::Error::last_os_error()))
            } else {
                let data = std::slice::from_raw_parts((map as *const u8).add(start), want).to_vec();
                libc::munmap(map, len);
                Ok(data)
            }
        };
        libc::close(fd);
        libc::shm_unlink(name.as_ptr());
        result
    }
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

pub(super) fn decode_png(bytes: &[u8]) -> Result<(usize, usize, Vec<u32>), String> {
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
pub(super) fn argb(r: u8, g: u8, b: u8, a: u8) -> u32 {
    let pm = |c: u8| (c as u32 * a as u32 + 127) / 255;
    (a as u32) << 24 | pm(r) << 16 | pm(g) << 8 | pm(b)
}

/// Premultiplied 0xAARRGGBB → straight RGBA bytes.
fn straight_rgba(p: u32) -> [u8; 4] {
    let a = p >> 24;
    if a == 0 {
        return [0, 0, 0, 0];
    }
    let un = |c: u32| ((c * 255 + a / 2) / a).min(255) as u8;
    [
        un((p >> 16) & 0xff),
        un((p >> 8) & 0xff),
        un(p & 0xff),
        a as u8,
    ]
}

/// Turns graphics commands that name a file, temp file or shared memory
/// into commands that carry the data, in a terminal's output stream.
///
/// The core and every window parse the same output: a temp file read
/// (and deleted) by the core would be gone for the window. The core runs
/// its output through this first, so all of them get the bytes.
#[derive(Default)]
pub struct Inliner {
    /// An unfinished `ESC _ G ...` (or a trailing ESC / `ESC _`).
    held: Vec<u8>,
}

impl Inliner {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut input = std::mem::take(&mut self.held);
        input.extend_from_slice(bytes);
        let mut out = Vec::with_capacity(input.len());
        let mut i = 0;
        while i < input.len() {
            let rest = &input[i..];
            let Some(esc) = rest.iter().position(|&b| b == 0x1b) else {
                out.extend_from_slice(rest);
                break;
            };
            out.extend_from_slice(&rest[..esc]);
            let at = &rest[esc..];
            // Not sure yet whether it starts a graphics command.
            if at.len() < 3 && b"\x1b_G".starts_with(at) {
                self.held = at.to_vec();
                return out;
            }
            if !at.starts_with(b"\x1b_G") {
                out.push(0x1b);
                i += esc + 1;
                continue;
            }
            let Some(end) = find_st(at) else {
                if at.len() > MAX_PAYLOAD {
                    // Never ends: let the parser deal with it.
                    out.extend_from_slice(at);
                } else {
                    self.held = at.to_vec();
                }
                return out;
            };
            out.extend(inline(&at[3..end]));
            i += esc + end + 2;
        }
        out
    }
}

/// Index of the `ESC \` that ends an APC starting at 0.
fn find_st(at: &[u8]) -> Option<usize> {
    at.windows(2)
        .skip(1)
        .position(|w| w == b"\x1b\\")
        .map(|p| p + 1)
}

/// One graphics command (between `ESC _ G` and `ESC \`), with file
/// media replaced by the data.
fn inline(body: &[u8]) -> Vec<u8> {
    let original = || {
        let mut v = b"\x1b_G".to_vec();
        v.extend_from_slice(body);
        v.extend_from_slice(b"\x1b\\");
        v
    };
    let text = String::from_utf8_lossy(body);
    let (control, payload) = text.split_once(';').unwrap_or((&text, ""));
    let cmd = Command::parse(control);
    if !matches!(cmd.char('t', 'd'), 'f' | 't' | 's') {
        return original();
    }
    // Read raw (no decompression): `o=z` stays for the receivers.
    let mut raw_cmd = cmd.clone();
    raw_cmd.keys.remove(&'o');
    let Ok(data) = load(&raw_cmd, payload) else {
        return original();
    };
    let head = cmd.control(&['t', 'S', 'O', 'm']);
    chunked(&head, &super::grid::base64_encode(&data))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor() -> Cursor {
        Cursor {
            line: 3,
            col: 2,
            screen_top: 0,
            rows: 24,
            cell_w: 10,
            cell_h: 20,
            alt: false,
        }
    }

    fn b64(bytes: &[u8]) -> String {
        super::super::grid::base64_encode(bytes)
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

    fn run(g: &mut Graphics, cmd: &str) -> Effect {
        g.command(cmd.as_bytes(), &cursor())
    }

    #[test]
    fn transmit_and_display_png() {
        let mut g = Graphics::default();
        let e = run(&mut g, &format!("a=T,f=100,i=7;{}", b64(&png_2x1())));
        assert_eq!(e.reply.as_deref(), Some("\x1b_Gi=7;OK\x1b\\"));
        let img = &g.images[&7];
        assert_eq!((img.w, img.h), (2, 1));
        assert_eq!(img.pixels()[0], 0xffff0000);
        // Blue at half alpha, premultiplied.
        assert_eq!(img.pixels()[1], 0x80000080);
        let p = e.placed.unwrap();
        assert_eq!((p.line, p.col, p.cols, p.rows), (3, 2, 1, 1));
        assert!(e.move_cursor);
    }

    #[test]
    fn chunked_rgb_with_cell_size_and_quiet() {
        let mut g = Graphics::default();
        let data = b64(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        let (a, b) = data.split_at(8);
        let first = format!("a=T,f=24,s=2,v=2,i=1,c=4,q=1,m=1;{a}");
        assert_eq!(run(&mut g, &first), Effect::default());
        let e = run(&mut g, &format!("m=0;{b}"));
        assert_eq!(e.reply, None, "q=1 hides OK");
        let p = e.placed.unwrap();
        // 4 columns of 10px = 40px wide → 40px tall = 2 rows of 20px.
        assert_eq!((p.cols, p.rows), (4, 2));
        assert_eq!(g.images[&1].pixels()[3], 0xff0a0b0c);
    }

    #[test]
    fn errors_and_delete() {
        let mut g = Graphics::default();
        let e = run(&mut g, "a=p,i=9");
        assert!(e.reply.unwrap().starts_with("\x1b_Gi=9;ENOENT"));
        let e = run(&mut g, "a=T,f=24,s=1,v=1,i=2;AAAA");
        assert!(e.placed.is_some());
        run(&mut g, "a=d,d=i,i=2");
        assert!(g.placements.is_empty());
        assert!(g.images.contains_key(&2));
        run(&mut g, "a=T,f=24,s=1,v=1,i=2;AAAA");
        run(&mut g, "a=d,d=A");
        assert!(g.images.is_empty(), "A frees images it unplaced");
    }

    #[test]
    fn scrolling_shifts_and_drops() {
        let mut g = Graphics::default();
        run(&mut g, "a=T,f=24,s=1,v=1,i=2,r=2;AAAA");
        g.drop_lines(2);
        assert_eq!(g.placements[0].line, 1);
        g.drop_lines(3);
        assert!(g.placements.is_empty());
    }

    #[test]
    fn zlib_files_and_offsets() {
        let mut g = Graphics::default();
        let rgb = [9u8, 8, 7, 1, 2, 3];
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(&rgb, 6);
        let e = run(
            &mut g,
            &format!("a=t,f=24,s=2,v=1,o=z,i=3;{}", b64(&packed)),
        );
        assert_eq!(e.reply.as_deref(), Some("\x1b_Gi=3;OK\x1b\\"));
        assert_eq!(g.images[&3].pixels()[1], 0xff010203);
        // A file with an offset and size.
        let dir = std::env::temp_dir().join(format!("ring-gfx-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("img.bin");
        std::fs::write(&file, [0xee, 0xee, 5, 6, 7, 0xee]).unwrap();
        let path = b64(file.to_string_lossy().as_bytes());
        let e = run(&mut g, &format!("a=t,t=f,f=24,s=1,v=1,O=2,S=3,i=4;{path}"));
        assert_eq!(e.reply.as_deref(), Some("\x1b_Gi=4;OK\x1b\\"));
        assert_eq!(g.images[&4].pixels()[0], 0xff050607);
        assert!(file.exists(), "t=f keeps the file");
        // A temp file with the protocol's name goes away.
        let tmp = dir.join("tty-graphics-protocol-x");
        std::fs::write(&tmp, [1, 2, 3]).unwrap();
        let path = b64(tmp.to_string_lossy().as_bytes());
        run(&mut g, &format!("a=t,t=t,f=24,s=1,v=1,i=5;{path}"));
        assert!(g.images.contains_key(&5));
        assert!(!tmp.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shared_memory() {
        let name = format!("/ring-test-{}", std::process::id());
        let cname = std::ffi::CString::new(name.clone()).unwrap();
        // SAFETY: test-only shm object, written and closed here.
        unsafe {
            let fd = libc::shm_open(cname.as_ptr(), libc::O_CREAT | libc::O_RDWR, 0o600);
            assert!(fd >= 0);
            assert_eq!(libc::ftruncate(fd, 3), 0);
            let map = libc::mmap(
                std::ptr::null_mut(),
                3,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            );
            std::ptr::copy_nonoverlapping([4u8, 5, 6].as_ptr(), map as *mut u8, 3);
            libc::munmap(map, 3);
            libc::close(fd);
        }
        let mut g = Graphics::default();
        let e = run(
            &mut g,
            &format!("a=t,t=s,f=24,s=1,v=1,i=6;{}", b64(name.as_bytes())),
        );
        assert_eq!(e.reply.as_deref(), Some("\x1b_Gi=6;OK\x1b\\"));
        assert_eq!(g.images[&6].pixels()[0], 0xff040506);
        // SAFETY: probing that it was unlinked.
        let again = unsafe { libc::shm_open(cname.as_ptr(), libc::O_RDONLY, 0) };
        assert!(again < 0, "unlinked after reading");
    }

    #[test]
    fn image_numbers_answer_with_the_id() {
        let mut g = Graphics::default();
        let e = run(&mut g, "a=t,f=24,s=1,v=1,I=13;AAAA");
        let r = e.reply.unwrap();
        assert!(r.starts_with("\x1b_Gi=") && r.contains(",I=13;OK"), "{r}");
        let e = run(&mut g, "a=p,I=13,p=2");
        assert!(e.placed.is_some());
        run(&mut g, "a=d,d=N,I=13");
        assert!(g.images.is_empty());
    }

    #[test]
    fn placement_keys_and_layers() {
        let mut g = Graphics::default();
        // 40×40 image: native size is 4×2 cells of 10×20.
        let px = b64(&[0u8; 40 * 40 * 3]);
        let e = run(
            &mut g,
            &format!("a=T,f=24,s=40,v=40,i=1,z=-5,C=1,X=5,q=2;{px}"),
        );
        let p = e.placed.unwrap();
        assert!(!e.move_cursor, "C=1");
        assert_eq!(
            (p.cols, p.rows, p.z),
            (5, 2, -5),
            "the offset needs a fifth column"
        );
        // A source rectangle.
        let e = run(&mut g, "a=p,i=1,p=2,x=10,y=0,w=20,h=40,q=2");
        let p = e.placed.unwrap();
        assert_eq!(p.source(40, 40), (10, 0, 20, 40));
        assert_eq!((p.cols, p.rows), (2, 2));
        // Deleting by layer.
        run(&mut g, "a=d,d=z,z=-5");
        assert_eq!(g.placements.len(), 1);
        // Deleting at a cell (1-based x, y): row 4, column 3 = the cursor.
        run(&mut g, "a=d,d=p,x=3,y=4");
        assert!(g.placements.is_empty());
    }

    #[test]
    fn relative_placements_follow_and_die_with_their_parent() {
        let mut g = Graphics::default();
        run(&mut g, "a=T,f=24,s=1,v=1,i=1,p=1,q=2;AAAA");
        let e = run(&mut g, "a=p,i=1,p=2,P=1,Q=1,H=3,V=1,q=2");
        let child = e.placed.unwrap();
        assert!(!e.move_cursor);
        assert_eq!(g.position(&child), Some((4, 5)));
        let e = run(&mut g, "a=p,i=1,p=3,P=1,Q=9");
        assert!(e.reply.unwrap().contains("ENOPARENT"));
        run(&mut g, "a=d,d=i,i=1,p=1");
        assert!(g.placements.is_empty(), "the child went with its parent");
    }

    #[test]
    fn animation_frames_play_and_loop() {
        let mut g = Graphics::default();
        // Red 1×1 root frame.
        run(
            &mut g,
            &format!("a=t,f=24,s=1,v=1,i=1;{}", b64(&[255, 0, 0])),
        );
        // Frame 2 green, 100 ms; frame 3 blue, gapless (skipped).
        let e = run(
            &mut g,
            &format!("a=f,i=1,f=24,s=1,v=1,z=100;{}", b64(&[0, 255, 0])),
        );
        assert_eq!(e.reply.as_deref(), Some("\x1b_Gi=1,r=2;OK\x1b\\"));
        run(
            &mut g,
            &format!("a=f,i=1,f=24,s=1,v=1,z=-1,q=2;{}", b64(&[0, 0, 255])),
        );
        assert_eq!(g.images[&1].frames.len(), 3);
        // Root frame gets a gap, then play with 2 loops (v=3).
        run(&mut g, "a=a,i=1,r=1,z=50");
        run(&mut g, "a=a,i=1,s=3,v=3");
        assert!(g.animating());
        let pix = |g: &Graphics| g.images[&1].pixels()[0];
        g.tick(1000);
        assert_eq!(pix(&g), 0xffff0000);
        let (changed, next) = g.tick(1050);
        assert!(changed);
        assert_eq!(pix(&g), 0xff00ff00);
        assert_eq!(next, Some(1150));
        // After green: blue is gapless, so back to red (loop 1 done).
        g.tick(1150);
        assert_eq!(pix(&g), 0xffff0000);
        g.tick(1200);
        g.tick(1300);
        assert!(!g.animating(), "stops after its loops");
        // Client-driven: show frame 2.
        run(&mut g, "a=a,i=1,c=2");
        assert_eq!(pix(&g), 0xff00ff00);
        // Compose frame 1 onto frame 2.
        run(&mut g, "a=c,i=1,r=1,c=2,q=2");
        assert_eq!(pix(&g), 0xffff0000);
        // Delete frame 2.
        run(&mut g, "a=d,d=f,i=1,r=2");
        assert_eq!(g.images[&1].frames.len(), 2);
    }

    #[test]
    fn placeholders_read_ids_rows_and_columns() {
        let ph = |marks: &str, color: u32| {
            Placeholder::parse(&format!("\u{10EEEE}{marks}"), color).unwrap()
        };
        // Row 0 (U+0305), column 2 (U+030E), id 42.
        let p = ph("\u{305}\u{30E}", 42);
        assert_eq!((p.image, p.row, p.col), (42, Some(0), Some(2)));
        // A third mark is the id's high byte (index 1 = U+030D).
        let p = ph("\u{305}\u{305}\u{30D}", 0x10203);
        assert_eq!(p.image, 0x0101_0203);
        // No marks: continues the cell to its left.
        let p = ph("", 7);
        assert_eq!(p.after(Some((ph("\u{30D}\u{305}", 7), 1, 0))), (1, 1));
        assert_eq!(p.after(None), (0, 0));
        assert_eq!(Placeholder::parse("x", 1), None);
        // The virtual placement's grid.
        let mut g = Graphics::default();
        run(
            &mut g,
            &format!("a=t,f=24,s=30,v=40,i=42,q=2;{}", b64(&[0u8; 30 * 40 * 3])),
        );
        let e = run(&mut g, "a=p,i=42,U=1,c=5,q=2");
        assert!(!e.move_cursor);
        let (_, cols, rows) = g.virtual_target(42, 10, 20).unwrap();
        assert_eq!((cols, rows), (5, 2));
    }

    #[test]
    fn inliner_turns_files_into_data_across_chunks() {
        let dir = std::env::temp_dir().join(format!("ring-inline-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tmp = dir.join("tty-graphics-protocol-y");
        std::fs::write(&tmp, [1, 2, 3]).unwrap();
        let cmd = format!(
            "hi\x1b[1m\x1b_Ga=T,t=t,f=24,s=1,v=1,i=9;{}\x1b\\ok",
            b64(tmp.to_string_lossy().as_bytes())
        );
        let bytes = cmd.as_bytes();
        let mut inl = Inliner::default();
        // Split inside the command and right after its ESC.
        let mut out = inl.feed(&bytes[..10]);
        out.extend(inl.feed(&bytes[10..12]));
        out.extend(inl.feed(&bytes[12..]));
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("hi\x1b[1m\x1b_G"));
        assert!(text.ends_with("\x1b\\ok"));
        assert!(!text.contains("t=t"), "{text}");
        assert!(
            text.contains(&format!(";{}\x1b\\", b64(&[1, 2, 3]))),
            "{text}"
        );
        assert!(!tmp.exists());
        // The rewritten command works where the file is gone.
        let mut g = Graphics::default();
        let start = text.find("\x1b_G").unwrap() + 3;
        let end = text.rfind("\x1b\\").unwrap();
        let e = g.command(&text.as_bytes()[start..end], &cursor());
        assert!(e.placed.is_some());
        // Other escapes and direct data pass untouched.
        let plain = b"\x1b]0;t\x07\x1b_Ga=q,i=1;AAAA\x1b\\";
        assert_eq!(Inliner::default().feed(plain), plain);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_rebuilds_images_and_animation() {
        let mut g = Graphics::default();
        run(
            &mut g,
            &format!("a=t,f=24,s=1,v=1,I=4,q=2;{}", b64(&[255, 0, 0])),
        );
        let id = *g.images.keys().next().unwrap();
        run(
            &mut g,
            &format!("a=f,I=4,f=24,s=1,v=1,q=2;{}", b64(&[0, 255, 0])),
        );
        run(&mut g, "a=a,I=4,s=3,c=2");
        let p = run(&mut g, "a=p,I=4,p=7,c=2,z=3,q=2").placed.unwrap();
        let mut back = Graphics::default();
        let snap = g.snapshot_images();
        let mut bytes = snap.clone();
        bytes.extend(placement_command(&p));
        for cmd in String::from_utf8(bytes).unwrap().split("\x1b\\") {
            if let Some(body) = cmd.strip_prefix("\x1b_G") {
                back.command(body.as_bytes(), &cursor());
            }
        }
        let img = &back.images[&id];
        assert_eq!(img.number, 4);
        assert_eq!(img.frames.len(), 2);
        assert_eq!(img.current, 1);
        assert_eq!(img.play, Play::Running);
        assert_eq!(img.frames[1].pixels[0], 0xff00ff00);
        let q = back.placements[0];
        assert_eq!((q.placement, q.fit_cols, q.z), (7, 2, 3));
    }
}
