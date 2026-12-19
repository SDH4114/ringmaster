//! Read-only terminal preview of common Markdown blocks. Links and HTML stay text.
use std::io::{self, IsTerminal, Read, Write};
use std::process::{Command, Stdio};
use unicode_width::UnicodeWidthStr;

pub fn run(args: &[String]) -> i32 {
    let path = match args {
        [flag] if flag == "-h" || flag == "--help" => {
            println!(
                "Usage: ring markdown PATH\nPreview Markdown. Scroll with arrows or Space, quit with q."
            );
            return 0;
        }
        [path] => path,
        _ => {
            eprintln!("Usage: ring markdown PATH");
            return 1;
        }
    };
    match std::fs::File::open(path)
        .and_then(read_text)
        .and_then(|text| preview(&text))
    {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("ring markdown: {e}");
            1
        }
    }
}

fn read_text(input: impl Read) -> io::Result<String> {
    const LIMIT: u64 = 2 * 1024 * 1024;
    let mut bytes = Vec::new();
    input.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::other("Markdown preview limited to 2 MiB"));
    }
    if bytes.contains(&0) {
        return Err(io::Error::other("binary file"));
    }
    String::from_utf8(bytes).map_err(|_| io::Error::other("expected UTF-8 text"))
}

fn preview(text: &str) -> io::Result<()> {
    let tty = io::stdout().is_terminal();
    let output = render(text, tty);
    if !tty {
        return write_output(io::stdout().lock(), &output);
    }
    let mut pager = Command::new("less")
        .env_remove("LESS")
        .env("LESSSECURE", "1")
        .arg("-R")
        .stdin(Stdio::piped())
        .spawn()?;
    let result = write_output(pager.stdin.take().unwrap(), &output);
    let status = pager.wait()?;
    if !status.success() {
        return Err(io::Error::other("less failed"));
    }
    result
}

