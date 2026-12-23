//! The composer's text: several lines, a caret, a selection, undo.
//! Positions are byte offsets into the text. Pure; the view tells how
//! lines wrap (for ↑ and ↓).

use super::text::{self, Row};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    Start,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cut {
    Back,
    Forward,
    WordBack,
    WordForward,
    ToLineStart,
    ToLineEnd,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct State {
    text: String,
    caret: usize,
    anchor: usize,
}

#[derive(Default)]
pub struct Field {
    now: State,
    undo: Vec<State>,
    redo: Vec<State>,
    /// The last change was typing: more of it is the same undo step.
    typing: bool,
    /// Column kept while moving up and down, in pixels.
    goal: Option<f32>,
}

const MAX_UNDO: usize = 200;

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Field {
    pub fn text(&self) -> &str {
        &self.now.text
    }

    pub fn is_empty(&self) -> bool {
        self.now.text.is_empty()
    }

    pub fn caret(&self) -> usize {
        self.now.caret
    }

    pub fn selection(&self) -> Option<(usize, usize)> {
        let (a, b) = (self.now.anchor, self.now.caret);
        (a != b).then(|| (a.min(b), a.max(b)))
    }

    pub fn selected(&self) -> &str {
        self.selection().map_or("", |(a, b)| &self.now.text[a..b])
    }

    fn step(&mut self, typing: bool) {
        if !(typing && self.typing) {
            self.undo.push(self.now.clone());
            if self.undo.len() > MAX_UNDO {
                self.undo.remove(0);
            }
        }
        self.typing = typing;
        self.redo.clear();
        self.goal = None;
    }

    fn replace(&mut self, a: usize, b: usize, with: &str) {
        self.now.text.replace_range(a..b, with);
        self.now.caret = a + with.len();
        self.now.anchor = self.now.caret;
    }

    /// Typed or pasted text in place of the selection.
    pub fn insert(&mut self, s: &str) {
        let s = s.replace("\r\n", "\n").replace('\r', "\n");
        let one = s.chars().count() == 1 && self.selection().is_none();
        // A word is one step.
        self.step(one && !s.starts_with([' ', '\n']));
        let (a, b) = self.selection().unwrap_or((self.now.caret, self.now.caret));
        self.replace(a, b, &s);
    }

    /// Replaces a part (a menu's pick).
    pub fn put(&mut self, a: usize, b: usize, with: &str) {
        self.step(false);
        self.replace(a, b, with);
    }

    /// Text that is still being heard, in place of what was heard before:
    /// all of it is one step (`first` begins it).
    pub fn rewrite(&mut self, a: usize, b: usize, with: &str, first: bool) {
        if first {
            self.step(false);
        }
        self.replace(a, b, with);
    }

    /// All of it (history, an edited queued message).
    pub fn set(&mut self, s: &str) {
        self.step(false);
        let all = self.now.text.len();
        self.replace(0, all, s);
    }

    pub fn take(&mut self) -> String {
        let t = std::mem::take(&mut self.now.text);
        *self = Field::default();
        t
    }

    fn before(&self, at: usize) -> usize {
        self.now.text[..at]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn after(&self, at: usize) -> usize {
        self.now.text[at..]
            .chars()
            .next()
            .map_or(at, |c| at + c.len_utf8())
    }

    fn word_left(&self, mut at: usize) -> usize {
        let ch = |i: usize| self.now.text[i..].chars().next().unwrap_or(' ');
        while at > 0 && !is_word(ch(self.before(at))) {
            at = self.before(at);
        }
        while at > 0 && is_word(ch(self.before(at))) {
            at = self.before(at);
        }
        at
    }

    fn word_right(&self, mut at: usize) -> usize {
        let len = self.now.text.len();
        let ch = |i: usize| self.now.text[i..].chars().next().unwrap_or(' ');
        while at < len && !is_word(ch(at)) {
            at = self.after(at);
        }
        while at < len && is_word(ch(at)) {
            at = self.after(at);
        }
        at
    }

    fn target(&self, m: Move) -> usize {
        let (t, at) = (&self.now.text, self.now.caret);
        match m {
            Move::Left => self.before(at),
            Move::Right => self.after(at),
            Move::WordLeft => self.word_left(at),
            Move::WordRight => self.word_right(at),
            Move::LineStart => t[..at].rfind('\n').map_or(0, |i| i + 1),
            Move::LineEnd => t[at..].find('\n').map_or(t.len(), |i| at + i),
            Move::Start => 0,
            Move::End => t.len(),
        }
    }

    pub fn go(&mut self, m: Move, select: bool) {
        self.typing = false;
        self.goal = None;
        let to = match (self.selection(), m) {
            // Arrows leave a selection at its side.
            (Some((a, _)), Move::Left) if !select => a,
            (Some((_, b)), Move::Right) if !select => b,
            _ => self.target(m),
        };
        self.place(to, select);
    }

    /// Puts the caret at a byte offset.
    pub fn place(&mut self, at: usize, select: bool) {
        self.typing = false;
        let mut at = at.min(self.now.text.len());
        while !self.now.text.is_char_boundary(at) {
            at -= 1;
        }
        self.now.caret = at;
        if !select {
            self.now.anchor = at;
        }
    }

    pub fn select_word(&mut self, at: usize) {
        self.place(at, false);
        let len = self.now.text.len();
        let ch = |i: usize| self.now.text[i..].chars().next().unwrap_or(' ');
        let (mut a, mut b) = (self.now.caret, self.now.caret);
        while a > 0 && is_word(ch(self.before(a))) {
            a = self.before(a);
        }
        while b < len && is_word(ch(b)) {
            b = self.after(b);
        }
        self.now.anchor = a;
        self.now.caret = b;
    }

    pub fn select_all(&mut self) {
        self.typing = false;
        self.now.anchor = 0;
        self.now.caret = self.now.text.len();
    }

    pub fn cut(&mut self, c: Cut) {
        let at = self.now.caret;
        let (a, b) = self.selection().unwrap_or_else(|| match c {
            Cut::Back => (self.before(at), at),
            Cut::Forward => (at, self.after(at)),
            Cut::WordBack => (self.word_left(at), at),
            Cut::WordForward => (at, self.word_right(at)),
            Cut::ToLineStart => match self.target(Move::LineStart) {
                // At the start of a line: the line break before it.
                s if s == at => (self.before(at), at),
                s => (s, at),
            },
            Cut::ToLineEnd => match self.target(Move::LineEnd) {
                e if e == at => (at, self.after(at)),
                e => (at, e),
            },
        });
        if a == b {
            return;
        }
        self.step(false);
        self.replace(a, b, "");
    }

    pub fn undo(&mut self) {
        if let Some(s) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.now, s));
            self.typing = false;
        }
    }

    pub fn redo(&mut self) {
        if let Some(s) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.now, s));
            self.typing = false;
        }
    }

    /// One wrapped line up or down. False = there is none (history then).
    pub fn vertical(&mut self, rows: &[Row], down: bool, select: bool) -> bool {
        let (line, ch) = self.at_row(rows, self.now.caret);
        let to = if down {
            line + 1
        } else {
            match line.checked_sub(1) {
                Some(l) => l,
                None => return false,
            }
        };
        let (Some(here), Some(there)) = (rows.get(line), rows.get(to)) else {
            return false;
        };
        let x = self.goal.unwrap_or_else(|| text::x_of(here, ch));
        let at = self.of_row(rows, to, text::at_x(there, x));
        self.place(at, select);
        self.goal = Some(x);
        true
    }

    /// Where a byte offset shows: (wrapped line, char in it).
    pub fn at_row(&self, rows: &[Row], at: usize) -> (usize, usize) {
        let starts = self.starts(rows);
        let line = starts.iter().rposition(|s| *s <= at).unwrap_or(0);
        let from = starts.get(line).copied().unwrap_or(0).min(at);
        // The lines may be those of the text before this key.
        let from = self.now.text.floor_char_boundary(from);
        let ch = self.now.text[from..at].chars().count();
        let len = rows.get(line).map_or(0, |r| r.text().chars().count());
        (line, ch.min(len))
    }

    /// The byte offset of a char of a wrapped line.
    pub fn of_row(&self, rows: &[Row], line: usize, ch: usize) -> usize {
        let from = self.starts(rows).get(line).copied().unwrap_or(0);
        let from = self.now.text.floor_char_boundary(from);
        self.now.text[from..]
            .char_indices()
            .nth(ch)
            .map_or(self.now.text.len(), |(i, _)| from + i)
    }

    /// Byte offset where each wrapped line starts.
    fn starts(&self, rows: &[Row]) -> Vec<usize> {
        let mut at = 0;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(at);
            at += r.segs.iter().map(|s| s.text.len()).sum::<usize>();
            // What the wrap ate: the spaces, or the line break.
            match r.join {
                text::Join::Break => at += 1,
                text::Join::Space => {
                    let rest = self.now.text.as_bytes().get(at..).unwrap_or_default();
                    at += rest.iter().take_while(|b| b" \t".contains(b)).count();
                }
                text::Join::Word => {}
            }
        }
        out
    }

    /// The word at the caret when it starts with `mark` ("@src/ma"):
    /// (where it starts, what follows the mark).
    pub fn word_after(&self, mark: char) -> Option<(usize, &str)> {
        let head = &self.now.text[..self.now.caret];
        let from = head.rfind(char::is_whitespace).map_or(0, |i| {
            i + head[i..].chars().next().map_or(1, char::len_utf8)
        });
        let word = &head[from..];
        word.strip_prefix(mark).map(|w| (from, w))
    }
}

