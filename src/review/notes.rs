//! Comments on lines of a diff: kept per repository beside the session,
//! found again after the code moved, written as one message for an agent.

use super::diff::{Change, Diff, Kind, Side};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    #[default]
    Open,
    /// An agent got it.
    Sent,
    Done,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: u32,
    pub file: String,
    /// On a line that was removed (its number is in the old file).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub old: bool,
    /// The lines; 0 = the file as a whole.
    pub start: u32,
    pub end: u32,
    /// What the lines said: finds them again when they moved.
    #[serde(default)]
    pub lines: Vec<String>,
    pub text: String,
    /// Who wrote it; empty = the person.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(default)]
    pub stage: Stage,
}

impl Note {
    pub fn side(&self) -> Side {
        if self.old { Side::Old } else { Side::New }
    }

    /// `src/a.rs:12-14`
    pub fn place(&self) -> String {
        match (self.start, self.end) {
            (_, 0) => self.file.clone(),
            (a, b) if a == b => format!("{}:{a}", self.file),
            (a, b) => format!("{}:{a}-{b}", self.file),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Store {
    /// The repository, for people who look into the file.
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub last: u32,
    #[serde(default)]
    pub notes: Vec<Note>,
    /// Files marked as viewed, with the hash of what was seen.
    #[serde(default)]
    pub viewed: BTreeMap<String, u64>,
}

impl Store {
    pub fn add(&mut self, mut n: Note) -> u32 {
        self.last += 1;
        n.id = self.last;
        self.notes.push(n);
        self.last
    }
}

fn file_for(state: &Path, root: &Path) -> PathBuf {
    let text = root.to_string_lossy();
    // FNV-1a: the same in every version of the app.
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    let name = root
        .file_name()
        .map(|n| crate::worktree::slug(&n.to_string_lossy()))
        .unwrap_or_default();
    state
        .join("reviews")
        .join(format!("{name}-{hash:016x}.json"))
}

pub fn path(root: &Path) -> PathBuf {
    file_for(&crate::session::state_dir(), root)
}

fn read(path: &Path) -> Result<Store, String> {
    match std::fs::read(path) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn load(root: &Path) -> Result<Store, String> {
    read(&path(root))
}

/// Reads, changes and writes the comments while no other review can: two
/// panes and an agent's `ring review add` may write at once.
pub fn update<T>(root: &Path, change: impl FnOnce(&mut Store) -> T) -> Result<(Store, T), String> {
    update_at(&path(root), root, change)
}

fn update_at<T>(
    path: &Path,
    root: &Path,
    change: impl FnOnce(&mut Store) -> T,
) -> Result<(Store, T), String> {
    let say = |e: std::io::Error| format!("{}: {e}", path.display());
    let dir = path.parent().ok_or("no folder for comments")?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(say)?;
    let open = |p: &Path| {
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(p)
    };
    // The lock is a file of its own: the data file is replaced.
    let lock = open(&path.with_extension("lock")).map_err(say)?;
    lock.lock().map_err(say)?;
    let mut store = read(path)?;
    let before = store.clone();
    let out = change(&mut store);
    if store == before {
        return Ok((store, out));
    }
    store.root = root.to_string_lossy().into_owned();
    let data = serde_json::to_vec_pretty(&store).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("tmp");
    let mut f = open(&tmp).map_err(say)?;
    f.set_len(0)
        .and_then(|_| f.write_all(&data))
        .and_then(|_| std::fs::rename(&tmp, path))
        .map_err(say)?;
    Ok((store, out))
}

/// Where a comment is in the diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Spot {
    /// Under this line (file, hunk, line).
    Line(usize, usize, usize),
    /// Under the file's name: about the file, or its lines are gone.
    File(usize),
    /// The file has no changes here.
    Nowhere,
}

/// Finds a comment's lines, nearest to where they were. The new first and
/// last number come with it when they moved.
pub fn find(diff: &Diff, n: &Note) -> (Spot, Option<(u32, u32)>) {
    let Some(f) = diff.files.iter().position(|f| {
        f.path == n.file
            || (n.old || f.change == Change::Renamed) && f.before.as_ref() == Some(&n.file)
    }) else {
        return (Spot::Nowhere, None);
    };
    if n.end == 0 {
        return (Spot::File(f), None);
    }
    let side = n.side();
    let skip = if n.old { Kind::Added } else { Kind::Removed };
    let same = |a: &str, b: &str| a.trim_end() == b.trim_end();
    let mut best: Option<(u32, Spot, u32, u32)> = None;
    for (h, hunk) in diff.files[f].hunks.iter().enumerate() {
        let there: Vec<usize> = (0..hunk.lines.len())
            .filter(|i| hunk.lines[*i].kind != skip)
            .collect();
        let len = n.lines.len().max(1);
        for w in there.windows(len) {
            let (first, last) = (&hunk.lines[w[0]], &hunk.lines[w[len - 1]]);
            let fits = match n.lines.is_empty() {
                true => last.number(side) == n.end,
                false => w
                    .iter()
                    .zip(&n.lines)
                    .all(|(i, t)| same(&diff.text(&hunk.lines[*i]), t)),
            };
            if !fits {
                continue;
            }
            let (a, b) = (first.number(side), last.number(side));
            let far = b.abs_diff(n.end);
            if best.is_none_or(|(d, ..)| far < d) {
                best = Some((far, Spot::Line(f, h, w[len - 1]), a, b));
            }
        }
    }
    match best {
        Some((_, spot, a, b)) => (spot, ((a, b) != (n.start, n.end)).then_some((a, b))),
        None => (Spot::File(f), None),
    }
}

/// Backticks enough to hold `text`.
fn fence(text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    "`".repeat(3.max(longest + 1))
}

/// All comments as one message for an agent.
pub fn message(notes: &[&Note], what: &str) -> String {
    let n = notes.len();
    let mut out = format!(
        "Review comments on {what} ({n}). Work through every one. If a comment is wrong or \
         unclear, say so instead of guessing.\n"
    );
    for (i, note) in notes.iter().enumerate() {
        out.push_str(&format!("\n{}. {}", i + 1, note.place()));
        if note.old {
            out.push_str(" (removed lines, numbers of the old version)");
        }
        out.push_str(&format!(" [comment {}]\n", note.id));
        if !note.lines.is_empty() {
            // The numbers go stale with the first edit; the text doesn't.
            const SHOWN: usize = 12;
            let mut code = note.lines[..note.lines.len().min(SHOWN)].join("\n");
            if note.lines.len() > SHOWN {
                code.push_str(&format!("\n… {} more lines", note.lines.len() - SHOWN));
            }
            let f = fence(&code);
            out.push_str(&format!("{f}\n{code}\n{f}\n"));
        }
        if !note.author.is_empty() {
            out.push_str(&format!("From {}: ", note.author));
        }
        out.push_str(note.text.trim());
        out.push('\n');
    }
    out.push_str("\nWhen one is dealt with, run `ring review done ID` with its comment number.\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff(text: &str) -> Diff {
        Diff::parse(text.as_bytes().to_vec(), &[])
    }

    const HEAD: &str = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n";

    fn note(line: u32, text: &str) -> Note {
        Note {
            id: 1,
            file: "a.rs".into(),
            start: line,
            end: line,
            lines: vec![text.into()],
            text: "why?".into(),
            ..Note::default()
        }
    }

    #[test]
    fn a_comment_follows_its_line() {
        let d = diff(&format!("{HEAD}@@ -1,2 +1,3 @@\n a\n+x\n b\n"));
        assert_eq!(find(&d, &note(2, "x")), (Spot::Line(0, 0, 1), None));
        // Two lines came before it; the same text is further away too.
        let d = diff(&format!(
            "{HEAD}@@ -1,2 +1,9 @@\n a\n+1\n+2\n+x\n+3\n+4\n+5\n+x\n b\n"
        ));
        assert_eq!(find(&d, &note(2, "x")), (Spot::Line(0, 0, 3), Some((4, 4))));
        // The line is gone: the comment stays with the file.
        assert_eq!(find(&d, &note(2, "y")), (Spot::File(0), None));
        let mut n = note(2, "x");
        n.file = "b.rs".into();
        assert_eq!(find(&d, &n), (Spot::Nowhere, None));
    }

    #[test]
    fn a_comment_on_removed_lines_looks_at_the_old_side() {
        let d = diff(&format!("{HEAD}@@ -1,3 +1,3 @@\n a\n-x\n-y\n+x\n+y\n"));
        let mut n = note(2, "x");
        n.lines.push("y".into());
        n.end = 3;
        assert_eq!(find(&d, &n), (Spot::Line(0, 0, 4), None));
        n.old = true;
        assert_eq!(find(&d, &n), (Spot::Line(0, 0, 2), None));
    }

    #[test]
    fn the_message_quotes_code_and_names_places() {
        let mut a = note(12, "let s = \"```\";");
        a.id = 7;
        let mut b = note(0, "");
        b.lines.clear();
        b.author = "codex".into();
        b.text = "split this file\n".into();
        let m = message(&[&a, &b], "the changes in this repository");
        assert!(m.starts_with("Review comments on the changes in this repository (2)."));
        assert!(m.contains("1. a.rs:12 [comment 7]\n````\nlet s = \"```\";\n````\nwhy?\n"));
        assert!(m.contains("2. a.rs [comment 1]\nFrom codex: split this file\n"));
    }

    #[test]
    fn several_writers_lose_nothing() {
        let dir = std::env::temp_dir().join(format!("ring-notes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = file_for(&dir, Path::new("/tmp/x y"));
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..5 {
                        update_at(&file, Path::new("/tmp/x y"), |st| st.add(note(1, "a"))).unwrap();
                    }
                });
            }
        });
        let st = read(&file).unwrap();
        assert_eq!((st.notes.len(), st.last), (40, 40));
        let mut ids: Vec<_> = st.notes.iter().map(|n| n.id).collect();
        ids.dedup();
        assert_eq!(ids.len(), 40);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
