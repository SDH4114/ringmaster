//! Text search in scrollback + screen, and finding links (URLs) under the
//! mouse. Both work on logical lines: soft-wrapped rows are joined, so a
//! match or a URL may continue on the next row.

use super::grid::{Point, Term, flags};

/// A found range, both ends inclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: Point,
    pub end: Point,
}

impl Span {
    pub fn contains(&self, p: Point) -> bool {
        p >= self.start && p <= self.end
    }
}

/// Characters of one logical line with the cell each came from.
fn logical_lines(term: &Term) -> Vec<Vec<(char, Point)>> {
    let mut out = Vec::new();
    let mut cur: Vec<(char, Point)> = Vec::new();
    for line in 0..term.total_lines() {
        let row = term.line(line);
        for (col, cell) in row.cells.iter().enumerate() {
            if cell.flags & flags::WIDE_SPACER == 0 {
                for c in super::grapheme::text(cell.c).chars() {
                    cur.push((c, Point { line, col }));
                }
            }
        }
        if !row.wrapped {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The logical line that contains absolute `line`.
fn logical_line_at(term: &Term, line: usize) -> Vec<(char, Point)> {
    let last = term.total_lines().saturating_sub(1);
    let line = line.min(last);
    let mut first = line;
    while first > 0 && term.line(first - 1).wrapped {
        first -= 1;
    }
    let mut out = Vec::new();
    let mut l = first;
    loop {
        let row = term.line(l);
        for (col, cell) in row.cells.iter().enumerate() {
            if cell.flags & flags::WIDE_SPACER == 0 {
                for c in super::grapheme::text(cell.c).chars() {
                    out.push((c, Point { line: l, col }));
                }
            }
        }
        if !row.wrapped || l == last {
            break;
        }
        l += 1;
    }
    out
}

/// Smart case like Ghostty/vim: case-insensitive unless the query has an
/// uppercase letter.
fn fold(c: char, sensitive: bool) -> char {
    if sensitive {
        c
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

/// All matches of `query`, in reading order, not overlapping.
pub fn find_all(term: &Term, query: &str) -> Vec<Span> {
    let sensitive = query.chars().any(char::is_uppercase);
    let needle: Vec<char> = query.chars().map(|c| fold(c, sensitive)).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for line in logical_lines(term) {
        let hay: Vec<char> = line.iter().map(|(c, _)| fold(*c, sensitive)).collect();
        let mut i = 0;
        while i + needle.len() <= hay.len() {
            if hay[i..i + needle.len()] == needle[..] {
                out.push(Span {
                    start: line[i].1,
                    end: line[i + needle.len() - 1].1,
                });
                i += needle.len();
            } else {
                i += 1;
            }
        }
    }
    out
}

/// Index of the match that contains `p`, by binary search.
pub fn match_at(matches: &[Span], p: Point) -> Option<usize> {
    let i = matches.partition_point(|m| m.start <= p);
    let i = i.checked_sub(1)?;
    matches[i].contains(p).then_some(i)
}

const SCHEMES: &[&str] = &[
    "https://", "http://", "file://", "ftp://", "ssh://", "git://", "mailto:",
];

/// Characters that can't be part of a URL in terminal text.
fn ends_url(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | '│' | '\0')
}

/// The URL under `p` and where it is, if any.
pub fn url_at(term: &Term, p: Point) -> Option<(String, Span)> {
    let line = logical_line_at(term, p.line);
    let chars: Vec<char> = line.iter().map(|(c, _)| *c).collect();
    let text: String = chars.iter().collect();
    let pos = line.iter().position(|(_, q)| *q == p)?;
    for scheme in SCHEMES {
        let mut from = 0;
        while let Some(found) = text[from..].find(scheme) {
            let byte_start = from + found;
            from = byte_start + scheme.len();
            let start = text[..byte_start].chars().count();
            let mut end = start;
            while end < chars.len() && !ends_url(chars[end]) {
                end += 1;
            }
            // Trailing punctuation is usually the sentence, not the URL.
            while end > start {
                let last = chars[end - 1];
                let unbalanced_paren = last == ')' && !chars[start..end].contains(&'(');
                if matches!(last, '.' | ',' | ';' | ':' | '!' | '?') || unbalanced_paren {
                    end -= 1;
                } else {
                    break;
                }
            }
            if end - start <= scheme.len() {
                continue;
            }
            if (start..end).contains(&pos) {
                let url: String = chars[start..end].iter().collect();
                return Some((
                    url,
                    Span {
                        start: line[start].1,
                        end: line[end - 1].1,
                    },
                ));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::parser::Parser;

    fn term(cols: usize, rows: usize, input: &[u8]) -> Term {
        let mut t = Term::new(cols, rows, 100);
        Parser::new().advance(&mut t, input);
        t
    }

    fn p(line: usize, col: usize) -> Point {
        Point { line, col }
    }

    #[test]
    fn finds_all_matches_smart_case() {
        let t = term(20, 3, b"foo bar Foo\r\nfoofoo");
        let m = find_all(&t, "foo");
        assert_eq!(m.len(), 4);
        assert_eq!(
            m[0],
            Span {
                start: p(0, 0),
                end: p(0, 2)
            }
        );
        assert_eq!(m[2].start, p(1, 0));
        // Uppercase in the query = case-sensitive.
        assert_eq!(find_all(&t, "Foo").len(), 1);
        assert!(find_all(&t, "").is_empty());
    }

    #[test]
    fn match_crosses_soft_wrap() {
        let t = term(5, 3, b"abcdefgh");
        let m = find_all(&t, "def");
        assert_eq!(
            m,
            vec![Span {
                start: p(0, 3),
                end: p(1, 0)
            }]
        );
    }

    #[test]
    fn match_at_finds_containing_match() {
        let t = term(20, 3, b"xx foo yy foo");
        let m = find_all(&t, "foo");
        assert_eq!(match_at(&m, p(0, 4)), Some(0));
        assert_eq!(match_at(&m, p(0, 11)), Some(1));
        assert_eq!(match_at(&m, p(0, 7)), None);
    }

    #[test]
    fn url_under_point() {
        let t = term(60, 3, b"see https://example.com/a_(b). ok");
        let (url, span) = url_at(&t, p(0, 10)).unwrap();
        assert_eq!(url, "https://example.com/a_(b)");
        assert_eq!(span.start, p(0, 4));
        assert!(url_at(&t, p(0, 1)).is_none());
    }

    #[test]
    fn url_strips_trailing_punctuation() {
        let t = term(60, 3, b"(go to http://x.org/path).");
        let (url, _) = url_at(&t, p(0, 10)).unwrap();
        assert_eq!(url, "http://x.org/path");
    }

    #[test]
    fn url_across_wrap() {
        let t = term(10, 3, b"https://abcdefg.io");
        let (url, span) = url_at(&t, p(1, 2)).unwrap();
        assert_eq!(url, "https://abcdefg.io");
        assert_eq!(span.end, p(1, 7));
    }
}
