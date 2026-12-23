//! What Ringmaster's own programs in a pane share (`ring review`,
//! `ring pr`...): the terminal in raw mode with the theme's colors, rows
//! of styled text, typing in a field, a list over the screen.

pub mod agents;
pub mod tool;
pub mod window;

use crate::chat::field::{Cut, Field, Move};
use crate::chat::md;
use crate::editor::edit::char_w;
use crate::editor::keys::{Decoder, Event, K, Key, m};
use crate::editor::{RESIZED, raw_mode, term_size, wait_input};
use std::io::{Read, Write};
use std::ops::Range;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub type Rgb = (u8, u8, u8);

// 1003: the mouse is reported also without a button, to light what is under it.
const ENTER: &str =
    "\x1b[?1049h\x1b[>29u\x1b[?2004h\x1b[?1003h\x1b[?1006h\x1b[?1004h\x1b[6 q\x1b[2J";
const LEAVE: &str = "\x1b[?1003l\x1b[?1004l";

/// The ⌘ keys of a screen with text fields. A screen names the ones it
/// takes; the others stay Ringmaster's, so its palette, splits and other
/// screens open from here too.
pub const TEXT_KEYS: &str = "super+a super+c super+z super+shift+z super+enter \
    super+backspace super+arrow_left super+shift+arrow_left super+arrow_right \
    super+shift+arrow_right super+arrow_up super+shift+arrow_up super+arrow_down \
    super+shift+arrow_down";
/// Those of a screen that is only a list.
pub const LIST_KEYS: &str = "super+c super+arrow_up super+arrow_down";

/// `rgb:1f1f/1e1e/1b1b` -> bytes.
fn rgb(s: &str) -> Option<(u8, u8, u8)> {
    let mut it = s
        .strip_prefix("rgb:")?
        .split('/')
        .map(|p| u8::from_str_radix(p.get(..2)?, 16).ok());
    Some((it.next()??, it.next()??, it.next()??))
}

/// Asks for the theme's colors; the answers come as `Event::Osc`.
const ASK_COLORS: &[u8] = b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\";

/// `11;rgb:...` -> the background.
fn learn_color(answer: &str, colors: &mut Colors) {
    let Some((what, c)) = answer
        .split_once(';')
        .and_then(|(what, c)| Some((what, rgb(c)?)))
    else {
        return;
    };
    match what {
        "10" => colors.fg = c,
        "11" => colors.bg = c,
        _ => {}
    }
}

/// The terminal a program draws in. Dropping it puts the terminal back.
pub struct Screen {
    /// None after the drop only.
    restore: Option<crate::editor::Restore>,
    decoder: Decoder,
    before: Vec<String>,
    caret: Option<(usize, usize)>,
    size: (usize, usize),
    /// The theme's, once it answered.
    pub colors: Colors,
}

impl Screen {
    pub fn open(title: &str, keys: &str) -> Result<Screen, String> {
        let restore = raw_mode()?;
        let saved = restore.termios;
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let mut out = std::io::stdout();
            let _ = out.write_all(LEAVE.as_bytes());
            let _ = out.write_all(crate::editor::LEAVE.as_bytes());
            let _ = out.flush();
            // SAFETY: restoring the attributes read at start.
            unsafe {
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &saved);
            }
            default_hook(info);
        }));
        let mut s = Screen {
            restore: Some(restore),
            decoder: Decoder::default(),
            before: Vec::new(),
            caret: None,
            size: (0, 0),
            colors: Colors::default(),
        };
        let title = title.replace(char::is_control, "");
        s.write(&format!(
            "{ENTER}\x1b]7502;{keys}\x1b\\\x1b]2;{title}\x1b\\"
        ));
        s.ask_colors();
        Ok(s)
    }

    /// Bytes for the terminal itself (a title, a notification).
    pub fn write(&mut self, bytes: &str) -> bool {
        let mut out = std::io::stdout();
        out.write_all(bytes.as_bytes())
            .and_then(|()| out.flush())
            .is_ok()
    }

    fn ask_colors(&mut self) {
        self.write(std::str::from_utf8(ASK_COLORS).unwrap_or_default());
    }

    /// Columns and rows.
    pub fn size(&mut self) -> (usize, usize) {
        RESIZED.store(false, Ordering::Relaxed);
        let now = term_size();
        if now != self.size {
            self.size = now;
            self.before.clear();
            self.write("\x1b[2J");
        }
        now
    }

    /// Shows a frame; only rows that changed are sent. False: the terminal
    /// is gone.
    pub fn show(&mut self, rows: Vec<String>, caret: Option<(usize, usize)>) -> bool {
        // The mouse moving over nothing new sends nothing.
        if rows == self.before && caret == self.caret {
            return true;
        }
        self.caret = caret;
        let mut frame = String::from("\x1b[?2026h\x1b[?25l");
        for (i, r) in rows.iter().enumerate() {
            if self.before.get(i) != Some(r) {
                frame.push_str(&format!("\x1b[{};1H{r}", i + 1));
            }
        }
        if let Some((x, y)) = caret {
            frame.push_str(&format!("\x1b[{};{}H\x1b[?25h", y + 1, x + 1));
        }
        frame.push_str("\x1b[?2026l");
        self.before = rows;
        self.write(&frame)
    }

    /// What was typed within `timeout`; Err = the program ends with this
    /// code. The theme's colors are kept here, not returned.
    pub fn events(&mut self, timeout: Duration) -> Result<Vec<Event>, i32> {
        let timeout = match self.decoder.pending() {
            // Maybe a lone Esc.
            true => timeout.min(Duration::from_millis(25)),
            false => timeout,
        };
        let events = if wait_input(Some(timeout)) {
            let mut buf = [0u8; 16 * 1024];
            match std::io::stdin().read(&mut buf) {
                Ok(0) => return Err(0),
                Ok(n) => self.decoder.feed(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => Vec::new(),
                Err(_) => return Err(1),
            }
        } else {
            self.decoder.flush()
        };
        let mut out = Vec::new();
        for e in events {
            match e {
                Event::Osc(answer) if tool::place(&answer).is_none() => {
                    learn_color(&answer, &mut self.colors)
                }
                Event::Focus(on) => {
                    if on {
                        // The theme may be another one now.
                        self.ask_colors();
                    }
                    out.push(Event::Focus(on));
                }
                e => out.push(e),
            }
        }
        Ok(out)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        self.write(LEAVE);
        // The editor's own restore does the rest.
        drop(self.restore.take());
    }
}

