//! What all kinds of Mermaid diagrams share: comments, the title before
//! the diagram, and how labels are written.
//! The syntax: https://mermaid.js.org/intro/syntax-reference.html

/// Labels longer than this aren't for a picture.
const LABEL: usize = 400;

pub struct Source {
    pub title: String,
    /// Without comments; the first one names the kind of diagram.
    pub lines: Vec<String>,
}

pub fn source(text: &str) -> Option<Source> {
    let mut title = String::new();
    let mut lines = Vec::new();
    let mut all = text.lines().skip_while(|l| l.trim().is_empty()).peekable();
    if all.peek().is_some_and(|l| l.trim() == "---") {
        all.next();
        loop {
            let l = all.next()?;
            if l.trim() == "---" {
                break;
            }
            if let Some(t) = l.strip_prefix("title:") {
                title = label(t.trim().trim_matches(['"', '\'']))?;
            }
        }
    }
    let mut setting = false;
    for l in all {
        let t = l.trim();
        // %%{init: ...}%% sets colors and fonts: those are the theme's here.
        if setting || t.starts_with("%%{") {
            setting = !t.contains("}%%");
            continue;
        }
        if t.is_empty() || t.starts_with("%%") {
            continue;
        }
        lines.push(uncommented(l).to_string());
    }
    (!setting && !lines.is_empty()).then_some(Source { title, lines })
}

/// Without a comment at its end.
fn uncommented(l: &str) -> &str {
    let mut quoted = false;
    for (i, c) in l.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '%' if !quoted && l[i..].starts_with("%%") && l[..i].ends_with(char::is_whitespace) => {
                return l[..i].trim_end();
            }
            _ => {}
        }
    }
    l
}

/// The first word of a line and what follows it.
pub fn word(l: &str) -> (&str, &str) {
    let l = l.trim();
    match l.split_once(char::is_whitespace) {
        Some((w, rest)) => (w, rest.trim()),
        None => (l, ""),
    }
}

