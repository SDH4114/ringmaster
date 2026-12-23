//! How `ring browse` and the terminal talk: JSON in APC strings,
//! `ESC _ ringweb;<json> ESC \`, both ways, like chats (`chat/wire.rs`).
//! Program → terminal inside its output, window → program inside its input.

use serde::{Deserialize, Serialize};

use super::notes::Note;
use super::view::Page;
use crate::chat::wire::decode;

/// What an APC string of ours starts with (after `ESC _`).
pub const PREFIX: &str = "ringweb;";

/// The program's question whether this terminal draws web pages; one that
/// does answers with `Input::Hello`.
pub const QUERY: &str = "\x1b_ringweb;?\x1b\\";

/// The program's state, for the terminal to draw.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Op {
    Show { page: Page },
    Close,
}

/// What the window tells the program.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Input {
    Hello,
    /// How the page stands now.
    State {
        url: String,
        title: String,
        loading: bool,
        back: bool,
        forward: bool,
    },
    /// A new note; the program numbers it.
    Note {
        note: Note,
    },
    Edit {
        id: u32,
        words: String,
    },
    Delete {
        id: u32,
    },
    Clear,
}

pub fn encode(v: &impl Serialize) -> Vec<u8> {
    let json = serde_json::to_string(v).unwrap_or_default();
    format!("\x1b_{PREFIX}{json}\x1b\\").into_bytes()
}

/// What arrives at the program's terminal input.
#[derive(Debug, PartialEq)]
pub enum Typed {
    Input(Input),
    /// Ctrl+C or Ctrl+D.
    Quit,
}

/// Splits the program's input: our APC strings and the keys that end it.
/// Anything else typed there means nothing.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

impl Decoder {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Typed> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut at = 0;
        while at < self.buf.len() {
            let rest = &self.buf[at..];
            if let Some(body) = rest.strip_prefix(b"\x1b_") {
                let Some(end) = body.windows(2).position(|w| w == b"\x1b\\") else {
                    break; // the rest is on its way
                };
                let ours = body[..end].strip_prefix(PREFIX.as_bytes());
                if let Some(i) = ours.and_then(decode::<Input>) {
                    out.push(Typed::Input(i));
                }
                at += 2 + end + 2;
            } else if rest == b"\x1b" {
                break; // maybe the start of one
            } else {
                if matches!(rest[0], 0x03 | 0x04) {
                    out.push(Typed::Quit);
                }
                at += 1;
            }
        }
        self.buf.drain(..at);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_arrives_in_pieces_among_typing() {
        let edit = Input::Edit {
            id: 3,
            words: "привет\n\u{1b}\\ done".into(),
        };
        let mut bytes = b"ls\r\x1b[A".to_vec();
        bytes.extend(encode(&edit));
        bytes.push(3);
        let mut d = Decoder::default();
        let got: Vec<Typed> = bytes.iter().flat_map(|b| d.feed(&[*b])).collect();
        assert_eq!(got, vec![Typed::Input(edit), Typed::Quit]);
    }

    #[test]
    fn the_answer_to_the_question_is_read() {
        let mut d = Decoder::default();
        assert_eq!(
            d.feed(&encode(&Input::Hello)),
            vec![Typed::Input(Input::Hello)]
        );
        // Another program's APC string is skipped whole.
        assert_eq!(d.feed(b"\x1b_Gi=1;OK\x1b\\"), vec![]);
    }
}
