//! What a stopped merge, rebase, cherry-pick, revert or stash left to
//! settle: the unmerged files and the places in them, taking a side,
//! taking that back, going on.

use crate::agenttask::{GitOp, paused_op};
use crate::review::repo::git;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side {
    Ours,
    Theirs,
    /// Ours, then theirs.
    Both,
}

/// A place both sides changed, by the lines of its markers (from 0).
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub start: usize,
    /// What it was before, with `merge.conflictStyle` diff3 or zdiff3.
    pub base: Option<usize>,
    pub mid: usize,
    pub end: usize,
}

impl Place {
    pub fn ours(&self) -> Range<usize> {
        self.start + 1..self.base.unwrap_or(self.mid)
    }

    pub fn before(&self) -> Range<usize> {
        self.base.map_or(0..0, |b| b + 1..self.mid)
    }

    pub fn theirs(&self) -> Range<usize> {
        self.mid + 1..self.end
    }
}

/// A file's text as it is now.
#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub bytes: Arc<Vec<u8>>,
    pub places: Vec<Place>,
    /// The line of a marker that belongs to no place.
    pub stray: Option<usize>,
}

impl Text {
    pub fn new(bytes: Vec<u8>) -> Text {
        let lines: Vec<&[u8]> = lines(&bytes).collect();
        let (places, stray) = find(&lines);
        Text {
            bytes: Arc::new(bytes),
            places,
            stray,
        }
    }

    /// The text with one side in the stead of the places `at`.
    fn taking(&self, at: Range<usize>, side: Side) -> Option<Vec<u8>> {
        let places = self.places.get(at).filter(|l| !l.is_empty())?;
        let stays = |i: usize| {
            let Some(p) = places.iter().find(|p| (p.start..=p.end).contains(&i)) else {
                return true;
            };
            side != Side::Theirs && p.ours().contains(&i)
                || side != Side::Ours && p.theirs().contains(&i)
        };
        let kept = lines(&self.bytes).enumerate().filter(|(i, _)| stays(*i));
        Some(kept.flat_map(|(_, l)| l.iter().copied()).collect())
    }
}

fn lines(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes.split_inclusive(|b| *b == b'\n')
}

/// How long the marker of `c` is that the line starts with; 0 = none.
fn marker(line: &[u8], c: u8) -> usize {
    let n = line.iter().take_while(|b| **b == c).count();
    let ends = match line.get(n) {
        None | Some(b'\n' | b'\r') => true,
        // The middle one has no label: a heading's underline does neither,
        // but text after it isn't Git's.
        Some(b' ') => c != b'=',
        _ => false,
    };
    if n >= 7 && ends { n } else { 0 }
}

/// The places, and the first marker outside of them.
fn find(lines: &[&[u8]]) -> (Vec<Place>, Option<usize>) {
    let mut places = Vec::new();
    let mut stray = None;
    // Its marker's length, its first line, those of the parts.
    let mut open: Option<(usize, usize, Option<usize>, Option<usize>)> = None;
    for (i, l) in lines.iter().enumerate() {
        // Markers inside a place are longer ones: what was before may have
        // conflicts of its own (`conflict-marker-size` makes all longer).
        let is = |c: u8, n: usize| marker(l, c) == n;
        match &mut open {
            None if marker(l, b'<') > 0 => open = Some((marker(l, b'<'), i, None, None)),
            None if marker(l, b'>') > 0 => stray = stray.or(Some(i)),
            None => {}
            Some((n, start, ..)) if is(b'<', *n) => {
                stray = stray.or(Some(*start));
                open = Some((marker(l, b'<'), i, None, None));
            }
            Some((n, _, base @ None, None)) if is(b'|', *n) => *base = Some(i),
            Some((n, _, _, mid @ None)) if is(b'=', *n) => *mid = Some(i),
            Some((n, start, base, mid)) if is(b'>', *n) => {
                match *mid {
                    Some(mid) => places.push(Place {
                        start: *start,
                        base: *base,
                        mid,
                        end: i,
                    }),
                    None => stray = stray.or(Some(*start)),
                }
                open = None;
            }
            Some(_) => {}
        }
    }
    (places, stray.or(open.map(|o| o.1)))
}

