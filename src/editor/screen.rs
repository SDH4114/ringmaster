//! Draws the editor into terminal rows (SGR colors from the terminal's
//! palette, so every Ringmaster theme colors it) and sends only the rows
//! that changed since the last frame.

use super::buffer::Pos;
use super::edit::{Editor, Pick, Prompt, Sel, char_w};
use super::syntax::{self, Tok};

fn tok_sgr(t: Tok) -> &'static str {
    match t {
        Tok::Plain => "",
        Tok::Comment => "3;90",
        Tok::String => "32",
        Tok::Number => "33",
        Tok::Keyword => "35",
        Tok::Type => "93",
        Tok::Function => "34",
        Tok::Constant => "36",
        Tok::Heading => "1;34",
        Tok::Key => "34",
        Tok::Meta => "95",
    }
}

#[derive(Clone, Copy, PartialEq, Default)]
struct Look {
    tok: Option<Tok>,
    selected: bool,
    cursor: bool,
    found: bool,
    bracket: bool,
}

impl Look {
    fn sgr(&self) -> String {
        let mut parts: Vec<&str> = vec!["0"];
        if let Some(t) = self.tok {
            let s = tok_sgr(t);
            // Gray comments vanish on the gray selection.
            if !(self.selected && t == Tok::Comment) && !s.is_empty() {
                parts.push(s);
            }
        }
        if self.found {
            parts.push("30;43");
        } else if self.selected {
            parts.push("100");
        }
        if self.bracket {
            parts.push("1;4");
        }
        if self.cursor {
            parts.push("7");
        }
        format!("\x1b[{}m", parts.join(";"))
    }
}

/// The last frame's rows, to send only changes.
#[derive(Default)]
pub struct Screen {
    rows: Vec<String>,
    size: (usize, usize),
}

impl Screen {
    pub fn invalidate(&mut self) {
        self.rows.clear();
    }

