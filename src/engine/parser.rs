//! VT/ANSI escape-sequence parser.
//!
//! A small state machine in the spirit of the DEC VT500 parser
//! (vt100.net/emu/dec_ansi_parser). It turns raw PTY bytes into calls on a
//! [`Perform`] implementation and decodes UTF-8, including characters that
//! are split across two reads.

const MAX_PARAMS: usize = 32;
const MAX_INTERMEDIATES: usize = 2;
const MAX_OSC: usize = 4096;

pub trait Perform {
    /// A printable character.
    fn print(&mut self, c: char);
    /// A C0 control byte (BS, CR, LF, ...).
    fn execute(&mut self, byte: u8);
    /// `ESC [ <private> <params> <intermediates> <action>`.
    /// Empty parameters are passed as 0.
    fn csi(&mut self, params: &[u16], intermediates: &[u8], private: Option<u8>, action: u8);
    /// `ESC <intermediates> <byte>`.
    fn esc(&mut self, intermediates: &[u8], byte: u8);
    /// `ESC ] <data> BEL|ST`.
    fn osc(&mut self, data: &[u8]);
    /// `ESC _ <data> ST` (kitty graphics).
    fn apc(&mut self, _data: &[u8]) {}
}

/// Longest APC string kept (a big image sent in one piece).
const MAX_APC: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Ground,
    Escape,
    Csi,
    /// Malformed CSI: swallow bytes until the final byte.
    CsiIgnore,
    Osc,
    /// DCS / SOS / PM strings: ignored until ST.
    StringIgnore,
    /// APC string, collected into `osc` until ST.
    Apc,
}

pub struct Parser {
    state: State,
    params: [u16; MAX_PARAMS],
    param_count: usize,
    param_started: bool,
    intermediates: [u8; MAX_INTERMEDIATES],
    intermediate_count: usize,
    private: Option<u8>,
    osc: Vec<u8>,
    /// ESC seen inside an OSC/string: the next byte decides if it's ST.
    string_esc: bool,
    utf8: [u8; 4],
    utf8_len: usize,
    utf8_need: usize,
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

impl Parser {
    pub fn new() -> Self {
        Parser {
            state: State::Ground,
            params: [0; MAX_PARAMS],
            param_count: 0,
            param_started: false,
            intermediates: [0; MAX_INTERMEDIATES],
            intermediate_count: 0,
            private: None,
            osc: Vec::new(),
            string_esc: false,
            utf8: [0; 4],
            utf8_len: 0,
            utf8_need: 0,
        }
    }

    pub fn advance<P: Perform>(&mut self, perform: &mut P, bytes: &[u8]) {
        for &b in bytes {
            self.byte(perform, b);
        }
    }

    fn byte<P: Perform>(&mut self, p: &mut P, b: u8) {
        // A pending UTF-8 sequence is interrupted by any non-continuation byte.
        if self.utf8_need > 0 {
            if b & 0xC0 == 0x80 {
                self.utf8[self.utf8_len] = b;
                self.utf8_len += 1;
                if self.utf8_len == self.utf8_need {
                    let c = std::str::from_utf8(&self.utf8[..self.utf8_len])
                        .ok()
                        .and_then(|s| s.chars().next())
                        .unwrap_or('\u{FFFD}');
                    self.utf8_need = 0;
                    self.utf8_len = 0;
                    p.print(c);
                }
                return;
            }
            self.utf8_need = 0;
            self.utf8_len = 0;
            p.print('\u{FFFD}');
        }

        // CAN / SUB abort any sequence; ESC always starts a new one
        // (except inside strings, where it may be the start of ST).
        match b {
            0x18 | 0x1A => {
                self.state = State::Ground;
                return;
            }
            0x1B if !matches!(self.state, State::Osc | State::StringIgnore | State::Apc) => {
                self.enter_escape();
                return;
            }
            _ => {}
        }

        match self.state {
            State::Ground => self.ground(p, b),
            State::Escape => self.escape(p, b),
            State::Csi => self.csi(p, b),
            State::CsiIgnore => {
                if b < 0x20 {
                    p.execute(b);
                } else if (0x40..=0x7E).contains(&b) {
                    self.state = State::Ground;
                }
            }
            State::Osc => self.osc(p, b),
            State::Apc => {
                if self.string_esc {
                    self.string_esc = false;
                    if b == b'\\' {
                        p.apc(&self.osc);
                        self.osc.clear();
                        self.state = State::Ground;
                    } else {
                        self.osc.clear();
                        self.enter_escape();
                        self.escape(p, b);
                    }
                } else if b == 0x1B {
                    self.string_esc = true;
                } else if b == 0x07 {
                    p.apc(&self.osc);
                    self.osc.clear();
                    self.state = State::Ground;
                } else if self.osc.len() < MAX_APC {
                    self.osc.push(b);
                }
            }
            State::StringIgnore => {
                if self.string_esc {
                    self.string_esc = false;
                    if b != b'\\' {
                        // Not ST: treat as a fresh escape sequence.
                        self.enter_escape();
                        self.escape(p, b);
                    } else {
                        self.state = State::Ground;
                    }
                } else if b == 0x1B {
                    self.string_esc = true;
                } else if b == 0x07 {
                    self.state = State::Ground;
                }
            }
        }
    }

