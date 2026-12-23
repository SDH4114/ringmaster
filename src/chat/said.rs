//! What a person's message is made of: their own words, quoted lines, and
//! blocks of text from somewhere else (a long paste, a terminal). The
//! agent gets it all as Markdown.

use serde::{Deserialize, Serialize};

use crate::agenttask::fence_for;

/// Text that goes with a message, beside the words.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Piece {
    /// Where it is from ("" = it was pasted).
    pub name: String,
    pub text: String,
}

const PASTED: &str = "Pasted text";

impl Piece {
    pub fn name(&self) -> &str {
        match self.name.as_str() {
            "" => PASTED,
            n => n,
        }
    }
}

/// "1 line", "120 lines".
pub fn lines(text: &str) -> String {
    match text.lines().count() {
        1 => "1 line".into(),
        n => format!("{n} lines"),
    }
}

/// Would a paste fill the message field?
pub fn is_long(text: &str) -> bool {
    text.lines().count() > 20 || text.len() > 2000
}

/// The message: the pieces, then the words about them.
pub fn joined(pieces: &[Piece], words: &str) -> String {
    let words = words.trim();
    if let [p] = pieces
        && p.name.is_empty()
        && words.is_empty()
    {
        // A message that was written somewhere else.
        return p.text.trim().to_string();
    }
    let mut blocks = Vec::new();
    for p in pieces {
        let text = p.text.trim_matches(['\n', '\r']);
        let f = fence_for(text);
        blocks.push(format!("{}:\n{f}text\n{text}\n{f}", p.name()));
    }
    if !words.is_empty() {
        // A command has to come first.
        let at = if words.starts_with('/') {
            0
        } else {
            blocks.len()
        };
        blocks.insert(at, words.to_string());
    }
    blocks.join("\n\n")
}

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Words(String),
    /// Lines that began with ">".
    Quote(String),
    Block {
        /// The line before it, if it ends with a colon.
        name: String,
        lang: String,
        text: String,
    },
}

/// Of a command's output an agent gets at most so much: the end.
const OUTPUT: usize = 24_000;

/// What a command printed, below the line it was typed in: a long one
/// keeps that line and its end.
pub fn output(text: &str) -> String {
    let (typed, rest) = text.split_once('\n').unwrap_or((text, ""));
    if text.len() <= OUTPUT || rest.is_empty() {
        return text.to_string();
    }
    let typed: String = typed.chars().take(1000).collect();
    let rest = crate::agenttask::transcript_tail(rest, OUTPUT);
    format!("{typed}\n{rest}")
}

/// A name for a command's output (`text`, with its prompt). `ran`: the
/// title the shell gave it, which counts only if that is what was typed.
pub fn output_name(ran: &str, text: &str) -> String {
    let ran = ran.trim();
    if ran.is_empty() || !text.lines().take(4).any(|l| l.contains(ran)) {
        return "Terminal output".into();
    }
    format!("Output of {}", short(ran, 50))
}

/// `s` in at most `n` characters.
pub fn short(s: &str, n: usize) -> String {
    let fits = |s: &str| s.chars().count() <= n;
    if fits(s) {
        s.to_string()
    } else {
        crate::cut::cut(s, fits)
    }
}

/// How many backticks open or close a block here.
fn ticks(line: &str) -> usize {
    let n = line.trim_start().chars().take_while(|c| *c == '`').count();
    if n < 3 { 0 } else { n }
}

/// Takes the last line of the words off when it names the next block.
fn take_name(parts: &mut Vec<Part>) -> String {
    let Some(Part::Words(t)) = parts.last_mut() else {
        return String::new();
    };
    let at = t.rfind('\n').map_or(0, |i| i + 1);
    let Some(name) = t[at..].trim().strip_suffix(':') else {
        return String::new();
    };
    if name.is_empty() || name.chars().count() > 160 {
        return String::new();
    }
    let name = name.to_string();
    t.truncate(at);
    if t.trim().is_empty() {
        parts.pop();
    }
    name
}

pub fn parts(text: &str) -> Vec<Part> {
    let mut out: Vec<Part> = Vec::new();
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        let open = ticks(l);
        if open > 0 {
            let name = take_name(&mut out);
            let info = l.trim_start().trim_start_matches('`');
            let lang = info.split_whitespace().next().unwrap_or("").to_string();
            let closes = |l: &str| ticks(l) >= open && l.trim().chars().all(|c| c == '`');
            let body: Vec<&str> = lines.by_ref().take_while(|l| !closes(l)).collect();
            let text = body.join("\n");
            out.push(Part::Block { name, lang, text });
            continue;
        }
        let quoted = l.strip_prefix("> ").or((l == ">").then_some(""));
        let line = quoted.unwrap_or(l);
        match (out.last_mut(), quoted.is_some()) {
            (Some(Part::Quote(t)), true) | (Some(Part::Words(t)), false) => {
                t.push('\n');
                t.push_str(line);
            }
            (_, true) => out.push(Part::Quote(line.to_string())),
            (_, false) => out.push(Part::Words(line.to_string())),
        }
    }
    // Empty lines around a quote or a block are there for the agent.
    for p in &mut out {
        if let Part::Words(t) = p {
            *t = t.trim_matches('\n').to_string();
        }
    }
    out.retain(|p| !matches!(p, Part::Words(t) | Part::Quote(t) if t.trim().is_empty()));
    out
}

