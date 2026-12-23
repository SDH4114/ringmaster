//! What Go To finds: open terminals, the project's files, saved sessions
//! and what can be started. Every group has a heading, so it shows what is
//! open already and what a row will open.

use crate::engine::action::Action;
use crate::palette::{Place, To, score_low};
use std::path::{Path, PathBuf};

/// Rows of a group while something is typed: more letters find the rest.
const FILES: usize = 12;
const OTHERS: usize = 8;

/// A file of the project.
struct File {
    path: String,
    low: String,
}

/// Everything the list can show. Files and sessions come in later.
#[derive(Default)]
pub struct Pool {
    /// Terminals that are open, those that need somebody first.
    pub open: Vec<Place>,
    /// What can be started here.
    pub new: Vec<Place>,
    pub sessions: Vec<Place>,
    /// Sessions were asked for.
    pub asked: bool,
    /// The project whose files are listed; None on another computer.
    pub root: Option<PathBuf>,
    files: Vec<File>,
}

/// A row, with the heading over it when it starts a group.
pub type Row = (Option<String>, Place);

/// A typed word, in lowercase.
struct Word {
    text: String,
    letters: Vec<char>,
}

/// How well a name fits a typed word; the letters alone say the least.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Eq, Ord)]
enum Fit {
    Letters,
    Inside,
    Start,
    Whole,
}

fn fit(name: &str, rest: &str, word: &str) -> Fit {
    match () {
        _ if name == word => Fit::Whole,
        _ if name.starts_with(word) => Fit::Start,
        _ if name.contains(word) || rest.contains(word) => Fit::Inside,
        _ => Fit::Letters,
    }
}

/// Every word has to be there; the worst one counts.
fn rank(name: &str, all: &str, words: &[Word]) -> Option<(Fit, i32)> {
    let mut sum = 0;
    let mut worst = Fit::Whole;
    for w in words {
        let named = score_low(name, &w.letters).map(|s| s + 12);
        sum += named.or_else(|| score_low(all, &w.letters))?;
        worst = worst.min(fit(name, all, &w.text));
    }
    Some((worst, sum))
}

impl Pool {
    pub fn new(open: Vec<Place>, new: Vec<Place>, root: Option<PathBuf>) -> Pool {
        Pool {
            open,
            new,
            root,
            ..Pool::default()
        }
    }

    pub fn set_files(&mut self, files: Vec<String>) {
        self.files = files
            .into_iter()
            .map(|path| File {
                low: path.to_lowercase(),
                path,
            })
            .collect();
    }

    /// The list for what is typed.
    pub fn rows(&self, query: &str) -> Vec<Row> {
        let query = query.trim();
        let words = split(query);
        let mut groups = vec![
            ("Open".to_string(), listed(&self.open, &words, OTHERS)),
            (self.files_title(), self.files(query)),
            ("New".to_string(), listed(&self.new, &words, OTHERS)),
        ];
        if let Some(p) = self.typed(query) {
            groups[2].1.insert(0, (Fit::Whole, p));
        }
        if !words.is_empty() {
            // Sessions come in late: they never push away a row that
            // somebody is about to choose.
            clean(&mut groups);
            let sessions = listed(&self.sessions, &words, OTHERS);
            let named = groups.iter().any(|g| best(g) > Some(Fit::Letters));
            let mut last = vec![("Continue a session".to_string(), sessions)];
            clean(&mut last);
            last.retain(|g| !named || best(g) > Some(Fit::Letters));
            groups.extend(last);
        }
        let mut out = Vec::new();
        for (title, places) in groups {
            let mut head = Some(title);
            out.extend(places.into_iter().map(|(_, p)| (head.take(), p)));
        }
        out
    }

    fn files_title(&self) -> String {
        let name = self.root.as_deref().and_then(Path::file_name);
        format!("Files in {}", name.unwrap_or_default().to_string_lossy())
    }

