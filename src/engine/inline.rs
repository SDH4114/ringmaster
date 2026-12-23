//! SIXEL and iTerm2 images in a `Term` (a part of `grid.rs`): where they go,
//! how the cursor moves, what programs ask before they send one.
//!
//! Both become inline images of `graphics.rs`, sized for the cells of now.

use super::super::pictures;
use super::super::render::scale_image;
use super::super::sixel;
use super::{Request, Term, base64_decode};

/// Modes and unfinished things of this part, kept in `Term`.
pub(super) struct Inline {
    /// Mode 80, DECSDM: sixels start at the screen's top left, nothing
    /// scrolls, the cursor stays.
    pub display: bool,
    /// Mode 8452: the cursor ends right of a sixel, not under its start.
    pub right: bool,
    /// Color registers a sixel may use.
    pub registers: usize,
    /// A file that comes in parts: what `MultipartFile=` said, and its
    /// base64 so far.
    parts: Option<(String, String)>,
}

impl Default for Inline {
    fn default() -> Self {
        Inline {
            display: false,
            right: false,
            registers: sixel::MAX_REGISTERS,
            parts: None,
        }
    }
}

/// Longest base64 of a file in parts (one sequence is limited by the
/// parser).
const MAX_BASE64: usize = 64 * 1024 * 1024;
/// Names in messages.
const MAX_NAME: usize = 80;

/// A width or height an iTerm2 file asks for.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
enum Length {
    #[default]
    Auto,
    Cells(u32),
    Pixels(u32),
    Percent(u32),
}

impl Length {
    fn parse(s: &str) -> Length {
        let s = s.trim();
        let n = |s: &str| s.parse::<u64>().ok().map(|n| n.min(u32::MAX as u64) as u32);
        let read = if let Some(v) = s.strip_suffix("px") {
            n(v).map(Length::Pixels)
        } else if let Some(v) = s.strip_suffix('%') {
            n(v).map(Length::Percent)
        } else {
            n(s).map(Length::Cells)
        };
        // 0 of anything can't be meant.
        read.filter(|l| !matches!(l, Length::Cells(0) | Length::Pixels(0) | Length::Percent(0)))
            .unwrap_or_default()
    }

    /// In pixels, for cells of `cell` pixels and `count` of them.
    fn pixels(self, cell: usize, count: usize) -> Option<f64> {
        match self {
            Length::Auto => None,
            Length::Cells(n) => Some(n as f64 * cell as f64),
            Length::Pixels(n) => Some(n as f64),
            Length::Percent(n) => Some(n as f64 / 100.0 * (cell * count) as f64),
        }
    }
}

/// What stands before the `:` of `File=`.
#[derive(Debug, PartialEq)]
struct Args {
    name: String,
    size: Option<u64>,
    width: Length,
    height: Length,
    keep_shape: bool,
    inline: bool,
    /// WezTerm's `doNotMoveCursor=1`.
    stay: bool,
}

impl Args {
    fn parse(s: &str) -> Args {
        let mut a = Args {
            name: String::new(),
            size: None,
            width: Length::Auto,
            height: Length::Auto,
            keep_shape: true,
            inline: false,
            stay: false,
        };
        for (k, v) in s.split(';').filter_map(|kv| kv.split_once('=')) {
            match k.trim() {
                "name" => {
                    let name = base64_decode(v).unwrap_or_default();
                    let name = String::from_utf8_lossy(&name);
                    let name = name.chars().filter(|c| !c.is_control());
                    a.name = name.take(MAX_NAME).collect();
                }
                "size" => a.size = v.parse().ok(),
                "width" => a.width = Length::parse(v),
                "height" => a.height = Length::parse(v),
                "preserveAspectRatio" => a.keep_shape = v != "0",
                "inline" => a.inline = v == "1",
                "doNotMoveCursor" => a.stay = v == "1",
                _ => {}
            }
        }
        a
    }

    /// The size in pixels a picture of `own` size is shown in: what was
    /// asked, but not wider than `room` columns. `grid` = columns and
    /// rows, `cell` = a cell's pixels.
    fn fit(
        &self,
        own: (usize, usize),
        room: usize,
        grid: (usize, usize),
        cell: (usize, usize),
    ) -> (usize, usize) {
        let (ow, oh) = (own.0.max(1) as f64, own.1.max(1) as f64);
        let w = self.width.pixels(cell.0, grid.0);
        let h = self.height.pixels(cell.1, grid.1);
        let (mut w, mut h) = if self.keep_shape {
            let scale = match (w, h) {
                (Some(w), Some(h)) => (w / ow).min(h / oh),
                (Some(w), None) => w / ow,
                (None, Some(h)) => h / oh,
                (None, None) => 1.0,
            };
            (ow * scale, oh * scale)
        } else {
            (w.unwrap_or(ow), h.unwrap_or(oh))
        };
        let widest = (room * cell.0).clamp(1, sixel::MAX_WIDTH) as f64;
        let highest = sixel::MAX_HEIGHT as f64;
        if self.keep_shape {
            let area = (sixel::MAX_PIXELS as f64 / (w * h)).sqrt();
            let less = (widest / w).min(highest / h).min(area).min(1.0);
            (w, h) = (w * less, h * less);
        } else {
            w = w.min(widest);
            h = h.min(highest).min(sixel::MAX_PIXELS as f64 / w);
        }
        ((w.round() as usize).max(1), (h.round() as usize).max(1))
    }
}