/// What there is of an unmerged file in the folder.
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Text(Text),
    Binary,
    /// Too long to show.
    Long,
    Link,
    Submodule,
    Gone,
}

const LONG: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub path: String,
    /// Who has it: the state before both, ours, theirs.
    pub base: bool,
    pub ours: bool,
    pub theirs: bool,
    pub body: Body,
}

impl File {
    /// The places still to settle.
    pub fn places(&self) -> &[Place] {
        match &self.body {
            Body::Text(t) => &t.places,
            _ => &[],
        }
    }

    /// Whether the whole file has to be decided on: one side deleted it,
    /// or there is no text to put together.
    pub fn whole(&self) -> bool {
        self.ours != self.theirs
            || !self.ours
            || matches!(self.body, Body::Binary | Body::Link | Body::Gone)
    }

    /// Nothing says that it isn't settled.
    pub fn looks_done(&self) -> bool {
        !self.whole()
            && match &self.body {
                Body::Text(t) => t.places.is_empty() && t.stray.is_none(),
                _ => false,
            }
    }

    /// Git's words for it (`git status`).
    pub fn git_says(&self) -> &'static str {
        match (self.base, self.ours, self.theirs) {
            (true, true, true) => "both modified",
            (false, true, true) => "both added",
            (true, true, false) => "deleted by them",
            (true, false, true) => "deleted by us",
            (false, true, false) => "added by us",
            (false, false, true) => "added by them",
            (_, false, false) => "both deleted",
        }
    }

    pub fn has(&self, side: Side) -> bool {
        match side {
            Side::Ours => self.ours,
            Side::Theirs => self.theirs,
            Side::Both => self.ours && self.theirs,
        }
    }
}

/// Where it stopped.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub op: Option<GitOp>,
    /// What the sides are called: a branch, a commit.
    pub ours: String,
    pub theirs: String,
    /// The commit being put on top.
    pub commit: String,
    /// Which one of how many.
    pub step: Option<(usize, usize)>,
    /// Tells this stop from the next one.
    pub run: String,
    pub files: Vec<File>,
}