/// A sent message taken apart again, to change it: what came with it, and
/// the words.
pub fn apart(text: &str) -> (Vec<Piece>, String) {
    let (mut pieces, mut words) = (Vec::new(), Vec::new());
    for p in parts(text) {
        match p {
            Part::Block { name, lang, text } if lang == "text" && !name.is_empty() => {
                let name = if name == PASTED { String::new() } else { name };
                pieces.push(Piece { name, text });
            }
            Part::Block { name, lang, text } => {
                let f = fence_for(&text);
                let name = if name.is_empty() { name } else { name + ":\n" };
                words.push(format!("{name}{f}{lang}\n{text}\n{f}"));
            }
            Part::Quote(t) => {
                let lines = t.lines().map(|l| match l {
                    "" => ">".to_string(),
                    l => format!("> {l}"),
                });
                words.push(lines.collect::<Vec<_>>().join("\n"));
            }
            Part::Words(t) => words.push(t),
        }
    }
    if pieces.is_empty() {
        // Exactly as it was written.
        return (pieces, text.to_string());
    }
    (pieces, words.join("\n\n"))
}

/// A message in one line: its words, else the names of what it is about.
pub fn brief(text: &str) -> String {
    let (pieces, words) = apart(text);
    match words.is_empty() {
        true => pieces
            .iter()
            .map(Piece::name)
            .collect::<Vec<_>>()
            .join(", "),
        false => words.split_whitespace().collect::<Vec<_>>().join(" "),
    }
}

/// The start of a long text, and how many lines it has (0: it was cut
/// inside of one).
pub fn head(text: &str) -> (&str, usize) {
    let mut all = text.lines().count();
    let mut end = text.len();
    if all > 16 {
        end = text.match_indices('\n').nth(11).map_or(end, |(i, _)| i);
    }
    if end > 1600 {
        all = 0;
        end = text.floor_char_boundary(1200);
        let space = text[..end].rfind(char::is_whitespace);
        end = space.filter(|i| *i > 900).unwrap_or(end);
    }
    (text[..end].trim_end(), all)
}