/// Into the clipboard.
pub fn copy(text: &str) {
    use crate::editor::edit::Clipboard;
    crate::editor::Pb.set(text);
}

#[derive(Clone, Copy)]
pub struct Colors {
    pub bg: Rgb,
    pub fg: Rgb,
}

impl Default for Colors {
    fn default() -> Self {
        Colors {
            bg: (20, 19, 17),
            fg: (230, 225, 210),
        }
    }
}

impl Colors {
    /// Behind a button.
    pub fn chip(&self) -> Rgb {
        mix(self.bg, self.fg, 0.16)
    }
}

pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let f = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    (f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
}

pub const GREEN: Rgb = (63, 185, 80);
pub const RED: Rgb = (248, 81, 73);
pub const ACCENT: &str = "33";
pub const DIM: &str = "90";
pub const TAB: usize = 4;
/// One row being drawn.
pub struct Ink {
    out: String,
    /// The next free column.
    pub col: usize,
    w: usize,
}

impl Ink {
    pub fn new(w: usize) -> Ink {
        Ink {
            out: String::new(),
            col: 0,
            w,
        }
    }

    pub fn put(&mut self, text: &str, code: &str, bg: Option<Rgb>) {
        if self.col >= self.w || text.is_empty() {
            return;
        }
        self.out.push_str("\x1b[0");
        if !code.is_empty() {
            self.out.push(';');
            self.out.push_str(code);
        }
        if let Some((r, g, b)) = bg {
            self.out.push_str(&format!(";48;2;{r};{g};{b}"));
        }
        self.out.push('m');
        for c in text.chars() {
            // Text from files must not steer the terminal.
            let c = if c.is_control() { '\u{b7}' } else { c };
            let cw = char_w(c, self.col, TAB);
            if self.col + cw > self.w {
                break;
            }
            self.out.push(c);
            self.col += cw;
        }
    }

    pub fn to(&mut self, col: usize, bg: Option<Rgb>) {
        let n = col.min(self.w).saturating_sub(self.col);
        self.put(&" ".repeat(n), "", bg);
    }

    pub fn done(mut self, bg: Option<Rgb>) -> String {
        self.to(self.w, bg);
        self.out.push_str("\x1b[0m");
        self.out
    }
}

pub fn cells(text: &str) -> usize {
    if text.is_ascii() && !text.contains('\t') {
        return text.len();
    }
    text.chars().fold(0, |x, c| x + char_w(c, x, TAB))
}

/// Cuts from the end, with a mark.
pub fn head(text: &str, w: usize) -> String {
    if cells(text) <= w {
        return text.to_string();
    }
    let mut out = String::new();
    let mut n = 1;
    for c in text.chars() {
        n += char_w(c, n - 1, TAB);
        if n > w {
            break;
        }
        out.push(c);
    }
    out + "…"
}

/// Cuts from the front to keep a path's end.
pub fn tail(text: &str, w: usize) -> String {
    if cells(text) <= w {
        return text.to_string();
    }
    let mut out: Vec<char> = Vec::new();
    let mut n = 1;
    for c in text.chars().rev() {
        n += char_w(c, 0, TAB);
        if n > w {
            break;
        }
        out.push(c);
    }
    format!("…{}", out.iter().rev().collect::<String>())
}

/// Prose in rows of `cols` cells, broken at spaces: byte ranges.
pub fn prose(text: &str, cols: usize) -> Vec<Range<usize>> {
    let cols = cols.max(4);
    let mut out = Vec::new();
    let mut base = 0;
    for line in text.split('\n') {
        let mut from = 0;
        let (mut x, mut space) = (0, None);
        for (i, c) in line.char_indices() {
            let cw = char_w(c, 0, TAB);
            if x + cw > cols && c != ' ' {
                let cut = space.filter(|s| *s > from).unwrap_or(i);
                out.push(base + from..base + cut);
                from = cut;
                x = cells(&line[from..i]);
                space = None;
            }
            x += cw;
            if c == ' ' {
                space = Some(i + 1);
            }
        }
        out.push(base + from..base + line.len());
        base += line.len() + 1;
    }
    out
}

/// The letter on a US keyboard for a letter of a Russian one: single keys
/// work without switching the layout.
pub fn latin(c: char) -> char {
    const RU: &str = "йцукенгшщзхъфывапролджэячсмитьбю.ё";
    const EN: &str = "qwertyuiop[]asdfghjkl;'zxcvbnm,./`";
    if c.is_ascii() {
        return c;
    }
    let low = c.to_lowercase().next().unwrap_or(c);
    let Some(e) = RU
        .chars()
        .position(|r| r == low)
        .and_then(|i| EN.chars().nth(i))
    else {
        return c;
    };
    if low == c {
        return e;
    }
    match e {
        '[' => '{',
        ']' => '}',
        e => e.to_ascii_uppercase(),
    }
}