fn line(root: &Path, args: &[&str]) -> Option<String> {
    let out = git(root, args, None).ok()?;
    let text = String::from_utf8_lossy(&out).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn number(path: &Path) -> Option<usize> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

pub fn git_dir(root: &Path) -> Result<PathBuf, String> {
    let out = git(root, &["rev-parse", "--absolute-git-dir"], None)?;
    Ok(String::from_utf8_lossy(&out).trim().into())
}

/// The branch of a commit, else the commit.
fn called(root: &Path, commit: &str) -> String {
    let refs = ["--refs=refs/heads/*", "--refs=refs/remotes/*"];
    let args = [
        "name-rev",
        "--name-only",
        "--no-undefined",
        refs[0],
        refs[1],
    ];
    let name = line(root, &[&args[..], &[commit]].concat());
    name.map(|n| n.trim_start_matches("remotes/").to_string())
        // `main~3` says less than the commit.
        .filter(|n| !n.contains(['~', '^']))
        .or_else(|| line(root, &["rev-parse", "--short", commit]))
        .unwrap_or_else(|| commit.chars().take(8).collect())
}

/// `Merge branch 'feat/x' into main` -> feat/x.
fn merged(message: &str) -> Option<String> {
    let first = message.lines().next()?;
    let name = first.strip_prefix("Merge ")?.split('\'').nth(1)?;
    (!name.is_empty()).then(|| name.to_string())
}

/// Which operation, between what, at which commit; without the files.
fn stopped(root: &Path, dir: &Path) -> State {
    let op = paused_op(dir);
    let head = line(root, &["rev-parse", "-q", "--verify", "HEAD"]).unwrap_or_default();
    let short = ["symbolic-ref", "--short", "-q", "HEAD"];
    let here = line(root, &short).unwrap_or_else(|| called(root, "HEAD"));
    let commit = |name: &str| {
        let what = ["log", "-1", "--format=%h %s", name];
        line(root, &what).unwrap_or_default()
    };
    let mut s = State {
        op,
        ours: here,
        ..State::default()
    };
    let mut at = String::new();
    match op {
        Some(GitOp::Merge) => {
            let message = std::fs::read_to_string(dir.join("MERGE_MSG")).unwrap_or_default();
            s.theirs = merged(&message).unwrap_or_else(|| called(root, "MERGE_HEAD"));
            at = commit("MERGE_HEAD");
        }
        Some(GitOp::Rebase) => {
            let (at_dir, of) = match dir.join("rebase-merge") {
                d if d.is_dir() => (d, ("msgnum", "end")),
                _ => (dir.join("rebase-apply"), ("next", "last")),
            };
            let read = |f: &str| std::fs::read_to_string(at_dir.join(f)).unwrap_or_default();
            // A rebase puts the branch's commits on top of the other one:
            // "ours" is the other one.
            s.ours = called(root, read("onto").trim());
            let name = read("head-name");
            let name = name.trim().trim_start_matches("refs/heads/");
            s.commit = commit("REBASE_HEAD");
            s.theirs = match name {
                "" | "detached HEAD" => first_word(&s.commit),
                n => n.to_string(),
            };
            s.step = number(&at_dir.join(of.0)).zip(number(&at_dir.join(of.1)));
        }
        Some(GitOp::CherryPick) => {
            s.commit = commit("CHERRY_PICK_HEAD");
            s.theirs = first_word(&s.commit);
        }
        Some(GitOp::Revert) => {
            s.commit = commit("REVERT_HEAD");
            s.theirs = format!("without {}", first_word(&s.commit));
        }
        None => {}
    }
    at.push_str(&s.commit);
    let name = op.map_or("", GitOp::name);
    s.run = format!("{name} {head} {at} {:?}", s.step);
    s
}

fn first_word(s: &str) -> String {
    s.split(' ').next().unwrap_or_default().to_string()
}

fn body(path: &Path, submodule: bool) -> Body {
    if submodule {
        return Body::Submodule;
    }
    let Ok(m) = path.symlink_metadata() else {
        return Body::Gone;
    };
    if m.is_symlink() {
        return Body::Link;
    }
    if m.len() > LONG {
        return Body::Long;
    }
    match std::fs::read(path) {
        Ok(b) if b[..b.len().min(8000)].contains(&0) => Body::Binary,
        Ok(b) => Body::Text(Text::new(b)),
        // A folder where a file was, or one that can't be read.
        Err(_) => Body::Gone,
    }
}

/// `git ls-files -u -z`: mode, object, stage and path of each side.
fn unmerged(root: &Path, only: Option<&str>) -> Result<Vec<u8>, String> {
    let mut args = vec!["ls-files", "-u", "-z", "--full-name"];
    args.extend(only.iter().flat_map(|p| ["--", p]));
    git(root, &args, None)
}

fn files(root: &Path, list: &[u8]) -> Vec<File> {
    let mut out: Vec<File> = Vec::new();
    for e in list.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let e = String::from_utf8_lossy(e);
        let Some((about, path)) = e.split_once('\t') else {
            continue;
        };
        if out.last().is_none_or(|f| f.path != path) {
            out.push(File {
                path: path.to_string(),
                base: false,
                ours: false,
                theirs: false,
                body: body(&root.join(path), about.starts_with("160000")),
            });
        }
        let Some(f) = out.last_mut() else { continue };
        match about.rsplit(' ').next() {
            Some("1") => f.base = true,
            Some("2") => f.ours = true,
            _ => f.theirs = true,
        }
    }
    out
}