    /// Draws `ed` in a `w` x `h` terminal; returns the bytes to write.
    pub fn frame(&mut self, ed: &mut Editor, w: usize, h: usize) -> Vec<u8> {
        if self.size != (w, h) {
            self.size = (w, h);
            self.rows.clear();
        }
        let h = h.max(2);
        let text_rows = h - 1;
        let lines = ed.doc_ref().buf.line_count();
        let digits = lines.to_string().len().max(3);
        let gutter = digits + 2;
        ed.rows = text_rows;
        ed.cols = w.saturating_sub(gutter).max(1);
        ed.gutter = gutter;
        let width = ed.cols;

        let mut rows: Vec<String> = Vec::with_capacity(h);
        let finder = match &ed.prompt {
            Some(Prompt::Finder {
                query,
                selected,
                mode,
            }) => Some((query.text.clone(), *selected, *mode)),
            _ => None,
        };
        let finder_rows = finder
            .as_ref()
            .map(|(q, sel, mode)| finder_rows(ed, q, *sel, *mode, w, text_rows));
        let find_query = match &ed.prompt {
            Some(Prompt::Find { query, .. }) if !query.text.is_empty() => Some(query.text.clone()),
            // Like Zed: other places with the selected text are lit.
            None => {
                let d = ed.doc_ref();
                let s = d.sels[d.primary];
                (s.start().line == s.end().line && !s.is_empty())
                    .then(|| d.buf.slice(s.start(), s.end()))
                    .filter(|t| t.trim().chars().count() >= 2 && t.chars().count() <= 200)
            }
            _ => None,
        };
        // Found once per frame, not per row.
        let hits: Vec<(Pos, Pos)> = find_query
            .as_ref()
            .map(|q| ed.doc_ref().find_all(q, false))
            .unwrap_or_default();
        let bracket = ed.doc_ref().matching_bracket();
        let doc = ed.doc();
        let top = doc.top;
        let tab = doc.tab_width();
        let primary = doc.primary;
        let head_line = doc.head().line;
        for r in 0..text_rows {
            if let Some(fr) = &finder_rows
                && let Some(row) = fr.get(r)
            {
                rows.push(row.clone());
                continue;
            }
            let l = top + r;
            if l >= doc.buf.line_count() {
                rows.push(format!("\x1b[0;90m{:>digits$}\x1b[0m\x1b[K", "~"));
                continue;
            }
            let state = doc.state_at(l);
            let text = doc.buf.line(l).to_string();
            let (toks, _) = syntax::line(doc.lang, &text, state);
            let chars: Vec<char> = text.chars().collect();
            let n = chars.len();
            // One look per char, plus one past the end (a selected line
            // break, a cursor at the end).
            let mut looks = vec![Look::default(); n + 1];
            for (s, e, t) in toks {
                if t != Tok::Plain {
                    for lk in &mut looks[s.min(n)..e.min(n)] {
                        lk.tok = Some(t);
                    }
                }
            }
            for (i, s) in doc.sels.iter().enumerate() {
                mark_sel(&mut looks, s, l, n, i != primary);
            }
            {
                let from = hits.partition_point(|h| h.0.line < l);
                for &(a, b) in hits[from..].iter().take_while(|h| h.0.line == l) {
                    {
                        let end = if b.line == l { b.col } else { n };
                        for lk in &mut looks[a.col.min(n)..end.min(n)] {
                            lk.found = true;
                        }
                    }
                }
            }
            if let Some((a, b)) = bracket {
                for p in [a, b] {
                    if p.line == l && p.col < n {
                        looks[p.col].bracket = true;
                    }
                }
            }
            let mut row = String::new();
            let num = if l == head_line {
                format!("\x1b[0;1m{:>digits$}  ", l + 1)
            } else {
                format!("\x1b[0;90m{:>digits$}  ", l + 1)
            };
            row.push_str(&num);
            draw_cells(&mut row, &chars, &looks, doc.left, width, tab);
            row.push_str("\x1b[0m\x1b[K");
            rows.push(row);
        }
        rows.push(status_row(ed, w));

        // The cursor: the main one in the text, or in the prompt field.
        let cursor = prompt_cursor(ed, w, h).or_else(|| {
            let d = ed.doc_ref();
            let hd = d.head();
            if hd.line < d.top || hd.line >= d.top + text_rows || finder.is_some() {
                return None;
            }
            let x = super::edit::display_col(d.buf.line(hd.line), hd.col, tab);
            if x < d.left || x >= d.left + width {
                return None;
            }
            Some((hd.line - d.top, gutter + x - d.left))
        });

        let mut out = String::from("\x1b[?2026h\x1b[?25l");
        for (i, row) in rows.iter().enumerate() {
            if self.rows.get(i) != Some(row) {
                out.push_str(&format!("\x1b[{};1H{row}", i + 1));
            }
        }
        self.rows = rows;
        if let Some((r, c)) = cursor {
            out.push_str(&format!("\x1b[{};{}H\x1b[?25h", r + 1, c + 1));
        }
        out.push_str("\x1b[?2026l");
        out.into_bytes()
    }
}

fn mark_sel(looks: &mut [Look], s: &Sel, l: usize, n: usize, secondary: bool) {
    let (a, b) = (s.start(), s.end());
    if !s.is_empty() && a.line <= l && l <= b.line {
        let from = if a.line == l { a.col } else { 0 };
        // A selected line break shows as one cell past the text.
        let to = if b.line == l { b.col } else { n + 1 };
        for lk in &mut looks[from.min(n + 1)..to.min(n + 1)] {
            lk.selected = true;
        }
    }
    if secondary && s.head.line == l {
        looks[s.head.col.min(n)].cursor = true;
    }
}

/// Cells of one line from display column `left`, `width` wide.
fn draw_cells(
    row: &mut String,
    chars: &[char],
    looks: &[Look],
    left: usize,
    width: usize,
    tab: usize,
) {
    let mut x = 0; // display column
    let mut used = 0;
    let mut last: Option<Look> = None;
    let put = |row: &mut String, look: Look, s: &str, last: &mut Option<Look>| {
        if *last != Some(look) {
            row.push_str(&look.sgr());
            *last = Some(look);
        }
        row.push_str(s);
    };
    for (i, c) in chars.iter().enumerate() {
        let w = char_w(*c, x, tab);
        if x + w <= left {
            x += w;
            continue;
        }
        if used >= width {
            break;
        }
        let look = looks[i];
        if *c == '\t' || x < left {
            // A tab (or a wide char cut at the left edge): spaces.
            let n = (x + w - left.max(x)).min(width - used);
            put(row, look, &" ".repeat(n), &mut last);
            used += n;
        } else if used + w > width {
            put(row, look, &" ".repeat(width - used), &mut last);
            used = width;
        } else if c.is_control() {
            put(row, look, "\u{fffd}", &mut last);
            used += w;
        } else {
            let mut buf = [0u8; 4];
            put(row, look, c.encode_utf8(&mut buf), &mut last);
            used += w;
        }
        x += w;
    }
    // Past the text: a selected line break or a cursor at the end.
    let end = looks[chars.len()];
    if (end.selected || end.cursor) && x >= left && used < width {
        put(row, end, " ", &mut last);
    }
}