/// A row of a text field, what is selected in it marked.
pub fn put_row(ink: &mut Ink, f: &Field, r: &Range<usize>, bg: Option<Rgb>) {
    let text = f.text();
    let (a, b) = f.selection().unwrap_or((0, 0));
    let (a, b) = (a.clamp(r.start, r.end), b.clamp(r.start, r.end));
    ink.put(&text[r.start..a], "", bg);
    ink.put(&text[a..b], "7", None);
    ink.put(&text[b..r.end], "", bg);
}

/// Row and cell of a byte position.
pub fn caret_at(text: &str, rows: &[Range<usize>], at: usize) -> (usize, usize) {
    let r = rows.iter().rposition(|r| r.start <= at).unwrap_or(0);
    let row = rows.get(r).cloned().unwrap_or(0..0);
    (r, cells(&text[row.start..at.clamp(row.start, row.end)]))
}

/// The byte under a cell of a row.
pub fn byte_at(text: &str, row: &Range<usize>, x: usize) -> usize {
    let mut n = 0;
    let mut at = row.start;
    for c in text[row.clone()].chars() {
        if n >= x {
            break;
        }
        n += char_w(c, 0, TAB);
        at += c.len_utf8();
    }
    at
}

/// The caret a row up or down in text of `cols` cells; false at the edge.
pub fn vertical(f: &mut Field, cols: usize, down: bool, select: bool) -> bool {
    let text = f.text();
    let rows = prose(text, cols);
    let (r, x) = caret_at(text, &rows, f.caret());
    let to = if down { r + 1 } else { r.wrapping_sub(1) };
    let Some(row) = rows.get(to) else {
        return false;
    };
    let at = byte_at(text, row, x);
    f.place(at, select);
    true
}

/// A row of pieces: text and its SGR code.
pub type Styled = Vec<(String, String)>;

fn wrap(parts: &[(String, String)], cols: usize) -> Vec<Styled> {
    let text: String = parts.iter().map(|p| p.0.as_str()).collect();
    prose(&text, cols)
        .into_iter()
        .map(|r| {
            let mut from = 0;
            let mut out = Vec::new();
            for (t, code) in parts {
                let (a, b) = (from.max(r.start), (from + t.len()).min(r.end));
                if a < b {
                    out.push((text[a..b].to_string(), code.clone()));
                }
                from += t.len();
            }
            out
        })
        .collect()
}

fn styled(spans: &[md::Span], base: &str) -> Styled {
    spans
        .iter()
        .map(|s| {
            let mut code = vec![base];
            code.extend(
                [
                    (s.bold, "1"),
                    (s.italic, "3"),
                    (s.strike, "9"),
                    (s.code, "36"),
                    (s.link.is_some(), "4"),
                ]
                .iter()
                .filter(|c| c.0)
                .map(|c| c.1),
            );
            code.retain(|c| !c.is_empty());
            (s.text.clone(), code.join(";"))
        })
        .collect()
}

/// Markdown in rows of `cols` cells.
pub fn markdown(text: &str, cols: usize) -> Vec<Styled> {
    let mut out: Vec<Styled> = Vec::new();
    for (i, b) in md::parse(text).iter().enumerate() {
        if i > 0 && b.loose {
            out.push(Vec::new());
        }
        let quote = "│ ".repeat(b.quote);
        let marker = match (b.task, &b.marker) {
            (Some(true), _) => "☑ ",
            (Some(false), _) => "☐ ",
            (_, Some(m)) => &format!("{m} "),
            _ => "",
        };
        // Text under a list item stands under its first word.
        let step = " ".repeat(2 * b.indent.saturating_sub(1));
        let under = match (b.indent, marker.is_empty()) {
            (0, _) => String::new(),
            (_, true) => "  ".to_string(),
            _ => " ".repeat(cells(marker)),
        };
        let used = cells(&quote) + cells(&step) + cells(&under);
        let room = cols.saturating_sub(used).max(8);
        let rows: Vec<Styled> = match &b.kind {
            md::Kind::Para(s) => wrap(&styled(s, if b.quote > 0 { DIM } else { "" }), room),
            md::Kind::Heading(_, s) => wrap(&styled(s, "1"), room),
            md::Kind::Code { text, .. } => text
                .lines()
                .flat_map(|l| {
                    let l = l.replace('\t', "    ");
                    wrap(&[(l, "36".into())], room.saturating_sub(2))
                })
                .map(|mut r| {
                    r.insert(0, ("  ".into(), String::new()));
                    r
                })
                .collect(),
            md::Kind::Table { head, rows, .. } => table(head, rows, room),
            md::Kind::Rule => vec![vec![("─".repeat(room.min(40)), DIM.into())]],
        };
        for (n, r) in rows.into_iter().enumerate() {
            let mut row: Styled = vec![(quote.clone(), DIM.into()), (step.clone(), String::new())];
            row.push(match n {
                0 if !marker.is_empty() => (marker.to_string(), ACCENT.into()),
                _ => (under.clone(), String::new()),
            });
            row.extend(r);
            row.retain(|p| !p.0.is_empty());
            out.push(row);
        }
    }
    out
}

