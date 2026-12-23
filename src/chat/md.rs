//! Markdown as agents write it: headings, lists with checkboxes, code
//! blocks, tables, quotes, and inside a line bold, italic, code, strike
//! and links. Text that is still being written parses too: a fence or a
//! `**` that isn't closed yet works to the end.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
    pub link: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Para(Vec<Span>),
    Heading(u8, Vec<Span>),
    Code {
        lang: String,
        text: String,
        /// Its end is there: nothing more is written into it.
        closed: bool,
    },
    Table {
        head: Vec<Vec<Span>>,
        rows: Vec<Vec<Vec<Span>>>,
        /// Per column: -1 left, 0 center, 1 right.
        align: Vec<i8>,
    },
    Rule,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub kind: Kind,
    /// List depth: 0 = not in a list.
    pub indent: usize,
    /// "•", "3." — the first block of a list item.
    pub marker: Option<String>,
    /// A task list item: done or not.
    pub task: Option<bool>,
    /// Depth of `>`.
    pub quote: usize,
    /// A blank line before it (tight list items have none).
    pub loose: bool,
}

/// More `>` than these are text: nobody means them, and each is a call
/// deeper.
const QUOTES: usize = 12;

/// One open list while parsing: where its text starts.
struct List {
    /// Columns before the item's text.
    content: usize,
}

pub fn parse(text: &str) -> Vec<Block> {
    let lines: Vec<&str> = text.lines().collect();
    let mut p = Parser {
        out: Vec::new(),
        para: Vec::new(),
        lists: Vec::new(),
        quote: 0,
        blank: false,
        marker: None,
        task: None,
    };
    p.blocks(&lines);
    p.out
}

struct Parser {
    out: Vec<Block>,
    para: Vec<String>,
    lists: Vec<List>,
    quote: usize,
    blank: bool,
    marker: Option<String>,
    task: Option<bool>,
}

fn indent_of(l: &str) -> usize {
    l.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// "- ", "* ", "12. ": the marker and how many columns it takes.
fn list_marker(l: &str) -> Option<(String, usize)> {
    let t = l.trim_start();
    if let Some(r) = t
        .strip_prefix("- ")
        .or(t.strip_prefix("* "))
        .or(t.strip_prefix("+ "))
    {
        let extra = r.len() - r.trim_start().len();
        return Some(("•".into(), 2 + extra.min(3)));
    }
    if matches!(t, "-" | "*" | "+") {
        return Some(("•".into(), 2));
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if (1..=9).contains(&digits) && matches!(t.as_bytes().get(digits), Some(b'.' | b')')) {
        let after = &t[digits + 1..];
        if after.is_empty() || after.starts_with(' ') {
            return Some((format!("{}.", &t[..digits]), digits + 2));
        }
    }
    None
}

fn is_rule(l: &str) -> bool {
    let t: String = l.chars().filter(|c| !c.is_whitespace()).collect();
    t.len() >= 3 && ['-', '*', '_'].iter().any(|c| t.chars().all(|x| x == *c))
}

fn fence(l: &str) -> Option<(char, usize, &str)> {
    let t = l.trim_start();
    let c = t.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = t.chars().take_while(|x| *x == c).count();
    let info = &t[n..];
    (n >= 3 && !(c == '`' && info.contains('`'))).then(|| (c, n, info.trim()))
}

fn table_cells(l: &str) -> Vec<String> {
    let t = l.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    let mut cells = vec![String::new()];
    let mut code = false;
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                chars.next();
                cells.last_mut().unwrap_or(&mut String::new()).push('|');
            }
            '|' if !code => cells.push(String::new()),
            _ => {
                if c == '`' {
                    code = !code;
                }
                if let Some(last) = cells.last_mut() {
                    last.push(c);
                }
            }
        }
    }
    cells.iter().map(|c| c.trim().to_string()).collect()
}

fn table_rule(l: &str) -> Option<Vec<i8>> {
    if !l.contains('-') || !l.contains('|') {
        return None;
    }
    table_cells(l)
        .iter()
        .map(|c| {
            let inner = c.trim_matches(':');
            if inner.is_empty() || !inner.chars().all(|x| x == '-') {
                return None;
            }
            Some(match (c.starts_with(':'), c.ends_with(':')) {
                (true, true) => 0,
                (false, true) => 1,
                _ => -1,
            })
        })
        .collect()
}