/// Where the cursor goes after an image.
#[derive(Clone, Copy, PartialEq)]
enum After {
    /// Its last row, the column where it began.
    Below,
    /// Its last row, right after it.
    Right,
    /// It doesn't move, and nothing scrolls.
    Stay,
}

impl Term {
    /// The size of a cell in pixels: images are measured with it.
    pub fn set_cell_px(&mut self, cell: (usize, usize)) {
        self.cell_px = cell;
        self.graphics.set_cell(cell);
    }

    /// Cells `from..to` of screen row `y` change: images in them go.
    #[inline]
    pub(super) fn wipe(&mut self, y: usize, from: usize, to: usize) {
        let line = self.scrollback_len() + y;
        if self.graphics.inline_at(line) {
            self.graphics.wipe(line, from, to, self.alt_active);
        }
    }

    fn cell(&self) -> (usize, usize) {
        (self.cell_px.0.max(1), self.cell_px.1.max(1))
    }

    /// Shows pixels that take `area` pixels on the screen from the cursor
    /// on, scrolling for them if `after` moves the cursor.
    fn show(
        &mut self,
        (w, h, mut pixels): pictures::Pixels,
        area: (usize, usize),
        background: bool,
        after: After,
    ) {
        let (cw, ch) = self.cell();
        let (x, y) = (self.cursor.x.min(self.cols - 1), self.cursor.y);
        let cols = area.0.div_ceil(cw).max(1);
        let rows = area.1.div_ceil(ch).max(1);
        let inside = (self.scroll_top..=self.scroll_bottom).contains(&y);
        let floor = if inside {
            self.scroll_bottom
        } else {
            self.rows - 1
        };
        if background {
            for row in y..(y + rows).min(floor + 1) {
                self.erase_cells(row, x, x + cols);
            }
        }
        // First the scrolling: what is there moves, the image is put where
        // it belongs then.
        let mut top = (self.scrollback_len() + y) as isize;
        if after != After::Stay {
            for _ in 1..rows {
                self.linefeed();
            }
            let bottom = self.scrollback_len() + self.cursor.y;
            top = bottom as isize - (rows as isize - 1);
        }
        // What scrolled out of a screen without scrollback is gone.
        let first = if self.alt_active || self.scroll_top > 0 {
            let top = if inside { self.scroll_top } else { 0 };
            (self.scrollback_len() + top) as isize
        } else {
            0
        };
        let gone = ((first - top).max(0) as usize * ch).min(h);
        // And what doesn't scroll ends with the screen.
        let last = (self.scrollback_len() + floor) as isize;
        let end = match after {
            After::Stay => h.min((last + 1 - top).max(0) as usize * ch),
            _ => h,
        };
        if gone < end {
            pixels.truncate(end * w);
            pixels.drain(..gone * w);
            let line = top.max(first) as usize;
            self.graphics
                .add_inline((w, end - gone), pixels, (line, x), self.alt_active);
        }
        match after {
            After::Stay => return,
            After::Below => self.cursor.x = x,
            After::Right if x + cols < self.cols => self.cursor.x = x + cols,
            // No room right of it: the next row.
            After::Right => {
                self.linefeed();
                self.cursor.x = 0;
            }
        }
        self.cursor.pending_wrap = false;
    }

    /// `ESC P … q … ST`. The cursor as in xterm: on the image's last row,
    /// so one newline goes below it.
    pub(super) fn show_sixel(&mut self, params: &[u16], data: &[u8]) {
        if !self.inline_images {
            return;
        }
        let s = sixel::decode(params, data, self.inline.registers);
        if s.area.0 == 0 || s.area.1 == 0 {
            return;
        }
        let picture = (s.w, s.h, s.pixels);
        if self.inline.display {
            let cursor = self.cursor;
            let region = (self.scroll_top, self.scroll_bottom);
            (self.scroll_top, self.scroll_bottom) = (0, self.rows - 1);
            (self.cursor.x, self.cursor.y) = (0, 0);
            self.show(picture, s.area, s.background, After::Stay);
            self.cursor = cursor;
            (self.scroll_top, self.scroll_bottom) = region;
        } else {
            let after = if self.inline.right {
                After::Right
            } else {
                After::Below
            };
            self.show(picture, s.area, s.background, after);
        }
    }