/// Display width of `s` (wide CJK and emoji take two cells).
fn width(s: &str) -> usize {
    s.chars().map(|c| char_w(c, 0, 1)).sum()
}

/// `s` cut to at most `w` cells.
fn cut(s: &str, w: usize) -> String {
    let mut used = 0;
    let mut out = String::new();
    for c in s.chars() {
        let cw = char_w(c, 0, 1);
        if used + cw > w {
            break;
        }
        used += cw;
        out.push(c);
    }
    out
}

/// `s` cut or padded to exactly `w` cells: a longer row would wrap and
/// scroll the screen.
fn fit(s: &str, w: usize) -> String {
    let t = cut(s, w);
    let pad = w - width(&t);
    format!("{t}{}", " ".repeat(pad))
}

fn status_row(ed: &mut Editor, w: usize) -> String {
    ed.buttons.clear();
    if let Some(p) = &ed.prompt {
        let (label, text, hint) = match p {
            Prompt::Find {
                query,
                replace,
                on_replace,
                ..
            } => {
                let count = if query.text.is_empty() {
                    String::new()
                } else {
                    let all = ed.doc_ref().find_all(&query.text, false);
                    let s = ed.doc_ref().sels[ed.doc_ref().primary];
                    match all.iter().position(|(a, _)| *a == s.start()) {
                        Some(i) => format!("  {} of {}", i + 1, all.len()),
                        None => format!("  {} found", all.len()),
                    }
                };
                match replace {
                    Some(r) => {
                        let (a, b) = if *on_replace {
                            ("", "▸")
                        } else {
                            ("▸", "")
                        };
                        (
                            format!("{a}Find: {}  {b}Replace: ", query.text),
                            r.text.clone(),
                            format!("{count}   ⇥ switch  ↵ replace  ⌘↵ all  esc"),
                        )
                    }
                    None => (
                        "Find: ".into(),
                        query.text.clone(),
                        format!("{count}   ↵ next  ⇧↵ previous  esc"),
                    ),
                }
            }
            Prompt::GotoLine(f) => (
                "Go to line: ".into(),
                f.text.clone(),
                "   line[:column]  ↵  esc".into(),
            ),
            Prompt::SaveAs(f) => ("Save as: ".into(), f.text.clone(), "   ↵ save  esc".into()),
            Prompt::Finder { query, mode, .. } => (
                finder_label(*mode).into(),
                query.text.clone(),
                "   ↑↓ pick  ↵ open  esc".into(),
            ),
        };
        let line = format!("{label}{text}");
        let hint_room = w.saturating_sub(width(&line) + 1);
        let hint = cut(&hint, hint_room);
        return format!(
            "\x1b[0;7m{}\x1b[0m",
            fit(
                &format!(
                    "{line}{}{hint}",
                    " ".repeat(w.saturating_sub(width(&line) + width(&hint)).min(1))
                ),
                w
            )
        );
    }
    let list = ed.buttons();
    let d = ed.doc_ref();
    let h = d.head();
    let mut name = format!(" {}{}", d.name(), if d.buf.modified() { " ●" } else { "" });
    if ed.docs.len() > 1 {
        name.push_str(&format!("  ({} of {})", ed.cur + 1, ed.docs.len()));
    }
    let said = ed.message().map_or(String::new(), |m| format!("   {m}"));
    // What the row can do without, the first one goes first.
    let mut info = vec![
        "⌘P open  ⌘F find  ".to_string(),
        format!("{}  ", d.lang.name),
        match d.tabs {
            true => "Tabs  ".to_string(),
            false => format!("Spaces: {}  ", d.indent_w),
        },
        format!("Ln {}, Col {}  ", h.line + 1, h.col + 1),
    ];
    let s = d.sels[d.primary];
    if !s.is_empty() {
        let n = d.buf.slice(s.start(), s.end()).chars().count();
        info.push(format!("{n} selected  "));
    }
    if d.sels.len() > 1 {
        info.push(format!("{} cursors  ", d.sels.len()));
    }
    let info_w = |i: &[String]| i.iter().map(|t| width(t)).sum::<usize>();
    let mut shown = list.len();
    let buttons_w = |n: usize| list[..n].iter().map(|b| width(b.label) + 3).sum::<usize>();
    while !info.is_empty() && width(&name) + width(&said) + info_w(&info) + buttons_w(shown) + 2 > w
    {
        info.remove(0);
    }
    // A message is cut before buttons go, but a part of it stays.
    let least = width(&name).min(24) + width(&said).min(20);
    while shown > 0 && least + buttons_w(shown) + 1 > w {
        shown -= 1;
    }
    let room = w - info_w(&info) - buttons_w(shown);
    let text = match width(&name) + width(&said) <= room {
        true => format!("{name}{said}"),
        // The message rather than the name: the tab has that one too.
        false if !said.is_empty() => {
            let said = said.trim_start();
            match width(said) + 2 <= room {
                true => format!(" {said}"),
                false => format!(" {}…", cut(said, room.saturating_sub(3))),
            }
        }
        false => cut(&name, room),
    };
    info.reverse();
    // Like the other screens' bars. Both colors are said: a terminal that
    // doesn't tell its own ones still gets a row that can be read.
    let on = |bg: crate::tui::Rgb| {
        let ((r, g, b), f) = (bg, ed.colors.fg);
        format!("0;38;2;{};{};{};48;2;{r};{g};{b}", f.0, f.1, f.2)
    };
    let bar = on(crate::tui::mix(ed.colors.bg, ed.colors.fg, 0.08));
    let chip = on(ed.colors.chip());
    let mut row = format!("\x1b[{bar}m{}{}", fit(&text, room), info.concat());
    let mut at = room + info_w(&info);
    for b in &list[..shown] {
        let cells = width(b.label) + 2;
        // Save stands out.
        let look = if b.id == "save" { "0;1;30;43" } else { &chip };
        row.push_str(&format!("\x1b[{look}m {} \x1b[{bar}m ", b.label));
        ed.buttons.push((at..at + cells, b.id));
        at += cells + 1;
    }
    row.push_str("\x1b[0m");
    row
}

