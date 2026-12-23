//! What the review asks Git: the diff of a scope, and staging, unstaging
//! or discarding parts of it.

use super::diff::{self, Diff};
use crate::snapshots::{self, Folder, Now};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

/// What is compared.
#[derive(Clone, Debug, PartialEq)]
pub enum Scope {
    /// The last commit and the files now.
    All,
    Unstaged,
    Staged,
    /// Where this branch left the main one, and the files now.
    Branch,
    /// `a..b`, or a commit against the files now.
    Range(String),
    /// What one turn of a chat did (`Turn`).
    Turn,
}

impl Scope {
    pub fn label(&self) -> String {
        match self {
            Scope::All => "All changes".into(),
            Scope::Unstaged => "Unstaged".into(),
            Scope::Staged => "Staged".into(),
            Scope::Branch => "Branch".into(),
            Scope::Range(r) => r.clone(),
            Scope::Turn => "One turn".into(),
        }
    }

    /// Whether parts of it can be staged or unstaged.
    pub fn stages(&self) -> bool {
        matches!(self, Scope::All | Scope::Unstaged | Scope::Staged)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Stage,
    Unstage,
    Discard,
}

impl Act {
    pub fn done(self) -> &'static str {
        match self {
            Act::Stage => "Staged",
            Act::Unstage => "Unstaged",
            Act::Discard => "Discarded",
        }
    }

    /// The patch is taken out, not put in.
    pub fn reverse(self) -> bool {
        self != Act::Stage
    }

    fn args(self, back: bool) -> Vec<&'static str> {
        let mut a = vec!["apply", "--whitespace=nowarn"];
        if self != Act::Discard {
            a.push("--cached");
        }
        if self.reverse() != back {
            a.push("-R");
        }
        a.push("-");
        a
    }
}

/// Untracked files past these are named, not read.
const UNTRACKED_MAX: usize = 400;
const UNTRACKED_BYTES: u64 = 1024 * 1024;

pub fn git(root: &Path, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["--no-pager", "--literal-pathspecs"])
        .args(args)
        // Looking must not hold the index an agent is writing.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git: {e}"))?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        // A git that gave up early says why on stderr.
        let _ = stdin.write_all(text);
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let line = err
        .lines()
        .find(|l| l.starts_with("error:") || l.starts_with("fatal:"))
        .or_else(|| err.lines().next())
        .unwrap_or("git failed");
    Err(line
        .trim_start_matches("error: ")
        .trim_start_matches("fatal: ")
        .to_string())
}