impl Parser {
    fn push(&mut self, kind: Kind) {
        self.out.push(Block {
            kind,
            indent: self.lists.len(),
            marker: self.marker.take(),
            task: self.task.take(),
            quote: self.quote,
            loose: self.blank,
        });
        self.blank = false;
    }

    fn end_para(&mut self) {
        if self.para.is_empty() {
            return;
        }
        let lines = std::mem::take(&mut self.para);
        let mut text = String::new();
        for (i, l) in lines.iter().enumerate() {
            if i > 0 {
                // Agents break lines on purpose: they stay (chat text,
                // not a document).
                text.push('\n');
            }
            text.push_str(l.trim());
        }
        self.push(Kind::Para(inline(&text)));
    }

    /// An empty list item still shows its marker.
    fn end_item(&mut self) {
        self.end_para();
        if self.marker.is_some() {
            self.push(Kind::Para(Vec::new()));
        }
    }

    fn blocks(&mut self, lines: &[&str]) {
        let mut i = 0;
        while i < lines.len() {
            let raw = lines[i];
            if raw.trim().is_empty() {
                self.end_para();
                self.blank = !self.out.is_empty();
                i += 1;
                continue;
            }
            // Quotes: the lines inside, one level deeper.
            if self.quote < QUOTES && raw.trim_start().starts_with('>') {
                self.end_item();
                let mut inner = Vec::new();
                while i < lines.len() && lines[i].trim_start().starts_with('>') {
                    let t = &lines[i].trim_start()[1..];
                    inner.push(t.strip_prefix(' ').unwrap_or(t));
                    i += 1;
                }
                self.quote += 1;
                let lists = std::mem::take(&mut self.lists);
                self.blocks(&inner);
                self.end_item();
                self.lists = lists;
                self.quote -= 1;
                continue;
            }
            let indent = indent_of(raw);
            // Which lists this line still belongs to.
            if self.para.is_empty() || list_marker(raw).is_some() {
                let mut keep = self.lists.len();
                while keep > 0 && indent < self.lists[keep - 1].content {
                    keep -= 1;
                }
                if keep < self.lists.len() && (self.blank || list_marker(raw).is_some()) {
                    self.end_item();
                    self.lists.truncate(keep);
                }
            }
            if let Some((c, n, info)) = fence(raw) {
                self.end_para();
                let lang = info.split([' ', ',', '{']).next().unwrap_or("").to_string();
                let mut code = Vec::new();
                let mut closed = false;
                i += 1;
                while i < lines.len() {
                    if fence(lines[i]).is_some_and(|(x, m, r)| x == c && m >= n && r.is_empty()) {
                        i += 1;
                        closed = true;
                        break;
                    }
                    // Without the indentation of the fence itself.
                    let l = lines[i];
                    let cut = l
                        .char_indices()
                        .take_while(|(k, ch)| *k < indent && *ch == ' ')
                        .count();
                    code.push(&l[cut..]);
                    i += 1;
                }
                self.push(Kind::Code {
                    lang,
                    text: code.join("\n"),
                    closed,
                });
                continue;
            }
            let t = raw.trim_start();
            let hashes = t.chars().take_while(|c| *c == '#').count();
            if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
                self.end_item();
                let title = t[hashes..].trim().trim_end_matches('#').trim_end();
                self.push(Kind::Heading(hashes as u8, inline(title)));
                i += 1;
                continue;
            }
            if is_rule(raw) && !(self.para.is_empty() && t.starts_with("- ") && t.len() < 4) {
                self.end_item();
                self.push(Kind::Rule);
                i += 1;
                continue;
            }
            if raw.contains('|')
                && self.para.is_empty()
                && let Some(align) = lines.get(i + 1).and_then(|l| table_rule(l))
            {
                let head: Vec<Vec<Span>> = table_cells(raw).iter().map(|c| inline(c)).collect();
                if head.len() == align.len() {
                    i += 2;
                    let mut rows = Vec::new();
                    while i < lines.len() && lines[i].contains('|') && !lines[i].trim().is_empty() {
                        let mut row: Vec<Vec<Span>> =
                            table_cells(lines[i]).iter().map(|c| inline(c)).collect();
                        row.resize(head.len(), Vec::new());
                        rows.push(row);
                        i += 1;
                    }
                    self.push(Kind::Table { head, rows, align });
                    continue;
                }
            }
            if let Some((marker, cols)) = list_marker(raw) {
                self.end_item();
                // Deeper than the item it is under = a nested list.
                self.lists.push(List {
                    content: indent + cols,
                });
                let skip = marker.trim_end_matches('•').len().max(1);
                let mut rest = t[skip.min(t.len())..].trim_start();
                self.task = None;
                for (mark, done) in [("[ ] ", false), ("[x] ", true), ("[X] ", true)] {
                    if let Some(r) = rest.strip_prefix(mark) {
                        self.task = Some(done);
                        rest = r;
                    }
                }
                self.marker = Some(marker);
                if fence(rest).is_some() || rest.is_empty() {
                    i += 1;
                    continue;
                }
                self.para.push(rest.to_string());
                i += 1;
                continue;
            }
            self.para.push(raw.to_string());
            i += 1;
        }
        self.end_item();
    }
}

