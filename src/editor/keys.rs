//! Terminal input for the editor: kitty keyboard protocol keys (with ⌘),
//! SGR mouse reports, bracketed paste, and plain bytes as a fallback.

pub mod m {
    pub const SHIFT: u8 = 1;
    pub const ALT: u8 = 2;
    pub const CTRL: u8 = 4;
    pub const SUPER: u8 = 8;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum K {
    Char(char),
    Enter,
    Tab,
    Backspace,
    Delete,
    Esc,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    F(u8),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub key: K,
    pub mods: u8,
    /// Text the key types (kitty's associated text), when not a shortcut.
    pub text: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseKind {
    Press,
    Drag,
    Release,
    WheelUp,
    WheelDown,
    WheelLeft,
    WheelRight,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Key(Key),
    Mouse {
        kind: MouseKind,
        button: u8,
        /// Cell, from 0.
        col: usize,
        row: usize,
        mods: u8,
        /// A wheel's distance in pixels (mode 7503); 0 = one notch.
        px: u32,
    },
    Paste(String),
    /// The pane got or lost the focus (mode 1004).
    Focus(bool),
    /// The terminal's answer to an OSC query: `11;rgb:1010/0f0f/0d0d`.
    Osc(String),
}

/// Bytes in, events out; keeps a partial sequence for the next read.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
    paste: Option<Vec<u8>>,
}

const PASTE_END: &[u8] = b"\x1b[201~";

impl Decoder {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Event> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            if let Some(p) = &mut self.paste {
                match find(&self.buf, PASTE_END) {
                    Some(at) => {
                        p.extend_from_slice(&self.buf[..at]);
                        self.buf.drain(..at + PASTE_END.len());
                        let text = String::from_utf8_lossy(p)
                            .replace("\r\n", "\n")
                            .replace('\r', "\n");
                        self.paste = None;
                        out.push(Event::Paste(text));
                        continue;
                    }
                    None => {
                        // Keep a possible start of the end marker.
                        let keep = self.buf.len().min(PASTE_END.len() - 1);
                        let take = self.buf.len() - keep;
                        p.extend_from_slice(&self.buf[..take]);
                        self.buf.drain(..take);
                        return out;
                    }
                }
            }
            if self.buf.is_empty() {
                return out;
            }
            match parse(&self.buf) {
                Parsed::Need => return out,
                Parsed::Skip(n) => {
                    self.buf.drain(..n);
                }
                Parsed::PasteStart(n) => {
                    self.buf.drain(..n);
                    self.paste = Some(Vec::new());
                }
                Parsed::Event(n, e) => {
                    self.buf.drain(..n);
                    out.push(e);
                }
            }
        }
    }

    /// A lone Esc that waited: it was the Esc key. The same for `Esc ]`,
    /// which could have started an answer: Alt+].
    pub fn flush(&mut self) -> Vec<Event> {
        let k = match &self.buf[..] {
            b"\x1b" => key(K::Esc, 0),
            b"\x1b]" => key(K::Char(']'), m::ALT),
            _ => return Vec::new(),
        };
        self.buf.clear();
        vec![k]
    }

    pub fn pending(&self) -> bool {
        !self.buf.is_empty()
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

enum Parsed {
    Need,
    Skip(usize),
    PasteStart(usize),
    Event(usize, Event),
}

fn key(key: K, mods: u8) -> Event {
    Event::Key(Key {
        key,
        mods,
        text: None,
    })
}

fn parse(b: &[u8]) -> Parsed {
    if b[0] != 0x1b {
        return plain(b);
    }
    if b.len() == 1 {
        return Parsed::Need;
    }
    match b[1] {
        b'[' => csi(b),
        b'O' => {
            if b.len() < 3 {
                return Parsed::Need;
            }
            let k = match b[2] {
                b'A' => K::Up,
                b'B' => K::Down,
                b'C' => K::Right,
                b'D' => K::Left,
                b'H' => K::Home,
                b'F' => K::End,
                b'P' => K::F(1),
                b'Q' => K::F(2),
                b'R' => K::F(3),
                b'S' => K::F(4),
                _ => return Parsed::Skip(3),
            };
            Parsed::Event(3, key(k, 0))
        }
        b']' if b.len() == 2 || b[2].is_ascii_digit() => osc(b),
        // Esc + key: Alt (legacy).
        _ => match plain(&b[1..]) {
            Parsed::Event(n, Event::Key(mut k)) => {
                k.mods |= m::ALT;
                k.text = None;
                Parsed::Event(n + 1, Event::Key(k))
            }
            Parsed::Need => Parsed::Need,
            _ => Parsed::Event(1, key(K::Esc, 0)),
        },
    }
}

/// `ESC ] text`, ended by BEL or `ESC \`.
fn osc(b: &[u8]) -> Parsed {
    /// Longer than any answer to what the programs here ask.
    const LONGEST: usize = 1024;
    let text = &b[2..];
    let Some(end) = text.iter().position(|c| *c == 7 || *c == 0x1b) else {
        return if b.len() > LONGEST {
            Parsed::Skip(b.len())
        } else {
            Parsed::Need
        };
    };
    let said = Event::Osc(String::from_utf8_lossy(&text[..end]).into_owned());
    match (text[end], text.get(end + 1)) {
        (7, _) => Parsed::Event(2 + end + 1, said),
        (_, None) => Parsed::Need,
        (_, Some(b'\\')) => Parsed::Event(2 + end + 2, said),
        // Cut short by the next sequence.
        _ => Parsed::Skip(2 + end),
    }
}

/// Bytes outside escapes: text and control keys.
fn plain(b: &[u8]) -> Parsed {
    let c = b[0];
    let k = match c {
        b'\r' | b'\n' => K::Enter,
        b'\t' => K::Tab,
        0x7f | 0x08 => K::Backspace,
        0x1b => K::Esc,
        1..=26 => {
            return Parsed::Event(1, key(K::Char((b'a' + c - 1) as char), m::CTRL));
        }
        0 | 28..=31 => return Parsed::Skip(1),
        _ => {
            let len = match c {
                0xc0..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf7 => 4,
                _ => 1,
            };
            if b.len() < len {
                return Parsed::Need;
            }
            let s = String::from_utf8_lossy(&b[..len]).into_owned();
            let ch = s.chars().next().unwrap_or('\u{fffd}');
            let shift = if ch.is_uppercase() { m::SHIFT } else { 0 };
            return Parsed::Event(
                len,
                Event::Key(Key {
                    key: K::Char(ch.to_lowercase().next().unwrap_or(ch)),
                    mods: shift,
                    text: Some(s),
                }),
            );
        }
    };
    Parsed::Event(1, key(k, 0))
}

fn csi(b: &[u8]) -> Parsed {
    // ESC [ params final; SGR mouse is ESC [ < ...
    let end = match b[2..].iter().position(|c| (0x40..=0x7e).contains(c)) {
        Some(p) => p + 2,
        None if b.len() > 64 => return Parsed::Skip(b.len()),
        None => return Parsed::Need,
    };
    let fin = b[end];
    let body = std::str::from_utf8(&b[2..end]).unwrap_or("");
    let n = end + 1;
    if let Some(rest) = body.strip_prefix('<') {
        return mouse(rest, fin, n);
    }
    let fields: Vec<&str> = body.split(';').collect();
    let num = |s: &str| s.split(':').next().and_then(|v| v.parse::<u32>().ok());
    // Modifiers: 1 + bits; ":event" after it (3 = release).
    let (mods, event) = fields
        .get(1)
        .map(|f| {
            let mut parts = f.split(':');
            let m = parts
                .next()
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(1);
            let e = parts
                .next()
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(1);
            ((m.saturating_sub(1) & 0x0f) as u8, e)
        })
        .unwrap_or((0, 1));
    if event == 3 {
        return Parsed::Skip(n); // releases
    }
    let k = match fin {
        b'I' | b'O' if body.is_empty() => return Parsed::Event(n, Event::Focus(fin == b'I')),
        b'A' => K::Up,
        b'B' => K::Down,
        b'C' => K::Right,
        b'D' => K::Left,
        b'H' => K::Home,
        b'F' => K::End,
        b'P' => K::F(1),
        b'Q' => K::F(2),
        b'S' => K::F(4),
        b'Z' => return Parsed::Event(n, key(K::Tab, m::SHIFT)),
        b'~' => match num(fields[0]) {
            Some(200) => return Parsed::PasteStart(n),
            Some(1 | 7) => K::Home,
            Some(4 | 8) => K::End,
            Some(3) => K::Delete,
            Some(5) => K::PageUp,
            Some(6) => K::PageDown,
            Some(c @ 11..=15) => K::F((c - 10) as u8),
            Some(c @ 17..=21) => K::F((c - 11) as u8),
            Some(c @ 23..=24) => K::F((c - 12) as u8),
            _ => return Parsed::Skip(n),
        },
        b'u' => {
            let Some(mut code) = num(fields[0]) else {
                return Parsed::Skip(n);
            };
            // `code:shifted:base`: the base is the key on a US layout.
            // Shortcuts use it, so ⌘S is ⌘S on a Russian layout too.
            let base = fields[0]
                .split(':')
                .nth(2)
                .and_then(|b| b.parse::<u32>().ok());
            if let Some(b) = base
                && mods & (m::CTRL | m::SUPER | m::ALT) != 0
                && char::from_u32(code).is_some_and(|c| !c.is_ascii())
            {
                code = b;
            }
            // The text the key types (kitty flag 16), as code points.
            let text: Option<String> = fields.get(2).map(|t| {
                t.split(':')
                    .filter_map(|c| c.parse::<u32>().ok().and_then(char::from_u32))
                    .collect()
            });
            let k = match code {
                13 => K::Enter,
                9 => K::Tab,
                127 | 8 => K::Backspace,
                27 => K::Esc,
                57414 => K::Enter,                       // keypad Enter
                57441..=57452 => return Parsed::Skip(n), // bare modifier keys
                c => match char::from_u32(c) {
                    Some(ch) if !(0xe000..=0xf8ff).contains(&c) => K::Char(ch),
                    _ => return Parsed::Skip(n),
                },
            };
            let text = text.filter(|t| !t.is_empty()).or_else(|| match &k {
                // Without flag 16: a plain or shifted letter types itself.
                K::Char(c) if mods & !m::SHIFT == 0 => Some(if mods & m::SHIFT != 0 {
                    c.to_uppercase().collect()
                } else {
                    c.to_string()
                }),
                _ => None,
            });
            return Parsed::Event(n, Event::Key(Key { key: k, mods, text }));
        }
        _ => return Parsed::Skip(n),
    };
    Parsed::Event(n, key(k, mods))
}

fn mouse(body: &str, fin: u8, n: usize) -> Parsed {
    let v: Vec<usize> = body.split(';').filter_map(|s| s.parse().ok()).collect();
    // A fourth field is a wheel's distance in pixels (mode 7503).
    if !(v.len() == 3 || v.len() == 4 && v[0] & 64 != 0) {
        return Parsed::Skip(n);
    }
    let px = v.get(3).map_or(0, |&p| p.min(u32::MAX as usize) as u32);
    let (b, col, row) = (v[0], v[1].saturating_sub(1), v[2].saturating_sub(1));
    let mut mods = 0;
    if b & 4 != 0 {
        mods |= m::SHIFT;
    }
    if b & 8 != 0 {
        mods |= m::ALT;
    }
    if b & 16 != 0 {
        mods |= m::CTRL;
    }
    let button = (b & 3) as u8;
    let kind = if b & 64 != 0 {
        match b & 3 {
            0 => MouseKind::WheelUp,
            1 => MouseKind::WheelDown,
            2 => MouseKind::WheelLeft,
            _ => MouseKind::WheelRight,
        }
    } else if fin == b'm' {
        MouseKind::Release
    } else if b & 32 != 0 {
        MouseKind::Drag
    } else {
        MouseKind::Press
    };
    Parsed::Event(
        n,
        Event::Mouse {
            kind,
            button,
            col,
            row,
            mods,
            px,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(bytes: &[u8]) -> Event {
        let mut d = Decoder::default();
        let mut ev = d.feed(bytes);
        assert_eq!(ev.len(), 1, "{ev:?}");
        ev.remove(0)
    }

    fn k(key: K, mods: u8) -> Event {
        key_ev(key, mods, None)
    }

    fn key_ev(key: K, mods: u8, text: Option<&str>) -> Event {
        Event::Key(Key {
            key,
            mods,
            text: text.map(String::from),
        })
    }

    #[test]
    fn answers_of_the_terminal_are_no_keys() {
        let mut d = Decoder::default();
        // Cut anywhere, with keys around and the device attributes after.
        let bytes = b"j\x1b]10;rgb:e0/d0/c0\x1b\\\x1b]11;rgb:10/11/12\x07\x1b[?62;22ck";
        let mut got = Vec::new();
        for b in bytes.chunks(3) {
            got.extend(d.feed(b));
        }
        assert_eq!(
            got,
            [
                key_ev(K::Char('j'), 0, Some("j")),
                Event::Osc("10;rgb:e0/d0/c0".into()),
                Event::Osc("11;rgb:10/11/12".into()),
                key_ev(K::Char('k'), 0, Some("k")),
            ]
        );
        // A slow answer (ssh) is waited for.
        assert!(d.feed(b"\x1b]11;rgb:10/1").is_empty());
        assert!(d.flush().is_empty() && d.pending());
        assert_eq!(d.feed(b"1/12\x07"), [Event::Osc("11;rgb:10/11/12".into())]);
        // Alt+] of a terminal without the kitty protocol.
        assert!(d.feed(b"\x1b]").is_empty());
        assert_eq!(d.flush(), [k(K::Char(']'), m::ALT)]);
        assert_eq!(
            d.feed(b"\x1b]a"),
            [k(K::Char(']'), m::ALT), key_ev(K::Char('a'), 0, Some("a"))]
        );
        assert_eq!(one(b"\x1b[I"), Event::Focus(true));
        assert_eq!(one(b"\x1b[O"), Event::Focus(false));
    }

    #[test]
    fn kitty_keys_with_cmd_and_text() {
        assert_eq!(one(b"\x1b[115;9u"), k(K::Char('s'), m::SUPER));
        assert_eq!(one(b"\x1b[122;10u"), k(K::Char('z'), m::SUPER | m::SHIFT));
        assert_eq!(one(b"\x1b[1;3D"), k(K::Left, m::ALT));
        assert_eq!(one(b"\x1b[1;9A"), k(K::Up, m::SUPER));
        assert_eq!(one(b"\x1b[127;3u"), k(K::Backspace, m::ALT));
        assert_eq!(one(b"\x1b[13u"), k(K::Enter, 0));
        // Text from flag 16 (a Russian letter, shifted).
        assert_eq!(
            one(b"\x1b[1092;2;1060u"),
            key_ev(K::Char('ф'), m::SHIFT, Some("Ф"))
        );
        assert_eq!(one(b"\x1b[97u"), key_ev(K::Char('a'), 0, Some("a")));
        assert_eq!(one(b"\x1b[3~"), k(K::Delete, 0));
        assert_eq!(one(b"\x1b[5;5~"), k(K::PageUp, m::CTRL));
        // ⌘ on a Russian layout: the US key (kitty's base layout key).
        assert_eq!(one(b"\x1b[1099::115;9u"), k(K::Char('s'), m::SUPER));
        // Typing Russian text keeps the letter.
        assert_eq!(
            one(b"\x1b[1099::115;;1099u"),
            key_ev(K::Char('ы'), 0, Some("ы"))
        );
        // Releases are dropped.
        assert!(Decoder::default().feed(b"\x1b[97;1:3u").is_empty());
    }

    #[test]
    fn plain_bytes_and_split_reads() {
        let mut d = Decoder::default();
        assert_eq!(
            d.feed("hé".as_bytes()),
            vec![
                key_ev(K::Char('h'), 0, Some("h")),
                key_ev(K::Char('é'), 0, Some("é"))
            ]
        );
        assert!(d.feed(b"\x1b[1;").is_empty(), "half a sequence waits");
        assert_eq!(d.feed(b"2C"), vec![k(K::Right, m::SHIFT)]);
        assert_eq!(d.feed(&[0x03]), vec![k(K::Char('c'), m::CTRL)]);
        assert!(d.feed(b"\x1b").is_empty());
        assert_eq!(d.flush(), vec![k(K::Esc, 0)]);
    }

    #[test]
    fn mouse_and_paste() {
        assert_eq!(
            one(b"\x1b[<0;5;3M"),
            Event::Mouse {
                kind: MouseKind::Press,
                button: 0,
                col: 4,
                row: 2,
                mods: 0,
                px: 0
            }
        );
        assert!(matches!(
            one(b"\x1b[<64;1;1;37M"),
            Event::Mouse {
                kind: MouseKind::WheelUp,
                px: 37,
                ..
            }
        ));
        assert!(matches!(
            one(b"\x1b[<32;1;1M"),
            Event::Mouse {
                kind: MouseKind::Drag,
                ..
            }
        ));
        assert!(matches!(
            one(b"\x1b[<65;1;1M"),
            Event::Mouse {
                kind: MouseKind::WheelDown,
                ..
            }
        ));
        let mut d = Decoder::default();
        assert!(d.feed(b"\x1b[200~a\r\nb\x1b[20").is_empty());
        assert_eq!(
            d.feed(b"1~x"),
            vec![
                Event::Paste("a\nb".into()),
                key_ev(K::Char('x'), 0, Some("x"))
            ]
        );
    }
}