fn table(head: &[Vec<md::Span>], rows: &[Vec<Vec<md::Span>>], cols: usize) -> Vec<Styled> {
    let text = |c: &[md::Span]| c.iter().map(|s| s.text.as_str()).collect::<String>();
    let all: Vec<Vec<String>> = std::iter::once(head)
        .chain(rows.iter().map(Vec::as_slice))
        .map(|r| r.iter().map(|c| text(c)).collect())
        .collect();
    let n = all.iter().map(Vec::len).max().unwrap_or(0);
    let width = |i: usize| all.iter().filter_map(|r| r.get(i)).map(|c| cells(c)).max();
    let mut widths: Vec<usize> = (0..n).map(|i| width(i).unwrap_or(0)).collect();
    // The widest column gives way first.
    while widths.iter().sum::<usize>() + 3 * n > cols + 3 {
        match widths.iter_mut().max() {
            Some(w) if *w > 6 => *w -= 1,
            _ => break,
        }
    }
    all.iter()
        .enumerate()
        .map(|(r, line)| {
            let mut out = Vec::new();
            for (i, w) in widths.iter().enumerate() {
                let c = self::head(line.get(i).map_or("", String::as_str), *w);
                let pad = " ".repeat(w.saturating_sub(cells(&c)));
                out.push((c + &pad, if r == 0 { "1".into() } else { String::new() }));
                if i + 1 < n {
                    out.push((" │ ".into(), DIM.into()));
                }
            }
            out
        })
        .collect()
}

/// Typing in a text field. False = not a key for text.
pub fn edit_key(f: &mut Field, k: &Key) -> bool {
    let shift = k.mods & m::SHIFT != 0;
    let word = k.mods & m::ALT != 0;
    let line = k.mods & m::SUPER != 0;
    match &k.key {
        K::Left if line => f.go(Move::LineStart, shift),
        K::Right if line => f.go(Move::LineEnd, shift),
        K::Left if word => f.go(Move::WordLeft, shift),
        K::Right if word => f.go(Move::WordRight, shift),
        K::Left => f.go(Move::Left, shift),
        K::Right => f.go(Move::Right, shift),
        K::Home => f.go(Move::LineStart, shift),
        K::End => f.go(Move::LineEnd, shift),
        K::Backspace if line => f.cut(Cut::ToLineStart),
        K::Backspace if word => f.cut(Cut::WordBack),
        K::Backspace => f.cut(Cut::Back),
        K::Delete if word => f.cut(Cut::WordForward),
        K::Delete => f.cut(Cut::Forward),
        K::Char('a') if line => f.select_all(),
        K::Char('z') if line && shift => f.redo(),
        K::Char('z') if line => f.undo(),
        K::Char('a') if k.mods == m::CTRL => f.go(Move::LineStart, false),
        K::Char('e') if k.mods == m::CTRL => f.go(Move::LineEnd, false),
        K::Char('w') if k.mods == m::CTRL => f.cut(Cut::WordBack),
        K::Char('u') if k.mods == m::CTRL => f.cut(Cut::ToLineStart),
        K::Char('k') if k.mods == m::CTRL => f.cut(Cut::ToLineEnd),
        _ => match &k.text {
            Some(t) if k.mods & (m::CTRL | m::SUPER) == 0 => f.insert(t),
            _ => return false,
        },
    }
    true
}

/// Whether a key answers a question with yes.
pub fn is_yes(k: &Key) -> bool {
    match &k.key {
        K::Enter => true,
        K::Char(c) => latin(*c) == 'y' || *c == 'д',
        _ => false,
    }
}

/// A question in the last row of `w` cells: how to answer it is never cut.
/// Returns where yes and no can be clicked.
pub fn put_question(
    ink: &mut Ink,
    w: usize,
    text: &str,
    code: &str,
    bg: Option<Rgb>,
    colors: &Colors,
) -> (Range<usize>, Range<usize>) {
    let long = "   y or ↩ yes   any other key no";
    let (gap, yes, between, no) = match cells(text) + cells(long) < w {
        true => ("  ", " y or ↩ yes ", " ", " any other key no"),
        false => (" ", " y yes ", "", " n no"),
    };
    let taken = cells(gap) + cells(yes) + cells(between) + cells(no);
    let room = w.saturating_sub(taken + 1);
    ink.put(&format!(" {}", head(text, room)), code, bg);
    ink.put(gap, "", bg);
    let chip = Some(colors.chip());
    let from = ink.col;
    ink.put(yes, "1", chip);
    let yes = from..ink.col;
    ink.put(between, "", bg);
    let from = ink.col;
    ink.put(no, "", chip);
    (yes, from..ink.col)
}

/// What a program says in its last row; … where it is cut.
pub fn put_message(ink: &mut Ink, w: usize, text: &str, code: &str, bg: Option<Rgb>) {
    ink.put(&format!(" {}", head(text, w.saturating_sub(2))), code, bg);
}

/// The key a click on a button presses: the screen handles it like one
/// from the keyboard.
pub fn press(c: char) -> Key {
    let (key, mods) = match c {
        '\n' => (K::Enter, 0),
        '\t' => (K::Tab, 0),
        '\x1b' => (K::Esc, 0),
        '←' => (K::Left, 0),
        '→' => (K::Right, 0),
        c if c.is_uppercase() => (K::Char(c.to_lowercase().next().unwrap_or(c)), m::SHIFT),
        c => (K::Char(c), 0),
    };
    let text = matches!(key, K::Char(_)).then(|| c.to_string());
    Key { key, mods, text }
}

