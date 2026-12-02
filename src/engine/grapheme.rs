//! Grapheme clusters in one cell: a letter with combining marks (e +
//! U+0301), emoji joined with ZWJ (families, professions), flags (two
//! regional indicators), skin tones, emoji presentation (U+FE0F) and
//! kitty's unicode placeholders (U+10EEEE + diacritics).
//!
//! A cell holds one `char`, so a cluster of several is stored here once
//! and the cell holds a stand-in from Unicode plane 16 (U+100000 up,
//! private use that programs practically never print). Scrolling,
//! reflow, inserting and deleting characters then work unchanged; only
//! code that turns cells into text or pixels asks for the cluster.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Stand-ins: U+100000..=U+10DFFF (kitty's U+10EEEE stays out of it).
const FIRST: u32 = 0x10_0000;
const LAST: u32 = 0x10_DFFF;

pub const ZWJ: char = '\u{200D}';
/// Kitty graphics: a cell that shows part of an image.
pub const PLACEHOLDER: char = '\u{10EEEE}';

#[derive(Default)]
struct Table {
    by_text: HashMap<Box<str>, char>,
    texts: Vec<Box<str>>,
}

fn table() -> &'static Mutex<Table> {
    static TABLE: OnceLock<Mutex<Table>> = OnceLock::new();
    TABLE.get_or_init(Mutex::default)
}

/// The stand-in for cluster `text` (of two or more chars). None when the
/// table is full: the caller keeps the first char.
pub fn intern(text: &str) -> Option<char> {
    let mut t = table().lock().ok()?;
    if let Some(&c) = t.by_text.get(text) {
        return Some(c);
    }
    let n = t.texts.len() as u32;
    if FIRST + n > LAST {
        return None;
    }
    let c = char::from_u32(FIRST + n)?;
    t.texts.push(text.into());
    t.by_text.insert(text.into(), c);
    Some(c)
}

/// The cluster a stand-in holds (None for any other char).
pub fn cluster(c: char) -> Option<String> {
    let n = c as u32;
    if !(FIRST..=LAST).contains(&n) {
        return None;
    }
    let t = table().lock().ok()?;
    t.texts.get((n - FIRST) as usize).map(|s| s.to_string())
}

/// Appends what cell char `c` shows: its cluster, or itself.
pub fn push(out: &mut String, c: char) {
    match cluster(c) {
        Some(s) => out.push_str(&s),
        None => out.push(c),
    }
}

/// The text of cell char `c`.
pub fn text(c: char) -> String {
    cluster(c).unwrap_or_else(|| c.to_string())
}

/// The cluster's first char (its base): what fonts are picked by.
pub fn base(c: char) -> char {
    cluster(c).and_then(|s| s.chars().next()).unwrap_or(c)
}

fn regional(c: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)
}

fn skin_tone(c: char) -> bool {
    ('\u{1F3FB}'..='\u{1F3FF}').contains(&c)
}

/// Whether `c` continues the cluster `prev` (UAX #29's rules that
/// matter in a terminal): marks and other zero-width chars, anything
/// after a ZWJ, a flag's second regional indicator, a skin tone after an
/// emoji.
pub fn joins(prev: &str, c: char) -> bool {
    let Some(last) = prev.chars().last() else {
        return false;
    };
    if last == ZWJ {
        return true;
    }
    if c == ZWJ || c.width() == Some(0) {
        return true;
    }
    if regional(c) {
        return prev.chars().all(regional) && prev.chars().count() % 2 == 1;
    }
    if skin_tone(c) {
        return prev.chars().next().is_some_and(super::emoji::is_emoji);
    }
    false
}

/// Columns a cluster takes: 2 for wide chars and emoji sequences
/// (U+FE0F, flags, ZWJ), else 1.
pub fn width(text: &str) -> usize {
    if text.contains('\u{FE0F}') {
        return 2;
    }
    text.width().clamp(1, 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interns_once_and_reads_back() {
        let a = intern("e\u{301}").unwrap();
        assert_eq!(intern("e\u{301}"), Some(a));
        assert_eq!(cluster(a).as_deref(), Some("e\u{301}"));
        assert_eq!(base(a), 'e');
        assert_eq!(cluster('x'), None);
        assert_eq!(text('x'), "x");
        assert_eq!(
            cluster(PLACEHOLDER),
            None,
            "kitty's placeholder is not a stand-in"
        );
    }

    #[test]
    fn join_rules() {
        assert!(joins("e", '\u{301}'), "combining mark");
        assert!(joins("👩", ZWJ));
        assert!(joins("👩\u{200D}", '💻'), "after a ZWJ");
        assert!(joins("🇺", '🇸'), "second regional indicator");
        assert!(!joins("🇺🇸", '🇩'), "a third starts a new flag");
        assert!(joins("👍", '\u{1F3FD}'), "skin tone after an emoji");
        assert!(!joins("a", '\u{1F3FD}'));
        assert!(joins("❤", '\u{FE0F}'));
        assert!(!joins("a", 'b'));
        assert!(!joins("", '\u{301}'));
    }

    #[test]
    fn widths() {
        assert_eq!(width("e\u{301}"), 1);
        assert_eq!(width("❤\u{FE0F}"), 2);
        assert_eq!(width("🇺🇸"), 2);
        assert_eq!(width("👩\u{200D}💻"), 2);
        assert_eq!(width("👍\u{1F3FD}"), 2);
    }
}