    /// The files that fit; `name.rs:12` goes to that line.
    fn files(&self, query: &str) -> Vec<(Fit, Place)> {
        let (path, at) = crate::editor::place_suffix(query);
        let words = split(path);
        let Some(root) = self.root.as_deref().filter(|_| !words.is_empty()) else {
            return Vec::new();
        };
        let mut hits: Vec<((Fit, i32), &File)> = Vec::new();
        for f in &self.files {
            let name = f.low.rsplit('/').next().unwrap_or(&f.low);
            if let Some(r) = rank(name, &f.low, &words) {
                hits.push((r, f));
            }
        }
        // Of two alike the one with the shorter path.
        hits.sort_by_key(|((fit, score), f)| (std::cmp::Reverse((*fit, *score)), f.path.len()));
        let place = |((fit, _), f): ((Fit, i32), &File)| {
            let (dir, name) = f.path.rsplit_once('/').unwrap_or(("", &f.path));
            (fit, file(&root.join(&f.path), name, dir, at))
        };
        hits.into_iter().take(FILES).map(place).collect()
    }

    /// What was typed is an address, an issue's number or a path.
    fn typed(&self, query: &str) -> Option<Place> {
        let place = |title: String, detail: &str, to: To| Place {
            tab: None,
            title,
            detail: detail.into(),
            to,
            icon: None,
        };
        let page = |q: &str| q.starts_with("https://github.com/") || q.contains("/-/");
        let number = query.starts_with(['#', '!']) || page(query);
        if number
            && self.root.is_some()
            && let Some(what) = crate::pr::source::asks(query)
        {
            let title = format!("New worktree from {}", crate::pr::source::written(&what));
            let detail = match query.starts_with('!') || query.contains("/-/") {
                true => "issue or merge request",
                false => "issue or pull request",
            };
            return Some(place(title, detail, To::From(what)));
        }
        if let Some(link) = link(query) {
            return Some(place(format!("Open {link}"), "browser", To::Link(link)));
        }
        let path = match query.strip_prefix("~/") {
            Some(rest) => dirs::home_dir()?.join(rest),
            None if query.starts_with('/') => PathBuf::from(query),
            None => return None,
        };
        if path.is_dir() {
            let to = To::Folder(path.to_string_lossy().into_owned());
            return Some(place(format!("Open {query}"), "folder as a space", to));
        }
        let (name, at) = match path.is_file() {
            true => (query, None),
            false => crate::editor::place_suffix(query),
        };
        let path = path.with_file_name(name.rsplit('/').next()?);
        path.is_file().then(|| file(&path, name, "file", at))
    }
}

/// The places that fit, the best first.
fn listed(places: &[Place], words: &[Word], most: usize) -> Vec<(Fit, Place)> {
    if words.is_empty() {
        return places.iter().map(|p| (Fit::Letters, p.clone())).collect();
    }
    let mut hits: Vec<((Fit, i32), &Place)> = places
        .iter()
        .filter_map(|p| {
            // Without the mark of its state.
            let name = p.title.trim_start_matches(|c: char| !c.is_alphanumeric());
            let name = name.to_lowercase();
            let all = format!("{name} {}", p.detail.to_lowercase());
            Some((rank(&name, &all, words)?, p))
        })
        .collect();
    hits.sort_by_key(|h| std::cmp::Reverse(h.0));
    let places = hits.into_iter().take(most);
    places.map(|((fit, _), p)| (fit, p.clone())).collect()
}

type Group = (String, Vec<(Fit, Place)>);

fn best(g: &Group) -> Option<Fit> {
    g.1.first().map(|p| p.0)
}

/// The group that fits best comes first, and what only has the letters
/// somewhere goes when there is anything better.
fn clean(groups: &mut [Group]) {
    let named = groups.iter().any(|g| best(g) > Some(Fit::Letters));
    for g in groups.iter_mut().filter(|_| named) {
        g.1.retain(|p| p.0 > Fit::Letters);
    }
    groups.sort_by_key(|g| std::cmp::Reverse(best(g)));
}

fn split(text: &str) -> Vec<Word> {
    let word = |w: &str| Word {
        text: w.into(),
        letters: w.chars().collect(),
    };
    text.to_lowercase().split_whitespace().map(word).collect()
}