/// The styled pieces of a line.
pub fn inline(text: &str) -> Vec<Span> {
    let mut out = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    spans(&chars, &Span::default(), &mut out);
    // Neighbors in the same style are one.
    let mut merged: Vec<Span> = Vec::new();
    for s in out {
        if let Some(last) = merged.last_mut()
            && last.bold == s.bold
            && last.italic == s.italic
            && last.code == s.code
            && last.strike == s.strike
            && last.link == s.link
        {
            last.text.push_str(&s.text);
        } else if !s.text.is_empty() {
            merged.push(s);
        }
    }
    merged
}

fn starts(chars: &[char], at: usize, pat: &str) -> bool {
    pat.chars()
        .enumerate()
        .all(|(k, p)| chars.get(at + k) == Some(&p))
}

/// Where `pat` closes a style opened before `from`: not after a space.
fn closing(chars: &[char], from: usize, pat: &str) -> Option<usize> {
    let mut i = from;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 2,
            // Marks inside code don't count.
            '`' => {
                let n = chars[i..].iter().take_while(|c| **c == '`').count();
                i = code_end(chars, i + n, n).map_or(i + n, |e| e + n);
            }
            c if pat.starts_with(c) => {
                // A run of marks closes from the inside out: "***" ends
                // the inner "*" first, and "**" doesn't end a "*".
                let run = chars[i..].iter().take_while(|x| **x == c).count();
                let n = pat.chars().count();
                let ends = i > from && !chars[i - 1].is_whitespace();
                if ends && (run == n || run > 2) && run >= n {
                    return Some(i + run - n);
                }
                i += run;
            }
            _ => i += 1,
        }
    }
    None
}

fn code_end(chars: &[char], from: usize, n: usize) -> Option<usize> {
    let mut i = from;
    while i < chars.len() {
        if chars[i] == '`' {
            let run = chars[i..].iter().take_while(|c| **c == '`').count();
            if run == n {
                return Some(i);
            }
            i += run;
        } else {
            i += 1;
        }
    }
    None
}

fn is_word(c: Option<&char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric())
}