#[cfg(test)]
mod tests {
    use super::super::text::{Look, Run, width, wrap};
    use super::*;

    fn field(s: &str) -> Field {
        let mut f = Field::default();
        f.insert(s);
        f
    }

    #[test]
    fn typing_moves_and_cuts() {
        let mut f = field("привет big world");
        f.go(Move::WordLeft, false);
        assert_eq!(&f.text()[f.caret()..], "world");
        f.cut(Cut::WordBack);
        assert_eq!(f.text(), "привет world");
        f.go(Move::Start, false);
        f.go(Move::WordRight, true);
        assert_eq!(f.selected(), "привет");
        f.insert("hi");
        assert_eq!(f.text(), "hi world");
        f.go(Move::End, false);
        f.cut(Cut::ToLineStart);
        assert_eq!(f.text(), "");
    }

    #[test]
    fn undo_takes_back_words_not_letters() {
        let mut f = Field::default();
        for c in "one two".chars() {
            f.insert(&c.to_string());
        }
        f.undo();
        assert_eq!(f.text(), "one ");
        f.redo();
        assert_eq!(f.text(), "one two");
    }

    #[test]
    fn up_and_down_follow_the_wrapped_lines() {
        let look = Look::new(26.0, 0);
        let mut f = field("aaaa bbbb cccc\ndd");
        let max = width("aaaa bbbb", &look) + 1.0;
        let rows = wrap(&[Run::new(f.text(), look)], max);
        assert_eq!(rows.len(), 3);
        f.place(7, false); // in "bbbb"
        assert!(f.vertical(&rows, true, false));
        assert_eq!(f.at_row(&rows, f.caret()), (1, 4), "the end of cccc");
        assert!(f.vertical(&rows, true, false));
        assert_eq!(f.caret(), f.text().len());
        assert!(!f.vertical(&rows, true, false), "no line below");
        assert!(f.vertical(&rows, false, false));
        assert!(f.vertical(&rows, false, false));
        assert_eq!(f.caret(), 7, "the column comes back");
        for at in 0..=f.text().len() {
            let (l, c) = f.at_row(&rows, at);
            // The space a line ended with shows at its end.
            assert!(f.of_row(&rows, l, c) <= at + 1);
        }
    }