fn file(path: &Path, name: &str, detail: &str, at: Option<(usize, usize)>) -> Place {
    let mut to = path.to_string_lossy().into_owned();
    let mut title = name.to_string();
    if let Some((line, col)) = at {
        to.push_str(&format!(":{line}:{col}"));
        title.push_str(&format!(":{line}"));
    }
    Place {
        tab: None,
        title,
        detail: detail.into(),
        to: To::Act(Action::EditFile(to)),
        icon: None,
    }
}

/// An address for the browser: a page, or a server of this computer
/// written without `http://`.
fn link(text: &str) -> Option<String> {
    let low = text.to_ascii_lowercase();
    let rest = low
        .strip_prefix("https://")
        .or_else(|| low.strip_prefix("http://"));
    let clean = !text.contains(char::is_whitespace);
    if let Some(rest) = rest {
        return (clean && !rest.is_empty()).then(|| text.to_string());
    }
    let port = low
        .strip_prefix("localhost:")
        .or_else(|| low.strip_prefix("127.0.0.1:"))?;
    let port = port.split('/').next()?;
    let served = clean && port.parse::<u16>().is_ok_and(|p| p > 0);
    served.then(|| format!("http://{text}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(title: &str, detail: &str) -> Place {
        Place {
            tab: None,
            title: title.into(),
            detail: detail.into(),
            to: To::Terminal(title.into()),
            icon: None,
        }
    }

    fn pool() -> Pool {
        let open = vec![
            place("● Fix the drawer", "app · needs you"),
            place("zsh", "app · main"),
        ];
        let new = vec![place("Claude Code", "new chat"), place("New Terminal", "")];
        let mut p = Pool::new(open, new, Some("/p/app".into()));
        p.sessions = vec![place("Rewrite the parser", "2 h ago")];
        let files = [
            "README.md",
            "src/main.rs",
            "src/drawer/view.rs",
            "src/drawer/mod.rs",
            "src/view.rs",
            "docs/view.md",
            "vendor/very/deep/view.rs",
        ];
        p.set_files(files.iter().map(|f| f.to_string()).collect());
        p
    }

    /// The list as text: headings with "#", rows as "title | detail".
    fn shown(p: &Pool, query: &str) -> Vec<String> {
        let mut out = Vec::new();
        for (head, r) in p.rows(query) {
            out.extend(head.map(|h| format!("# {h}")));
            out.push(format!("{} | {}", r.title, r.detail));
        }
        out
    }

    fn heads(p: &Pool, query: &str) -> Vec<String> {
        p.rows(query).into_iter().filter_map(|r| r.0).collect()
    }

    #[test]
    fn says_what_is_open_and_what_is_new() {
        assert_eq!(
            shown(&pool(), ""),
            [
                "# Open",
                "● Fix the drawer | app · needs you",
                "zsh | app · main",
                "# New",
                "Claude Code | new chat",
                "New Terminal | ",
            ]
        );
    }

    #[test]
    fn finds_files_by_name_and_folder() {
        let p = pool();
        assert_eq!(
            shown(&p, "view.rs")[..4],
            [
                "# Files in app",
                "view.rs | src",
                "view.rs | src/drawer",
                "view.rs | vendor/very/deep",
            ]
        );
        assert_eq!(shown(&p, "drawer view")[1], "view.rs | src/drawer");
        assert_eq!(shown(&p, "view drawer")[1], "view.rs | src/drawer");
        assert_eq!(shown(&p, "readme")[1], "README.md | ");
        // A line goes with it.
        let rows = p.rows("main.rs:12");
        assert_eq!(rows[0].1.title, "main.rs:12");
        let to = To::Act(Action::EditFile("/p/app/src/main.rs:12:1".into()));
        assert_eq!(rows[0].1.to, to);
    }

    #[test]
    fn the_group_that_fits_best_comes_first() {
        let p = pool();
        // Named so and open; files have it in their folder.
        assert_eq!(heads(&p, "fix"), ["Open"]);
        assert_eq!(heads(&p, "claude")[0], "New");
        assert_eq!(heads(&p, "view.rs")[0], "Files in app");
        // Both start with it: what is open is first.
        let mut p = pool();
        p.open.push(place("main.rs", "app"));
        assert_eq!(heads(&p, "main.rs")[..2], ["Open", "Files in app"]);
    }

    #[test]
    fn letters_alone_count_when_nothing_has_the_word() {
        let p = pool();
        let files = ["# Files in app", "view.rs | src", "view.rs | src/drawer"];
        assert_eq!(shown(&p, "srcvw"), files);
        // "New Terminal" has the word, "view.rs … deep" only its letters.
        assert_eq!(shown(&p, "ter"), ["# New", "New Terminal | "]);
    }

    /// They are read from disk and asked of programs meanwhile.
    #[test]
    fn what_comes_in_late_is_last() {
        let mut p = pool();
        for typed in ["r", "the", "rewrite the parser"] {
            let sessions = std::mem::take(&mut p.sessions);
            let before = shown(&p, typed);
            p.sessions = sessions;
            let after = shown(&p, typed);
            assert_eq!(after[..before.len()], before);
            let late = ["# Continue a session", "Rewrite the parser | 2 h ago"];
            assert_eq!(after[before.len()..], late, "{typed}");
        }
        // Not before something is typed.
        assert!(!heads(&p, "").iter().any(|h| h.contains("session")));
    }

    #[test]
    fn opens_addresses_numbers_and_paths() {
        let mut p = pool();
        let first = |p: &Pool, q: &str| p.rows(q).into_iter().next().map(|r| (r.0, r.1.to));
        let new = Some("New".to_string());
        for (typed, link) in [
            ("https://example.com/a?b=1", "https://example.com/a?b=1"),
            ("localhost:3000", "http://localhost:3000"),
            ("127.0.0.1:80/x", "http://127.0.0.1:80/x"),
        ] {
            let to = To::Link(link.into());
            assert_eq!(first(&p, typed), Some((new.clone(), to)), "{typed}");
        }
        for typed in [
            "https://",
            "https://a b",
            "localhost:",
            "localhost:x",
            "file:///etc",
        ] {
            let links = p.rows(typed);
            assert!(
                links.iter().all(|r| !matches!(r.1.to, To::Link(_))),
                "{typed}"
            );
        }
        let issue = "https://github.com/o/r/issues/12";
        assert_eq!(first(&p, "#12"), Some((new.clone(), To::From("12".into()))));
        assert_eq!(
            first(&p, issue),
            Some((new.clone(), To::From(issue.into())))
        );
        let merge = "https://gitlab.com/g/s/r/-/merge_requests/12";
        assert_eq!(
            first(&p, "!12"),
            Some((new.clone(), To::From("merge/12".into())))
        );
        assert_eq!(
            first(&p, merge),
            Some((new.clone(), To::From(merge.into())))
        );
        // A number alone is a search.
        assert!(p.rows("12").is_empty());
        // Nothing to make a worktree of: the page then.
        p.root = None;
        assert_eq!(
            first(&p, issue),
            Some((new.clone(), To::Link(issue.into())))
        );
        assert!(p.rows("#12").is_empty());

        let dir = std::env::temp_dir().join(format!("ring-goto-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "").unwrap();
        let d = dir.to_string_lossy().into_owned();
        assert_eq!(first(&p, &d), Some((new.clone(), To::Folder(d.clone()))));
        for (typed, to) in [
            (format!("{d}/a.txt"), format!("{d}/a.txt")),
            (format!("{d}/a.txt:3"), format!("{d}/a.txt:3:1")),
        ] {
            let to = To::Act(Action::EditFile(to));
            assert_eq!(first(&p, &typed), Some((new.clone(), to)), "{typed}");
        }
        assert!(p.rows(&format!("{d}/none.txt")).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_large_project_is_searched_between_two_frames() {
        let mut p = Pool::new(Vec::new(), Vec::new(), Some("/p".into()));
        let files = (0..30_000).map(|i| format!("packages/part-{}/src/file_{i}.tsx", i % 97));
        p.set_files(files.collect());
        let start = std::time::Instant::now();
        let rows = p.rows("part file_2999");
        assert_eq!(rows.len(), 11, "it and 29990 to 29999");
        assert_eq!(rows[0].1.title, "file_2999.tsx");
        // Unoptimized; a build for use is many times faster.
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }
}