fn spans(chars: &[char], style: &Span, out: &mut Vec<Span>) {
    let mut plain = String::new();
    // Marks that nothing closes from here on: a text full of them isn't
    // read to its end again for each.
    let mut open_ended: Vec<String> = Vec::new();
    let flush = |plain: &mut String, out: &mut Vec<Span>| {
        if !plain.is_empty() {
            out.push(Span {
                text: std::mem::take(plain),
                ..style.clone()
            });
        }
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\'
            && let Some(n) = chars.get(i + 1).filter(|n| n.is_ascii_punctuation())
        {
            plain.push(*n);
            i += 2;
            continue;
        }
        if c == '`' {
            let n = chars[i..].iter().take_while(|c| **c == '`').count();
            if let Some(end) = code_end(chars, i + n, n) {
                flush(&mut plain, out);
                let code: String = chars[i + n..end].iter().collect();
                let code = if code.starts_with(' ') && code.ends_with(' ') && code.len() > 2 {
                    code[1..code.len() - 1].to_string()
                } else {
                    code
                };
                out.push(Span {
                    text: code,
                    code: true,
                    ..style.clone()
                });
                i = end + n;
                continue;
            }
            plain.extend(std::iter::repeat_n('`', n));
            i += n;
            continue;
        }
        let mut styled = |pat: &str, set: fn(&mut Span)| -> bool {
            let open = i + pat.chars().count();
            if !starts(chars, i, pat) || chars.get(open).is_none_or(|c| c.is_whitespace()) {
                return false;
            }
            // snake_case and __init__ in the middle of a word.
            if pat.starts_with('_') && i > 0 && is_word(chars.get(i - 1)) {
                return false;
            }
            if open_ended.iter().any(|p| p == pat) {
                return false;
            }
            let Some(end) = closing(chars, open, pat) else {
                open_ended.push(pat.to_string());
                return false;
            };
            let after = end + pat.chars().count();
            if pat.starts_with('_') && is_word(chars.get(after)) {
                return false;
            }
            flush(&mut plain, out);
            let mut inner = style.clone();
            set(&mut inner);
            spans(&chars[open..end], &inner, out);
            i = after;
            true
        };
        if (c == '*' || c == '_')
            && (styled(&format!("{c}{c}{c}"), |s| {
                s.bold = true;
                s.italic = true;
            }) || styled(&format!("{c}{c}"), |s| s.bold = true)
                || styled(&c.to_string(), |s| s.italic = true))
        {
            continue;
        }
        if c == '~' && styled("~~", |s| s.strike = true) {
            continue;
        }
        // [text](url), ![text](url)
        let open = if c == '!' && chars.get(i + 1) == Some(&'[') {
            i + 1
        } else {
            i
        };
        if chars[open] == '['
            && style.link.is_none()
            && let Some((label_end, url, after)) = link_at(chars, open)
        {
            flush(&mut plain, out);
            let inner = Span {
                link: Some(url),
                ..style.clone()
            };
            spans(&chars[open + 1..label_end], &inner, out);
            i = after;
            continue;
        }
        if c == '<'
            && let Some(end) = chars[i..].iter().position(|c| *c == '>')
        {
            let inside: String = chars[i + 1..i + end].iter().collect();
            if inside.starts_with("http") && !inside.contains(' ') {
                flush(&mut plain, out);
                out.push(Span {
                    text: inside.clone(),
                    link: Some(inside),
                    ..style.clone()
                });
                i += end + 1;
                continue;
            }
            if matches!(inside.as_str(), "br" | "br/" | "br /") {
                plain.push('\n');
                i += end + 1;
                continue;
            }
        }
        if c == 'h'
            && style.link.is_none()
            && !is_word(i.checked_sub(1).and_then(|k| chars.get(k)))
            && (starts(chars, i, "https://") || starts(chars, i, "http://"))
        {
            let mut end = i;
            while end < chars.len() && !chars[end].is_whitespace() && !"<>\"`|".contains(chars[end])
            {
                end += 1;
            }
            // What ends the sentence isn't the address's.
            while end > i && ".,;:!?*'".contains(chars[end - 1]) {
                end -= 1;
            }
            let opens = chars[i..end].iter().filter(|c| **c == '(').count();
            let closes = chars[i..end].iter().filter(|c| **c == ')').count();
            if closes > opens && chars[end - 1] == ')' {
                end -= 1;
            }
            let url: String = chars[i..end].iter().collect();
            flush(&mut plain, out);
            out.push(Span {
                text: url.clone(),
                link: Some(url),
                ..style.clone()
            });
            i = end;
            continue;
        }
        plain.push(c);
        i += 1;
    }
    flush(&mut plain, out);
}