/// The file finder over the top rows: a list of files, the picked one
/// lit.
fn finder_rows(
    ed: &mut Editor,
    query: &str,
    selected: usize,
    mode: Pick,
    w: usize,
    text_rows: usize,
) -> Vec<String> {
    let items = ed.finder_items(query, mode);
    let show = text_rows.saturating_sub(1).clamp(1, 16);
    let first = selected.saturating_sub(show.saturating_sub(1));
    let mut out = Vec::new();
    let (title, what) = match mode {
        Pick::Files => ("Open a file", "files"),
        Pick::Commands => ("Commands", "commands"),
        Pick::Symbols => ("Symbols in this file", "symbols"),
    };
    out.push(format!(
        "\x1b[0;1m {}\x1b[0;90m  {} {what}\x1b[0m\x1b[K",
        if query.is_empty() { title } else { "Matches" },
        items.len()
    ));
    for (i, it) in items.iter().enumerate().skip(first).take(show) {
        let room = w.saturating_sub(3);
        // The note (keys, line number) at the right, when it fits.
        let detail = if width(&it.detail) + 2 < room / 2 {
            it.detail.as_str()
        } else {
            ""
        };
        let text = cut(&it.label, room.saturating_sub(width(detail) + 2));
        let gap = room.saturating_sub(width(&text) + width(detail));
        if i == selected {
            out.push(format!(
                "\x1b[0;7m > {text}{}{detail}\x1b[0m",
                " ".repeat(gap)
            ));
        } else {
            out.push(format!(
                // Fills the row: no erase (at the last column it would
                // clear the last cell).
                "\x1b[0m   {text}{}\x1b[0;90m{detail}\x1b[0m",
                " ".repeat(gap)
            ));
        }
    }
    if items.is_empty() {
        let note = match mode {
            Pick::Files => format!(
                "   no file matches; ↵ makes {}",
                if query.is_empty() { "nothing" } else { query }
            ),
            _ => "   nothing matches".into(),
        };
        out.push(format!("\x1b[0;90m{}\x1b[0m\x1b[K", cut(&note, w)));
    }
    out.push(format!("\x1b[0;90m{}\x1b[0m", "─".repeat(w)));
    out
}

