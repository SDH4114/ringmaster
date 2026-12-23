//! What a browser pane shows, without any I/O: the page's state and how it
//! changes, addresses a person types, what may be loaded, and where the
//! parts of the pane are.

use serde::{Deserialize, Serialize};

use super::notes::{self, Element, Note};
use super::wire::Input;
use crate::engine::layout::Rect;

/// Where a search goes.
const SEARCH: &str = "https://duckduckgo.com/?q=";
pub const BLANK: &str = "about:blank";
const URL_MOST: usize = 4000;
const TITLE_MOST: usize = 200;

/// The state of one browser pane. The program keeps it, the terminal draws
/// it (`Term.web`), so it outlives the window.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Page {
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub back: bool,
    pub forward: bool,
    pub notes: Vec<Note>,
    /// The number of the last note made.
    pub last_note: u32,
}

impl Page {
    pub fn new(url: &str) -> Page {
        Page {
            url: url.to_string(),
            ..Page::default()
        }
    }

    /// What the window says, applied. True if something changed.
    pub fn apply(&mut self, input: Input) -> bool {
        let before = self.clone();
        match input {
            Input::Hello => {}
            Input::State {
                url,
                title,
                loading,
                back,
                forward,
            } => {
                if allowed(&url) && url.len() <= URL_MOST {
                    self.url = url;
                }
                self.title = plain_line(&title, TITLE_MOST);
                (self.loading, self.back, self.forward) = (loading, back, forward);
            }
            Input::Note { note } => {
                if self.notes.len() < notes::MOST && !note.words.trim().is_empty() {
                    self.last_note += 1;
                    let id = self.last_note;
                    self.notes.push(Note { id, ..note }.clipped());
                }
            }
            Input::Edit { id, words } => {
                let note = self.notes.iter_mut().find(|n| n.id == id);
                if let Some(n) = note.filter(|_| !words.trim().is_empty()) {
                    n.words = words;
                    *n = std::mem::take(n).clipped();
                }
            }
            Input::Delete { id } => self.notes.retain(|n| n.id != id),
            Input::Clear => self.notes.clear(),
        }
        *self != before
    }

    /// The pane's title: the page's, else its address.
    pub fn name(&self) -> String {
        match self.title.is_empty() {
            true => plain_line(short(&self.url), TITLE_MOST),
            false => self.title.clone(),
        }
    }
}

/// One line without control characters (a page chose it).
pub fn plain_line(s: &str, most: usize) -> String {
    let line: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    notes::clip(line.trim(), most)
}

/// An address without its scheme and a lone last slash.
pub fn short(url: &str) -> &str {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    rest.strip_suffix('/').unwrap_or(rest)
}

/// Whether a page may be loaded: http, https and the blank page only.
pub fn allowed(url: &str) -> bool {
    let low = url.to_ascii_lowercase();
    low.starts_with("http://")
        || low.starts_with("https://")
        || low == BLANK
        || low.starts_with("about:blank#")
}

/// The address for what a person typed: an address as it is, a host with
/// the scheme it takes, anything else a search. Err: why it is refused.
pub fn address(typed: &str) -> Result<String, String> {
    let t = typed.trim();
    if t.is_empty() {
        return Ok(BLANK.into());
    }
    if t.chars().any(char::is_whitespace) {
        return Ok(search(t));
    }
    if allowed(t) {
        return Ok(t.to_string());
    }
    if let Some((scheme, _)) = t.split_once("://")
        && is_scheme(scheme)
    {
        return Err(refused(scheme));
    }
    let end = t.find(['/', '?', '#']).unwrap_or(t.len());
    let host = &t[..end];
    if let Some((name, port)) = host.rsplit_once(':')
        && !name.ends_with(':')
        && !port.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
        && is_host(name, true)
    {
        return Ok(format!("{}://{t}", scheme_for(name)));
    }
    if is_host(host, false) {
        return Ok(format!("{}://{t}", scheme_for(host)));
    }
    // "mailto:x", "javascript:...", "file:/etc" and apps' own links.
    if let Some((scheme, _)) = t.split_once(':')
        && is_scheme(scheme)
    {
        return Err(refused(scheme));
    }
    Ok(search(t))
}

pub fn refused(scheme: &str) -> String {
    format!(
        "\u{201c}{}:\u{201d} addresses aren't opened here: http and https only",
        notes::clip(&scheme.to_ascii_lowercase(), 20)
    )
}

fn is_scheme(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
}

/// A name that is a host by its look. `with_port`: a single word is one too.
fn is_host(host: &str, with_port: bool) -> bool {
    if host.starts_with('[') && host.ends_with(']') {
        return true;
    }
    let word = |l: &str| {
        !l.is_empty()
            && l.chars()
                .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
    };
    if !host.split('.').all(word) {
        return false;
    }
    if host.eq_ignore_ascii_case("localhost") || with_port {
        return true;
    }
    match host.rsplit_once('.') {
        // "3.14" is not a host; four numbers are an address.
        Some((_, last)) if last.bytes().all(|b| b.is_ascii_digit()) => {
            host.parse::<std::net::Ipv4Addr>().is_ok()
        }
        Some((_, last)) => last.chars().count() >= 2,
        None => false,
    }
}