    #[test]
    fn menus_see_the_word_at_the_caret() {
        let mut f = field("look at @src/ma");
        assert_eq!(f.word_after('@'), Some((8, "src/ma")));
        f.put(8, f.caret(), "@src/main.rs ");
        assert_eq!(f.text(), "look at @src/main.rs ");
        assert_eq!(f.word_after('@'), None);
        assert_eq!(field("a@b").word_after('@'), None, "an address");
    }

    #[test]
    fn spaces_before_a_line_break_are_counted() {
        let look = Look::new(26.0, 0);
        let f = field("ab  \n\u{442}\u{435}\u{441}\u{442} \n\nz");
        let rows = wrap(&[Run::new(f.text(), look)], 9999.0);
        assert_eq!(rows.len(), 4);
        for (line, start) in [(0, 0), (1, 5), (2, 15), (3, 16)] {
            assert_eq!(f.at_row(&rows, start), (line, 0));
            assert_eq!(f.of_row(&rows, line, 0), start);
        }
    }

    #[test]
    fn lines_of_an_older_text_break_nothing() {
        let look = Look::new(26.0, 0);
        let old = wrap(&[Run::new("a\nbbb\nccccccc\nd", look)], 9999.0);
        let text = "\u{44f}\u{44f}\u{44f}\u{44f}\u{44f}";
        for n in 0..=5 {
            let mut f = field(&text[..2 * n]);
            for at in 0..=n {
                f.place(2 * at, false);
                f.vertical(&old, true, false);
                f.vertical(&old, false, false);
            }
            for line in 0..6 {
                let at = f.of_row(&old, line, 1);
                assert!(f.text().is_char_boundary(at));
            }
        }
    }
}