    /// `OSC 1337 ; …`: files (https://iterm2.com/documentation-images.html)
    /// and the size of a cell.
    pub(super) fn iterm(&mut self, body: &str) {
        if body == "ReportCellSize" {
            // Points and pixels per point; ours are pixels.
            let (w, h) = self.cell();
            self.responses.extend_from_slice(
                format!("\x1b]1337;ReportCellSize={h}.0;{w}.0;1.0\x1b\\").as_bytes(),
            );
            return;
        }
        if !self.inline_images {
            return;
        }
        if let Some(file) = body.strip_prefix("File=") {
            let (args, data) = file.split_once(':').unwrap_or((file, ""));
            self.file(args, data);
        } else if let Some(args) = body.strip_prefix("MultipartFile=") {
            self.inline.parts = Some((args.to_string(), String::new()));
        } else if let Some(part) = body.strip_prefix("FilePart=") {
            if let Some((_, data)) = &mut self.inline.parts
                && data.len() + part.len() <= MAX_BASE64
            {
                data.push_str(part);
            } else {
                // Too long, or nobody said what it is.
                self.inline.parts = None;
            }
        } else if body == "FileEnd"
            && let Some((args, data)) = self.inline.parts.take()
        {
            self.file(&args, &data);
        }
    }

    fn file(&mut self, args: &str, data: &str) {
        let args = Args::parse(args);
        let name = match args.name.as_str() {
            "" => "Unnamed file",
            n => n,
        };
        if !args.inline {
            let size = args.size.unwrap_or(data.len() as u64 / 4 * 3);
            self.requests.push(Request::Notify(
                "File Not Saved".into(),
                format!(
                    "{name} ({}): Ringmaster doesn't save files that programs send to the terminal.",
                    bytes(size)
                ),
            ));
            return;
        }
        let picture = match base64_decode(data) {
            Some(file) => pictures::decode(&file),
            None => Err("the file is damaged".into()),
        };
        match picture {
            Ok((w, h, pixels)) => {
                let room = self.cols - self.cursor.x.min(self.cols - 1);
                let grid = (self.cols, self.rows);
                let (tw, th) = args.fit((w, h), room, grid, self.cell());
                let pixels = if (tw, th) == (w, h) {
                    pixels
                } else {
                    scale_image(&pixels, w, h, tw, th)
                };
                let after = if args.stay { After::Stay } else { After::Right };
                self.show_file((tw, th, pixels), after);
            }
            Err(why) => self.requests.push(Request::Notify(
                "Can't Show Image".into(),
                format!("{name}: {why}"),
            )),
        }
    }

    fn show_file(&mut self, picture: pictures::Pixels, after: After) {
        let area = (picture.0, picture.1);
        let cols = area.0.div_ceil(self.cell().0);
        let full = self.cursor.x.min(self.cols - 1) + cols >= self.cols;
        // Up to the last column: the cursor stays there, like after text.
        let after = match after {
            After::Right if full => After::Below,
            a => a,
        };
        self.show(picture, area, true, after);
        if full && after != After::Stay {
            self.cursor.x = self.cols - 1;
        }
    }

    /// `CSI ? Pi ; Pa ; Pv S` (XTSMGRAPHICS): how many colors a sixel may
    /// have, how large it may be.
    pub(super) fn graphics_attributes(&mut self, params: &[u16]) {
        let [item, action, ..] = *params else { return };
        let (w, h) = self.cell();
        let most = (sixel::MAX_WIDTH, sixel::MAX_PIXELS / sixel::MAX_WIDTH);
        let answer = match (item, action) {
            _ if !self.inline_images => Err(3),
            (1, 1) => Ok(self.inline.registers.to_string()),
            (1, 2) => {
                self.inline.registers = sixel::MAX_REGISTERS;
                Ok(self.inline.registers.to_string())
            }
            (1, 3) => match params.get(2).map(|&n| n as usize) {
                Some(n) if (2..=sixel::MAX_REGISTERS).contains(&n) => {
                    self.inline.registers = n;
                    Ok(n.to_string())
                }
                _ => Err(3),
            },
            (1, 4) => Ok(sixel::MAX_REGISTERS.to_string()),
            (2, 1) => {
                let (w, h) = ((self.cols * w).min(most.0), (self.rows * h).min(most.1));
                Ok(format!("{w};{h}"))
            }
            // The size follows the window.
            (2, 2 | 3) => Err(3),
            (2, 4) => Ok(format!("{};{}", most.0, most.1)),
            (1 | 2, _) => Err(2),
            _ => Err(1),
        };
        let reply = match answer {
            Ok(v) => format!("\x1b[?{item};0;{v}S"),
            Err(status) => format!("\x1b[?{item};{status}S"),
        };
        self.responses.extend_from_slice(reply.as_bytes());
    }

    /// Primary device attributes: a VT220 with color, and with sixels (4)
    /// if they are on. Not said to a program that just asked for kitty
    /// graphics: it has those, and some (Yazi) take sixels, with their 256
    /// colors, when a terminal they don't know has both.
    pub(super) fn device_attributes(&mut self) {
        let asked = std::mem::take(&mut self.graphics.asked);
        let sixel = if self.inline_images && !asked {
            "4;"
        } else {
            ""
        };
        self.responses
            .extend_from_slice(format!("\x1b[?62;{sixel}22c").as_bytes());
    }