/// A label as people read it: line breaks, character codes, no markup.
/// None when it is too long.
pub fn label(raw: &str) -> Option<String> {
    let mut t = raw.trim();
    if t.len() > LABEL * 4 {
        return None;
    }
    if let Some(inner) = t.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        t = inner.trim();
    }
    // "`Text in **Markdown**`"
    let marked = t.len() > 1 && t.starts_with('`') && t.ends_with('`');
    let mut s = if marked {
        t[1..t.len() - 1].replace("**", "").replace(['*', '_'], "")
    } else {
        t.to_string()
    };
    s = tags(&s).replace("\\n", "\n");
    s = codes(&s);
    // Names of icons from a web font.
    let icon = |w: &&str| {
        let kind = w.split_once(":fa-").map(|(a, _)| a);
        !matches!(
            kind,
            Some("fa" | "fab" | "fas" | "far" | "fal" | "fad" | "fak")
        )
    };
    let lines: Vec<String> = s
        .lines()
        .map(|l| {
            l.split_whitespace()
                .filter(icon)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    let s = lines.join("\n").trim().to_string();
    (s.chars().count() <= LABEL && !s.contains(|c: char| c.is_control() && c != '\n')).then_some(s)
}

/// `<br/>` is a line break; the usual tags of text go, other `<` stay.
fn tags(s: &str) -> String {
    const KNOWN: [&str; 14] = [
        "b", "i", "u", "em", "strong", "small", "sub", "sup", "code", "span", "div", "p", "center",
        "font",
    ];
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let tag = rest.find('>').map(|e| (&rest[1..e], e));
        let name = tag.map(|(t, _)| {
            let t = t.trim_matches('/').trim();
            t.split_whitespace().next().unwrap_or("").to_lowercase()
        });
        match (tag, name.as_deref()) {
            (Some((_, e)), Some("br")) => {
                out.push('\n');
                rest = &rest[e + 1..];
            }
            (Some((_, e)), Some(n)) if KNOWN.contains(&n) => rest = &rest[e + 1..],
            _ => {
                out.push('<');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// `#35;` `#quot;` and `&amp;`.
fn codes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find(['#', '&']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        match end.and_then(|e| Some((code(&rest[1..e])?, e))) {
            Some((c, e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            None => {
                let c = rest.chars().next().unwrap_or(' ');
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    out + rest
}

fn code(name: &str) -> Option<char> {
    let name = name.strip_prefix('#').unwrap_or(name);
    if let Ok(n) = name.parse::<u32>() {
        return char::from_u32(n).filter(|c| !c.is_control());
    }
    Some(match name {
        "quot" => '"',
        "apos" => '\'',
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "nbsp" => ' ',
        "semi" => ';',
        "colon" => ':',
        "num" => '#',
        "infin" => '∞',
        "rarr" => '→',
        "larr" => '←',
        "hearts" => '♥',
        "check" => '✓',
        "times" => '×',
        "ge" => '≥',
        "le" => '≤',
        "ne" => '≠',
        "hellip" => '…',
        "mdash" => '—',
        "ndash" => '–',
        "bull" => '•',
        "middot" => '·',
        _ => return None,
    })
}

/// Whether there is an unread `;` code at the end of `s` ("#35").
pub fn ends_in_code(s: &str) -> bool {
    let tail = s.rfind('#').map(|i| &s[i + 1..]);
    tail.is_some_and(|t| code(t).is_some())
}

/// `#f9f`, `#ff99ff` and the common names.
pub fn color(s: &str) -> Option<u32> {
    let s = s.trim().trim_end_matches(';').to_lowercase();
    if let Some(hex) = s.strip_prefix('#') {
        let n = u32::from_str_radix(hex, 16).ok()?;
        return match hex.len() {
            6 => Some(n),
            3 => {
                let part = |shift: u32| ((n >> shift) & 0xf) * 17;
                Some(part(8) << 16 | part(4) << 8 | part(0))
            }
            _ => None,
        };
    }
    Some(match s.as_str() {
        "red" | "crimson" | "tomato" => 0xd9_3a3a,
        "lightcoral" | "salmon" | "pink" | "lightpink" => 0xf0_8a8a,
        "green" | "seagreen" | "limegreen" => 0x2e_9e4f,
        "lightgreen" | "palegreen" | "lime" => 0x7f_d08a,
        "blue" | "royalblue" | "steelblue" => 0x3a_6fd9,
        "lightblue" | "skyblue" | "lightskyblue" => 0x7f_b8e8,
        "yellow" | "gold" | "lightyellow" => 0xe8_c840,
        "orange" | "darkorange" => 0xe8_903a,
        "purple" | "violet" | "plum" => 0xa0_62d0,
        "gray" | "grey" | "lightgray" | "lightgrey" => 0x90_9090,
        "cyan" | "aqua" | "teal" => 0x3a_b5b5,
        _ => return None,
    })
}

/// The color a box gets from `fill:#f9f,stroke:#333`.
pub fn fill(style: &str) -> Option<u32> {
    style
        .split(',')
        .filter_map(|p| p.split_once(':'))
        .find(|(k, _)| k.trim() == "fill")
        .and_then(|(_, v)| color(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_plain_text() {
        let l = |s: &str| label(s).expect("a label");
        assert_eq!(l("\"Hello<br/>there\""), "Hello\nthere");
        assert_eq!(l("a <b>bold</b> x < y"), "a bold x < y");
        assert_eq!(l("#quot;hi#quot; #35;1 &amp; &lt;T&gt;"), "\"hi\" #1 & <T>");
        assert_eq!(l("\"`The **cat**`\""), "The cat");
        assert_eq!(l("fa:fa-user Person"), "Person");
        assert_eq!(l("issue #12; done"), "issue #12; done");
        assert!(label(&"x".repeat(500)).is_none());
    }

    #[test]
    fn comments_and_settings_go_and_the_title_stays() {
        let s = source(
            "---\ntitle: Orders\nconfig:\n  look: x\n---\n%%{init: {\n'theme': 1}}%%\n\
             graph TD\n%% note\n A --> B %% why\n",
        )
        .expect("a diagram");
        assert_eq!(s.title, "Orders");
        assert_eq!(s.lines, ["graph TD", " A --> B"]);
        assert!(source("---\ntitle: never ends").is_none());
        assert!(source("%% nothing").is_none());
    }

    #[test]
    fn colors_are_read() {
        assert_eq!(color("#f9f"), Some(0xff99ff));
        assert_eq!(fill("stroke:#333,fill:#00ff00"), Some(0x00ff00));
        assert_eq!(fill("stroke:#333"), None);
    }
}