/// Servers on this computer and the local network seldom have certificates.
fn scheme_for(host: &str) -> &'static str {
    let h = host.to_ascii_lowercase();
    let local = h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h == "[::1]"
        || h.parse::<std::net::Ipv4Addr>()
            .is_ok_and(|a| a.is_loopback() || a.is_private() || a.is_unspecified());
    if local { "http" } else { "https" }
}

fn search(text: &str) -> String {
    let mut out = SEARCH.to_string();
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// What the web view reports.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, PartialEq)]
pub enum Event {
    /// The address, title or loading state may have changed.
    Changed,
    /// A page finished loading: its script starts anew.
    Loaded,
    Script(Script),
    /// An address that isn't opened, with why.
    Refused(String),
    /// Something that would be downloaded, at this address.
    Download(String),
    /// Why a page didn't load.
    Failed(String),
}

/// How the web view stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Live {
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub back: bool,
    pub forward: bool,
}

impl Live {
    pub fn input(&self) -> Input {
        let Live {
            url,
            title,
            loading,
            back,
            forward,
        } = self.clone();
        Input::State {
            url,
            title,
            loading,
            back,
            forward,
        }
    }
}

/// A message of Ringmaster's script in the page (`annotate.js`).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, PartialEq)]
pub enum Script {
    Picked(Element),
    /// Esc: stop annotating.
    Cancelled,
    /// The address or title changed without a navigation.
    Moved,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl Script {
    pub fn parse(json: &str) -> Option<Script> {
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "lowercase")]
        enum Said {
            Pick { element: Element },
            Cancel,
            Moved,
        }
        Some(match serde_json::from_str(json).ok()? {
            Said::Pick { element } => Script::Picked(element.clipped()),
            Said::Cancel => Script::Cancelled,
            Said::Moved => Script::Moved,
        })
    }
}

/// The parts of a browser pane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parts {
    pub bar: Rect,
    /// The note field or a notice, when there is one (else no height).
    pub row: Rect,
    /// Where the page shows.
    pub page: Rect,
}

/// The toolbar (`line` px high), a second line if `row`, the page below.
/// The page leaves `gap` px at the sides and the bottom, so the dividers
/// between panes can still be dragged.
pub fn parts(pane: Rect, line: usize, row: bool, gap: usize) -> Parts {
    let bar = Rect {
        h: line.min(pane.h),
        ..pane
    };
    let row = Rect {
        y: bar.y + bar.h,
        h: if row { line.min(pane.h - bar.h) } else { 0 },
        ..pane
    };
    let top = row.y + row.h;
    let page = Rect {
        x: pane.x + gap,
        y: top,
        w: pane.w.saturating_sub(gap * 2),
        h: (pane.y + pane.h).saturating_sub(top + gap),
    };
    Parts { bar, row, page }
}

/// A rectangle of window pixels as a subview's frame in points (x, y,
/// width, height). `flipped`: the parent view's y grows downward; else it
/// is measured from the parent's bottom, `height` points high.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn frame_in_points(r: Rect, scale: f64, height: f64, flipped: bool) -> (f64, f64, f64, f64) {
    let s = if scale > 0.0 { scale } else { 1.0 };
    let (x, y) = (r.x as f64 / s, r.y as f64 / s);
    let (w, h) = (r.w as f64 / s, r.h as f64 / s);
    (x, if flipped { y } else { height - y - h }, w, h)
}

