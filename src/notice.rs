//! The welcome sheet (first launch) and What's New (after an update):
//! what they say and when they show. `seen.toml` beside session.toml keeps
//! the last version the user saw; `assets/whats-new.toml` lists what each
//! version brought. chrome.rs draws a `Notice`, main.rs shows it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Welcome,
    WhatsNew,
}

/// One line of a sheet: an SF Symbol, a title and a sentence.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Item {
    pub symbol: String,
    pub title: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub kind: Kind,
    pub title: String,
    pub subtitle: String,
    pub items: Vec<Item>,
    /// Buttons, the first is the default (Enter).
    pub buttons: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct Releases {
    release: Vec<Release>,
}

#[derive(Debug, Deserialize)]
struct Release {
    version: String,
    items: Vec<Item>,
}

const WHATS_NEW: &str = include_str!("../assets/whats-new.toml");

/// `1.2.3` as numbers (missing or bad parts are 0).
pub(crate) fn parse_version(v: &str) -> (u32, u32, u32) {
    let mut n = v
        .trim()
        .split('.')
        .map(|p| p.trim().parse::<u32>().unwrap_or(0));
    (
        n.next().unwrap_or(0),
        n.next().unwrap_or(0),
        n.next().unwrap_or(0),
    )
}

/// What versions after `seen` up to `current` brought, newest first.
fn items_since(text: &str, seen: &str, current: &str) -> Vec<Item> {
    let Ok(all) = toml::from_str::<Releases>(text) else {
        return Vec::new();
    };
    let (seen, current) = (parse_version(seen), parse_version(current));
    all.release
        .into_iter()
        .filter(|r| {
            let v = parse_version(&r.version);
            v > seen && v <= current
        })
        .flat_map(|r| r.items)
        .collect()
}

/// The What's New sheet for an update from `seen` to `current`; None when
/// those versions brought nothing listed.
pub fn whats_new(seen: &str, current: &str) -> Option<Notice> {
    let items = items_since(WHATS_NEW, seen, current);
    (!items.is_empty()).then(|| Notice {
        kind: Kind::WhatsNew,
        title: "What's New in Ringmaster".into(),
        subtitle: format!("Version {current}"),
        items,
        buttons: vec!["Continue".into()],
    })
}

/// What's New of the running version itself (the Help menu shows it any
/// time).
pub fn whats_new_now() -> Option<Notice> {
    let current = env!("CARGO_PKG_VERSION");
    let (a, b, c) = parse_version(current);
    // Everything listed for this version: "seen" is the one just before.
    let before = match (a, b, c) {
        (a, b, c) if c > 0 => format!("{a}.{b}.{}", c - 1),
        (a, b, _) if b > 0 => format!("{a}.{}.999999", b - 1),
        (a, _, _) => format!("{}.999999.999999", a.saturating_sub(1)),
    };
    whats_new(&before, current)
}

pub fn welcome() -> Notice {
    let item = |symbol: &str, title: &str, text: &str| Item {
        symbol: symbol.into(),
        title: title.into(),
        text: text.into(),
    };
    Notice {
        kind: Kind::Welcome,
        title: "Welcome to Ringmaster".into(),
        subtitle: "One app to rule them all".into(),
        items: vec![
            item(
                "folder",
                "Spaces are projects",
                "Each space is a folder with its tabs and splits. The SPACES + in the sidebar makes one.",
            ),
            item(
                "sparkles",
                "Agents at a glance",
                "Start Claude Code, Codex and others from the + menu; the sidebar shows who works and who needs you.",
            ),
            item(
                "terminal",
                "The ring command",
                "Agents and scripts start and steer each other: ring run, ring send, ring wait, ring window.",
            ),
            item(
                "magnifyingglass",
                "Everything from the keyboard",
                "Cmd+Shift+P opens the command palette, Cmd+P goes to any tab, Cmd+/ lists the shortcuts.",
            ),
            item(
                "gearshape",
                "Make it yours",
                "Cmd+, opens Settings; themes, keybinds and plugins are plain files in ~/.config/ringmaster.",
            ),
        ],
        buttons: vec!["Get Started".into(), "Connect Claude Code".into()],
    }
}