/// A button: what it says, the key that does the same, and what a click on
/// it is to the screen.
pub struct Button<T> {
    label: String,
    key: &'static str,
    code: &'static str,
    hit: T,
}

/// The SGR of the one a screen offers first: black on the accent.
const MAIN: &str = "1;30;43";

impl<T> Button<T> {
    pub fn new(label: impl Into<String>, key: &'static str, hit: T) -> Button<T> {
        Button {
            label: label.into(),
            key,
            code: "",
            hit,
        }
    }

    pub fn main(mut self) -> Button<T> {
        self.code = MAIN;
        self
    }

    /// It deletes or stops something.
    pub fn danger(mut self) -> Button<T> {
        self.code = "31";
        self
    }

    /// Its cells, with or without the key.
    pub fn width(&self, keys: bool) -> usize {
        match keys && !self.key.is_empty() {
            true => cells(&self.label) + cells(self.key) + 4,
            false => cells(&self.label) + 2,
        }
    }
}

const MORE: &str = " More… ";

/// Draws buttons from the ink's column on and returns where each is. In a
/// narrow pane the keys go first; then buttons from the end move behind
/// "More…", which is `more` to the screen (None: they are left out).
pub fn put_buttons<T: Clone>(
    ink: &mut Ink,
    list: &[Button<T>],
    more: Option<T>,
    colors: &Colors,
    bg: Option<Rgb>,
) -> Vec<(Range<usize>, T)> {
    if list.is_empty() {
        return Vec::new();
    }
    let room = ink.w.saturating_sub(ink.col + 1);
    let need = |l: &[Button<T>], keys| {
        l.iter().map(|b| b.width(keys)).sum::<usize>() + l.len().saturating_sub(1)
    };
    let keys = need(list, true) <= room;
    let mut shown = list.len();
    let mut rest = None;
    if !keys && need(list, false) > room {
        let after = more.as_ref().map_or(0, |_| cells(MORE));
        let gap = usize::from(after > 0);
        while shown > 0 && need(&list[..shown], false) + gap + after > room {
            shown -= 1;
        }
        rest = more.filter(|_| cells(MORE) <= room);
    }
    let chip = Some(colors.chip());
    let mut out = Vec::new();
    ink.put(" ", "", bg);
    for (i, b) in list.iter().take(shown).enumerate() {
        if i > 0 {
            ink.put(" ", "", bg);
        }
        let from = ink.col;
        let at = chip.filter(|_| b.code != MAIN);
        ink.put(&format!(" {} ", b.label), b.code, at);
        if keys && !b.key.is_empty() {
            let code = if b.code == MAIN { "30;43" } else { DIM };
            ink.put(&format!(" {} ", b.key), code, at);
        }
        out.push((from..ink.col, b.hit.clone()));
    }
    if let Some(hit) = rest {
        if shown > 0 {
            ink.put(" ", "", bg);
        }
        let from = ink.col;
        ink.put(MORE, "", chip);
        out.push((from..ink.col, hit));
    }
    out
}

/// A line of a screen's list of keys: the keys, what they do, and the one a
/// click on the line presses ('\0': none, such as moving).
pub type HelpLine = (&'static str, &'static str, char);

/// Draws the list of keys over the screen. `top`: its first line in sight,
/// when the pane is too low for all. Returns where a click presses a key.
pub fn put_help(
    rows: &mut [String],
    w: usize,
    colors: &Colors,
    lines: &[HelpLine],
    top: &mut usize,
) -> Vec<Spot<char>> {
    let pad = lines.iter().map(|l| cells(l.0)).max().unwrap_or(0) + 2;
    // What a panel has for the text of a line.
    let cols = w.saturating_sub(4).max(20).min(w).saturating_sub(5);
    let entry = |i: usize| {
        let (key, what, c) = lines[i];
        let gap = " ".repeat(pad.saturating_sub(cells(key)));
        Entry {
            left: head(&format!("{key}{gap}{what}"), cols.saturating_sub(1)),
            choice: (c != '\0').then_some(i),
            ..Entry::default()
        }
    };
    let all = lines.len();
    // The title, a space above, and the last row of the screen.
    let fits = all + 3 < rows.len();
    let room = if fits {
        all
    } else {
        rows.len().saturating_sub(4).max(1)
    };
    *top = (*top).min(all.saturating_sub(room));
    let mut list: Vec<Entry> = (*top..(*top + room).min(all)).map(entry).collect();
    if !fits {
        list.push(Entry {
            left: "the wheel shows the rest".into(),
            ..Entry::default()
        });
    }
    let (hits, _) = overlay(rows, w, colors, Title::Text("Keys"), list);
    hits.into_iter()
        .map(|(r, c, i)| (r, c, lines[i].2))
        .collect()
}

/// Lights what is under the mouse, if a click there does something.
pub fn light<T>(
    rows: &mut [String],
    hits: &[Spot<T>],
    at: Option<(usize, usize)>,
    colors: &Colors,
    lights: impl Fn(&T) -> bool,
) {
    let Some((x, y)) = at else { return };
    let mut under = hits.iter().rev();
    let Some((_, range, hit)) = under.find(|(r, c, _)| *r == y && c.contains(&x)) else {
        return;
    };
    if let Some(row) = rows.get_mut(y).filter(|_| lights(hit)) {
        *row = lit(row, range, mix(colors.bg, colors.fg, 0.30));
    }
}

