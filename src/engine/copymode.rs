//! Copy mode (Herdr's / tmux's): move a cursor through the screen and
//! scrollback with vi keys, select, search and copy, while the program
//! keeps running. Pure: works on a Term; the window feeds it keys.
//!
//! h j k l / arrows, w b e (words), W B E (WORDS), 0 ^ $, g G, H M L,
//! { }, Ctrl+U/D (half page), Ctrl+B/F, PageUp/PageDown, v / Space
//! (select), V (select lines), y / Enter (copy and leave), / ? (search
//! forward/backward), n N (repeat), Esc (clear selection or search,
//! then leave), q (leave).

use super::grid::{Point, Selection, Term};
use super::search;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    Char(char),
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Escape,
    Backspace,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    Exit,
    /// Copy this text and leave.
    Copy(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Select {
    None,
    Chars(Point),
    /// Line selection from this line.
    Lines(usize),
}

pub struct CopyMode {
    pub cursor: Point,
    select: Select,
    /// The search being typed (`/` or `?`), and whether it goes forward.
    typing: Option<(String, bool)>,
    last_search: Option<(String, bool)>,
    /// Word separators (for w/b/e), from the config.
    separators: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Class {
    Space,
    Word,
    Punct,
}

impl CopyMode {
    /// Starts at the terminal's cursor.
    pub fn new(term: &Term, separators: &str) -> CopyMode {
        let (x, y) = term.cursor_point();
        let line = term.scrollback_len() + y;
        CopyMode {
            cursor: Point { line, col: x },
            select: Select::None,
            typing: None,
            last_search: None,
            separators: separators.to_string(),
        }
    }

    /// What to show in the pane's corner.
    pub fn label(&self) -> String {
        if let Some((q, fwd)) = &self.typing {
            return format!("{}{q}", if *fwd { '/' } else { '?' });
        }
        match self.select {
            Select::None => "COPY".into(),
            Select::Chars(_) => "COPY · VISUAL".into(),
            Select::Lines(_) => "COPY · VISUAL LINE".into(),
        }
    }

    pub fn key(&mut self, term: &mut Term, key: Key, ctrl: bool) -> Outcome {
        let last = term.total_lines().saturating_sub(1);
        self.cursor.line = self.cursor.line.min(last);
        if let Some((query, forward)) = &mut self.typing {
            match key {
                Key::Escape => self.typing = None,
                Key::Enter => {
                    let (q, fwd) = (query.clone(), *forward);
                    self.typing = None;
                    if !q.is_empty() {
                        self.last_search = Some((q.clone(), fwd));
                        self.find(term, &q, fwd);
                    }
                }
                Key::Backspace => {
                    query.pop();
                }
                Key::Char(c) => query.push(c),
                _ => {}
            }
            return Outcome::Stay;
        }
        if let (Key::Char(k @ ('w' | 'W' | 'b' | 'B' | 'e' | 'E')), false) = (key, ctrl) {
            let big = k.is_uppercase();
            let at = self.cursor;
            self.cursor = match k.to_ascii_lowercase() {
                'w' => self.word_start(term, at, big),
                'b' => self.word_back(term, at, big),
                _ => self.word_end(term, at, big),
            };
            term.reveal_line(self.cursor.line);
            self.update_selection(term);
            return Outcome::Stay;
        }
        let rows = term.rows();
        let page = |n: usize| n.max(1);
        let c = &mut self.cursor;
        match (key, ctrl) {
            (Key::Char('u'), true) => c.line = c.line.saturating_sub(page(rows / 2)),
            (Key::Char('d'), true) => c.line = (c.line + page(rows / 2)).min(last),
            (Key::Char('b'), true) | (Key::PageUp, _) => c.line = c.line.saturating_sub(page(rows)),
            (Key::Char('f'), true) | (Key::PageDown, _) => c.line = (c.line + page(rows)).min(last),
            (_, true) => return Outcome::Stay,
            (Key::Char('h') | Key::Left, _) => c.col = c.col.saturating_sub(1),
            (Key::Char('l') | Key::Right, _) => c.col = (c.col + 1).min(term.cols() - 1),
            (Key::Char('k') | Key::Up, _) => c.line = c.line.saturating_sub(1),
            (Key::Char('j') | Key::Down, _) => c.line = (c.line + 1).min(last),
            (Key::Char('0') | Key::Home, _) => c.col = 0,
            (Key::Char('^'), _) => c.col = first_non_blank(term, c.line),
            (Key::Char('$') | Key::End, _) => c.col = last_non_blank(term, c.line),
            (Key::Char('g'), _) => *c = Point { line: 0, col: 0 },
            (Key::Char('G'), _) => *c = Point { line: last, col: 0 },
            (Key::Char('H'), _) => c.line = term.view_to_line(0),
            (Key::Char('M'), _) => c.line = term.view_to_line(rows / 2),
            (Key::Char('L'), _) => c.line = term.view_to_line(rows - 1),
            (Key::Char('{'), _) => c.line = blank_line(term, c.line, false),
            (Key::Char('}'), _) => c.line = blank_line(term, c.line, true),
            (Key::Char('v' | ' '), _) => {
                self.select = match self.select {
                    Select::Chars(_) => Select::None,
                    _ => Select::Chars(*c),
                };
            }
            (Key::Char('V'), _) => {
                self.select = match self.select {
                    Select::Lines(_) => Select::None,
                    _ => Select::Lines(c.line),
                };
            }
            (Key::Char('y') | Key::Enter, _) => {
                self.update_selection(term);
                let text = term.selection_text();
                term.selection = None;
                return match text {
                    Some(t) if !t.is_empty() => Outcome::Copy(t),
                    _ => Outcome::Exit,
                };
            }
            (Key::Char('/'), _) => self.typing = Some((String::new(), true)),
            (Key::Char('?'), _) => self.typing = Some((String::new(), false)),
            (Key::Char(n @ ('n' | 'N')), _) => {
                if let Some((q, fwd)) = self.last_search.clone() {
                    self.find(term, &q, if n == 'n' { fwd } else { !fwd });
                }
            }
            (Key::Escape, _) => {
                if self.select != Select::None {
                    self.select = Select::None;
                } else {
                    term.selection = None;
                    return Outcome::Exit;
                }
            }
            (Key::Char('q'), _) => {
                term.selection = None;
                return Outcome::Exit;
            }
            _ => {}
        }
        self.cursor.col = self.cursor.col.min(term.cols() - 1);
        term.reveal_line(self.cursor.line);
        self.update_selection(term);
        Outcome::Stay
    }

    fn update_selection(&self, term: &mut Term) {
        let cols = term.cols();
        term.selection = match self.select {
            Select::None => None,
            Select::Chars(anchor) => Some(Selection {
                anchor,
                head: self.cursor,
            }),
            Select::Lines(from) => {
                let (a, b) = (from.min(self.cursor.line), from.max(self.cursor.line));
                Some(Selection {
                    anchor: Point { line: a, col: 0 },
                    head: Point {
                        line: b,
                        col: cols - 1,
                    },
                })
            }
        };
    }

    /// Moves to the next (or previous) match, wrapping around.
    fn find(&mut self, term: &Term, query: &str, forward: bool) {
        let spans = search::find_all(term, query);
        let at = self.cursor;
        let next = if forward {
            spans
                .iter()
                .find(|s| s.start > at)
                .or_else(|| spans.first())
        } else {
            spans
                .iter()
                .rev()
                .find(|s| s.start < at)
                .or_else(|| spans.last())
        };
        if let Some(s) = next {
            self.cursor = s.start;
        }
    }

    fn class(&self, c: char, big: bool) -> Class {
        if c.is_whitespace() || c == '\0' {
            Class::Space
        } else if big || !self.separators.contains(c) {
            Class::Word
        } else {
            Class::Punct
        }
    }

    fn at(&self, term: &Term, p: Point, big: bool) -> Class {
        self.class(char_at(term, p), big)
    }

    fn word_start(&self, term: &Term, p: Point, big: bool) -> Point {
        let start = self.at(term, p, big);
        let mut q = p;
        // Off the current word...
        while let Some(n) = next(term, q) {
            q = n;
            if n.line != p.line || self.at(term, n, big) != start {
                break;
            }
        }
        // ...then over blanks (a line break counts as one).
        while self.at(term, q, big) == Class::Space {
            match next(term, q) {
                Some(n) => q = n,
                None => break,
            }
        }
        q
    }

    fn word_end(&self, term: &Term, p: Point, big: bool) -> Point {
        let mut q = next(term, p).unwrap_or(p);
        while self.at(term, q, big) == Class::Space {
            match next(term, q) {
                Some(n) => q = n,
                None => return q,
            }
        }
        let class = self.at(term, q, big);
        while let Some(n) = next(term, q) {
            if n.line != q.line || self.at(term, n, big) != class {
                break;
            }
            q = n;
        }
        q
    }

    fn word_back(&self, term: &Term, p: Point, big: bool) -> Point {
        let mut q = prev(term, p).unwrap_or(p);
        while self.at(term, q, big) == Class::Space {
            match prev(term, q) {
                Some(n) => q = n,
                None => return q,
            }
        }
        let class = self.at(term, q, big);
        while let Some(n) = prev(term, q) {
            if n.line != q.line || self.at(term, n, big) != class {
                break;
            }
            q = n;
        }
        q
    }
}

fn char_at(term: &Term, p: Point) -> char {
    term.line(p.line)
        .cells
        .get(p.col)
        .map_or(' ', |c| super::grapheme::base(c.c))
}

fn next(term: &Term, p: Point) -> Option<Point> {
    if p.col + 1 < term.cols() {
        Some(Point {
            col: p.col + 1,
            ..p
        })
    } else if p.line + 1 < term.total_lines() {
        Some(Point {
            line: p.line + 1,
            col: 0,
        })
    } else {
        None
    }
}

fn prev(term: &Term, p: Point) -> Option<Point> {
    if p.col > 0 {
        Some(Point {
            col: p.col - 1,
            ..p
        })
    } else if p.line > 0 {
        Some(Point {
            line: p.line - 1,
            col: term.cols() - 1,
        })
    } else {
        None
    }
}

fn first_non_blank(term: &Term, line: usize) -> usize {
    let cells = &term.line(line).cells;
    cells.iter().position(|c| !c.c.is_whitespace()).unwrap_or(0)
}

fn last_non_blank(term: &Term, line: usize) -> usize {
    let cells = &term.line(line).cells;
    cells
        .iter()
        .rposition(|c| !c.c.is_whitespace())
        .unwrap_or(0)
}

fn is_blank(term: &Term, line: usize) -> bool {
    term.line(line).cells.iter().all(|c| c.c.is_whitespace())
}

/// The next (or previous) blank line, or the last (first) line.
fn blank_line(term: &Term, from: usize, forward: bool) -> usize {
    let last = term.total_lines() - 1;
    if forward {
        (from + 1..=last)
            .find(|&l| is_blank(term, l))
            .unwrap_or(last)
    } else {
        (0..from).rev().find(|&l| is_blank(term, l)).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::parser::Parser;

    fn term(text: &str) -> Term {
        let mut t = Term::new(20, 4, 100);
        Parser::new().advance(&mut t, text.as_bytes());
        t
    }

    fn keys(m: &mut CopyMode, t: &mut Term, ks: &str) -> Outcome {
        let mut out = Outcome::Stay;
        for c in ks.chars() {
            let k = match c {
                '\n' => Key::Enter,
                '\x1b' => Key::Escape,
                c => Key::Char(c),
            };
            out = m.key(t, k, false);
        }
        out
    }

    #[test]
    fn moves_selects_and_copies() {
        let mut t = term("one two-three\r\nfour five\r\n\r\nlast");
        let mut m = CopyMode::new(&t, " -");
        assert_eq!(m.cursor, Point { line: 3, col: 4 });
        keys(&mut m, &mut t, "g");
        assert_eq!(m.cursor, Point { line: 0, col: 0 });
        keys(&mut m, &mut t, "w");
        assert_eq!(m.cursor.col, 4, "w: next word");
        keys(&mut m, &mut t, "w");
        assert_eq!(m.cursor.col, 7, "w stops at punctuation");
        keys(&mut m, &mut t, "b");
        assert_eq!(m.cursor.col, 4);
        keys(&mut m, &mut t, "e");
        assert_eq!(m.cursor.col, 6, "e: end of word");
        keys(&mut m, &mut t, "0W");
        assert_eq!(m.cursor.col, 4, "W skips by WORD");
        keys(&mut m, &mut t, "E");
        assert_eq!(m.cursor.col, 12);
        keys(&mut m, &mut t, "0wve");
        assert_eq!(keys(&mut m, &mut t, "y"), Outcome::Copy("two".into()));
        // Line selection over two lines.
        keys(&mut m, &mut t, "gVj");
        assert_eq!(
            keys(&mut m, &mut t, "\n"),
            Outcome::Copy("one two-three\nfour five".into())
        );
        // Paragraph jump and end of line.
        keys(&mut m, &mut t, "g}");
        assert_eq!(m.cursor.line, 2);
        keys(&mut m, &mut t, "k$");
        assert_eq!(m.cursor.col, 8);
        assert_eq!(keys(&mut m, &mut t, "q"), Outcome::Exit);
    }

    #[test]
    fn searches_both_ways_and_wraps() {
        let mut t = term("abc x\r\nfoo abc\r\nabc");
        let mut m = CopyMode::new(&t, " ");
        keys(&mut m, &mut t, "g/abc\n");
        assert_eq!(m.cursor, Point { line: 1, col: 4 });
        keys(&mut m, &mut t, "n");
        assert_eq!(m.cursor, Point { line: 2, col: 0 });
        keys(&mut m, &mut t, "n");
        assert_eq!(m.cursor, Point { line: 0, col: 0 }, "wraps");
        keys(&mut m, &mut t, "N");
        assert_eq!(m.cursor.line, 2);
        assert_eq!(m.label(), "COPY");
        keys(&mut m, &mut t, "?ab");
        assert_eq!(m.label(), "?ab");
        // Esc with a selection clears it first, then leaves.
        keys(&mut m, &mut t, "\x1bv");
        assert!(t.selection.is_some());
        assert_eq!(keys(&mut m, &mut t, "\x1b"), Outcome::Stay);
        assert!(t.selection.is_none());
        assert_eq!(keys(&mut m, &mut t, "\x1b"), Outcome::Exit);
    }
}