pub fn read(root: &Path, dir: &Path) -> Result<State, String> {
    let list = unmerged(root, None)?;
    let mut s = stopped(root, dir);
    s.files = files(root, &list);
    if s.op.is_none() {
        // A stash, or `git checkout -m`: only the markers know the names.
        let label = |at: fn(&Place) -> usize| {
            let named = |f: &File| {
                let Body::Text(t) = &f.body else { return None };
                let l = lines(&t.bytes).nth(at(t.places.first()?))?;
                let l = String::from_utf8_lossy(l);
                Some(l.split_once(' ')?.1.trim().to_string())
            };
            s.files.iter().find_map(named).filter(|l| !l.is_empty())
        };
        let ours = label(|p| p.start).unwrap_or_else(|| "here".into());
        let theirs = label(|p| p.end).unwrap_or_else(|| "the other side".into());
        (s.ours, s.theirs) = (ours, theirs);
    }
    Ok(s)
}

// ── Settling ────────────────────────────────────────────────────────────

/// What a file was in the folder.
#[derive(Clone, Debug, PartialEq)]
enum Was {
    Nothing,
    File(Vec<u8>, std::fs::Permissions),
    Link(PathBuf),
    /// A folder, a submodule: not ours to put back.
    Other,
}

fn was(path: &Path) -> Result<Was, String> {
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    let m = match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Was::Nothing),
        r => r.map_err(failed)?,
    };
    Ok(if m.is_symlink() {
        Was::Link(std::fs::read_link(path).map_err(failed)?)
    } else if m.is_file() {
        Was::File(std::fs::read(path).map_err(failed)?, m.permissions())
    } else {
        Was::Other
    })
}

/// A step that can be taken back: the file and Git's entries for it.
#[derive(Clone, Debug)]
pub struct Step {
    pub path: String,
    entries: Vec<u8>,
    before: Was,
    after: Was,
}

fn step(
    root: &Path,
    path: &str,
    work: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<Step, String> {
    let at = root.join(path);
    let entries = unmerged(root, Some(path))?;
    if entries.is_empty() {
        return Err(format!("{path} is resolved already"));
    }
    let before = was(&at)?;
    work(&at)?;
    Ok(Step {
        path: path.to_string(),
        entries,
        before,
        after: was(&at)?,
    })
}

/// Puts one side of the places `at` into the file. `seen` is the text it
/// was chosen in: nothing is written over a file that changed since.
pub fn take(
    root: &Path,
    path: &str,
    seen: &Text,
    at: Range<usize>,
    side: Side,
) -> Result<Step, String> {
    let new = seen.taking(at, side).ok_or("It isn't there any more")?;
    step(root, path, |at| {
        let failed = |e: std::io::Error| format!("{path}: {e}");
        if std::fs::read(at).map_err(failed)? != *seen.bytes {
            return Err(format!("{path} changed meanwhile: look again"));
        }
        std::fs::write(at, new).map_err(failed)
    })
}

/// Settles a whole file with one side's: that version, or no file where
/// the side has none.
pub fn whole(root: &Path, f: &File, side: Side) -> Result<Step, String> {
    let path = f.path.as_str();
    if f.body == Body::Submodule {
        return Err("A submodule: check out its commit there, then s".into());
    }
    if side == Side::Both {
        return Err("Both sides fit together only in text".into());
    }
    step(root, path, |at| {
        if !f.has(side) {
            return git(root, &["rm", "-f", "-q", "--", path], None).map(drop);
        }
        // One side only has it: it stays as it is, somebody may have put
        // the other's change into it.
        if (f.ours && f.theirs) || at.symlink_metadata().is_err() {
            let side = match side {
                Side::Ours => "--ours",
                _ => "--theirs",
            };
            git(root, &["checkout", "-q", side, "--", path], None)?;
        }
        git(root, &["add", "--", path], None).map(drop)
    })
}

/// The file as it is now is the answer.
pub fn resolve(root: &Path, path: &str) -> Result<Step, String> {
    step(root, path, |at| {
        let how: &[&str] = match at.symlink_metadata() {
            Ok(_) => &["add", "--", path],
            Err(_) => &["rm", "-q", "--", path],
        };
        git(root, how, None).map(drop)
    })
}

pub fn undo(root: &Path, s: &Step) -> Result<(), String> {
    let at = root.join(&s.path);
    let failed = |e: std::io::Error| format!("{}: {e}", s.path);
    if was(&at)? != s.after {
        return Err(format!("{} changed since", s.path));
    }
    if s.before != s.after {
        if s.after != Was::Nothing {
            std::fs::remove_file(&at).map_err(failed)?;
        }
        if let Some(d) = at.parent() {
            std::fs::create_dir_all(d).map_err(failed)?;
        }
        match &s.before {
            Was::File(text, mode) => {
                std::fs::write(&at, text).map_err(failed)?;
                std::fs::set_permissions(&at, mode.clone()).map_err(failed)?;
            }
            Was::Link(to) => std::os::unix::fs::symlink(to, &at).map_err(failed)?,
            Was::Nothing | Was::Other => {}
        }
    }
    if unmerged(root, Some(&s.path))? != s.entries {
        // Its one entry goes, the ones of the sides come back.
        let object = s.entries.split(|b| *b == b' ').nth(1).unwrap_or_default();
        let mut input = format!("0 {}\t{}\0", "0".repeat(object.len()), s.path).into_bytes();
        input.extend(&s.entries);
        let args = ["update-index", "-z", "--index-info"];
        git(root, &args, Some(&input))?;
    }
    Ok(())
}

// ── Going on ────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Go {
    Continue,
    /// Leaves out the commit it stopped at.
    Skip,
    Abort,
}