/// A drawn row with another background in these columns.
fn lit(row: &str, range: &Range<usize>, (r, g, b): Rgb) -> String {
    let mut out = String::with_capacity(row.len() + 64);
    let (mut col, mut on) = (0, false);
    // The colors of the text at hand, to go back to them.
    let mut sgr = String::new();
    let mut it = row.chars();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            let mut code = String::from(c);
            code.extend(it.next());
            for c in it.by_ref() {
                code.push(c);
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
            out.push_str(&code);
            if let Some(to) = code.strip_suffix('G') {
                col = to[2..].parse::<usize>().unwrap_or(1).saturating_sub(1);
            } else if code.ends_with('m') {
                sgr = code;
            }
            on = false;
            continue;
        }
        let want = range.contains(&col);
        if want && !on {
            // The main button stays in the accent, only brighter.
            let codes = sgr.trim_start_matches("\x1b[").trim_end_matches('m');
            let accent = codes
                .split(';')
                .take_while(|c| *c != "48")
                .any(|c| c == "43");
            match accent {
                true => out.push_str("\x1b[103m"),
                false => out.push_str(&format!("\x1b[48;2;{r};{g};{b}m")),
            }
        } else if !want && on {
            out.push_str(&sgr);
        }
        on = want;
        out.push(c);
        col += char_w(c, col, TAB);
    }
    out
}

/// The press before this one, to tell a double click.
#[derive(Default)]
pub struct Presses(Option<(usize, usize, Instant)>);

impl Presses {
    /// Whether this is a second click on the same cell. It must not answer
    /// with yes the question the first one asked.
    pub fn again(&mut self, col: usize, row: usize) -> bool {
        let was = self.0.replace((col, row, Instant::now()));
        was.is_some_and(|(c, r, at)| (c, r) == (col, row) && at.elapsed() < DOUBLE)
    }
}

const DOUBLE: Duration = Duration::from_millis(500);

/// The keys a program names in its last row, as many as fit.
pub fn put_keys(ink: &mut Ink, keys: &[(&str, &str)], bg: Option<Rgb>) {
    for (k, what) in keys {
        if ink.col + cells(k) + cells(what) + 4 > ink.w {
            break;
        }
        ink.put(&format!(" {k} "), ACCENT, bg);
        ink.put(&format!("{what} "), DIM, bg);
    }
}

/// A line of a list over the screen.
#[derive(Default)]
pub struct Entry {
    pub left: String,
    pub right: String,
    /// What a click on it picks.
    pub choice: Option<usize>,
    pub lit: bool,
}

/// What stands above a list.
pub enum Title<'a> {
    Text(&'a str),
    /// Something typed: its label and the text before the caret.
    Typed(&'a str, &'a str),
}

/// Where something can be clicked: row, columns, what it is.
pub type Spot<T> = (usize, Range<usize>, T);

/// Draws a list over the rows. Returns where its choices are, and the
/// caret's place in a typed title.
pub fn overlay(
    rows: &mut [String],
    w: usize,
    colors: &Colors,
    title: Title,
    list: Vec<Entry>,
) -> (Vec<Spot<usize>>, Option<(usize, usize)>) {
    let need = list
        .iter()
        .map(|e| cells(&e.left) + cells(&e.right) + 6)
        .max()
        .unwrap_or(0);
    let pw = need.max(44).min(w.saturating_sub(4)).max(20).min(w);
    let ph = (list.len() + 3).min(rows.len().saturating_sub(1));
    let x = w.saturating_sub(pw) / 2;
    let y = (rows.len().saturating_sub(ph) / 3).max(1);
    let panel = mix(colors.bg, colors.fg, 0.07);
    let bg = Some(mix(panel, colors.fg, 0.07));
    let lit = Some(mix(panel, colors.fg, 0.24));
    let mut hits = Vec::new();
    let mut caret = None;
    let mut lines: Vec<(Ink, Option<Rgb>)> = Vec::new();
    let mut ink = Ink::new(pw);
    match title {
        Title::Text(t) => {
            ink.put("  ", "", bg);
            ink.put(t, "1", bg);
        }
        Title::Typed(label, t) => {
            ink.put(&format!("  {label}: "), DIM, bg);
            caret = Some((x + (ink.col + cells(t)).min(pw - 1), y));
            ink.put(t, "1", bg);
        }
    }
    lines.push((ink, bg));
    lines.push((Ink::new(pw), bg));
    for e in list {
        let at = if e.lit { lit } else { bg };
        let mut ink = Ink::new(pw);
        ink.put(if e.lit { "▌ " } else { "  " }, ACCENT, at);
        let room = pw.saturating_sub(cells(&e.right) + 5);
        ink.put(&tail(&e.left, room), "", at);
        ink.to(pw.saturating_sub(cells(&e.right) + 2), at);
        ink.put(&e.right, if e.lit { "" } else { DIM }, at);
        if let Some(c) = e.choice {
            hits.push((y + lines.len(), x..x + pw, c));
        }
        lines.push((ink, at));
    }
    lines.push((Ink::new(pw), bg));
    for (i, (ink, bg)) in lines.into_iter().enumerate().take(ph) {
        if let Some(r) = rows.get_mut(y + i) {
            // Over what's there: the panel's cells replace the row's.
            r.push_str(&format!("\x1b[{}G{}", x + 1, ink.done(bg)));
        }
    }
    hits.retain(|(r, ..)| *r < y + ph);
    (hits, caret)
}