/// A link at `[`: (end of the label, address, after it).
fn link_at(chars: &[char], open: usize) -> Option<(usize, String, usize)> {
    let mut depth = 0;
    let mut i = open;
    let end = loop {
        match chars.get(i)? {
            '\\' => i += 1,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    break i;
                }
            }
            _ => {}
        }
        i += 1;
    };
    if chars.get(end + 1) != Some(&'(') {
        return None;
    }
    let mut depth = 0;
    let mut i = end + 1;
    let close = loop {
        match chars.get(i)? {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    break i;
                }
            }
            '\n' => return None,
            _ => {}
        }
        i += 1;
    };
    let inside: String = chars[end + 2..close].iter().collect();
    // Without a title: [a](url "title").
    let url = inside.split(" \"").next().unwrap_or("").trim();
    let url = url.trim_start_matches('<').trim_end_matches('>');
    Some((end, url.to_string(), close + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(spans: &[Span]) -> String {
        spans.iter().map(|s| s.text.as_str()).collect()
    }

    fn outline(text: &str) -> Vec<String> {
        parse(text)
            .iter()
            .map(|b| {
                let body = match &b.kind {
                    Kind::Para(s) => format!("p:{}", plain(s)),
                    Kind::Heading(n, s) => format!("h{n}:{}", plain(s)),
                    Kind::Code { lang, text, .. } => format!("code[{lang}]:{text}"),
                    Kind::Table { head, rows, .. } => {
                        format!("table {}x{}", head.len(), rows.len())
                    }
                    Kind::Rule => "rule".into(),
                };
                let mark = b.marker.clone().unwrap_or_default();
                let quote = ">".repeat(b.quote);
                format!("{quote}{}{mark}{body}", " ".repeat(b.indent))
            })
            .collect()
    }

    #[test]
    fn blocks() {
        let t = "# Title\n\nOne\ntwo\n\n- a\n- b\n  1. deep\n  2. deeper\n- c\n\nafter\n\n---\n> said\n> more";
        assert_eq!(
            outline(t),
            [
                "h1:Title",
                "p:One\ntwo",
                " •p:a",
                " •p:b",
                "  1.p:deep",
                "  2.p:deeper",
                " •p:c",
                "p:after",
                "rule",
                ">p:said\nmore"
            ]
        );
    }

    #[test]
    fn code_blocks_even_unfinished_and_in_lists() {
        assert_eq!(
            outline("```rust\nfn a() {}\n\n# not a title\n```\nend"),
            ["code[rust]:fn a() {}\n\n# not a title", "p:end"]
        );
        assert_eq!(outline("```\nstill"), ["code[]:still"]);
        assert_eq!(
            outline("1. do\n   ```sh\n   ls -la\n   ```\n2. next"),
            [" 1.p:do", " code[sh]:ls -la", " 2.p:next"]
        );
        // Four backticks hold three.
        assert_eq!(
            outline("````md\n```\nx\n```\n````"),
            ["code[md]:```\nx\n```"]
        );
    }

    #[test]
    fn tasks_and_tables() {
        let b = parse("- [x] done\n- [ ] open\n- [link](x)");
        assert_eq!(
            b.iter().map(|b| b.task).collect::<Vec<_>>(),
            [Some(true), Some(false), None]
        );
        let b = parse("| a | b |\n|:--|--:|\n| `x|y` | 2 |\n| 3 |");
        let Kind::Table { head, rows, align } = &b[0].kind else {
            panic!("{b:?}")
        };
        assert_eq!((head.len(), rows.len()), (2, 2));
        assert_eq!(align, &[-1, 1]);
        assert_eq!(plain(&rows[0][0]), "x|y");
        assert!(rows[1][1].is_empty(), "missing cells are empty");
        assert_eq!(outline("a | b\nnot a table"), ["p:a | b\nnot a table"]);
    }

    #[test]
    fn inline_styles() {
        let s = inline("a **b *c*** `d*e` ~~f~~ snake_case_name [g](http://x.y/z_(1))");
        let find = |t: &str| {
            s.iter()
                .find(|x| x.text == t)
                .unwrap_or_else(|| panic!("{s:?}"))
        };
        assert!(find("b ").bold);
        assert!(find("c").italic);
        assert!(find("d*e").code);
        assert!(find("f").strike);
        assert!(plain(&s).contains("snake_case_name"));
        assert_eq!(find("g").link.as_deref(), Some("http://x.y/z_(1)"));
    }

    #[test]
    fn unfinished_marks_stay_text() {
        assert_eq!(plain(&inline("a **b")), "a **b");
        assert_eq!(plain(&inline("2 * 3 * 4")), "2 * 3 * 4");
        assert_eq!(plain(&inline("`open")), "`open");
        assert_eq!(plain(&inline("[x](")), "[x](");
        assert_eq!(plain(&inline(r"\*no\*")), "*no*");
    }

    #[test]
    fn bare_addresses_are_links_without_the_full_stop() {
        let s = inline("See https://a.b/c_d. Or (https://e.f).");
        let links: Vec<&str> = s.iter().filter_map(|s| s.link.as_deref()).collect();
        assert_eq!(links, ["https://a.b/c_d", "https://e.f"]);
    }

    #[test]
    fn a_wall_of_marks_is_only_text() {
        // Read to the end for each mark, these took minutes.
        for m in ["*a ", "**a _b ", "~~a "] {
            let text = m.repeat(20_000);
            let [b] = &parse(&text)[..] else {
                panic!("one paragraph")
            };
            let Kind::Para(s) = &b.kind else {
                panic!("text")
            };
            assert_eq!(s[0].text, text.trim_end());
        }
        // As many quotes as calls would fill the stack.
        let deep = parse(&">".repeat(100_000));
        assert_eq!(deep[0].quote, QUOTES);
    }
}