    fn enter_escape(&mut self) {
        self.state = State::Escape;
        self.intermediate_count = 0;
    }

    fn ground<P: Perform>(&mut self, p: &mut P, b: u8) {
        match b {
            0x00..=0x1F => p.execute(b),
            0x7F => {}
            0x20..=0x7E => p.print(b as char),
            _ => {
                let need = match b {
                    0xC2..=0xDF => 2,
                    0xE0..=0xEF => 3,
                    0xF0..=0xF4 => 4,
                    _ => 0,
                };
                if need == 0 {
                    p.print('\u{FFFD}');
                } else {
                    self.utf8[0] = b;
                    self.utf8_len = 1;
                    self.utf8_need = need;
                }
            }
        }
    }

    fn escape<P: Perform>(&mut self, p: &mut P, b: u8) {
        match b {
            0x00..=0x1F => p.execute(b),
            b'[' if self.intermediate_count == 0 => {
                self.state = State::Csi;
                self.params = [0; MAX_PARAMS];
                self.param_count = 0;
                self.param_started = false;
                self.intermediate_count = 0;
                self.private = None;
            }
            b']' if self.intermediate_count == 0 => {
                self.state = State::Osc;
                self.osc.clear();
                self.string_esc = false;
            }
            b'_' if self.intermediate_count == 0 => {
                self.state = State::Apc;
                self.osc.clear();
                self.string_esc = false;
            }
            b'P' | b'X' | b'^' if self.intermediate_count == 0 => {
                self.state = State::StringIgnore;
                self.string_esc = false;
            }
            0x20..=0x2F => {
                if self.intermediate_count < MAX_INTERMEDIATES {
                    self.intermediates[self.intermediate_count] = b;
                    self.intermediate_count += 1;
                }
            }
            0x30..=0x7E => {
                p.esc(&self.intermediates[..self.intermediate_count], b);
                self.state = State::Ground;
            }
            _ => self.state = State::Ground,
        }
    }

    fn csi<P: Perform>(&mut self, p: &mut P, b: u8) {
        match b {
            0x00..=0x1F => p.execute(b),
            b'0'..=b'9' => {
                if self.intermediate_count > 0 {
                    self.state = State::CsiIgnore;
                    return;
                }
                if !self.param_started {
                    self.param_started = true;
                    self.param_count = self.param_count.max(1);
                }
                let i = self.param_count - 1;
                if i < MAX_PARAMS {
                    let digit = (b - b'0') as u16;
                    self.params[i] = self.params[i].saturating_mul(10).saturating_add(digit);
                }
            }
            // ':' sub-parameters (e.g. 38:2:r:g:b) are treated like ';'.
            b';' | b':' => {
                if !self.param_started {
                    // Empty parameter before the separator counts as 0.
                    self.param_count = self.param_count.max(1);
                }
                self.param_count = (self.param_count + 1).min(MAX_PARAMS + 1);
                self.param_started = true;
                let i = self.param_count - 1;
                if i < MAX_PARAMS {
                    self.params[i] = 0;
                }
            }
            b'<'..=b'?' => {
                if self.param_count == 0 && self.private.is_none() {
                    self.private = Some(b);
                } else {
                    self.state = State::CsiIgnore;
                }
            }
            0x20..=0x2F => {
                if self.intermediate_count < MAX_INTERMEDIATES {
                    self.intermediates[self.intermediate_count] = b;
                    self.intermediate_count += 1;
                } else {
                    self.state = State::CsiIgnore;
                }
            }
            0x40..=0x7E => {
                let n = self.param_count.min(MAX_PARAMS);
                p.csi(
                    &self.params[..n],
                    &self.intermediates[..self.intermediate_count],
                    self.private,
                    b,
                );
                self.state = State::Ground;
            }
            _ => {}
        }
    }