/// What a drawn row looks like, without its colors, for tests.
#[cfg(test)]
pub fn plain(row: &str) -> String {
    let mut out: Vec<char> = Vec::new();
    let mut x = 0;
    let mut it = row.chars();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            it.next();
            let mut code = String::new();
            let end = it.by_ref().find(|c| {
                code.push(*c);
                c.is_ascii_alphabetic()
            });
            // An overlay starts by going to its column.
            if end == Some('G') {
                x = code.trim_end_matches('G').parse::<usize>().unwrap() - 1;
            }
            continue;
        }
        let w = char_w(c, x, TAB);
        if out.len() < x + w {
            out.resize(x + w, ' ');
        }
        if w > 0 {
            out[x] = c;
            // The second cell of a wide character.
            out[x + 1..x + w].fill('\0');
        }
        x += w;
    }
    let s: String = out.into_iter().filter(|c| *c != '\0').collect();
    s.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_keeps_its_answers_in_any_pane() {
        let ask = |w: usize, text: &str| {
            let mut ink = Ink::new(w);
            let (yes, no) = put_question(&mut ink, w, text, "1", None, &Colors::default());
            assert!(yes.end <= no.start && no.end <= w && !no.is_empty(), "{w}");
            plain(&ink.done(None))
        };
        let text = "Remove 12034-automation-test-issue?";
        for w in 20..100 {
            let s = ask(w, text);
            assert!(cells(&s) <= w, "{w}: {s:?}");
            assert!(s.contains("yes") && s.contains("no"), "{w}: {s:?}");
            assert!(s.contains(text) || s.contains('…'), "{w}: {s:?}");
        }
        assert!(ask(100, text).contains("any other key"));
        assert!(ask(50, text).contains(text));
    }

    fn bar(w: usize, list: &[Button<u8>], more: Option<u8>) -> (String, Vec<(Range<usize>, u8)>) {
        let mut ink = Ink::new(w);
        let hits = put_buttons(&mut ink, list, more, &Colors::default(), None);
        (plain(&ink.done(None)), hits)
    }

    fn three() -> [Button<u8>; 3] {
        [
            Button::new("Run Now", "r", 1).main(),
            Button::new("Edit", "e", 2),
            Button::new("Delete", "d", 3).danger(),
        ]
    }

    /// The text in a button's columns.
    fn part(row: &str, r: &Range<usize>) -> String {
        row.chars().skip(r.start).take(r.len()).collect()
    }

    #[test]
    fn buttons_give_up_their_keys_then_move_behind_more() {
        let (row, hits) = bar(40, &three(), Some(9));
        assert_eq!(row, "  Run Now  r   Edit  e   Delete  d");
        let texts: Vec<_> = hits
            .iter()
            .map(|h| part(&row, &h.0).trim().to_string())
            .collect();
        assert_eq!(texts, ["Run Now  r", "Edit  e", "Delete  d"]);
        assert_eq!(hits.iter().map(|h| h.1).collect::<Vec<_>>(), [1, 2, 3]);
        // Without the keys first.
        let (row, hits) = bar(30, &three(), Some(9));
        assert_eq!(row, "  Run Now   Edit   Delete");
        assert_eq!(hits.len(), 3);
        // Then from the end.
        let (row, hits) = bar(24, &three(), Some(9));
        assert_eq!(row, "  Run Now   More…");
        assert_eq!(hits.iter().map(|h| h.1).collect::<Vec<_>>(), [1, 9]);
        let (row, hits) = bar(20, &three(), Some(9));
        assert_eq!((row.as_str(), hits.len()), ("  Run Now   More…", 2));
        // A form has no list of keys to go to.
        let (row, hits) = bar(20, &three(), None);
        assert_eq!((row.as_str(), hits.len()), ("  Run Now   Edit", 2));
        for w in 0..60 {
            let (row, hits) = bar(w, &three(), Some(9));
            assert!(cells(&row) <= w, "{w}: {row:?}");
            for (i, h) in hits.iter().enumerate() {
                assert!(h.0.end <= w && !h.0.is_empty(), "{w}: {hits:?}");
                assert!(i == 0 || hits[i - 1].0.end < h.0.start, "{w}: {hits:?}");
            }
        }
    }

    #[test]
    fn buttons_are_measured_in_cells() {
        let list = [
            Button::new("Взять 主分支", "1", 1),
            Button::new("Take 漢字", "2", 2),
        ];
        let (_, hits) = bar(60, &list, Some(9));
        assert_eq!(hits[0].0, 1..1 + cells("Взять 主分支") + cells("1") + 4);
        assert_eq!(hits[1].0.len(), cells("Take 漢字") + 5);
        for w in 0..40 {
            let (row, hits) = bar(w, &list, Some(9));
            assert!(cells(&row) <= w, "{w}: {row:?}");
            assert!(hits.iter().all(|h| h.0.end <= w), "{w}: {hits:?}");
        }
    }

    #[test]
    fn what_is_under_the_mouse_is_lit() {
        let colors = Colors::default();
        let mut ink = Ink::new(30);
        let hits: Vec<Spot<u8>> = put_buttons(&mut ink, &three(), Some(9), &colors, None)
            .into_iter()
            .map(|(c, h)| (0, c, h))
            .collect();
        let row = ink.done(None);
        let draw = |at, lights: bool| {
            let mut rows = vec![row.clone()];
            light(&mut rows, &hits, at, &colors, |_| lights);
            rows.remove(0)
        };
        let edit = hits[1].1.start;
        let lit = draw(Some((edit, 0)), true);
        assert!(lit != row && plain(&lit) == plain(&row), "{lit:?}");
        let (r, g, b) = mix(colors.bg, colors.fg, 0.30);
        assert!(lit.contains(&format!("48;2;{r};{g};{b}m Edit ")), "{lit:?}");
        // The accent stays the accent.
        assert!(draw(Some((hits[0].1.start, 0)), true).contains("\x1b[103m Run Now"));
        // Nothing to click there, or not the mouse's business now.
        assert_eq!(draw(Some((0, 0)), true), row);
        assert_eq!(draw(Some((edit, 1)), true), row);
        assert_eq!(draw(Some((edit, 0)), false), row);
        assert_eq!(draw(None, true), row);
    }

    #[test]
    fn a_low_pane_scrolls_the_keys() {
        const LINES: [HelpLine; 4] = [
            ("↑ ↓", "up, down", '\0'),
            ("r", "run", 'r'),
            ("e", "edit", 'e'),
            ("q", "close", 'q'),
        ];
        let show = |w: usize, h: usize, top: usize| {
            let mut rows = vec![Ink::new(w).done(None); h];
            let mut top = top;
            let hits = put_help(&mut rows, w, &Colors::default(), &LINES, &mut top);
            let text: Vec<String> = rows.iter().map(|r| plain(r)).collect();
            (
                text.join("\n"),
                hits.iter().map(|h| h.2).collect::<Vec<_>>(),
            )
        };
        let (text, keys) = show(60, 20, 0);
        assert!(
            text.contains("r    run") && !text.contains("wheel"),
            "{text}"
        );
        assert_eq!(keys, ['r', 'e', 'q']);
        let (text, keys) = show(60, 6, 0);
        assert!(text.contains("wheel") && keys == ['r'], "{text} {keys:?}");
        assert_eq!(show(60, 6, 99).1, ['e', 'q']);
        show(10, 4, 0);
    }

    #[test]
    fn a_second_click_on_a_cell_is_told() {
        let mut p = Presses::default();
        assert!(!p.again(3, 4));
        assert!(p.again(3, 4));
        assert!(!p.again(4, 4));
    }

    #[test]
    fn a_button_presses_the_key_as_typed() {
        assert_eq!(press('\n').key, K::Enter);
        assert_eq!(press(' ').text.as_deref(), Some(" "));
        let d = press('D');
        assert_eq!(
            (d.key, d.mods, d.text.as_deref()),
            (K::Char('d'), m::SHIFT, Some("D"))
        );
    }

    #[test]
    fn screens_name_keys_that_exist_and_may_be_taken() {
        use crate::engine::keybind::{kept_from_programs, mods, parse_trigger};
        for k in TEXT_KEYS.split(' ').chain(LIST_KEYS.split(' ')) {
            let t = parse_trigger(k).unwrap_or_else(|e| panic!("{e}"));
            assert!(t.mods & mods::SUPER != 0 && !kept_from_programs(&t), "{k}");
        }
    }

    #[test]
    fn learns_the_colors_of_the_theme() {
        let mut c = Colors::default();
        learn_color("10;rgb:e0e0/d0d0/c0c0", &mut c);
        learn_color("11;rgb:10/11/12", &mut c);
        assert_eq!((c.fg, c.bg), ((0xe0, 0xd0, 0xc0), (0x10, 0x11, 0x12)));
        learn_color("11;nonsense", &mut c);
        learn_color("11", &mut c);
        assert_eq!(c.bg, (0x10, 0x11, 0x12));
    }

    #[test]
    fn prose_breaks_at_spaces() {
        let rows = |t: &str, n| -> Vec<String> {
            prose(t, n).into_iter().map(|r| t[r].to_string()).collect()
        };
        assert_eq!(rows("one two three", 8), ["one two ", "three"]);
        assert_eq!(rows("a\n\nb", 8), ["a", "", "b"]);
        assert_eq!(rows("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(rows("", 8), [""]);
    }

    #[test]
    fn the_caret_goes_up_and_down_between_wrapped_rows() {
        let mut f = Field::default();
        f.set("one two three\nfour");
        f.place(6, false);
        // "one two " / "three" / "four"
        assert!(vertical(&mut f, 8, true, false));
        assert_eq!(f.caret(), 13);
        assert!(vertical(&mut f, 8, true, false));
        assert_eq!(f.caret(), 18);
        assert!(!vertical(&mut f, 8, true, false));
        assert!(vertical(&mut f, 8, false, true));
        assert_eq!(f.selected(), "e\nfour");
    }

    #[test]
    fn markdown_becomes_rows() {
        let show = |t: &str, cols| -> Vec<String> {
            markdown(t, cols)
                .iter()
                .map(|r| r.iter().map(|p| p.0.as_str()).collect())
                .collect()
        };
        assert_eq!(
            show(
                "# Why\n\nIt **was** slow and `x` too\n\n- one two three\n  - [x] in\n",
                14
            ),
            [
                "Why",
                "",
                "It was slow ",
                "and x too",
                "",
                "• one two ",
                "  three",
                "  ☑ in"
            ]
        );
        assert_eq!(
            show("> said\n\n```\na\tb\n```", 20),
            ["│ said", "", "  a    b"]
        );
        assert_eq!(
            show("| a | bb |\n|---|---|\n| ccc | d |", 40),
            ["a   │ bb", "ccc │ d "]
        );
        // Styles go with their words.
        let r = markdown("a **b `c`**", 40);
        let want = [("a ", ""), ("b ", "1"), ("c", "1;36")];
        assert_eq!(r[0], want.map(|(t, c)| (t.to_string(), c.to_string())));
    }
}