    /// `CSI 14 t`, `16 t`, `18 t`: the size of the text area and of a cell
    /// in pixels, and of the text area in cells.
    pub(super) fn report_size(&mut self, what: usize) {
        let (w, h) = self.cell();
        let (kind, h, w) = match what {
            14 => (4, self.rows * h, self.cols * w),
            16 => (6, h, w),
            18 => (8, self.rows, self.cols),
            _ => return,
        };
        self.responses
            .extend_from_slice(format!("\x1b[{kind};{h};{w}t").as_bytes());
    }

    /// The end of a snapshot: what this part of the terminal remembers.
    /// Images and their places were sent with the rows.
    pub(super) fn inline_snapshot(&self) -> Vec<u8> {
        let mut out = self.graphics.inline_marks();
        let mut say = |on: bool, s: String| {
            if on {
                out.extend_from_slice(s.as_bytes());
            }
        };
        say(self.inline.display, "\x1b[?80h".into());
        say(self.inline.right, "\x1b[?8452h".into());
        let n = self.inline.registers;
        say(n != sixel::MAX_REGISTERS, format!("\x1b[?1;3;{n}S"));
        if let Some((args, data)) = &self.inline.parts {
            say(true, format!("\x1b]1337;MultipartFile={args}\x07"));
            say(true, format!("\x1b]1337;FilePart={data}\x07"));
        }
        out
    }

    /// The picture in a cell of the view (right-click menu). Not in a
    /// program that draws its own screen from pieces (`ring view`).
    pub fn picture_at(&self, col: usize, view_row: usize) -> Option<u32> {
        if self.pixel_wheel || self.chat.is_some() {
            return None;
        }
        self.graphics
            .at(self.view_to_line(view_row), col, self.alt_active)
    }
}