/// A message's first line of its own: its words, else what they are about.
pub fn title(text: &str) -> String {
    let parts = parts(text);
    let words = parts.iter().find_map(|p| match p {
        Part::Words(t) => Some(t.as_str()),
        _ => None,
    });
    let other = parts.iter().map(|p| match p {
        Part::Words(t) | Part::Quote(t) => t.as_str(),
        Part::Block { name, text, .. } if name.is_empty() => text.as_str(),
        Part::Block { name, .. } => name.as_str(),
    });
    let mut lines = words.into_iter().chain(other).flat_map(str::lines);
    let line = lines.find(|l| !l.trim().is_empty());
    line.unwrap_or("").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(name: &str, text: &str) -> Piece {
        Piece {
            name: name.into(),
            text: text.into(),
        }
    }

    fn block(name: &str, text: &str) -> Part {
        Part::Block {
            name: name.into(),
            lang: "text".into(),
            text: text.into(),
        }
    }

    fn words(t: &str) -> Part {
        Part::Words(t.into())
    }

    #[test]
    fn a_message_and_its_pieces_come_back_as_parts() {
        let log = piece("Output of npm test", "1 failed\n\n  greets\n");
        let text = joined(&[log.clone(), piece("", "a\nb")], " Why? ");
        assert_eq!(
            text,
            "Output of npm test:\n```text\n1 failed\n\n  greets\n```\n\nPasted text:\n```text\na\nb\n```\n\nWhy?"
        );
        assert_eq!(
            parts(&text),
            [
                block("Output of npm test", "1 failed\n\n  greets"),
                block("Pasted text", "a\nb"),
                words("Why?"),
            ]
        );
        assert_eq!(title(&text), "Why?");
        assert_eq!(
            title(&joined(std::slice::from_ref(&log), "")),
            "Output of npm test"
        );
        // A command comes first, else the agent doesn't see one.
        assert!(joined(&[log], "/review it").starts_with("/review it\n\nOutput"));
        // Only pasted: that is the message.
        assert_eq!(
            joined(&[piece("", "Do this.\nThen that.\n")], ""),
            "Do this.\nThen that."
        );
        assert_eq!(joined(&[], "hi"), "hi");
    }

    #[test]
    fn an_output_is_named_by_its_command() {
        let text = "~/app main ❯ npm test\n1 failed\n  greets";
        assert_eq!(output_name("npm test", text), "Output of npm test");
        // A title that isn't what was typed says nothing.
        assert_eq!(output_name("~/app", "$ ls\na"), "Terminal output");
        assert_eq!(output_name("", text), "Terminal output");
        let long = format!("cargo test {}", "very_long_name ".repeat(9));
        let name = output_name(&long, &format!("$ {long}\nok"));
        assert!(
            name.starts_with("Output of cargo test") && name.ends_with('…'),
            "{name}"
        );
        assert!(name.chars().count() <= 60);
        assert_eq!(output(text), text);
        let lines: String = (0..9000).map(|i| format!("line {i}\n")).collect();
        let cut = output(&format!("$ make\n{lines}"));
        assert!(cut.starts_with("$ make\n[earlier output left out]\nline "));
        assert!(cut.ends_with("line 8999") && cut.len() < OUTPUT + 200);
    }

    #[test]
    fn a_sent_message_comes_apart_again() {
        let two = vec![piece("Output of npm test", "1 failed"), piece("", "a\n\nb")];
        for words in ["", "Why?", "Look:\n\n> a\n>\n> b\n\nand\nthis"] {
            let (pieces, rest) = apart(&joined(&two, words));
            assert_eq!((pieces, rest.as_str()), (two.clone(), words));
        }
        assert_eq!(brief(&joined(&two, "Why\nso?")), "Why so?");
        assert_eq!(brief(&joined(&two, "")), "Output of npm test, Pasted text");
        // The person's own code blocks are words.
        let own = "Like this:\n```rust\nfn a() {}\n```\n  ok?  ";
        assert_eq!(apart(own), (Vec::new(), own.to_string()));
        let (pieces, rest) = apart(&joined(&two[..1], own));
        assert_eq!(pieces, two[..1]);
        assert_eq!(rest, "Like this:\n```rust\nfn a() {}\n```\n\n  ok?");
        assert_eq!(brief(""), "");
    }

    #[test]
    fn code_with_fences_inside_stays_one_block() {
        let md = "Look:\n```sh\nls\n```\ndone";
        let text = joined(&[piece("notes.md", md)], "Fix it");
        assert!(text.contains("````text\n"), "{text}");
        assert_eq!(parts(&text), [block("notes.md", md), words("Fix it")]);
        // One that never ends.
        let open = parts("See\n```rust\nfn a() {}");
        assert_eq!(open[0], words("See"));
        assert!(matches!(&open[1], Part::Block { name, lang, text }
            if name.is_empty() && lang == "rust" && text == "fn a() {}"));
    }

    #[test]
    fn quoted_lines_are_parts_of_a_message() {
        let quote = |t: &str| Part::Quote(t.into());
        assert_eq!(parts("hi\nthere"), [words("hi\nthere")]);
        assert_eq!(
            parts("Look:\n> a\n>\n> b\n\nWhy?"),
            [words("Look:"), quote("a\n\nb"), words("Why?")]
        );
        assert_eq!(parts("> only"), [quote("only")]);
        assert!(parts("").is_empty());
        // Not a quote.
        assert_eq!(parts("a > b\n>c").len(), 1);
    }

    #[test]
    fn a_message_is_named_by_its_own_words() {
        assert_eq!(title("  Fix it\nplease"), "Fix it");
        assert_eq!(title("> a quote\n>\n> more\n\nWhy?"), "Why?");
        assert_eq!(title("> only a quote"), "only a quote");
        assert_eq!(title("```\nfn a()\n```"), "fn a()");
        assert_eq!(title(" \n"), "");
    }

    #[test]
    fn long_texts_show_their_start() {
        let many: String = (1..=40).map(|i| format!("line {i}\n")).collect();
        let (start, all) = head(&many);
        assert_eq!((start.lines().count(), all), (12, 40));
        assert!(is_long(&many));
        let few = "a\nb\nc";
        assert_eq!(head(few), (few, 3));
        assert!(!is_long(few));
        // One paragraph without line breaks, not cut inside a word.
        let long = "слово ".repeat(400);
        let (start, all) = head(&long);
        assert!(start.len() <= 1200 && start.ends_with("слово"), "{start}");
        assert_eq!(all, 0);
        assert!(is_long(&long));
        assert_eq!(head(""), ("", 0));
    }
}
