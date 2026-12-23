//! How the host and the terminal talk: JSON in APC strings,
//! `ESC _ ringchat;<json> ESC \`, both ways. Host → terminal inside the
//! program's output, window → host inside its input. JSON escapes control
//! characters, so the payload never ends the string early.

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::model::{Input, Op};

/// What an APC string of ours starts with (after `ESC _`).
pub const PREFIX: &str = "ringchat;";

/// The host's question whether this terminal draws chats; one that does
/// answers with `Input::Hello`.
pub const QUERY: &str = "\x1b_ringchat;?\x1b\\";

pub fn encode(v: &impl Serialize) -> Vec<u8> {
    let json = serde_json::to_string(v).unwrap_or_default();
    format!("\x1b_{PREFIX}{json}\x1b\\").into_bytes()
}

/// The payload of an APC string, if it is one of ours.
pub fn decode<T: DeserializeOwned>(payload: &[u8]) -> Option<T> {
    serde_json::from_slice(payload).ok()
}

/// Ops of the same item's text in a row become one.
pub fn merge(ops: Vec<Op>) -> Vec<Op> {
    let mut out: Vec<Op> = Vec::with_capacity(ops.len());
    for op in ops {
        if let (Some(Op::Append { id: a, text: t }), Op::Append { id, text }) =
            (out.last_mut(), &op)
            && a == id
        {
            t.push_str(text);
            continue;
        }
        out.push(op);
    }
    out
}

/// What arrives at the host's terminal input.
#[derive(Clone, Debug, PartialEq)]
pub enum Typed {
    Input(Input),
    /// Text and Enter from a plain terminal or `ring send`.
    Line(String),
    /// Enter with nothing typed: the first choice of a question.
    Enter,
    /// Esc alone: refuse, or stop.
    Esc,
    /// Ctrl+C.
    Interrupt,
    /// Ctrl+D on an empty line.
    Eof,
    /// The text typed so far changed (a plain terminal echoes it).
    Echo(String),
}

/// Splits the host's input: our APC strings, and plain typing (a terminal
/// that can't draw chats, `ring send`, another agent's message).
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
    line: String,
    pasting: bool,
}

impl Decoder {
    /// Feeds bytes; `last` = nothing more waits, so a lone ESC is a key.
    pub fn feed(&mut self, bytes: &[u8], last: bool) -> Vec<Typed> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut echo = false;
        let mut at = 0;
        while at < self.buf.len() {
            let rest = &self.buf[at..];
            match rest[0] {
                0x1b => {
                    if let Some(body) = rest.strip_prefix(b"\x1b_") {
                        let Some(end) = body.windows(2).position(|w| w == b"\x1b\\") else {
                            break; // the rest is on its way
                        };
                        if let Some(p) = body[..end].strip_prefix(PREFIX.as_bytes())
                            && let Some(i) = decode::<Input>(p)
                        {
                            out.push(Typed::Input(i));
                        }
                        at += 2 + end + 2;
                    } else if let Some(body) = rest.strip_prefix(b"\x1b[") {
                        let Some(end) = body.iter().position(|b| (0x40..=0x7e).contains(b)) else {
                            break;
                        };
                        match &body[..=end] {
                            b"200~" => self.pasting = true,
                            b"201~" => self.pasting = false,
                            _ => {} // arrows and the like
                        }
                        at += 2 + end + 1;
                    } else if rest.len() == 1 && !last {
                        break;
                    } else {
                        if rest.len() == 1 {
                            out.push(Typed::Esc);
                        }
                        at += rest.len().min(2);
                    }
                }
                b'\r' | b'\n' if self.pasting => {
                    self.line.push('\n');
                    at += 1;
                }
                b'\r' | b'\n' => {
                    let line = std::mem::take(&mut self.line);
                    out.push(if line.trim().is_empty() {
                        Typed::Enter
                    } else {
                        Typed::Line(line)
                    });
                    echo = false;
                    at += 1;
                }
                0x03 => {
                    self.line.clear();
                    out.push(Typed::Interrupt);
                    at += 1;
                }
                0x04 if self.line.is_empty() => {
                    out.push(Typed::Eof);
                    at += 1;
                }
                0x7f | 0x08 => {
                    self.line.pop();
                    echo = true;
                    at += 1;
                }
                0x15 => {
                    self.line.clear();
                    echo = true;
                    at += 1;
                }
                b if b < 0x20 && b != b'\t' => at += 1,
                _ => {
                    let end = rest
                        .iter()
                        .position(|b| (*b < 0x20 && *b != b'\t') || *b == 0x7f)
                        .unwrap_or(rest.len());
                    let good = match std::str::from_utf8(&rest[..end]) {
                        Ok(s) => s.len(),
                        // A character cut in half by the read waits.
                        Err(e) if e.error_len().is_none() && end == rest.len() => e.valid_up_to(),
                        Err(e) => e.valid_up_to().max(1),
                    };
                    if good == 0 {
                        break;
                    }
                    self.line.push_str(&String::from_utf8_lossy(&rest[..good]));
                    echo = true;
                    at += good;
                }
            }
        }
        self.buf.drain(..at);
        if echo && !self.pasting {
            out.push(Typed::Echo(self.line.clone()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_round_trips_in_pieces() {
        let send = Input::Send {
            text: "привет\n\u{1b}[31m".into(),
            images: vec![],
            steer: false,
        };
        let bytes = encode(&send);
        let mut d = Decoder::default();
        let mut got = Vec::new();
        for b in &bytes {
            got.extend(d.feed(&[*b], false));
        }
        assert_eq!(got, vec![Typed::Input(send)]);
    }

    #[test]
    fn plain_typing_becomes_lines() {
        let mut d = Decoder::default();
        assert_eq!(
            d.feed("hiж".as_bytes(), true),
            vec![Typed::Echo("hiж".into())]
        );
        assert_eq!(
            d.feed(b"\x7f\r", true),
            vec![Typed::Line("hi".into())],
            "backspace, enter"
        );
        // A paste keeps its line breaks until Enter.
        assert_eq!(
            d.feed(b"\x1b[200~one\rtwo\x1b[201~\r", true),
            vec![Typed::Line("one\ntwo".into())]
        );
        assert_eq!(d.feed(b"\r", true), vec![Typed::Enter]);
        assert_eq!(d.feed(b"\x1b", true), vec![Typed::Esc]);
        assert_eq!(d.feed(b"\x1b[A", true), vec![], "arrows do nothing");
        assert_eq!(d.feed(b"\x03", true), vec![Typed::Interrupt]);
        assert_eq!(d.feed(b"\x04", true), vec![Typed::Eof]);
    }

    #[test]
    fn half_a_character_waits() {
        let mut d = Decoder::default();
        let b = "ж".as_bytes();
        assert_eq!(d.feed(&b[..1], true), vec![]);
        assert_eq!(d.feed(&b[1..], true), vec![Typed::Echo("ж".into())]);
        // Its other half never comes: typing goes on.
        let line = d.feed(b"\xd0\r", true);
        assert_eq!(line, vec![Typed::Line("ж\u{fffd}".into())]);
        assert_eq!(d.feed(b"\r", true), vec![Typed::Enter]);
    }

    #[test]
    fn appends_in_a_row_merge() {
        let a = |id: &str, t: &str| Op::Append {
            id: id.into(),
            text: t.into(),
        };
        let m = merge(vec![a("1", "a"), a("1", "b"), a("2", "c"), a("1", "d")]);
        assert_eq!(m, vec![a("1", "ab"), a("2", "c"), a("1", "d")]);
    }
}