fn finder_label(mode: Pick) -> &'static str {
    match mode {
        Pick::Files => "Open: ",
        Pick::Commands => "Command: ",
        Pick::Symbols => "Symbol: ",
    }
}

/// Where the cursor sits in a prompt on the status row.
fn prompt_cursor(ed: &Editor, w: usize, h: usize) -> Option<(usize, usize)> {
    let p = ed.prompt.as_ref()?;
    let (before, field) = match p {
        Prompt::Find {
            query,
            replace,
            on_replace,
            ..
        } => match (replace, on_replace) {
            (Some(r), true) => (width(&format!("Find: {}  Replace: ", query.text)), r),
            (Some(_), false) => ("▸Find: ".chars().count(), query),
            (None, _) => ("Find: ".len(), query),
        },
        Prompt::GotoLine(f) => ("Go to line: ".len(), f),
        Prompt::SaveAs(f) => ("Save as: ".len(), f),
        Prompt::Finder { query, mode, .. } => (finder_label(*mode).len(), query),
    };
    let before = if matches!(
        p,
        Prompt::Find {
            replace: Some(_),
            on_replace: true,
            ..
        }
    ) {
        before + 1
    } else {
        before
    };
    let x = before
        + field
            .text
            .chars()
            .take(field.cursor)
            .map(|c| char_w(c, 0, 4))
            .sum::<usize>();
    Some((h - 1, x.min(w.saturating_sub(1))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::edit::{Clipboard, Doc};

    struct NoClip;
    impl Clipboard for NoClip {
        fn get(&mut self) -> String {
            String::new()
        }
        fn set(&mut self, _: &str) {}
    }

    fn strip(s: &str) -> String {
        let mut out = String::new();
        let mut esc = false;
        for c in s.chars() {
            if esc {
                if c.is_ascii_alphabetic() || c == '~' {
                    esc = false;
                }
                continue;
            }
            if c == '\x1b' {
                esc = true;
                continue;
            }
            out.push(c);
        }
        out
    }

    #[test]
    fn draws_numbers_text_and_status_and_only_changes() {
        let doc = Doc::new(Some("/tmp/a.rs".into()), "fn main() {\n\tlet x = 1;\n}");
        let mut ed = Editor::new(vec![doc], "/tmp".into(), Box::new(NoClip));
        let mut s = Screen::default();
        let first = String::from_utf8(s.frame(&mut ed, 40, 6)).unwrap();
        let plain = strip(&first);
        assert!(plain.contains("  1  fn main() {"), "{plain:?}");
        assert!(
            plain.contains("  2      let x = 1;"),
            "a tab is 4 cells: {plain:?}"
        );
        assert!(plain.contains("a.rs"));
        assert!(plain.contains("Ln 1, Col 1") || plain.contains("a.rs"));
        // Nothing changed: only the cursor is sent.
        let again = String::from_utf8(s.frame(&mut ed, 40, 6)).unwrap();
        assert!(!strip(&again).contains("main"), "{again:?}");
        assert_eq!(ed.gutter, 5);
    }

    #[test]
    fn status_row_never_passes_the_width() {
        let doc = Doc::new(Some("/tmp/日本語日本語日本語.txt".into()), "x");
        let mut ed = Editor::new(vec![doc], "/tmp".into(), Box::new(NoClip));
        let row = status_row(&mut ed, 20);
        assert_eq!(width(&strip(&row)), 20, "{:?}", strip(&row));
        assert_eq!(fit("日本", 3), "日 ");
    }

    /// The row as text and what each button's cells say.
    fn row(ed: &mut Editor, w: usize) -> (String, Vec<(&'static str, String)>) {
        let text = strip(&status_row(ed, w));
        assert_eq!(width(&text), w, "{text:?}");
        let cells: Vec<char> = text.chars().collect();
        let on = |b: &(std::ops::Range<usize>, &'static str)| {
            (b.1, cells[b.0.clone()].iter().collect::<String>())
        };
        let hits = ed.buttons.iter().map(on).collect();
        (text, hits)
    }

    #[test]
    fn a_message_is_read_whole_in_a_usual_pane() {
        let doc = Doc::new(Some("/tmp/longer_name.rs".into()), "x");
        let mut ed = Editor::new(vec![doc], "/tmp".into(), Box::new(NoClip));
        for (id, says) in [
            ("autosave", "Saves when you leave the file or pane"),
            ("autosave", "Saves a second after you stop typing"),
            ("autosave", "Autosave is off: ⌘S saves"),
        ] {
            ed.run_command(id);
            let (text, hits) = row(&mut ed, 80);
            assert!(text.contains(says) && hits.len() == 2, "{text}");
        }
        // Too narrow for both: the message, and it says that it goes on.
        ed.say("A message that says more than this pane has room for, by far");
        let (text, _) = row(&mut ed, 60);
        assert!(
            text.starts_with(" A message") && text.contains('…'),
            "{text}"
        );
        assert!(!text.contains("longer_name"), "{text}");
    }

    #[test]
    fn the_row_and_its_buttons_take_the_themes_colors() {
        let doc = Doc::new(Some("/tmp/a.rs".into()), "x");
        let mut ed = Editor::new(vec![doc], "/tmp".into(), Box::new(NoClip));
        crate::tui::learn_color("11;rgb:f0/f0/f0", &mut ed.colors);
        crate::tui::learn_color("10;rgb:10/10/10", &mut ed.colors);
        let row = status_row(&mut ed, 90);
        let (r, g, b) = ed.colors.chip();
        assert!(r < 0xf0, "{r}");
        assert!(
            row.contains(&format!("48;2;{r};{g};{b}m Format ")),
            "{row:?}"
        );
        assert!(!row.contains("[0;7m"), "{row:?}");
    }

    #[test]
    fn buttons_are_where_they_say_and_go_in_order() {
        let doc = Doc::new(Some("/tmp/a.rs".into()), "x");
        let mut ed = Editor::new(vec![doc], "/tmp".into(), Box::new(NoClip));
        let (text, hits) = row(&mut ed, 100);
        let format = ("format", " Format ".to_string());
        let auto = ("autosave", " ○ Autosave ".to_string());
        assert_eq!(hits, [format.clone(), auto.clone()], "nothing to save yet");
        assert!(
            text.contains("Ln 1, Col 1") && text.contains("Rust"),
            "{text}"
        );
        ed.doc().type_text("y");
        let save = ("save", " Save ".to_string());
        assert_eq!(row(&mut ed, 100).1, [save.clone(), format.clone(), auto]);
        // Narrower: first the hints and facts, then Autosave, then Format.
        let (text, hits) = row(&mut ed, 44);
        assert_eq!(hits.len(), 3, "{text}");
        assert!(!text.contains("Spaces"), "{text}");
        assert_eq!(row(&mut ed, 30).1, [save.clone(), format]);
        assert_eq!(row(&mut ed, 18).1, [save]);
        assert_eq!(row(&mut ed, 12).1, []);
        for w in 2..140 {
            row(&mut ed, w);
        }
        // A message leaves the buttons where they are.
        ed.say("Not saved: something long that doesn't fit in this row at all");
        let (text, hits) = row(&mut ed, 60);
        assert_eq!(hits.len(), 3, "{text}");
        assert!(text.contains("Not saved: some"), "{text}");
        // No formatter fits, a prompt is open.
        ed.doc().path = Some("/tmp/a.txt".into());
        assert!(row(&mut ed, 100).1.iter().all(|h| h.0 != "format"));
        ed.run_command("line");
        assert!(row(&mut ed, 60).1.is_empty());
    }

    #[test]
    fn cuts_wide_lines_at_the_window() {
        let mut row = String::new();
        let chars: Vec<char> = "日本語abc".chars().collect();
        let looks = vec![Look::default(); chars.len() + 1];
        draw_cells(&mut row, &chars, &looks, 1, 4, 4);
        // 日 is cut by the left edge (a space), 語 doesn't fit (a space).
        assert_eq!(strip(&row), " 本 ");
    }
}