/// `1.5 KB`.
fn bytes(n: u64) -> String {
    match n {
        0..1000 => format!("{n} bytes"),
        1000..1_000_000 => format!("{:.1} KB", n as f64 / 1e3),
        _ => format!("{:.1} MB", n as f64 / 1e6),
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::grid::base64_encode;
    use super::super::super::parser::Parser;
    use super::super::super::pictures::tests as files;
    use super::*;

    const RED: u32 = 0xffff0000;
    const BLUE: u32 = 0xff0000ff;

    /// Cells of 4×6 pixels: a band of a sixel is a row.
    fn term(cols: usize, rows: usize) -> Term {
        let mut t = Term::new(cols, rows, 100);
        t.set_cell_px((4, 6));
        t
    }

    fn feed(t: &mut Term, s: &str) {
        Parser::new().advance(t, s.as_bytes());
    }

    /// `cols` columns and `rows` rows of cells in red.
    fn six(cols: usize, rows: usize) -> String {
        let band = format!("!{}~", cols * 4);
        let data = vec![band; rows].join("-");
        format!("\x1bPq#1;2;100;0;0{data}\x1b\\")
    }

    fn at(t: &Term) -> (usize, usize) {
        (t.cursor.x, t.cursor.y)
    }

    /// (line, col, cols, rows) of every image.
    fn places(t: &Term) -> Vec<(usize, usize, usize, usize)> {
        let p = t.graphics.placements.iter();
        p.map(|p| (p.line, p.col, p.cols, p.rows)).collect()
    }

    /// Which cells of the screen show red.
    fn picture(t: &Term) -> Vec<String> {
        let sb = t.scrollback_len();
        (0..t.rows)
            .map(|y| {
                (0..t.cols)
                    .map(|x| {
                        let red = t.graphics.placements.iter().any(|p| {
                            let img = &t.graphics.images[&p.image];
                            let (sx, sy, _, _) = p.source(img.w, img.h);
                            p.alt == t.alt_active
                                && (p.line..p.line + p.rows).contains(&(sb + y))
                                && (p.col..p.col + p.cols).contains(&x)
                                && img.pixels()
                                    [(sy + (sb + y - p.line) * 6) * img.w + sx + (x - p.col) * 4]
                                    == RED
                        });
                        if red { '#' } else { '.' }
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_sixel_ends_on_its_last_row_where_it_began() {
        let mut t = term(10, 5);
        feed(&mut t, &format!("ab{}", six(2, 3)));
        assert_eq!(at(&t), (2, 2));
        assert_eq!(places(&t), [(0, 2, 2, 3)]);
        // 8452: right of it, or on the next row when there's no room.
        let mut t = term(10, 5);
        feed(&mut t, &format!("\x1b[?8452hab{}", six(2, 3)));
        assert_eq!(at(&t), (4, 2));
        feed(&mut t, &six(6, 1));
        assert_eq!(at(&t), (0, 3));
        // A size it only announced counts.
        let mut t = term(10, 5);
        feed(&mut t, "\x1bPq\"1;1;4;13~\x1b\\");
        assert_eq!(at(&t), (0, 2));
        // Nothing in it: nothing happens.
        feed(&mut t, "\x1bPq\x1b\\\x1bP0;1q???\x1b\\");
        assert_eq!((at(&t), t.graphics.placements.len()), ((0, 2), 1));
    }

    #[test]
    fn a_sixel_scrolls_into_the_scrollback() {
        let mut t = term(4, 3);
        feed(&mut t, &format!("a\r\nb\r\n{}\r\nc", six(2, 3)));
        assert_eq!(t.lines_text(), ["a", "b", "", "", "", "c"]);
        assert_eq!(places(&t), [(2, 0, 2, 3)]);
        assert_eq!(picture(&t), ["##..", "##..", "...."]);
        // Taller than the screen, and than what is kept.
        let mut t = Term::new(4, 3, 2);
        t.set_cell_px((4, 6));
        feed(&mut t, &six(1, 9));
        assert_eq!(places(&t), [(0, 0, 1, 5)], "the last rows of it");
        assert_eq!(at(&t), (0, 2));
        feed(&mut t, "\r\n\n\n\n");
        assert_eq!(places(&t), [(0, 0, 1, 1)]);
        feed(&mut t, "\n");
        assert!(t.graphics.placements.is_empty() && t.graphics.images.is_empty());
    }

    #[test]
    fn display_mode_starts_at_the_corner_and_never_scrolls() {
        let mut t = term(6, 3);
        feed(&mut t, &format!("a\r\nbc\x1b[?80h{}", six(2, 9)));
        assert_eq!((at(&t), t.scrollback_len()), ((2, 1), 0));
        assert_eq!(places(&t), [(0, 0, 2, 3)]);
        feed(&mut t, &format!("\x1b[?80l{}", six(1, 1)));
        assert_eq!(places(&t).last(), Some(&(1, 2, 1, 1)));
    }

    #[test]
    fn the_alternate_screen_has_its_own_images() {
        let mut t = term(5, 3);
        feed(&mut t, &format!("{}\r\n\r\nx\r\ny", six(1, 1)));
        feed(&mut t, &format!("\x1b[?1049h\x1b[2;1H{}", six(2, 2)));
        assert_eq!(picture(&t), [".....", "##...", "##..."]);
        // Scrolled up a row, then out at the top.
        feed(&mut t, "\n");
        assert_eq!(picture(&t), ["##...", "##...", "....."]);
        feed(&mut t, "\n");
        assert_eq!(picture(&t), ["##...", ".....", "....."]);
        // Down again: the part that left is gone.
        feed(&mut t, "\x1b[1;1H\x1bM");
        assert_eq!(picture(&t), [".....", "##...", "....."]);
        // Taller than the screen: its end.
        feed(&mut t, &format!("\x1b[H{}", six(1, 5)));
        assert_eq!(places(&t).last(), Some(&(0, 0, 1, 3)));
        feed(&mut t, "\x1b[?1049l");
        assert_eq!(places(&t), [(0, 0, 1, 1)], "the primary screen's is there");
        assert_eq!(t.graphics.images.len(), 1);
    }

    #[test]
    fn a_scroll_region_keeps_images_inside() {
        let mut t = term(4, 5);
        feed(&mut t, &format!("top\x1b[2;4r\x1b[2;1H{}", six(1, 5)));
        assert_eq!(picture(&t), ["....", "#...", "#...", "#...", "...."]);
        assert_eq!(t.lines_text()[0], "top");
        feed(&mut t, "\x1b[2;1H\x1bM");
        assert_eq!(picture(&t), ["....", "....", "#...", "#...", "...."]);
    }

    #[test]
    fn text_and_erasing_take_the_cells_of_an_image() {
        let mut t = term(6, 4);
        feed(&mut t, &six(4, 3));
        feed(&mut t, "\x1b[2;2Hhi");
        assert_eq!(picture(&t), ["####..", "#..#..", "####..", "......"]);
        feed(&mut t, "\x1b[3;3H\x1b[K");
        assert_eq!(picture(&t), ["####..", "#..#..", "##....", "......"]);
        // Erased rows at an edge are cut off, the last one takes it all.
        feed(&mut t, "\x1b[1;1H      ");
        assert_eq!(places(&t), [(1, 0, 4, 2)]);
        feed(&mut t, "\x1b[3;1H    \x1b[2;1H    ");
        assert!(t.graphics.placements.is_empty());
        assert!(t.graphics.images.is_empty(), "and its memory");
        // Clearing the screen; the part in the scrollback stays.
        feed(&mut t, &format!("\x1b[4;1H{}\x1b[2J", six(2, 6)));
        assert_eq!(places(&t), [(3, 0, 2, 2)]);
        feed(&mut t, "\x1b[3J");
        assert!(t.graphics.images.is_empty());
        // Kitty images stay under text, as before.
        let rgb = base64_encode(&[1, 2, 3]);
        feed(
            &mut t,
            &format!("\x1b[H\x1b_Ga=T,f=24,s=1,v=1,C=1;{rgb}\x1b\\x"),
        );
        assert_eq!(t.graphics.placements.len(), 1);
    }

    #[test]
    fn background_and_transparent_sixels() {
        let mut t = term(4, 2);
        let dots = "#1;2;100;0;0@@@@";
        feed(&mut t, &format!("abcd\r\x1bP0;1q{dots}\x1b\\"));
        assert_eq!(t.lines_text()[0], "abcd", "text shows through");
        feed(&mut t, &format!("\x1b[44m\x1bPq{dots}\x1b\\"));
        assert_eq!(t.lines_text()[0], " bcd");
        let bg = t.view_row(0).cells[0].bg;
        assert_eq!(bg, super::super::Color::Indexed(4));
    }

    #[test]
    fn a_film_is_one_image() {
        let mut t = term(8, 4);
        for i in 0..50 {
            let frame =
                six(3, 2).replace("100;0;0", if i % 2 == 0 { "0;0;100" } else { "100;0;0" });
            feed(
                &mut t,
                &format!("\x1b[1;1H{}", frame.replace("Pq", "P0;1q")),
            );
        }
        assert_eq!(t.graphics.images.len(), 1);
        // A transparent one adds to what is there.
        feed(
            &mut t,
            "\x1b[1;1H\x1bP0;1q\"1;1;12;12#1;2;0;0;100?@!10?-?\x1b\\",
        );
        let ids: Vec<_> = t.graphics.placements.iter().map(|p| p.image).collect();
        assert_eq!(ids.len(), 2, "smaller: it lies on top");
        feed(
            &mut t,
            "\x1b[1;1H\x1bP0;1q#1;2;0;0;100@!10?@-!12?$@!10?@\x1b\\",
        );
        let img = t.graphics.images.values().find(|i| i.h == 7);
        assert!(img.is_some_and(|i| i.pixels()[0] == BLUE));
    }

    #[test]
    fn what_programs_ask_first() {
        let mut t = term(100, 30);
        let mut ask = |s: &str| {
            feed(&mut t, s);
            String::from_utf8(std::mem::take(&mut t.responses)).unwrap()
        };
        assert_eq!(ask("\x1b[c"), "\x1b[?62;4;22c");
        assert_eq!(
            ask("\x1b[14t\x1b[16t\x1b[18t"),
            "\x1b[4;180;400t\x1b[6;6;4t\x1b[8;30;100t"
        );
        assert_eq!(ask("\x1b[?1;1;0S"), "\x1b[?1;0;1024S");
        assert_eq!(
            ask("\x1b[?1;3;256S\x1b[?1;1;0S"),
            "\x1b[?1;0;256S".repeat(2)
        );
        assert_eq!(ask("\x1b[?1;3;1S"), "\x1b[?1;3S");
        assert_eq!(ask("\x1b[?1;4;0S\x1b[?1;2S"), "\x1b[?1;0;1024S".repeat(2));
        assert_eq!(ask("\x1b[?2;1;0S"), "\x1b[?2;0;400;180S");
        assert_eq!(ask("\x1b[?2;4;0S"), "\x1b[?2;0;8192;4096S");
        assert_eq!(
            ask("\x1b[?2;3;9;9S\x1b[?3;1;0S\x1b[?1;7;0S"),
            "\x1b[?2;3S\x1b[?3;1S\x1b[?1;2S"
        );
        assert_eq!(
            ask("\x1b]1337;ReportCellSize\x07"),
            "\x1b]1337;ReportCellSize=6.0;4.0;1.0\x1b\\"
        );
        // Scrolling by lines is still that.
        assert_eq!(ask("\x1b[2S"), "");
    }

    #[test]
    fn who_asks_for_kitty_graphics_is_not_offered_sixels() {
        let mut t = term(10, 5);
        let kitty = "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\";
        feed(&mut t, &format!("{kitty}\x1b[16t\x1b[c"));
        let got = String::from_utf8(std::mem::take(&mut t.responses)).unwrap();
        assert!(
            got.starts_with("\x1b_Gi=31;OK") && got.ends_with("\x1b[?62;22c"),
            "{got:?}"
        );
        // Only that program.
        feed(&mut t, "\x1b[c");
        assert_eq!(std::mem::take(&mut t.responses), b"\x1b[?62;4;22c");
        feed(&mut t, &format!("{kitty}$ \x1b[c"));
        assert!(t.responses.ends_with(b"\x1b[?62;4;22c"));
    }

    #[test]
    fn turned_off_nothing_shows_and_nobody_is_told() {
        let mut t = term(10, 5);
        t.inline_images = false;
        let png = base64_encode(&files::png());
        feed(
            &mut t,
            &format!("a{}\x1b]1337;File=inline=1:{png}\x07b", six(2, 2)),
        );
        assert_eq!(t.lines_text()[0], "ab");
        assert!(t.graphics.images.is_empty() && t.requests.is_empty());
        feed(&mut t, "\x1b[c\x1b[?2;1;0S");
        assert_eq!(t.responses, b"\x1b[?62;22c\x1b[?2;3S");
        // `reset` keeps the setting and the size of a cell.
        feed(&mut t, "\x1bc");
        assert_eq!((t.inline_images, t.cell_px), (false, (4, 6)));
    }

    #[test]
    fn an_iterm_file_in_one_and_in_many_parts() {
        let png = base64_encode(&files::png());
        let mut t = term(10, 5);
        feed(
            &mut t,
            &format!("a\x1b]1337;File=inline=1;width=3;height=2;preserveAspectRatio=0:{png}\x07"),
        );
        assert_eq!(places(&t), [(0, 1, 3, 2)]);
        assert_eq!(at(&t), (4, 1), "right after it");
        let img = t.graphics.images.values().next().unwrap();
        assert_eq!((img.w, img.h, img.pixels()[0]), (12, 12, RED));
        assert_eq!(img.pixels()[11], 0x80000080);

        let mut whole = term(10, 5);
        feed(&mut whole, &format!("\x1b]1337;File=inline=1:{png}\x1b\\"));
        let mut parts = term(10, 5);
        feed(&mut parts, "\x1b]1337;MultipartFile=inline=1\x07");
        for p in png.as_bytes().chunks(7) {
            let p = std::str::from_utf8(p).unwrap();
            feed(&mut parts, &format!("\x1b]1337;FilePart={p}\x07"));
        }
        assert!(parts.graphics.images.is_empty());
        feed(&mut parts, "\x1b]1337;FileEnd\x07");
        assert_eq!(places(&parts), places(&whole));
        assert_eq!(places(&parts), [(0, 0, 1, 1)]);
        // Parts of nothing.
        feed(
            &mut parts,
            "\x1b]1337;FilePart=AAAA\x07\x1b]1337;FileEnd\x07",
        );
        assert_eq!(parts.graphics.images.len(), 1);
    }

    #[test]
    fn iterm_sizes() {
        let fit = |args: &str, own| Args::parse(args).fit(own, 80, (80, 24), (10, 20));
        assert_eq!(fit("", (100, 50)), (100, 50));
        assert_eq!(fit("width=auto;height=auto", (100, 50)), (100, 50));
        assert_eq!(fit("width=20", (100, 50)), (200, 100));
        assert_eq!(fit("height=5", (100, 50)), (200, 100));
        assert_eq!(fit("width=50px", (100, 50)), (50, 25));
        assert_eq!(fit("width=50%", (100, 50)), (400, 200));
        assert_eq!(fit("height=50%", (100, 50)), (480, 240));
        // Both: as large as fits; or stretched.
        assert_eq!(fit("width=20;height=20", (100, 50)), (200, 100));
        assert_eq!(
            fit("width=20;height=20;preserveAspectRatio=0", (100, 50)),
            (200, 400)
        );
        assert_eq!(
            fit("height=20;preserveAspectRatio=0", (100, 50)),
            (100, 400)
        );
        // Wider than the window: made smaller. Nonsense is `auto`.
        assert_eq!(fit("", (1600, 100)), (800, 50));
        assert_eq!(fit("width=0;height=-3px", (100, 50)), (100, 50));
        for args in [
            "width=99999999999999px;height=99999999999999;preserveAspectRatio=0",
            "height=4000000000",
            "width=4000000000%",
        ] {
            for own in [(1, 1), (4096, 1), (1, 4096)] {
                let (w, h) = fit(args, own);
                assert!(w <= 800 && h <= sixel::MAX_HEIGHT && w * h <= sixel::MAX_PIXELS);
            }
        }
    }

    #[test]
    fn files_are_never_saved_and_errors_are_said() {
        let mut t = term(10, 5);
        let said = |t: &mut Term| match t.requests.pop() {
            Some(Request::Notify(title, body)) => format!("{title}: {body}"),
            r => panic!("{r:?}"),
        };
        let name = base64_encode(b"../../x\x1b.zip");
        feed(
            &mut t,
            &format!("\x1b]1337;File=name={name};size=1500:AAAA\x07"),
        );
        let msg = said(&mut t);
        assert!(
            msg.starts_with("File Not Saved: ../../x.zip (1.5 KB)"),
            "{msg}"
        );
        feed(&mut t, "\x1b]1337;File=inline=1:AAAA\x07");
        assert_eq!(
            said(&mut t),
            "Can't Show Image: Unnamed file: not a PNG, JPEG, GIF or WebP picture"
        );
        assert_eq!((at(&t), t.graphics.images.len()), ((0, 0), 0));
        // WezTerm's way for programs that place images themselves.
        let png = base64_encode(&files::png());
        feed(
            &mut t,
            &format!("\x1b[5;3H\x1b]1337;File=inline=1;height=3;doNotMoveCursor=1:{png}\x07"),
        );
        assert_eq!((at(&t), t.scrollback_len()), ((2, 4), 0));
        assert_eq!(places(&t)[0].3, 1, "cut at the bottom");
    }

    #[test]
    fn a_snapshot_brings_everything_back() {
        let mut t = term(8, 4);
        // In the scrollback with a hole, beside text, and on a row that
        // continues a wrapped line.
        feed(&mut t, &format!("{}\x1b[2;1Hx\x1b[3;1H\r\n\n\n", six(3, 3)));
        feed(&mut t, &format!("ab{}\x1b[6Gcd\r\n", six(2, 1)));
        feed(
            &mut t,
            &format!("0123456789{}\x1b[?8452h\x1b[?1;3;16S", six(2, 1)),
        );
        t.responses.clear();
        let mut back = term(8, 4);
        feed(&mut back, &String::from_utf8(t.snapshot()).unwrap());
        assert_eq!(back.lines_text(), t.lines_text());
        assert_eq!(places(&back), places(&t));
        assert_eq!(places(&t).len(), 3);
        for (a, b) in t.graphics.placements.iter().zip(&back.graphics.placements) {
            let (x, y) = (
                &t.graphics.images[&a.image],
                &back.graphics.images[&b.image],
            );
            assert_eq!(x.pixels(), y.pixels());
            assert!(b.inline);
        }
        assert!(back.inline.right);
        assert_eq!((back.inline.registers, at(&back)), (16, at(&t)));
        // They still belong to their cells.
        feed(&mut back, "\x1b[H\x1b[J\x1b[3J");
        assert!(back.graphics.images.is_empty());
    }

    #[test]
    fn a_snapshot_of_the_alternate_screen_and_of_half_a_file() {
        let mut t = term(8, 4);
        feed(
            &mut t,
            &format!("a\r\nb\r\nc\r\nd\r\ne\r\n\x1b[?1049h\x1b[2;3H{}", six(2, 2)),
        );
        feed(
            &mut t,
            "\x1b[?80h\x1b]1337;MultipartFile=inline=1\x07\x1b]1337;FilePart=iVBO\x07",
        );
        let mut back = term(8, 4);
        feed(&mut back, &String::from_utf8(t.snapshot()).unwrap());
        assert_eq!(picture(&back), picture(&t));
        assert_eq!(picture(&t)[1], "..##....");
        assert!(back.inline.display);
        assert_eq!(back.inline.parts, t.inline.parts);
    }

    #[test]
    fn images_move_with_reflow_and_leave_with_reset() {
        let mut t = term(8, 4);
        feed(&mut t, &format!("0123456789\r\n{}\r\nend", six(2, 1)));
        assert_eq!(places(&t), [(2, 0, 2, 1)]);
        t.resize(20, 4);
        assert_eq!(places(&t), [(1, 0, 2, 1)]);
        t.resize(5, 4);
        assert_eq!(places(&t), [(2, 0, 2, 1)]);
        // Other cells, other number of them.
        t.set_cell_px((2, 3));
        assert_eq!(places(&t), [(2, 0, 4, 2)]);
        assert_eq!(t.picture_at(3, 2), Some(t.graphics.placements[0].image));
        assert_eq!(t.picture_at(4, 2), None);
        // Half a sixel, then a reset.
        feed(&mut t, "\x1bPq~~~\x1bcok");
        assert!(t.graphics.images.is_empty());
        assert_eq!(t.lines_text()[0], "ok");
    }

    #[test]
    fn random_images_never_panic() {
        let mut seed = 0x1337_u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 16) as usize % n
        };
        let png = base64_encode(&files::png());
        let mut t = Term::new(12, 6, 5);
        t.set_cell_px((4, 6));
        let mut p = Parser::new();
        for _ in 0..6000 {
            let (a, b) = (1 + next(14), 1 + next(9));
            let mut s = match next(16) {
                0..=2 => six(a, b),
                3 => format!(
                    "\x1bP{};{}q\"{a};{b};{};{}~!{a}@-A\x1b\\",
                    next(9),
                    next(3),
                    next(99),
                    next(99)
                ),
                4 => format!("\x1b]1337;File=inline=1;width={a};height={b}px:{png}\x07"),
                5 => format!(
                    "\x1b]1337;File=inline=1;doNotMoveCursor=1;width={}%:{png}\x07",
                    next(300)
                ),
                6 => format!("\x1b[{b};{a}H"),
                7 => format!("\x1b[{};{}r", next(6), next(8)),
                8 => ["\x1b[J", "\x1b[1J", "\x1b[2J", "\x1b[3J", "\x1b[K"][next(5)].into(),
                9 => format!("\x1b[{}{}", next(9), ["S", "T", "L", "M", "X"][next(5)]),
                10 => [
                    "\x1b[?1049h",
                    "\x1b[?1049l",
                    "\x1b[?80h",
                    "\x1b[?80l",
                    "\x1bM",
                ][next(5)]
                .into(),
                11 => "\r\n".repeat(a),
                12 => "text ".repeat(a),
                13 if next(9) == 0 => "\x1bc".into(),
                _ => "\n".into(),
            }
            .into_bytes();
            if next(6) == 0 {
                let i = next(s.len());
                s[i] = next(256) as u8;
            }
            p.advance(&mut t, &s);
            if next(20) == 0 {
                t.resize(1 + next(20), 1 + next(9));
            }
            if next(40) == 0 {
                t.set_cell_px((1 + next(6), 1 + next(9)));
            }
            for p in &t.graphics.placements {
                let img = &t.graphics.images[&p.image];
                let (x, y, w, h) = p.source(img.w, img.h);
                assert!(w > 0 && h > 0 && x + w <= img.w && y + h <= img.h && p.rows > 0);
            }
            assert_eq!(t.graphics.images.len(), t.graphics.placements.len());
        }
        Parser::new().advance(&mut Term::new(12, 6, 5), &t.snapshot());
    }
}