/// What the user has seen (`seen.toml`).
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    /// The newest version whose What's New (or welcome) was shown.
    #[serde(default)]
    pub version: String,
}

pub fn path() -> PathBuf {
    crate::session::state_dir().join("seen.toml")
}

pub fn load(path: &Path) -> Option<Seen> {
    toml::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

pub fn save(path: &Path, seen: &Seen) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = toml::to_string(seen).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| e.to_string())
}

/// What to show at launch: nothing seen before is a first launch (the
/// welcome), unless Ringmaster ran here before this file existed
/// (`used_before`: saved spaces or a session), which counts as 1.0.0. An
/// older seen version gets What's New when the versions between brought
/// something.
pub fn at_launch(seen: Option<&Seen>, used_before: bool, current: &str) -> Option<Notice> {
    let seen_version = match seen {
        Some(s) => s.version.as_str(),
        None if used_before => "1.0.0",
        None => return Some(welcome()),
    };
    if parse_version(seen_version) >= parse_version(current) {
        return None;
    }
    whats_new(seen_version, current)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"
[[release]]
version = "1.2.0"
items = [{ symbol = "a", title = "Two", text = "t" }]

[[release]]
version = "1.1.0"
items = [{ symbol = "b", title = "One", text = "t" }]
"#;

    #[test]
    fn versions_compare_by_number() {
        assert!(parse_version("1.10.0") > parse_version("1.9.3"));
        assert_eq!(parse_version("2"), (2, 0, 0));
        assert_eq!(parse_version("x.1"), (0, 1, 0));
    }

    #[test]
    fn items_between_versions() {
        let titles = |seen, cur| -> Vec<String> {
            items_since(LIST, seen, cur)
                .into_iter()
                .map(|i| i.title)
                .collect()
        };
        assert_eq!(titles("1.0.0", "1.2.0"), ["Two", "One"]);
        assert_eq!(titles("1.1.0", "1.2.0"), ["Two"]);
        assert_eq!(titles("1.0.0", "1.1.5"), ["One"]);
        assert!(titles("1.2.0", "1.2.0").is_empty());
        assert!(items_since("not toml", "0.0.0", "9.9.9").is_empty());
    }

    #[test]
    fn what_shows_at_launch() {
        let kind = |seen: Option<&Seen>, used, cur| at_launch(seen, used, cur).map(|n| n.kind);
        assert_eq!(kind(None, false, "1.1.0"), Some(Kind::Welcome));
        assert_eq!(kind(None, true, "1.1.0"), Some(Kind::WhatsNew));
        assert_eq!(kind(None, true, "1.0.0"), None);
        let seen = Seen {
            version: "1.1.0".into(),
        };
        assert_eq!(kind(Some(&seen), true, "1.1.0"), None);
        assert_eq!(
            kind(Some(&seen), true, "1.0.9"),
            None,
            "a downgrade says nothing"
        );
    }

    #[test]
    fn this_version_has_whats_new() {
        let n = whats_new_now().expect("assets/whats-new.toml lists this version");
        assert!(!n.items.is_empty());
        assert!(welcome().items.iter().all(|i| !i.symbol.is_empty()));
    }

    #[test]
    fn seen_round_trip() {
        let dir = std::env::temp_dir().join(format!("ring-seen-{}", std::process::id()));
        let p = dir.join("seen.toml");
        assert!(load(&p).is_none());
        let seen = Seen {
            version: "1.1.0".into(),
        };
        save(&p, &seen).unwrap();
        assert_eq!(load(&p), Some(seen));
        let _ = std::fs::remove_dir_all(dir);
    }
}