/// What a command prints, when it works and prints something.
pub fn line(root: &Path, args: &[&str]) -> Option<String> {
    let out = git(root, args, None).ok()?;
    let s = String::from_utf8_lossy(&out).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// The branch this one goes back to: what `origin` calls its main branch,
/// else main or master.
pub fn base(root: &Path) -> Option<String> {
    let here = line(root, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let known = |r: &str| {
        let name = format!("{r}^{{commit}}");
        git(root, &["rev-parse", "--verify", "--quiet", &name], None).is_ok()
    };
    line(
        root,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    )
    .into_iter()
    .chain(["origin/main", "origin/master", "main", "master"].map(String::from))
    .find(|r| Some(r) != here.as_ref() && known(r))
}

/// Paths with changes nobody added yet.
fn untracked(root: &Path, only: &[String]) -> Result<Vec<String>, String> {
    let mut args = vec!["ls-files", "--others", "--exclude-standard", "-z", "--"];
    args.extend(only.iter().map(String::as_str));
    let out = git(root, &args, None)?;
    Ok(out
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        // A repository inside is listed as `dir/`.
        .filter(|p| !p.ends_with(b"/"))
        .filter_map(|p| std::str::from_utf8(p).ok().map(String::from))
        .collect())
}

fn untracked_patch(root: &Path, path: &str) -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let full = root.join(path);
    let meta = std::fs::symlink_metadata(&full).ok()?;
    if meta.file_type().is_symlink() {
        let to = std::fs::read_link(&full).ok()?;
        return Some(diff::new_file(path, to.as_os_str().as_bytes(), "120000"));
    }
    if !meta.is_file() {
        return None;
    }
    let mode = if meta.permissions().mode() & 0o111 != 0 {
        "100755"
    } else {
        "100644"
    };
    // Something this big is data; a zero byte makes it "binary".
    let text = if meta.len() > UNTRACKED_BYTES {
        vec![0]
    } else {
        std::fs::read(&full).ok()?
    };
    Some(diff::new_file(path, &text, mode))
}

/// The diff, as text to parse and the untracked paths in it.
pub fn load(
    root: &Path,
    scope: &Scope,
    base: Option<&str>,
    context: u32,
    only: &[String],
) -> Result<(Vec<u8>, Vec<String>), String> {
    let context = format!("-U{context}");
    let mut args = vec![
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "-M",
        &context,
    ];
    let from;
    match scope {
        Scope::Unstaged => {}
        Scope::Staged => args.push("--cached"),
        Scope::All => args.push("HEAD"),
        Scope::Branch => {
            let base = base.ok_or("No main branch to compare with")?;
            from = line(root, &["merge-base", "HEAD", base])
                .ok_or_else(|| format!("Nothing in common with {base}"))?;
            args.push(&from);
        }
        Scope::Range(r) => {
            // A name, never an option.
            if r.starts_with('-') {
                return Err(format!("{r}: not a revision"));
            }
            args.push(r);
        }
        Scope::Turn => return Err("There is no turn to show".into()),
    }
    args.push("--");
    args.extend(only.iter().map(String::as_str));
    let mut raw = match git(root, &args, None) {
        // Before the first commit everything is new.
        Err(e) if *scope == Scope::All => {
            let head = ["rev-parse", "--verify", "--quiet", "HEAD"];
            if git(root, &head, None).is_ok() {
                return Err(e);
            }
            let empty = line(root, &["hash-object", "-t", "tree", "/dev/null"])
                .ok_or("git has no empty tree")?;
            let args = args
                .iter()
                .map(|a| if *a == "HEAD" { &empty[..] } else { a });
            git(root, &args.collect::<Vec<_>>(), None)?
        }
        r => r?,
    };
    let mut new = Vec::new();
    let now = matches!(scope, Scope::All | Scope::Unstaged | Scope::Branch);
    if now {
        for path in untracked(root, only)?.into_iter().take(UNTRACKED_MAX) {
            if let Some(p) = untracked_patch(root, &path) {
                raw.extend(p);
                new.push(path);
            }
        }
    }
    Ok((raw, new))
}

#[cfg(test)]
pub fn read(
    root: &Path,
    scope: &Scope,
    base: Option<&str>,
    context: u32,
    only: &[String],
) -> Result<Diff, String> {
    load(root, scope, base, context, only).map(|(raw, new)| Diff::parse(raw, &new))
}

/// What one turn of a chat did to the files: two snapshots.
pub struct Turn {
    folder: Folder,
    step: snapshots::Step,
}

impl Turn {
    /// `name`: what `snapshots::Step::name` says.
    pub fn open(state: &Path, cwd: &Path, name: &str) -> Result<Turn, String> {
        let folder = Folder::open(state, cwd)?;
        let known = crate::chat::files::step(&folder, name);
        let step = known
            .or_else(|| snapshots::Step::named(name))
            .ok_or_else(|| format!("{name}: not a turn"))?;
        if !folder.keeps(&step) {
            return Err("The snapshots of this turn are gone".into());
        }
        Ok(Turn { folder, step })
    }

    /// Its diff, and for each file how each part of it is now.
    pub fn read(&self, context: u32) -> Result<(Vec<u8>, Vec<Vec<Now>>), String> {
        const READ_MAX: u64 = 4 * 1024 * 1024;
        let raw = self.folder.patch(&self.step, context)?;
        let files = self.folder.now(&self.step)?;
        let d = Diff::parse(raw.clone(), &[]);
        let now = d.files.iter().map(|f| {
            let state = files.get(&f.path).copied().unwrap_or_default();
            if state != Now::Changed || f.hunks.is_empty() {
                return vec![state; f.hunks.len().max(1)];
            }
            let full = self.folder.top.join(&f.path);
            let small = std::fs::metadata(&full).is_ok_and(|m| m.is_file() && m.len() < READ_MAX);
            let text = small.then(|| std::fs::read(&full).ok()).flatten();
            let text = String::from_utf8_lossy(&text.unwrap_or_default()).into_owned();
            let lines: Vec<&str> = text
                .split('\n')
                .map(|l| l.strip_suffix('\r').unwrap_or(l))
                .collect();
            f.hunks.iter().map(|h| d.now(h, &lines)).collect()
        });
        let now = now.collect();
        Ok((raw, now))
    }

    /// The step that undoes what it did to these files, or does it again.
    fn step_of(&self, paths: &[String], redo: bool) -> snapshots::Step {
        let mut step = self.step.clone();
        if redo {
            std::mem::swap(&mut step.from, &mut step.to);
        }
        step.only = Some(paths.to_vec());
        step
    }

    /// Takes a step back in whole files; what else was changed in them
    /// stays. Answers with what was done.
    fn take_back(&self, step: snapshots::Step) -> Result<snapshots::Step, String> {
        const LIMIT: std::time::Duration = std::time::Duration::from_secs(30);
        let back = self.folder.take_back(&[step], LIMIT)?;
        match back.left.first() {
            Some((path, why)) if back.step.from.same_files(&back.step.to) => {
                Err(format!("{path} stays as it is: {why}"))
            }
            _ => Ok(back.step),
        }
    }
}

/// A step that can be taken back.
pub enum Step {
    Patch(Act, Vec<u8>),
    Paths(Act, Vec<String>),
    /// Lines of a turn: a patch, taken out or put in again (`redo`).
    Part(Arc<Turn>, Vec<u8>, bool),
    /// Whole files of a turn, undone or done again; what was done, once it
    /// is.
    Whole(Arc<Turn>, Vec<String>, bool, Option<snapshots::Step>),
}

impl Step {
    pub fn run(&mut self, root: &Path, back: bool) -> Result<(), String> {
        match self {
            Step::Part(turn, patch, redo) => {
                let done = turn.folder.apply(patch, *redo == back);
                done.map_err(|e| {
                    let clash = e.contains("does not apply") || e.contains("patch failed");
                    let why = "These lines were changed again since";
                    if clash { why.into() } else { e }
                })
            }
            Step::Whole(turn, paths, redo, done) => {
                let step = match done {
                    // Exactly what was done goes back.
                    Some(step) if back => step.clone(),
                    _ => turn.step_of(paths, *redo),
                };
                *done = Some(turn.take_back(step)?);
                Ok(())
            }
            Step::Patch(act, patch) => git(root, &act.args(back), Some(patch)).map(drop),
            Step::Paths(act, paths) => {
                let stage = (*act == Act::Stage) != back;
                let mut args = if stage {
                    vec!["add", "-A", "--"]
                } else {
                    vec!["reset", "-q", "--"]
                };
                args.extend(paths.iter().map(String::as_str));
                git(root, &args, None).map(drop)
            }
        }
    }
}

/// Keeps what's about to be discarded: `z` brings it back while the review
/// is open, this file after that.
pub fn keep_discarded(state: &Path, root: &Path, patch: &[u8]) -> Result<PathBuf, String> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    const KEPT: usize = 50;
    let dir = state.join("reviews").join("discarded");
    let say = |e: std::io::Error| format!("{}: {e}", dir.display());
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(say)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let name = root
        .file_name()
        .map(|n| crate::worktree::slug(&n.to_string_lossy()))
        .unwrap_or_default();
    let file = dir.join(format!("{now:014}-{name}.patch"));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)
        .and_then(|mut f| f.write_all(patch))
        .map_err(say)?;
    // Oldest first: the names start with the time.
    let mut all: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(say)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "patch"))
        .collect();
    all.sort();
    for old in &all[..all.len().saturating_sub(KEPT)] {
        let _ = std::fs::remove_file(old);
    }
    Ok(file)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub struct Temp(pub PathBuf);

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub fn repo(name: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!("ring-review-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        for a in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "t"],
            &["config", "user.email", "t@example.com"],
            &["config", "commit.gpgsign", "false"],
            &["config", "core.autocrlf", "false"],
        ] {
            git(&dir, a, None).unwrap();
        }
        Temp(dir)
    }

    pub fn write(t: &Temp, path: &str, text: &str) {
        let p = t.0.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    pub fn commit(t: &Temp) {
        git(&t.0, &["add", "-A"], None).unwrap();
        git(&t.0, &["commit", "-q", "-m", "x"], None).unwrap();
    }

    fn show(t: &Temp, what: &str) -> String {
        String::from_utf8(git(&t.0, &["show", what], None).unwrap()).unwrap()
    }

    fn file(t: &Temp, path: &str) -> String {
        std::fs::read_to_string(t.0.join(path)).unwrap()
    }

    #[test]
    fn stages_picked_lines_and_takes_them_back() {
        let t = repo("lines");
        write(&t, "a.txt", "1\n2\n3\n4\n5\n");
        commit(&t);
        write(&t, "a.txt", "1\ntwo\nnew\n3\n4\n5");
        let d = read(&t.0, &Scope::Unstaged, None, 3, &[]).unwrap();
        // 1 -2 +two +new 3 4 -5 +5(no line break)
        let lines = &d.files[0].hunks[0].lines;
        assert_eq!(lines.len(), 8);
        let mut step = Step::Patch(Act::Stage, d.patch(0, 0, Some(1..3), false).unwrap());
        step.run(&t.0, false).unwrap();
        assert_eq!(show(&t, ":a.txt"), "1\ntwo\n3\n4\n5\n");
        step.run(&t.0, true).unwrap();
        assert_eq!(show(&t, ":a.txt"), "1\n2\n3\n4\n5\n");
        // All of it, then one line out again.
        Step::Patch(Act::Stage, d.patch(0, 0, None, false).unwrap())
            .run(&t.0, false)
            .unwrap();
        let s = read(&t.0, &Scope::Staged, None, 3, &[]).unwrap();
        Step::Patch(Act::Unstage, s.patch(0, 0, Some(3..4), true).unwrap())
            .run(&t.0, false)
            .unwrap();
        assert_eq!(show(&t, ":a.txt"), "1\ntwo\n3\n4\n5");
        // Discarding leaves the index alone.
        let d = read(&t.0, &Scope::Unstaged, None, 3, &[]).unwrap();
        let mut step = Step::Patch(Act::Discard, d.patch(0, 0, None, true).unwrap());
        step.run(&t.0, false).unwrap();
        assert_eq!(file(&t, "a.txt"), "1\ntwo\n3\n4\n5");
        step.run(&t.0, true).unwrap();
        assert_eq!(file(&t, "a.txt"), "1\ntwo\nnew\n3\n4\n5");
    }

    /// A repository in which a turn changed files; the folder is the state.
    pub fn turn(name: &str) -> (Temp, Temp, Arc<Turn>) {
        let t = repo(name);
        let state = crate::snapshots::tests::state(&format!("review-{name}"));
        let lines = |a: &str, b: &str| {
            let line = |i: usize| match i {
                3 => format!("{a}\n"),
                20 => format!("{b}\n"),
                i => format!("line {i}\n"),
            };
            (1..=22).map(line).collect::<String>()
        };
        write(&t, "a.rs", &lines("three", "twenty"));
        write(&t, "logo", "a\0b");
        write(&t, "old name.rs", &lines("o", "o"));
        commit(&t);
        let long = std::time::Duration::from_secs(60);
        let folder = Folder::open(&state.0, &t.0).unwrap();
        let from = folder.take(long).unwrap();
        write(&t, "a.rs", &lines("THREE", "TWENTY"));
        write(&t, "logo", "a\0c");
        std::fs::rename(t.0.join("old name.rs"), t.0.join("new name.rs")).unwrap();
        let to = folder.take(long).unwrap();
        let only = None;
        let name = snapshots::Step { from, to, only }.name();
        // The agent has committed it: that is no matter.
        commit(&t);
        let turn = Arc::new(Turn::open(&state.0, &t.0, &name).unwrap());
        (t, state, turn)
    }

    #[test]
    fn parts_of_a_turn_are_undone_and_done_again() {
        use Now::{Changed, Done, Undone};
        let (t, state, turn) = turn("turn");
        let (raw, now) = turn.read(3).unwrap();
        let d = Diff::parse(raw, &[]);
        let names: Vec<_> = d.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, ["a.rs", "logo", "new name.rs"]);
        assert_eq!(now, [vec![Done, Done], vec![Done], vec![Done]]);
        let states = || turn.read(3).unwrap().1;
        let was = file(&t, "a.rs");
        let part = |redo: bool| Step::Part(turn.clone(), d.patch(0, 1, None, !redo).unwrap(), redo);
        let mut undo = part(false);
        undo.run(&t.0, false).unwrap();
        assert_eq!(states()[0], [Done, Undone]);
        assert!(file(&t, "a.rs").contains("THREE") && file(&t, "a.rs").contains("twenty"));
        undo.run(&t.0, true).unwrap();
        assert_eq!(file(&t, "a.rs"), was);
        part(false).run(&t.0, false).unwrap();
        part(true).run(&t.0, false).unwrap();
        assert_eq!(file(&t, "a.rs"), was);
        // Somebody went on there.
        write(&t, "a.rs", &was.replace("TWENTY", "20"));
        assert_eq!(states()[0], [Done, Changed]);
        let e = part(false).run(&t.0, false).unwrap_err();
        assert!(e.contains("changed again"), "{e}");
        // Whole files: a picture, a new name.
        let whole = |p: &[&str], redo| {
            let paths = p.iter().map(|p| p.to_string()).collect();
            Step::Whole(turn.clone(), paths, redo, None)
        };
        let bytes = |p: &str| std::fs::read(t.0.join(p)).unwrap_or_default();
        let mut logo = whole(&["logo"], false);
        logo.run(&t.0, false).unwrap();
        assert_eq!(
            (bytes("logo"), &states()[1][..]),
            (b"a\0b".to_vec(), &[Undone][..])
        );
        logo.run(&t.0, true).unwrap();
        assert_eq!(bytes("logo"), b"a\0c");
        let name = ["new name.rs", "old name.rs"];
        whole(&name, false).run(&t.0, false).unwrap();
        assert!(t.0.join(name[1]).exists() && !t.0.join(name[0]).exists());
        assert_eq!(states()[2], [Undone]);
        whole(&name, true).run(&t.0, false).unwrap();
        assert!(!t.0.join(name[1]).exists() && t.0.join(name[0]).exists());
        let e = whole(&["a.rs"], false).run(&t.0, false).unwrap_err();
        assert!(e.contains("a.rs stays"), "{e}");
        drop(state);
        let lost = crate::snapshots::tests::state("review-lost");
        let name = format!("{0}..{0}", "1".repeat(40));
        assert!(Turn::open(&lost.0, &t.0, &name).is_err());
        assert!(Turn::open(&lost.0, &t.0, "main..x").is_err());
    }

    #[test]
    fn a_part_of_a_new_or_deleted_file() {
        let t = repo("parts");
        write(&t, "old.txt", "a\nb\nc\n");
        commit(&t);
        write(&t, "dir/new file.txt", "x\ny\nz\n");
        std::fs::remove_file(t.0.join("old.txt")).unwrap();
        let d = read(&t.0, &Scope::All, None, 3, &[]).unwrap();
        let names: Vec<_> = d.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, ["old.txt", "dir/new file.txt"]);
        // Only the middle line of the untracked file.
        Step::Patch(Act::Stage, d.patch(1, 0, Some(1..2), false).unwrap())
            .run(&t.0, false)
            .unwrap();
        assert_eq!(show(&t, ":dir/new file.txt"), "y\n");
        // Only the deletion of "a".
        Step::Patch(Act::Stage, d.patch(0, 0, Some(0..1), false).unwrap())
            .run(&t.0, false)
            .unwrap();
        assert_eq!(show(&t, ":old.txt"), "b\nc\n");
        // A line out of a file that is new in the index.
        git(&t.0, &["add", "-A"], None).unwrap();
        let s = read(&t.0, &Scope::Staged, None, 3, &[]).unwrap();
        let i = s
            .files
            .iter()
            .position(|f| f.path.starts_with("dir"))
            .unwrap();
        Step::Patch(Act::Unstage, s.patch(i, 0, Some(0..1), true).unwrap())
            .run(&t.0, false)
            .unwrap();
        assert_eq!(show(&t, ":dir/new file.txt"), "y\nz\n");
        // A part of a deleted file comes back.
        let i = s.files.iter().position(|f| f.path == "old.txt").unwrap();
        Step::Patch(Act::Unstage, s.patch(i, 0, Some(2..3), true).unwrap())
            .run(&t.0, false)
            .unwrap();
        assert_eq!(show(&t, ":old.txt"), "c\n");
    }

    #[test]
    fn discards_an_untracked_file_and_brings_it_back() {
        let t = repo("discard");
        write(&t, "a", "a\n");
        commit(&t);
        write(&t, "b.sh", "one\r\ntwo");
        let d = read(&t.0, &Scope::All, None, 3, &[]).unwrap();
        let p = d.file_patch(0).unwrap();
        let kept = keep_discarded(&t.0.join("state"), &t.0, &p).unwrap();
        assert_eq!(std::fs::read(kept).unwrap(), p);
        let mut step = Step::Patch(Act::Discard, p);
        step.run(&t.0, false).unwrap();
        assert!(!t.0.join("b.sh").exists());
        step.run(&t.0, true).unwrap();
        assert_eq!(file(&t, "b.sh"), "one\r\ntwo");
    }

    #[test]
    fn works_before_the_first_commit_and_against_a_branch() {
        let t = repo("branch");
        write(&t, "a", "a\n");
        git(&t.0, &["add", "a"], None).unwrap();
        write(&t, "b", "b\n");
        let d = read(&t.0, &Scope::All, None, 3, &[]).unwrap();
        assert_eq!(d.files.len(), 2);
        assert_eq!(base(&t.0), None);
        commit(&t);
        git(&t.0, &["checkout", "-q", "-b", "work"], None).unwrap();
        assert_eq!(base(&t.0).as_deref(), Some("main"));
        write(&t, "a", "changed\n");
        commit(&t);
        write(&t, "c", "c\n");
        let d = read(&t.0, &Scope::Branch, Some("main"), 3, &[]).unwrap();
        let names: Vec<_> = d.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, ["a", "c"]);
        let d = read(&t.0, &Scope::Range("main..work".into()), None, 3, &[]).unwrap();
        assert_eq!(d.files.len(), 1);
        assert!(read(&t.0, &Scope::Range("--output=x".into()), None, 3, &[]).is_err());
        // Whole files, and only the asked one.
        write(&t, "a", "again\n");
        let d = read(&t.0, &Scope::Unstaged, None, 3, &["a".into()]).unwrap();
        assert_eq!(d.files.len(), 1);
        let mut step = Step::Paths(Act::Stage, vec!["a".into()]);
        step.run(&t.0, false).unwrap();
        assert_eq!(show(&t, ":a"), "again\n");
        step.run(&t.0, true).unwrap();
        assert_eq!(show(&t, ":a"), "changed\n");
    }
}
