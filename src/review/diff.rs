//! `git diff` as files, hunks and lines, and patches made back from some
//! of them (to stage, unstage or discard a hunk or a few lines). Pure.

use crate::snapshots::Now;
use std::hash::{Hash, Hasher};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Context,
    Added,
    Removed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Side {
    Old,
    New,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub kind: Kind,
    /// Line numbers in the old and the new file; 0 = not there.
    pub old: u32,
    pub new: u32,
    /// The text in `Diff::raw`, without the sign and the line break.
    at: Range<usize>,
    /// The file's last line has no line break.
    no_eol: bool,
}

impl Line {
    pub fn number(&self, side: Side) -> u32 {
        match side {
            Side::Old => self.old,
            Side::New => self.new,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hunk {
    pub old: u32,
    pub new: u32,
    /// What Git says the hunk is in (`fn main()`).
    pub section: String,
    pub lines: Vec<Line>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    /// Not in Git yet.
    Untracked,
}

impl Change {
    pub fn mark(self) -> char {
        match self {
            Change::Modified => 'M',
            Change::Added => 'A',
            Change::Deleted => 'D',
            Change::Renamed => 'R',
            Change::Copied => 'C',
            Change::Untracked => 'U',
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct File {
    /// The path now (the old one of a deleted file).
    pub path: String,
    /// The path before, when it's another one.
    pub before: Option<String>,
    pub change: Change,
    pub binary: bool,
    /// Something besides the text: a new mode, too big to show...
    pub note: String,
    pub hunks: Vec<Hunk>,
    pub added: usize,
    pub removed: usize,
    /// Changes when the file's diff does.
    pub hash: u64,
    /// `diff --git` up to the first hunk, in `Diff::raw`.
    head: Range<usize>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Diff {
    raw: Vec<u8>,
    pub files: Vec<File>,
}

/// Lines from the start of `raw`, each with its line break.
fn lines(raw: &[u8]) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        if at >= raw.len() {
            return None;
        }
        let end = raw[at..]
            .iter()
            .position(|b| *b == b'\n')
            .map_or(raw.len(), |p| at + p + 1);
        let r = at..end;
        at = end;
        Some(r)
    })
}

/// A path as Git writes it: plain, or in quotes with C escapes.
fn path_of(s: &str) -> String {
    let s = s.strip_suffix('\t').unwrap_or(s);
    let Some(q) = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return s.to_string();
    };
    let b = q.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' || i + 1 >= b.len() {
            out.push(b[i]);
            i += 1;
            continue;
        }
        let octal = b
            .get(i + 1..i + 4)
            .filter(|d| d.iter().all(|c| (b'0'..=b'7').contains(c)));
        if let Some(d) = octal {
            let v = d.iter().fold(0u32, |v, c| v * 8 + u32::from(c - b'0'));
            out.push(v as u8);
            i += 4;
            continue;
        }
        out.push(match b[i + 1] {
            b'n' => b'\n',
            b't' => b'\t',
            b'r' => b'\r',
            b'a' => 7,
            b'b' => 8,
            b'v' => 11,
            b'f' => 12,
            c => c,
        });
        i += 2;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A path as Git reads it in a patch.
pub fn quoted(path: &str) -> String {
    let plain = |c: char| c != '"' && c != '\\' && !c.is_control();
    if path.chars().all(plain) {
        return path.to_string();
    }
    let mut out = String::from("\"");
    for c in path.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\{:03o}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `a/x` in a patch header, quoted as a whole when needed.
fn side_path(side: char, path: &str) -> String {
    quoted(&format!("{side}/{path}"))
}

/// The path of a `---`/`+++` line; None for /dev/null.
fn header_path(s: &str) -> Option<String> {
    let p = path_of(s);
    if p == "/dev/null" {
        return None;
    }
    Some(p.get(2..).unwrap_or_default().to_string())
}

/// `a/x b/x` of a file without `---` lines (binary, only a mode): both
/// halves are the same path.
fn same_paths(s: &str) -> Option<String> {
    if let Some(rest) = s.strip_prefix('"') {
        let end = rest.find("\" ").map(|e| e + 2)?;
        return path_of(&s[..end]).get(2..).map(String::from);
    }
    // "a/" + p + " b/" + p
    let n = s.len().checked_sub(5)? / 2;
    let (a, b) = (s.get(2..2 + n)?, s.get(5 + n..)?);
    (a == b).then(|| a.to_string())
}

/// `@@ -12,3 +14,8 @@ fn main()` -> (12, 14, "fn main()")
fn hunk_head(s: &str) -> Option<(u32, u32, String)> {
    let rest = s.strip_prefix("@@ -")?;
    let (ranges, section) = rest.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let start = |r: &str| r.split(',').next()?.parse::<u32>().ok();
    Some((start(old)?, start(new)?, section.trim().to_string()))
}

/// An untracked file as Git would show it once added.
pub fn new_file(path: &str, text: &[u8], mode: &str) -> Vec<u8> {
    let (a, b) = (side_path('a', path), side_path('b', path));
    let mut out = format!("diff --git {a} {b}\nnew file mode {mode}\n").into_bytes();
    if text.iter().take(8000).any(|b| *b == 0) {
        out.extend(format!("Binary files /dev/null and {b} differ\n").bytes());
        return out;
    }
    if text.is_empty() {
        return out;
    }
    let n = lines(text).count();
    out.extend(format!("--- /dev/null\n+++ {b}\n@@ -0,0 +1,{n} @@\n").bytes());
    for l in lines(text) {
        out.push(b'+');
        out.extend_from_slice(&text[l]);
    }
    if text.last() != Some(&b'\n') {
        out.extend_from_slice(b"\n\\ No newline at end of file\n");
    }
    out
}

impl Diff {
    /// Reads `git diff` (prefixes a/ and b/); `untracked` = the paths that
    /// aren't in Git yet (`new_file`).
    pub fn parse(raw: Vec<u8>, untracked: &[String]) -> Diff {
        let mut files: Vec<File> = Vec::new();
        let text = |r: Range<usize>| {
            String::from_utf8_lossy(&raw[r])
                .trim_end_matches('\n')
                .to_string()
        };
        let mut in_hunk = false;
        // Lines the hunk still has, by its header: a removed line may look
        // like a header (`--- a/x`).
        let (mut old_left, mut new_left) = (0u32, 0u32);
        let (mut old, mut new) = (0, 0);
        for r in lines(&raw) {
            let first = raw[r.start];
            if in_hunk && (old_left > 0 || new_left > 0 || first == b'\\') {
                let Some(h) = files.last_mut().and_then(|f| f.hunks.last_mut()) else {
                    continue;
                };
                if first == b'\\' {
                    if let Some(l) = h.lines.last_mut() {
                        l.no_eol = true;
                    }
                    continue;
                }
                let kind = match first {
                    b'+' => Kind::Added,
                    b'-' => Kind::Removed,
                    _ => Kind::Context,
                };
                let end = r.end - usize::from(raw[r.end - 1] == b'\n');
                // An empty context line may have lost its space.
                let start = (r.start + 1).min(end);
                let mut line = Line {
                    kind,
                    old: 0,
                    new: 0,
                    at: start..end,
                    no_eol: false,
                };
                if kind != Kind::Added {
                    line.old = old;
                    old += 1;
                    old_left = old_left.saturating_sub(1);
                }
                if kind != Kind::Removed {
                    line.new = new;
                    new += 1;
                    new_left = new_left.saturating_sub(1);
                }
                h.lines.push(line);
                continue;
            }
            let s = text(r.clone());
            if let Some(names) = s.strip_prefix("diff --git ") {
                in_hunk = false;
                files.push(File {
                    path: same_paths(names).unwrap_or_default(),
                    before: None,
                    change: Change::Modified,
                    binary: false,
                    note: String::new(),
                    hunks: Vec::new(),
                    added: 0,
                    removed: 0,
                    hash: 0,
                    head: r.clone(),
                });
                continue;
            }
            let Some(f) = files.last_mut() else { continue };
            if let Some((o, n, section)) = hunk_head(&s) {
                let counts = |s: &str| {
                    let mut it = s.split(' ').skip(1).take(2).map(|r| {
                        r.split_once(',')
                            .map_or(1, |(_, n)| n.parse::<u32>().unwrap_or(1))
                    });
                    (it.next().unwrap_or(0), it.next().unwrap_or(0))
                };
                (old_left, new_left) = counts(&s);
                (old, new) = (o, n);
                in_hunk = true;
                f.hunks.push(Hunk {
                    old: o,
                    new: n,
                    section,
                    lines: Vec::new(),
                });
                continue;
            }
            in_hunk = false;
            if f.hunks.is_empty() {
                f.head.end = r.end;
            }
            if let Some(p) = s.strip_prefix("--- ") {
                if let Some(p) = header_path(p) {
                    // A deleted file has no other name.
                    if f.path.is_empty() || f.change == Change::Deleted {
                        f.path = p.clone();
                    }
                    f.before = Some(p);
                }
            } else if let Some(p) = s.strip_prefix("+++ ") {
                if let Some(p) = header_path(p) {
                    f.path = p;
                }
            } else if s.starts_with("new file mode") {
                f.change = Change::Added;
            } else if s.starts_with("deleted file mode") {
                f.change = Change::Deleted;
            } else if let Some(p) = s.strip_prefix("rename from ") {
                f.change = Change::Renamed;
                f.before = Some(path_of(p));
            } else if let Some(p) = s.strip_prefix("copy from ") {
                f.change = Change::Copied;
                f.before = Some(path_of(p));
            } else if let Some(p) = s
                .strip_prefix("rename to ")
                .or_else(|| s.strip_prefix("copy to "))
            {
                f.path = path_of(p);
            } else if let Some(m) = s.strip_prefix("new mode ") {
                f.note = match m {
                    "100755" => "now executable".into(),
                    "100644" => "no longer executable".into(),
                    _ => format!("mode {m}"),
                };
            } else if s.starts_with("Binary files ") || s.starts_with("GIT binary patch") {
                f.binary = true;
            }
        }
        for f in &mut files {
            if f.before.as_ref() == Some(&f.path) {
                f.before = None;
            }
            if f.change == Change::Added && untracked.contains(&f.path) {
                f.change = Change::Untracked;
            }
            let mut h = std::collections::hash_map::DefaultHasher::new();
            f.path.hash(&mut h);
            (f.change.mark(), f.binary, &f.note).hash(&mut h);
            for l in f.hunks.iter().flat_map(|h| &h.lines) {
                match l.kind {
                    Kind::Added => f.added += 1,
                    Kind::Removed => f.removed += 1,
                    // Lines around a change don't make it another one.
                    Kind::Context => continue,
                }
                (l.kind == Kind::Added, &raw[l.at.clone()]).hash(&mut h);
            }
            f.hash = h.finish();
        }
        Diff { raw, files }
    }

    /// A line's text, for people: no line break or carriage return.
    pub fn text(&self, l: &Line) -> String {
        let s = String::from_utf8_lossy(&self.raw[l.at.clone()]);
        s.strip_suffix('\r').unwrap_or(&s).to_string()
    }

    /// How a change stands in its file, of which these are the lines now:
    /// it is there, it isn't any more, or something else is.
    pub fn now(&self, h: &Hunk, file: &[&str]) -> Now {
        let side = |other: Kind| {
            let lines = h.lines.iter().filter(|l| l.kind != other);
            lines.map(|l| self.text(l)).collect::<Vec<_>>()
        };
        let (old, new) = (side(Kind::Added), side(Kind::Removed));
        let has = |part: &[String]| {
            let same = |w: &[&str]| w.iter().zip(part).all(|(a, b)| a == b);
            !part.is_empty() && file.windows(part.len()).any(same)
        };
        match (has(&new), has(&old)) {
            (true, false) => Now::Done,
            (false, true) => Now::Undone,
            // Without lines around it both may be: `x` was put after `x`.
            (true, true) if new.len() >= old.len() => Now::Done,
            (true, true) => Now::Undone,
            (false, false) if new.is_empty() => Now::Done,
            (false, false) if old.is_empty() => Now::Undone,
            _ => Now::Changed,
        }
    }

    /// Everything about one file, as Git wrote it; None = the diff doesn't
    /// hold its content (a binary file).
    pub fn file_patch(&self, file: usize) -> Option<Vec<u8>> {
        let f = self.files.get(file).filter(|f| !f.binary)?;
        let end = self
            .files
            .get(file + 1)
            .map_or(self.raw.len(), |n| n.head.start);
        Some(self.raw[f.head.start..end].to_vec())
    }

    /// A patch with the hunk's lines `pick` (all of them with None) of one
    /// file. `reverse`: it will be applied with `git apply -R` (unstage,
    /// discard). None = nothing changes.
    pub fn patch(
        &self,
        file: usize,
        hunk: usize,
        pick: Option<Range<usize>>,
        reverse: bool,
    ) -> Option<Vec<u8>> {
        let f = self.files.get(file)?;
        let h = f.hunks.get(hunk)?;
        let pick = pick.unwrap_or(0..h.lines.len());
        // The side the patch is applied to must be whole: a change left
        // out is there as it is, or isn't there yet.
        let stays = if reverse { Kind::Added } else { Kind::Removed };
        let mut body: Vec<(u8, &Line)> = Vec::new();
        let mut changes = 0;
        let mut whole = f.hunks.len() == 1;
        for (i, l) in h.lines.iter().enumerate() {
            let sign = match l.kind {
                Kind::Context => b' ',
                k if pick.contains(&i) => {
                    changes += 1;
                    if k == Kind::Added { b'+' } else { b'-' }
                }
                k => {
                    whole = false;
                    if k != stays {
                        continue;
                    }
                    b' '
                }
            };
            body.push((sign, l));
        }
        if changes == 0 {
            return None;
        }
        let count = |s: u8| body.iter().filter(|(sign, _)| *sign != s).count();
        let (old_n, new_n) = (count(b'+'), count(b'-'));
        let mut out = Vec::new();
        // Taking a part out of a new file (or putting a part of a deleted
        // one back) leaves a file: the patch is a plain change then.
        let partly = !whole
            && match f.change {
                Change::Added | Change::Untracked => reverse,
                Change::Deleted => !reverse,
                Change::Renamed | Change::Copied => reverse,
                Change::Modified => true,
            };
        if partly {
            let path = if reverse || f.before.is_none() {
                &f.path
            } else {
                f.before.as_ref()?
            };
            let (a, b) = (side_path('a', path), side_path('b', path));
            out.extend(format!("diff --git {a} {b}\n--- {a}\n+++ {b}\n").bytes());
        } else {
            out.extend_from_slice(&self.raw[f.head.clone()]);
        }
        // An empty side starts at 0.
        let start = |from: u32, n: usize| if n == 0 { 0 } else { from.max(1) };
        out.extend(
            format!(
                "@@ -{},{old_n} +{},{new_n} @@\n",
                start(h.old, old_n),
                start(h.new, new_n)
            )
            .bytes(),
        );
        for (sign, l) in body {
            out.push(sign);
            out.extend_from_slice(&self.raw[l.at.clone()]);
            out.push(b'\n');
            if l.no_eol {
                out.extend_from_slice(b"\\ No newline at end of file\n");
            }
        }
        Some(out)
    }
}

/// Removed and added lines next to each other, as rows of a side-by-side
/// view: (old line, new line) indexes into the hunk.
pub fn pairs(lines: &[Line]) -> Vec<(Option<usize>, Option<usize>)> {
    let mut out = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind == Kind::Context {
            out.push((Some(i), Some(i)));
            i += 1;
            continue;
        }
        let from = i;
        while i < lines.len() && lines[i].kind != Kind::Context {
            i += 1;
        }
        let of = |k: Kind| (from..i).filter(move |j| lines[*j].kind == k);
        let (mut old, mut new) = (of(Kind::Removed), of(Kind::Added));
        loop {
            match (old.next(), new.next()) {
                (None, None) => break,
                p => out.push(p),
            }
        }
    }
    out
}

/// Words, runs of spaces and single other characters (char ranges).
fn tokens(chars: &[char]) -> Vec<Range<usize>> {
    let class = |c: char| match c {
        c if c.is_alphanumeric() || c == '_' => 0,
        c if c.is_whitespace() => 1,
        _ => 2,
    };
    let mut out: Vec<Range<usize>> = Vec::new();
    for (i, c) in chars.iter().enumerate() {
        match out.last_mut() {
            Some(r) if class(*c) != 2 && class(chars[r.start]) == class(*c) => r.end = i + 1,
            _ => out.push(i..i + 1),
        }
    }
    out
}

/// What changed between two lines, as char ranges in each. Empty when the
/// lines have little in common (all of it changed: marking helps nobody).
pub fn changed_words(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let (a, b): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    let (ta, tb) = (tokens(&a), tokens(&b));
    if ta.len() > 400 || tb.len() > 400 || ta.is_empty() || tb.is_empty() {
        return Default::default();
    }
    let same = |i: usize, j: usize| a[ta[i].clone()] == b[tb[j].clone()];
    // Longest common subsequence of the tokens.
    let w = tb.len() + 1;
    let mut lcs = vec![0u16; (ta.len() + 1) * w];
    for i in (0..ta.len()).rev() {
        for j in (0..tb.len()).rev() {
            lcs[i * w + j] = if same(i, j) {
                lcs[(i + 1) * w + j + 1] + 1
            } else {
                lcs[(i + 1) * w + j].max(lcs[i * w + j + 1])
            };
        }
    }
    let (mut ka, mut kb) = (vec![false; ta.len()], vec![false; tb.len()]);
    let (mut i, mut j) = (0, 0);
    while i < ta.len() && j < tb.len() {
        if same(i, j) {
            (ka[i], kb[j]) = (true, true);
            i += 1;
            j += 1;
        } else if lcs[(i + 1) * w + j] >= lcs[i * w + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    let solid = |chars: &[char], t: &[Range<usize>], keep: Option<&[bool]>| -> usize {
        t.iter()
            .enumerate()
            .filter(|(i, r)| keep.is_none_or(|k| k[*i]) && !chars[r.start].is_whitespace())
            .map(|(_, r)| r.len())
            .sum()
    };
    let common = solid(&a, &ta, Some(&ka));
    let most = solid(&a, &ta, None).max(solid(&b, &tb, None));
    if common * 5 < most * 2 {
        return Default::default();
    }
    let gaps = |chars: &[char], t: &[Range<usize>], keep: &[bool]| {
        let mut out: Vec<Range<usize>> = Vec::new();
        for (i, r) in t.iter().enumerate() {
            if keep[i] {
                continue;
            }
            match out.last_mut() {
                // A space between two changed words belongs to them.
                Some(l) if chars[l.end..r.start].iter().all(|c| c.is_whitespace()) => l.end = r.end,
                _ => out.push(r.clone()),
            }
        }
        out
    };
    (gaps(&a, &ta, &ka), gaps(&b, &tb, &kb))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_found_in_the_file_of_now() {
        let of = |hunk: &str, now: &str| {
            let head = "diff --git a/a b/a\n--- a/a\n+++ b/a\n";
            let d = Diff::parse(format!("{head}{hunk}").into_bytes(), &[]);
            let lines: Vec<&str> = now.split('\n').collect();
            d.now(&d.files[0].hunks[0], &lines)
        };
        let change = "@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n";
        assert_eq!(of(change, "top\na\nB\nc\nend\n"), Now::Done);
        assert_eq!(of(change, "top\na\nb\nc\n"), Now::Undone);
        assert_eq!(of(change, "a\nbb\nc\n"), Now::Changed);
        assert_eq!(of(change, ""), Now::Changed);
        // The same line again: both versions are in the file.
        let twice = "@@ -1,1 +1,2 @@\n x\n+x\n";
        assert_eq!(of(twice, "x\nx\n"), Now::Done);
        assert_eq!(of(twice, "x\n"), Now::Undone);
        // Nothing around the change.
        let new = "@@ -2,0 +3,1 @@\n+n\n";
        assert_eq!(
            (of(new, "a\nn\n"), of(new, "a\n")),
            (Now::Done, Now::Undone)
        );
        let gone = "@@ -2,1 +1,0 @@\n-g\n";
        assert_eq!(
            (of(gone, "a\n"), of(gone, "a\ng\n")),
            (Now::Done, Now::Undone)
        );
    }

    const DIFF: &str = "diff --git a/src/a.rs b/src/a.rs
index 111..222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,5 +1,6 @@ fn top()
 one
-two
+two and a half
+more
 three
--- a list
+-- b list
 five
diff --git a/old name.txt b/new name.txt
similarity index 90%
rename from old name.txt
rename to new name.txt
diff --git a/pic.png b/pic.png
index 1..2 100644
Binary files a/pic.png and b/pic.png differ
diff --git a/run.sh b/run.sh
old mode 100644
new mode 100755
diff --git \"a/tab\\there\" \"b/tab\\there\"
deleted file mode 100644
--- \"a/tab\\there\"
+++ /dev/null
@@ -1 +0,0 @@
-gone
\\ No newline at end of file
";

    fn diff() -> Diff {
        Diff::parse(DIFF.as_bytes().to_vec(), &[])
    }

    #[test]
    fn reads_files_hunks_and_numbers() {
        let d = diff();
        let names: Vec<_> = d.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            names,
            ["src/a.rs", "new name.txt", "pic.png", "run.sh", "tab\there"]
        );
        let f = &d.files[0];
        assert_eq!((f.added, f.removed), (3, 2));
        assert_eq!(f.hunks[0].section, "fn top()");
        let l = &f.hunks[0].lines[5];
        // Looks like a header, is a removed line.
        assert_eq!((d.text(l).as_str(), l.kind), ("-- a list", Kind::Removed));
        assert_eq!((l.old, l.new), (4, 0));
        assert_eq!(f.hunks[0].lines[7].old, 5);
        assert_eq!(f.hunks[0].lines[7].new, 6);
        assert_eq!(d.files[1].before.as_deref(), Some("old name.txt"));
        assert_eq!(d.files[1].change, Change::Renamed);
        assert!(d.files[2].binary);
        assert_eq!(d.files[3].note, "now executable");
        assert_eq!(d.files[4].change, Change::Deleted);
        assert!(d.files[4].hunks[0].lines[0].no_eol);
    }

    #[test]
    fn untracked_files_read_like_new_ones() {
        let raw = new_file("a \"b\".txt", b"x\r\ny", "100644");
        let d = Diff::parse(raw, &["a \"b\".txt".to_string()]);
        let f = &d.files[0];
        assert_eq!(
            (f.path.as_str(), f.change),
            ("a \"b\".txt", Change::Untracked)
        );
        assert_eq!(f.added, 2);
        assert_eq!(d.text(&f.hunks[0].lines[0]), "x");
        let d = Diff::parse(new_file("bin", b"\0\x01", "100644"), &[]);
        assert!(d.files[0].binary);
        assert_eq!(d.files[0].path, "bin");
    }

    #[test]
    fn context_does_not_change_the_hash() {
        let wide = DIFF
            .replace(" one\n", " zero\n one\n")
            .replace("@@ -1,5 +1,6 @@", "@@ -1,6 +1,7 @@");
        let w = Diff::parse(wide.into_bytes(), &[]);
        assert_eq!(w.files[0].hash, diff().files[0].hash);
        let other = DIFF.replace("+more", "+less");
        let o = Diff::parse(other.into_bytes(), &[]);
        assert_ne!(o.files[0].hash, diff().files[0].hash);
    }

    #[test]
    fn a_patch_of_some_lines() {
        let d = diff();
        let p = |pick, reverse| String::from_utf8(d.patch(0, 0, pick, reverse).unwrap()).unwrap();
        // Staging only "+more": the rest stays as in the old file.
        assert_eq!(
            p(Some(3..4), false),
            "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n\
             @@ -1,5 +1,6 @@\n one\n two\n+more\n three\n -- a list\n five\n"
        );
        // Taking it back out: the rest stays as in the new file.
        assert_eq!(
            p(Some(3..4), true),
            "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n\
             @@ -1,5 +1,6 @@\n one\n two and a half\n+more\n three\n -- b list\n five\n"
        );
        assert!(p(None, false).starts_with("diff --git a/src/a.rs b/src/a.rs\nindex 111"));
        assert_eq!(d.patch(0, 0, Some(0..1), false), None);
    }

    #[test]
    fn side_by_side_rows() {
        let d = diff();
        assert_eq!(
            pairs(&d.files[0].hunks[0].lines),
            [
                (Some(0), Some(0)),
                (Some(1), Some(2)),
                (None, Some(3)),
                (Some(4), Some(4)),
                (Some(5), Some(6)),
                (Some(7), Some(7)),
            ]
        );
    }

    #[test]
    fn words_that_changed() {
        let (a, b) = changed_words("let x = one(2);", "let x = two(2, 3);");
        assert_eq!(a, vec![8..11]);
        assert_eq!(b, vec![8..11, 13..16]);
        let (a, b) = changed_words("abc def", "completely other text");
        assert!(a.is_empty() && b.is_empty());
    }
}