    fn osc<P: Perform>(&mut self, p: &mut P, b: u8) {
        if self.string_esc {
            self.string_esc = false;
            p.osc(&self.osc);
            if b == b'\\' {
                self.state = State::Ground;
            } else {
                self.enter_escape();
                self.escape(p, b);
            }
            return;
        }
        match b {
            0x07 => {
                p.osc(&self.osc);
                self.state = State::Ground;
            }
            0x1B => self.string_esc = true,
            _ => {
                if self.osc.len() < MAX_OSC {
                    self.osc.push(b);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Log(Vec<String>);

    impl Perform for Log {
        fn print(&mut self, c: char) {
            self.0.push(format!("p{c}"));
        }
        fn execute(&mut self, b: u8) {
            self.0.push(format!("x{b:02x}"));
        }
        fn csi(&mut self, params: &[u16], inter: &[u8], private: Option<u8>, action: u8) {
            self.0.push(format!(
                "csi{:?}{:?}{:?}{}",
                params,
                inter,
                private.map(|b| b as char),
                action as char
            ));
        }
        fn esc(&mut self, inter: &[u8], b: u8) {
            self.0.push(format!("esc{:?}{}", inter, b as char));
        }
        fn osc(&mut self, data: &[u8]) {
            self.0.push(format!("osc{}", String::from_utf8_lossy(data)));
        }
    }

    fn run(bytes: &[u8]) -> Vec<String> {
        let mut log = Log::default();
        Parser::new().advance(&mut log, bytes);
        log.0
    }

    #[test]
    fn plain_text_and_controls() {
        assert_eq!(run(b"a\r\n"), ["pa", "x0d", "x0a"]);
    }

    #[test]
    fn csi_params_and_defaults() {
        assert_eq!(run(b"\x1b[1;31m"), ["csi[1, 31][]Nonem"]);
        assert_eq!(run(b"\x1b[m"), ["csi[][]Nonem"]);
        assert_eq!(run(b"\x1b[;5H"), ["csi[0, 5][]NoneH"]);
        assert_eq!(run(b"\x1b[?1049h"), ["csi[1049][]Some('?')h"]);
        assert_eq!(run(b"\x1b[2 q"), ["csi[2][32]Noneq"]);
    }

    #[test]
    fn osc_with_bel_and_st() {
        assert_eq!(run(b"\x1b]0;hi\x07"), ["osc0;hi"]);
        assert_eq!(run(b"\x1b]2;yo\x1b\\"), ["osc2;yo"]);
    }

    #[test]
    fn utf8_split_across_chunks() {
        let mut log = Log::default();
        let mut parser = Parser::new();
        let bytes = "ж".as_bytes();
        parser.advance(&mut log, &bytes[..1]);
        parser.advance(&mut log, &bytes[1..]);
        assert_eq!(log.0, ["pж"]);
    }

    #[test]
    fn invalid_utf8_is_replaced() {
        assert_eq!(run(&[0xC3, b'a']), ["p\u{FFFD}", "pa"]);
    }

    #[test]
    fn dcs_is_ignored() {
        assert_eq!(run(b"\x1bPq#0;1\x1b\\a"), ["pa"]);
    }

    #[test]
    fn esc_dispatch() {
        assert_eq!(run(b"\x1b7\x1b(B"), ["esc[]7", "esc[40]B"]);
    }
}