/// Whether two rectangles share a pixel.
pub fn overlap(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::notes::Element;

    #[test]
    fn typed_addresses() {
        for (typed, url) in [
            ("localhost:3000", "http://localhost:3000"),
            (" localhost:3000/a?b=1 ", "http://localhost:3000/a?b=1"),
            ("localhost", "http://localhost"),
            ("127.0.0.1:8000", "http://127.0.0.1:8000"),
            ("[::1]:5173", "http://[::1]:5173"),
            ("192.168.1.4", "http://192.168.1.4"),
            ("nas.local/x", "http://nas.local/x"),
            ("myhost:8080", "https://myhost:8080"),
            ("example.com", "https://example.com"),
            ("docs.rs/serde#x", "https://docs.rs/serde#x"),
            ("http://example.com", "http://example.com"),
            ("HTTPS://Example.com/A", "HTTPS://Example.com/A"),
            ("about:blank", "about:blank"),
            ("", "about:blank"),
            ("rust", "https://duckduckgo.com/?q=rust"),
            ("3.14", "https://duckduckgo.com/?q=3.14"),
            (
                "what is a c++ lambda",
                "https://duckduckgo.com/?q=what+is+a+c%2B%2B+lambda",
            ),
            ("кот", "https://duckduckgo.com/?q=%D0%BA%D0%BE%D1%82"),
        ] {
            assert_eq!(address(typed), Ok(url.to_string()), "{typed}");
        }
    }

    #[test]
    fn other_schemes_are_refused() {
        for typed in [
            "file:///etc/passwd",
            "file:/etc/passwd",
            "javascript:alert(1)",
            "data:text/html,x",
            "mailto:a@b.co",
            "zoommtg://join",
            "ftp://example.com",
            "about:config",
            "ssh:user@host",
        ] {
            let why = address(typed).unwrap_err();
            assert!(why.contains("http and https only"), "{typed}: {why}");
            assert!(!allowed(typed), "{typed}");
        }
        assert!(allowed("https://a.b") && allowed("about:blank#x"));
    }

    fn state(url: &str, title: &str) -> Input {
        Input::State {
            url: url.into(),
            title: title.into(),
            loading: true,
            back: true,
            forward: false,
        }
    }

    #[test]
    fn the_page_follows_the_window_but_takes_no_other_scheme() {
        let mut p = Page::new("http://localhost:1");
        assert!(p.apply(state("https://a.example/", "A\u{1b}]0;x\u{7}\nB")));
        assert_eq!(p.url, "https://a.example/");
        assert!(!p.title.chars().any(char::is_control), "{:?}", p.title);
        assert!(p.loading && p.back && !p.forward);
        assert!(p.apply(state("file:///etc/passwd", "")));
        assert_eq!(p.url, "https://a.example/");
        assert_eq!(p.name(), "a.example");
        assert!(!p.apply(state("file:///x", "")), "nothing changed");
    }

    #[test]
    fn notes_are_numbered_edited_and_deleted() {
        let note = |words: &str| Input::Note {
            note: Note {
                element: Element::default(),
                words: words.into(),
                ..Note::default()
            },
        };
        let mut p = Page::default();
        assert!(p.apply(note("one")) && p.apply(note("two")));
        assert!(!p.apply(note("  ")), "no words, no note");
        assert!(p.apply(Input::Delete { id: 1 }));
        assert!(p.apply(note("three")));
        let ids: Vec<u32> = p.notes.iter().map(|n| n.id).collect();
        assert_eq!(ids, [2, 3], "numbers aren't used twice");
        assert!(p.apply(Input::Edit {
            id: 3,
            words: "3".into()
        }));
        assert!(!p.apply(Input::Edit {
            id: 3,
            words: " ".into()
        }));
        assert_eq!(p.notes[1].words, "3");
        assert!(p.apply(Input::Clear) && p.notes.is_empty());
        for _ in 0..notes::MOST + 5 {
            p.apply(note("x"));
        }
        assert_eq!(p.notes.len(), notes::MOST);
    }

    #[test]
    fn the_page_sits_under_the_toolbar() {
        let pane = Rect {
            x: 100,
            y: 50,
            w: 800,
            h: 600,
        };
        let p = parts(pane, 40, false, 4);
        assert_eq!(p.bar, Rect { h: 40, ..pane });
        assert_eq!(p.row.h, 0);
        assert_eq!(
            p.page,
            Rect {
                x: 104,
                y: 90,
                w: 792,
                h: 556
            }
        );
        let p = parts(pane, 40, true, 4);
        assert_eq!((p.row.y, p.row.h, p.page.y, p.page.h), (90, 40, 130, 516));
        // A pane too small for it all never goes past its edges.
        let tiny = Rect { h: 30, ..pane };
        let p = parts(tiny, 40, true, 4);
        assert_eq!((p.bar.h, p.row.h, p.page.h), (30, 0, 0));
    }

    #[test]
    fn the_scripts_messages_are_read_and_cut() {
        let long = "x".repeat(5000);
        let json = format!(
            r##"{{"kind":"pick","element":{{"selector":"#a","tag":"div","text":"{long}",
            "width":10,"height":2,"styles":[["color","red"]],"html":"<div>"}}}}"##
        );
        let Some(Script::Picked(e)) = Script::parse(&json) else {
            panic!("not a pick");
        };
        assert_eq!((e.selector.as_str(), e.width), ("#a", 10));
        assert!(e.text.chars().count() < 300);
        assert_eq!(e.styles, [("color".to_string(), "red".to_string())]);
        assert_eq!(
            Script::parse(r#"{"kind":"cancel"}"#),
            Some(Script::Cancelled)
        );
        assert_eq!(Script::parse(r#"{"kind":"moved"}"#), Some(Script::Moved));
        assert_eq!(Script::parse(r#"{"kind":"run","action":"quit"}"#), None);
        assert_eq!(Script::parse("quit"), None);
    }

    #[test]
    fn frames_are_in_points_of_the_parent() {
        let r = Rect {
            x: 200,
            y: 100,
            w: 400,
            h: 300,
        };
        assert_eq!(
            frame_in_points(r, 2.0, 500.0, true),
            (100.0, 50.0, 200.0, 150.0)
        );
        assert_eq!(
            frame_in_points(r, 2.0, 500.0, false),
            (100.0, 300.0, 200.0, 150.0)
        );
        let edge = Rect {
            x: 600,
            y: 100,
            w: 10,
            h: 10,
        };
        assert!(!overlap(r, edge), "touching is not overlapping");
        assert!(overlap(r, Rect { x: 599, ..edge }));
    }
}