fn write_output(mut dest: impl Write, output: &str) -> io::Result<()> {
    match dest.write_all(output.as_bytes()) {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

fn paint(text: &str, style: &str, color: bool) -> String {
    if color && !style.is_empty() {
        format!("\x1b[{style}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

fn inline(mut text: &str, color: bool) -> String {
    let mut out = String::new();
    while let Some(pos) = text.find(['*', '`', '[', '_']) {
        out.push_str(&text[..pos]);
        let within_word = text[..pos].ends_with(char::is_alphanumeric);
        text = &text[pos..];
        if let Some(rest) = text.strip_prefix('[') {
            if let Some((label, _)) = rest.split_once([']', '['])
                && let Some(url) = rest[label.len()..].strip_prefix("](")
                && let Some((target, next)) = url.split_once([')', '['])
                && url.as_bytes()[target.len()] == b')'
            {
                out.push_str(&paint(label, "4;34", color));
                out.push_str(&format!(" ({target})"));
                text = next;
                continue;
            }
            out.push('[');
            text = rest;
            continue;
        }
        let (marker, style) = if text.starts_with("**") {
            ("**", "1")
        } else if text.starts_with("__") {
            ("__", "1")
        } else if text.starts_with('`') {
            ("`", "33")
        } else {
            (&text[..1], "3")
        };
        let rest = &text[marker.len()..];
        if !(within_word && marker.starts_with('_'))
            && !rest.starts_with(char::is_whitespace)
            && let Some((body, next)) = rest.split_once(marker)
            && !body.is_empty()
        {
            out.push_str(&paint(body, style, color));
            text = next;
        } else {
            out.push_str(marker);
            text = rest;
        }
    }
    out.push_str(text);
    out
}

fn paragraph(line: &str, color: bool) -> String {
    let body = line.trim_start();
    let indent = &line[..line.len() - body.len()];
    let level = body.bytes().take_while(|&c| c == b'#').count();
    if (1..=6).contains(&level) && body[level..].starts_with(' ') {
        let title = inline(body[level..].trim(), color);
        return paint(&title, if level == 1 { "1;4;36" } else { "1;36" }, color);
    }
    if let Some(quote) = body.strip_prefix('>') {
        return format!("{indent}│ {}", inline(quote.trim_start(), color));
    }
    if let Some(item) = body
        .strip_prefix(['-', '*', '+'])
        .and_then(|s| s.strip_prefix(' '))
    {
        let (bullet, text) = match item.get(..4) {
            Some("[X] " | "[x] ") => ("☑", &item[4..]),
            Some("[ ] ") => ("☐", &item[4..]),
            _ => ("•", item),
        };
        return format!("{indent}{bullet} {}", inline(text, color));
    }
    inline(line, color)
}

fn cells(line: &str) -> impl Iterator<Item = &str> {
    line.trim().trim_matches('|').split('|').map(str::trim)
}

fn table_rule(line: &str) -> bool {
    line.contains('|')
        && cells(line).all(|cell| {
            let rule = cell.trim_matches(':');
            rule.len() >= 3 && rule.bytes().all(|c| c == b'-')
        })
}

fn table(lines: &[&str], color: bool, out: &mut String) {
    let mut widths = [0; 32];
    let rows = lines[..1].iter().chain(&lines[2..]);
    for line in rows.clone() {
        for (width, cell) in widths.iter_mut().zip(cells(line)) {
            *width = (*width).max(inline(cell, false).width().min(48));
        }
    }
    for (row, line) in rows.enumerate() {
        let mut previous_padding = 0;
        for (i, cell) in cells(line).enumerate() {
            if i > 0 {
                out.push_str(&" ".repeat(previous_padding));
                out.push_str(" │ ");
            }
            previous_padding = widths
                .get(i)
                .copied()
                .unwrap_or(0)
                .saturating_sub(inline(cell, false).width());
            let value = inline(cell, color);
            out.push_str(&paint(&value, if row == 0 { "1;36" } else { "" }, color));
        }
        out.push('\n');
    }
}

fn render(input: &str, color: bool) -> String {
    let clean: String = input
        .chars()
        .filter(|&c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    let lines: Vec<_> = clean.lines().collect();
    let mut out = String::new();
    let mut fence: Option<&str> = None;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        let trimmed = line.trim();
        if let Some(marker) = fence {
            if trimmed.starts_with(marker)
                && trimmed
                    .trim_matches(marker.as_bytes()[0] as char)
                    .is_empty()
            {
                fence = None;
                continue;
            }
            out.push_str("  ");
            out.push_str(&paint(line, "33", color));
        } else if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let len = trimmed
                .bytes()
                .take_while(|&b| b == trimmed.as_bytes()[0])
                .count();
            fence = Some(&trimmed[..len]);
            continue;
        } else if line.contains('|') && lines.get(i).is_some_and(|s| table_rule(s)) {
            let start = i - 1;
            while i < lines.len() && lines[i].contains('|') {
                i += 1;
            }
            table(&lines[start..i], color, &mut out);
            continue;
        } else {
            out.push_str(&paragraph(line, color));
        }
        out.push('\n');
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_preview() {
        let input = "# Title\r\n- [x] **done**\n  - [ ] *later*\n+ item\n1. next\n> See [docs](./guide.md) and `foo_bar`";
        assert_eq!(
            render(input, false),
            "Title\n☑ done\n  ☐ later\n• item\n1. next\n│ See docs (./guide.md) and foo_bar\n"
        );
        assert!(render(input, true).contains("\x1b["));
    }

    #[test]
    fn fenced_code_stays_literal() {
        assert_eq!(
            render("~~~rust\n# heading\n**bold**\n~~~\n# Real", false),
            "  # heading\n  **bold**\nReal\n"
        );
    }

    #[test]
    fn pipe_table() {
        let output = render("| key | value |\n| :--- | ---: |\n| a | **one** |", false);
        assert!(output.contains("key │ value"));
        assert!(output.contains("a   │ one"));
        assert!(!output.contains(":---"));
    }

    #[test]
    fn terminal_controls_are_removed_even_in_code() {
        let output = render("`\x1b]52;c;Zg==\x07`\n```\n\u{9b}2J\r\x08\n```", false);
        assert!(output.chars().all(|c| !c.is_control() || c == '\n'));
    }

    #[test]
    fn rejects_large_and_binary_input() {
        assert!(read_text(&b"\xff"[..]).is_err());
        assert!(read_text(&b"a\0b"[..]).is_err());
        assert!(read_text(std::io::repeat(b'a')).is_err());
        assert_eq!(read_text(&b""[..]).unwrap(), "");
    }
}