/// Goes on with the operation that was looked at (`run`). Says what came
/// of it.
pub fn go(root: &Path, run: &str, how: Go) -> Result<String, String> {
    let dir = git_dir(root)?;
    let now = stopped(root, &dir);
    let op = now.op.ok_or("Nothing is stopped here any more")?;
    if now.run != run {
        return Err("It moved on meanwhile: look again".into());
    }
    let flag = match how {
        Go::Continue => "--continue",
        Go::Skip => "--skip",
        Go::Abort => "--abort",
    };
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([op.name(), flag])
        // The message is the one Git prepared.
        .env("GIT_EDITOR", "true")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("git: {e}"))?;
    let after = stopped(root, &dir);
    let name = op.name();
    if after.op.is_none() && (out.status.success() || how != Go::Continue) {
        return Ok(match how {
            Go::Abort => format!("The {name} is aborted, {} is as before", after.ours),
            _ => format!("The {name} is done"),
        });
    }
    if after.op == Some(op) && after.run != run {
        return Ok(match after.step {
            Some((n, of)) => format!("Stopped again, at step {n} of {of}: {}", after.commit),
            None => format!("Stopped again: {}", after.commit),
        });
    }
    let said = [out.stderr, out.stdout].concat();
    let said = String::from_utf8_lossy(&said);
    let mut words = said
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("hint:"));
    let first = words.next().unwrap_or("Git didn't say why");
    let first = first.trim_start_matches("error: ");
    Err(first.trim_start_matches("fatal: ").to_string())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::review::repo::tests::{Temp, commit, repo, write};

    fn run(t: &Temp, args: &[&str]) {
        git(&t.0, args, None).unwrap_or_else(|e| panic!("git {args:?}: {e}"));
    }

    fn file(t: &Temp, path: &str) -> String {
        std::fs::read_to_string(t.0.join(path)).unwrap()
    }

    fn look(t: &Temp) -> State {
        read(&t.0, &git_dir(&t.0).unwrap()).unwrap()
    }

    fn text(f: &File) -> &Text {
        match &f.body {
            Body::Text(t) => t,
            b => panic!("{b:?}"),
        }
    }

    const BEFORE: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";

    /// main and feat/x both changed a.txt in two places; feat/x deleted
    /// gone.txt, main deleted kept.txt, the other one of them changed it.
    pub fn both(name: &str) -> Temp {
        let t = repo(name);
        for f in ["a.txt", "gone.txt", "kept.txt"] {
            write(&t, f, BEFORE);
        }
        write(&t, "pic.bin", "\0one");
        commit(&t);
        run(&t, &["checkout", "-q", "-b", "feat/x"]);
        write(
            &t,
            "a.txt",
            &BEFORE.replace('2', "two").replace('8', "eight"),
        );
        write(&t, "kept.txt", "theirs\n");
        write(&t, "pic.bin", "\0theirs");
        run(&t, &["rm", "-q", "gone.txt"]);
        commit(&t);
        run(&t, &["checkout", "-q", "main"]);
        write(&t, "a.txt", &BEFORE.replace('2', "II").replace('8', "VIII"));
        write(&t, "gone.txt", "ours\n");
        write(&t, "pic.bin", "\0ours");
        run(&t, &["rm", "-q", "kept.txt"]);
        commit(&t);
        t
    }

    fn merging(name: &str) -> Temp {
        let t = both(name);
        assert!(git(&t.0, &["merge", "-q", "feat/x"], None).is_err());
        t
    }

    #[test]
    fn places_are_found_by_their_markers() {
        let places = |s: &str| {
            let t = Text::new(s.as_bytes().to_vec());
            let l = t.places.iter().map(|p| (p.start, p.base, p.mid, p.end));
            (l.collect::<Vec<_>>(), t.stray)
        };
        let plain = "a\n<<<<<<< HEAD\nb\n=======\nc\n>>>>>>> x\nd";
        assert_eq!(places(plain), (vec![(1, None, 3, 5)], None));
        // With what was before, and the conflict that was in there.
        let nested = "<<<<<<< a\n1\n||||||| b\n<<<<<<<<< c\n2\n=========\n3\n>>>>>>>>> d\n=======\n4\n>>>>>>> e\n";
        assert_eq!(places(nested), (vec![(0, Some(2), 8, 10)], None));
        let cr = plain.replace('\n', "\r\n");
        assert_eq!(places(&cr), (vec![(1, None, 3, 5)], None));
        // A longer marker (`conflict-marker-size`); shorter ones inside.
        let long = "<<<<<<<<<< a\n<<<<<<< x\n==========\n>>>>>>>>>> b\n";
        assert_eq!(places(long), (vec![(0, None, 2, 3)], None));
        // Headings and arrows aren't markers.
        assert_eq!(
            places("Title\n=======\n<<<<<<<<x\n======= y\n"),
            (vec![], None)
        );
        // Half of one is named, wherever it is.
        assert_eq!(places("a\n<<<<<<< b\nc\n"), (vec![], Some(1)));
        assert_eq!(places("a\n=======\nc\n>>>>>>> d\n"), (vec![], Some(3)));
        let two = "<<<<<<< a\n<<<<<<< b\n=======\n>>>>>>> c\n";
        assert_eq!(places(two), (vec![(1, None, 2, 3)], Some(0)));
    }

    #[test]
    fn a_side_of_a_place_is_taken_byte_by_byte() {
        let s = b"a\r\n<<<<<<< x\r\n\xff\r\n||||||| b\n0\n=======\n2\n3\n>>>>>>> y\nd".to_vec();
        let t = Text::new(s);
        let took = |side| t.taking(0..1, side).unwrap();
        assert_eq!(took(Side::Ours), b"a\r\n\xff\r\nd");
        assert_eq!(took(Side::Theirs), b"a\r\n2\n3\nd");
        assert_eq!(took(Side::Both), b"a\r\n\xff\r\n2\n3\nd");
        assert_eq!(t.taking(1..2, Side::Ours), None);
        assert_eq!(t.taking(0..0, Side::Ours), None);
    }

    #[test]
    fn a_merge_is_read_settled_and_finished() {
        let t = merging("conflicts-merge");
        let s = look(&t);
        assert_eq!(s.op, Some(GitOp::Merge));
        assert_eq!((s.ours.as_str(), s.theirs.as_str()), ("main", "feat/x"));
        let all: Vec<_> = s
            .files
            .iter()
            .map(|f| (&f.path[..], f.ours, f.theirs))
            .collect();
        let expected = [
            ("a.txt", true, true),
            ("gone.txt", true, false),
            ("kept.txt", false, true),
            ("pic.bin", true, true),
        ];
        assert_eq!(all, expected);
        assert_eq!(s.files[3].body, Body::Binary);
        let decide: Vec<bool> = s.files.iter().map(File::whole).collect();
        assert_eq!(decide, [false, true, true, true]);

        // One side of one place, the rest stays open; and back.
        let a = text(&s.files[0]);
        assert_eq!(a.places.len(), 2);
        let first = take(&t.0, "a.txt", a, 0..1, Side::Theirs).unwrap();
        let now = file(&t, "a.txt");
        assert!(now.starts_with("1\ntwo\n3\n") && now.contains("<<<<<<< HEAD\nVIII\n"));
        // What was chosen in the text from before isn't written any more.
        let late = take(&t.0, "a.txt", a, 1..2, Side::Ours).unwrap_err();
        assert!(late.contains("changed meanwhile"), "{late}");
        undo(&t.0, &first).unwrap();
        assert_eq!(look(&t), s);
        take(&t.0, "a.txt", a, 0..2, Side::Both).unwrap();
        let expected = "1\nII\ntwo\n3\n4\n5\n6\n7\nVIII\neight\n9\n";
        assert_eq!(file(&t, "a.txt"), expected);
        let s = look(&t);
        assert!(s.files[0].looks_done() && !s.files[1].looks_done());

        // Whole files: with a side, without the file, both ways back.
        let keep = whole(&t.0, &s.files[1], Side::Ours).unwrap();
        let delete = whole(&t.0, &s.files[2], Side::Ours).unwrap();
        let pic = whole(&t.0, &s.files[3], Side::Theirs).unwrap();
        assert!(whole(&t.0, &s.files[3], Side::Theirs).is_err());
        assert_eq!(file(&t, "gone.txt"), "ours\n");
        assert!(!t.0.join("kept.txt").exists());
        assert_eq!(file(&t, "pic.bin"), "\0theirs");
        assert_eq!(look(&t).files.len(), 1);
        for step in [&pic, &delete, &keep] {
            undo(&t.0, step).unwrap();
        }
        assert_eq!(look(&t), s);

        // It can't go on before everything is settled.
        let early = go(&t.0, &s.run, Go::Continue).unwrap_err();
        assert!(!early.is_empty());
        resolve(&t.0, "a.txt").unwrap();
        for f in &s.files[1..] {
            whole(&t.0, f, Side::Theirs).unwrap();
        }
        assert_eq!(
            go(&t.0, "another", Go::Continue).unwrap_err(),
            "It moved on meanwhile: look again"
        );
        assert_eq!(go(&t.0, &s.run, Go::Continue).unwrap(), "The merge is done");
        let s = look(&t);
        assert!(s.op.is_none() && s.files.is_empty());
        assert!(!t.0.join("gone.txt").exists());
        assert_eq!(file(&t, "kept.txt"), "theirs\n");
    }

    #[test]
    fn taking_back_leaves_a_file_that_changed_since() {
        let t = merging("conflicts-undo");
        let step = resolve(&t.0, "a.txt").unwrap();
        write(&t, "a.txt", "mine\n");
        assert_eq!(undo(&t.0, &step).unwrap_err(), "a.txt changed since");
        assert_eq!(file(&t, "a.txt"), "mine\n");
    }

    #[test]
    fn a_rebase_names_its_sides_the_right_way_round() {
        let t = both("conflicts-rebase");
        run(&t, &["checkout", "-q", "feat/x"]);
        write(
            &t,
            "a.txt",
            &BEFORE.replace('2', "zwei").replace('8', "eight"),
        );
        commit(&t);
        assert!(git(&t.0, &["rebase", "-q", "main"], None).is_err());
        let s = look(&t);
        assert_eq!(s.op, Some(GitOp::Rebase));
        assert_eq!((s.ours.as_str(), s.theirs.as_str()), ("main", "feat/x"));
        assert_eq!(s.step, Some((1, 2)));
        assert!(s.commit.ends_with(" x"), "{}", s.commit);
        // Main's file stands first in the text too.
        let a = text(&s.files[0]);
        let ours = lines(&a.bytes).nth(a.places[0].start + 1).unwrap();
        assert_eq!(ours, b"II\n");
        for f in &s.files {
            match f.whole() {
                true => whole(&t.0, f, Side::Ours).unwrap(),
                false => {
                    take(&t.0, &f.path, text(f), 0..2, Side::Theirs).unwrap();
                    resolve(&t.0, &f.path).unwrap()
                }
            };
        }
        // The second commit fits now.
        assert_eq!(
            go(&t.0, &s.run, Go::Continue).unwrap(),
            "The rebase is done"
        );
        assert_eq!(
            file(&t, "a.txt"),
            BEFORE.replace('2', "zwei").replace('8', "eight")
        );

        run(&t, &["reset", "-q", "--hard", "ORIG_HEAD"]);
        assert!(git(&t.0, &["rebase", "-q", "main"], None).is_err());
        let first = look(&t);
        // Without the first commit the second one meets main's line too.
        let said = go(&t.0, &first.run, Go::Skip).unwrap();
        assert!(
            said.starts_with("Stopped again, at step 2 of 2: "),
            "{said}"
        );
        let second = look(&t);
        assert_ne!(first.run, second.run);
        let said = go(&t.0, &second.run, Go::Abort).unwrap();
        assert_eq!(said, "The rebase is aborted, feat/x is as before");
    }

    #[test]
    fn a_stash_and_a_revert_are_named_too() {
        let t = both("conflicts-stash");
        write(&t, "a.txt", &BEFORE.replace('2', "stashed"));
        run(&t, &["stash", "-q"]);
        write(&t, "a.txt", &BEFORE.replace('2', "later"));
        commit(&t);
        assert!(git(&t.0, &["stash", "pop", "-q"], None).is_err());
        let s = look(&t);
        assert_eq!((s.op, s.files.len()), (None, 1));
        assert_eq!(s.theirs, "Stashed changes");
        assert!(go(&t.0, &s.run, Go::Continue).is_err());
        resolve(&t.0, "a.txt").unwrap();
        commit(&t);
        write(&t, "a.txt", "all new\n");
        commit(&t);
        assert!(git(&t.0, &["revert", "--no-edit", "HEAD~1"], None).is_err());
        let s = look(&t);
        assert_eq!(s.op, Some(GitOp::Revert));
        assert!(s.theirs.starts_with("without "), "{}", s.theirs);
        assert_eq!(
            go(&t.0, &s.run, Go::Abort).unwrap(),
            "The revert is aborted, main is as before"
        );
    }

    #[test]
    fn names_come_from_the_prepared_message() {
        let m = |s: &str| merged(s);
        assert_eq!(
            m("Merge branch 'feat/x' into main\n\nmore").unwrap(),
            "feat/x"
        );
        let far = "Merge remote-tracking branch 'origin/main' into x";
        assert_eq!(m(far).unwrap(), "origin/main");
        assert_eq!(m("Fix 'this'"), None);
        assert_eq!(m(""), None);
    }
}
