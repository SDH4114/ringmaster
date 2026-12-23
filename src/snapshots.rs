//! What the files of a folder were at a moment. A chat takes a snapshot
//! before and after each turn, so what the turn did to the files can be
//! looked at and taken back, also what its shell commands did.
//!
//! Git keeps them, in a store of its own in the state folder: the project's
//! index, branches and objects aren't touched, and what is committed there
//! is only read, so it costs no space. Files are kept byte for byte (no
//! filters, no rules for line endings), ignored ones not at all.

use crate::chat::model::Diff;
use crate::review::diff;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{CString, OsStr};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A larger file isn't kept.
const MAX_FILE: u64 = 20 * 1024 * 1024;
/// More than this that isn't in Git, and the folder isn't kept at all.
const MAX_NEW_FILES: usize = 20_000;
const MAX_NEW_BYTES: u64 = 300 * 1024 * 1024;
/// So many files are read at a time: a first snapshot that takes too long
/// goes on from there the next time.
const AT_ONCE: usize = 5_000;
/// A store nobody used for so long is deleted.
const KEPT: Duration = Duration::from_secs(14 * 24 * 3600);
/// Looking at the folder's Git may take so long.
const LOOK: Duration = Duration::from_secs(10);

/// The text of a change is shown up to so many files and lines.
const SHOWN_FILES: usize = 60;
const SHOWN_LINES: usize = 1_500;

/// In a folder without Git these are left out: they are made again.
const NO_GIT_EXCLUDE: &str = "node_modules/\n__pycache__/\n.venv/\nvenv/\n.DS_Store\n";
/// Every file as it is, whatever the project says about line endings and
/// filters.
const RAW: &str = "* -text -eol -crlf -ident -filter -working-tree-encoding\n";

const LATE: &str = "Git took too long";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snap {
    tree: String,
    /// The commit that was checked out ("" = none, or no Git).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    head: String,
    /// Too big to keep, or unreadable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    left_out: Vec<String>,
}

impl Snap {
    pub fn same_files(&self, other: &Snap) -> bool {
        self.tree == other.tree
    }
}

/// What happened to the files between two snapshots.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub from: Snap,
    pub to: Snap,
    /// Only these files are meant (others changed for other reasons).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<Vec<String>>,
}

impl Step {
    /// What it's called on a command line.
    pub fn name(&self) -> String {
        format!("{}..{}", self.from.tree, self.to.tree)
    }

    pub fn named(name: &str) -> Option<Step> {
        let is_tree = |t: &str| {
            let hex = t
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            hex && matches!(t.len(), 40 | 64)
        };
        let snap = |tree: &str| Snap {
            tree: tree.into(),
            ..Snap::default()
        };
        let (from, to) = name.split_once("..")?;
        (is_tree(from) && is_tree(to)).then(|| Step {
            from: snap(from),
            to: snap(to),
            only: None,
        })
    }
}

/// How a file, or a part of it, is now, by what a step did to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Now {
    /// As the step left it.
    #[default]
    Done,
    /// As it was before the step.
    Undone,
    /// Neither: it was changed again.
    Changed,
}

/// What taking steps back did.
#[derive(Debug)]
pub struct Back {
    /// The files right before and after it.
    pub step: Step,
    /// Files that stayed as they are, and why.
    pub left: Vec<(String, &'static str)>,
}

/// A file in a snapshot: its mode and the name of its content.
type Kept = (String, String);

/// A file that differs between two snapshots.
struct Entry {
    path: String,
    old: Option<Kept>,
    new: Option<Kept>,
    added: usize,
    removed: usize,
    binary: bool,
}

impl Entry {
    /// What its lines don't tell.
    fn note(&self) -> &'static str {
        match (&self.old, &self.new) {
            (None, _) => "new",
            (_, None) => "deleted",
            (Some((a, _)), Some((b, _))) if a != b => match b.as_str() {
                "100755" => "executable now",
                "120000" => "a link now",
                _ if a == "120000" => "no link any more",
                _ => "not executable now",
            },
            _ if self.binary => "binary",
            _ => "",
        }
    }
}

/// A file while steps are taken back.
#[derive(Clone, Debug, PartialEq)]
enum Body {
    Kept(String),
    Merged(Vec<u8>),
}

type Version = Option<(String, Body)>;

/// What the disk has at a path: it differs when somebody wrote there.
#[derive(Clone, Debug, PartialEq)]
enum Look {
    Nothing,
    Folder,
    Entry([i64; 7]),
}

fn look(path: &Path) -> Look {
    match fs::symlink_metadata(path) {
        Err(_) => Look::Nothing,
        Ok(m) if m.is_dir() => Look::Folder,
        Ok(m) => Look::Entry([
            m.dev() as i64,
            m.ino() as i64,
            m.size() as i64,
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        ]),
    }
}

pub struct Folder {
    /// The top of the Git checkout, else the folder itself.
    pub top: PathBuf,
    /// This week's store: a Git folder.
    store: PathBuf,
    /// The Git folder all checkouts of the project share.
    project: Option<PathBuf>,
    /// The repositories in a folder that is none itself: their places in
    /// it, and their Git folders.
    members: Vec<(PathBuf, PathBuf)>,
    /// "sha1" or "sha256", as in the project.
    format: String,
    /// `-c` settings: what this disk can do, the person's ignored files.
    config: Vec<String>,
}

fn read_all(pipe: Option<impl Read>) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(mut p) = pipe {
        let _ = p.read_to_end(&mut out);
    }
    out
}

/// Runs a command that has to be over by `until`: its exit code and what
/// it printed on both pipes.
fn run(
    mut cmd: Command,
    input: Option<&[u8]>,
    until: Instant,
) -> Result<(i32, Vec<u8>, Vec<u8>), String> {
    let stdin = match input {
        Some(_) => Stdio::piped(),
        None => Stdio::null(),
    };
    let mut child = cmd
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git: {e}"))?;
    let pid = child.id();
    let (stdin, out, err) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (over, running) = channel::<()>();
    let (out, err, late) = std::thread::scope(|s| {
        let watch = s.spawn(move || {
            let left = until.saturating_duration_since(Instant::now());
            let late = running.recv_timeout(left) == Err(RecvTimeoutError::Timeout);
            if late {
                // SAFETY: our own child; it is waited for only after this
                // thread, so its number can't be another process's.
                unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
            }
            late
        });
        if let (Some(text), Some(mut pipe)) = (input, stdin) {
            // A git that gave up early says why on stderr.
            s.spawn(move || drop(pipe.write_all(text)));
        }
        let errors = s.spawn(move || read_all(err));
        let out = read_all(out);
        let err = errors.join().unwrap_or_default();
        drop(over);
        (out, err, watch.join().unwrap_or(false))
    });
    let status = child.wait().map_err(|e| e.to_string())?;
    if late {
        return Err(LATE.into());
    }
    Ok((status.code().unwrap_or(-1), out, err))
}

/// The same, for a Git that has to succeed.
fn git(cmd: Command, input: Option<&[u8]>, until: Instant) -> Result<Vec<u8>, String> {
    let (code, out, err) = run(cmd, input, until)?;
    if code == 0 {
        return Ok(out);
    }
    let err = String::from_utf8_lossy(&err);
    let line = err.lines().find(|l| !l.trim().is_empty());
    Err(line.unwrap_or("git failed").to_string())
}

/// Git in a folder, without what the surroundings say about another one
/// (a chat may have been started by a Git hook).
fn plain_git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.as_bytes().starts_with(b"GIT_") {
            c.env_remove(k);
        }
    }
    c.current_dir(dir)
        .args(["--no-pager", "--literal-pathspecs"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    c
}

fn trimmed(out: Vec<u8>) -> String {
    String::from_utf8_lossy(&out).trim().to_string()
}

/// The parts of `git … -z`.
fn parts(out: &[u8]) -> impl Iterator<Item = &[u8]> {
    out.split(|b| *b == 0).filter(|p| !p.is_empty())
}

fn joined<'a>(paths: impl IntoIterator<Item = &'a [u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    for p in paths {
        out.extend_from_slice(p);
        out.push(0);
    }
    out
}

fn readable(path: &Path) -> bool {
    let Ok(c) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: a C string that lives through the call.
    unsafe { libc::access(c.as_ptr(), libc::R_OK) == 0 }
}

/// Writes a small file when its content is another one.
fn write_if_new(path: &Path, text: &[u8]) -> Result<(), String> {
    if fs::read(path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Where the stores of a folder are.
fn stores_of(state: &Path, top: &Path) -> PathBuf {
    let text = top.to_string_lossy();
    // FNV-1a: the same in every version of the app.
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    let name = top
        .file_name()
        .map(|n| crate::worktree::slug(&n.to_string_lossy()))
        .unwrap_or_default();
    state.join("snapshots").join(format!("{name}-{hash:016x}"))
}

/// Lines written down beside the snapshots.
const NOTES: &str = "turns.jsonl";

fn is_store(path: &Path) -> bool {
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or("");
    let week = !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit());
    week && path.join("HEAD").is_file()
}

/// Deletes the stores nobody used for two weeks.
pub fn sweep(state: &Path, now: SystemTime) {
    let old = |p: &Path| {
        let used = fs::metadata(p.join("HEAD")).and_then(|m| m.modified());
        used.is_ok_and(|u| now.duration_since(u).is_ok_and(|d| d > KEPT))
    };
    let list = |p: &Path| {
        let all = fs::read_dir(p).into_iter().flatten().flatten();
        all.map(|e| e.path()).collect::<Vec<_>>()
    };
    for folder in list(&state.join("snapshots")) {
        for store in list(&folder) {
            if is_store(&store) && old(&store) {
                let _ = fs::remove_dir_all(&store);
            }
        }
        if list(&folder).iter().all(|p| p.ends_with("lock")) {
            let _ = fs::remove_file(folder.join("lock"));
            let _ = fs::remove_dir(&folder);
        }
    }
}

impl Folder {
    /// The folder's project and the store for it. The error says why there
    /// can't be one.
    pub fn open(state: &Path, cwd: &Path) -> Result<Folder, String> {
        let week = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() / (7 * 24 * 3600));
        Folder::open_in(state, cwd, &week.to_string())
    }

    fn open_in(state: &Path, cwd: &Path, week: &str) -> Result<Folder, String> {
        let cwd = cwd.canonicalize().map_err(|e| e.to_string())?;
        let until = Instant::now() + LOOK;
        let ask = |args: &[&str]| {
            let mut c = plain_git(&cwd);
            c.args(args);
            git(c, None, until).map(trimmed)
        };
        let about = [
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
            "--show-object-format",
        ];
        let mut members = Vec::new();
        let task = crate::taskfolder::read(&cwd).is_some();
        let (top, project, format) = match ask(&about) {
            Ok(text) if !task => match text.lines().collect::<Vec<_>>()[..] {
                [top, common, format] => {
                    (PathBuf::from(top), Some(common.into()), format.to_string())
                }
                _ => return Err("Git gives no plain path of this folder".into()),
            },
            Err(e) if e == LATE => return Err(e),
            Err(_) if !task && ask(&["rev-parse", "--git-dir"]).is_ok() => {
                return Err("This is a folder of Git's own".into());
            }
            _ => {
                let all = crate::taskfolder::repos(&cwd);
                for at in all.iter().filter(|_| all.len() <= crate::taskfolder::MOST) {
                    let mut c = plain_git(&cwd.join(at));
                    c.args(about);
                    let text = git(c, None, until).map(trimmed)?;
                    if let [_, common, "sha1"] = text.lines().collect::<Vec<_>>()[..] {
                        members.push((at.clone(), common.into()));
                    }
                }
                (cwd.clone(), None, "sha1".to_string())
            }
        };
        // Everything the person has isn't a project, and macOS would ask
        // about Documents, Desktop and the rest.
        let home = dirs::home_dir().and_then(|h| h.canonicalize().ok());
        if home.is_some_and(|h| h.starts_with(&top)) {
            return Err("The home folder isn't kept".into());
        }
        let stores = stores_of(state, &top);
        if stores.starts_with(&top) {
            return Err("The snapshots would be in the folder itself".into());
        }
        let mut config = vec!["-c".into(), "core.bare=false".into()];
        // Loose objects are read soon or never.
        config.extend(["-c".into(), "core.looseCompression=1".into()]);
        if project.is_some() {
            let disk = r"^core\.(ignorecase|precomposeunicode|filemode|symlinks)$";
            let known = ask(&["config", "--get-regexp", disk]).unwrap_or_default();
            for l in known.lines() {
                if let Some((k, v)) = l.split_once(' ') {
                    config.extend(["-c".into(), format!("{k}={v}")]);
                }
            }
            if let Ok(file) = ask(&["config", "--path", "--get", "core.excludesFile"]) {
                config.extend(["-c".into(), format!("core.excludesFile={file}")]);
            }
        }
        Ok(Folder {
            top,
            store: stores.join(week),
            project,
            members,
            format,
            config,
        })
    }

    /// The stores there are: this week's, then the older ones.
    fn stores(&self) -> Vec<PathBuf> {
        let dir = self.store.parent().map(fs::read_dir);
        let all = dir.into_iter().flatten().flatten().flatten();
        let mut all: Vec<PathBuf> = all.map(|e| e.path()).filter(|p| is_store(p)).collect();
        let week = |p: &Path| p.file_name()?.to_str()?.parse::<u64>().ok();
        all.sort_by_key(|p| (*p != self.store, std::cmp::Reverse(week(p))));
        all
    }

    /// Writes a line down beside the snapshots: it goes when they go.
    pub fn note(&self, line: &str) -> Result<(), String> {
        let file = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(self.store.join(NOTES));
        // One write: another chat may write, too.
        file.and_then(|mut f| f.write_all(format!("{line}\n").as_bytes()))
            .map_err(|e| e.to_string())
    }

    /// These lines, the oldest first.
    pub fn notes(&self) -> Vec<String> {
        let mut out = Vec::new();
        for store in self.stores().iter().rev() {
            let text = fs::read(store.join(NOTES)).unwrap_or_default();
            out.extend(String::from_utf8_lossy(&text).lines().map(String::from));
        }
        out
    }

    /// Git with the store and the folder's files.
    fn command(&self, args: &[&str]) -> Command {
        self.command_in(&self.store, args)
    }

    fn command_in(&self, store: &Path, args: &[&str]) -> Command {
        let mut c = plain_git(&self.top);
        c.arg("--git-dir")
            .arg(store)
            .arg("--work-tree")
            .arg(&self.top)
            .args(&self.config)
            .args(args)
            // Nobody's filters, hooks or settings.
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        c
    }

    fn git(&self, args: &[&str], input: Option<&[u8]>, until: Instant) -> Result<Vec<u8>, String> {
        git(self.command(args), input, until)
    }

    /// Git that looks at what was kept, also in the weeks before.
    fn look_up(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
        until: Instant,
    ) -> Result<Vec<u8>, String> {
        let all = self.stores();
        let (first, older) = all.split_first().ok_or("Nothing is kept of this folder")?;
        let mut c = self.command_in(first, args);
        let older = older.iter().map(|p| p.join("objects").into_os_string());
        c.env(
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            older.collect::<Vec<_>>().join(OsStr::new(":")),
        );
        git(c, input, until)
    }

    /// What the project's own Git says; nothing without one.
    fn project(&self, args: &[&str], until: Instant) -> Result<Vec<u8>, String> {
        if self.project.is_none() {
            return Ok(Vec::new());
        }
        let mut c = plain_git(&self.top);
        c.args(args);
        git(c, None, until)
    }

    /// What Git says in each of the folder's repositories.
    fn members(&self, args: &[&str], until: Instant) -> Vec<Result<Vec<u8>, String>> {
        std::thread::scope(|s| {
            let ask = |at: &Path| {
                let mut c = plain_git(&self.top.join(at));
                c.args(args);
                s.spawn(move || git(c, None, until))
            };
            let all: Vec<_> = self.members.iter().map(|(at, _)| ask(at)).collect();
            let failed = |_| Err("no thread".to_string());
            all.into_iter()
                .map(|t| t.join().unwrap_or_else(failed))
                .collect()
        })
    }

    /// The files it lists there, from this folder.
    fn members_files(&self, args: &[&str], until: Instant) -> Result<HashSet<Vec<u8>>, String> {
        let mut out = HashSet::new();
        for ((at, _), files) in self.members.iter().zip(self.members(args, until)) {
            let at = at.as_os_str().as_bytes();
            out.extend(parts(&files?).map(|f| [at, b"/", f].concat()));
        }
        Ok(out)
    }

    fn in_member(&self, path: &[u8]) -> bool {
        let path = Path::new(OsStr::from_bytes(path));
        self.members.iter().any(|(at, _)| path.starts_with(at))
    }

    /// Chats in the same folder take turns.
    fn lock(&self, until: Instant) -> Result<File, String> {
        let dir = self.store.parent().ok_or("no folder for snapshots")?;
        let say = |e: std::io::Error| format!("{}: {e}", dir.display());
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(say)?;
        let file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(dir.join("lock"))
            .map_err(say)?;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(fs::TryLockError::Error(e)) => return Err(say(e)),
                Err(fs::TryLockError::WouldBlock) if Instant::now() >= until => {
                    return Err("Another chat is busy with this folder's files".into());
                }
                Err(fs::TryLockError::WouldBlock) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    /// The store is there and knows what the project ignores.
    fn prepare(&self, until: Instant) -> Result<(), String> {
        let head = self.store.join("HEAD");
        if !head.is_file() {
            let format = format!("--object-format={}", self.format);
            let mut c = plain_git(&self.top);
            c.args(["init", "-q", "--bare", "--template="])
                .arg(format)
                .arg(&self.store)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1");
            git(c, None, until)?;
        }
        // In use: `sweep` leaves it.
        let _ = File::open(&head).and_then(|f| f.set_modified(SystemTime::now()));
        // We have the lock: whoever left this one was stopped.
        let _ = fs::remove_file(self.store.join("index.lock"));
        write_if_new(&self.store.join("info/attributes"), RAW.as_bytes())?;
        let exclude = match &self.project {
            Some(p) => fs::read(p.join("info/exclude")).unwrap_or_default(),
            None => NO_GIT_EXCLUDE.into(),
        };
        write_if_new(&self.store.join("info/exclude"), &exclude)?;
        let projects = self.project.iter().chain(self.members.iter().map(|m| &m.1));
        let mut from = Vec::new();
        for p in projects {
            from.extend(p.join("objects").into_os_string().into_encoded_bytes());
            from.push(b'\n');
        }
        if !from.is_empty() {
            write_if_new(&self.store.join("objects/info/alternates"), &from)?;
        }
        Ok(())
    }

    /// Whether every folder on the way to `path` is one, not a link.
    fn reachable(&self, path: &[u8], seen: &mut HashMap<PathBuf, bool>) -> bool {
        let Some(dir) = Path::new(OsStr::from_bytes(path)).parent() else {
            return true;
        };
        if let Some(known) = seen.get(dir) {
            return *known;
        }
        let real = dir.ancestors().all(|d| {
            d.as_os_str().is_empty()
                || fs::symlink_metadata(self.top.join(d)).is_ok_and(|m| m.is_dir())
        });
        seen.insert(dir.to_path_buf(), real);
        real
    }

    /// The files as they are now.
    pub fn take(&self, limit: Duration) -> Result<Snap, String> {
        let until = Instant::now() + limit;
        let _lock = self.lock(until)?;
        self.take_locked(until)
    }

    fn take_locked(&self, until: Instant) -> Result<Snap, String> {
        self.prepare(until)?;
        let ignored = ["ls-files", "-z", "-c", "-i", "--exclude-standard"];
        let (changed, forced, kept, head) = std::thread::scope(|s| {
            // In Git although a rule ignores them.
            let forced = s.spawn(|| self.project(&ignored, until));
            let kept = s.spawn(|| self.git(&ignored, None, until));
            let head = s.spawn(|| self.project(&["rev-parse", "-q", "--verify", "HEAD"], until));
            let args = ["ls-files", "-z", "-o", "-m", "--exclude-standard"];
            let changed = self.git(&args, None, until);
            (changed, forced.join(), kept.join(), head.join())
        });
        let changed = changed?;
        let forced = forced.map_err(|_| "no thread")??;
        let kept = kept.map_err(|_| "no thread")??;
        // No commit yet is fine.
        let mut head = head
            .map_err(|_| "no thread")?
            .map(trimmed)
            .unwrap_or_default();
        // The folder's repositories say themselves what belongs to them:
        // Git doesn't look into them from here.
        let (mut own, mut known) = (HashSet::new(), Vec::new());
        if !self.members.is_empty() {
            let args = ["ls-files", "-z", "-c", "-o", "--exclude-standard"];
            own = self.members_files(&args, until)?;
            known = self.git(&["ls-files", "-z"], None, until)?;
            let heads = self.members(&["rev-parse", "-q", "--verify", "HEAD"], until);
            let heads = heads
                .into_iter()
                .map(|h| h.map(trimmed).unwrap_or_default());
            head = heads.collect::<Vec<_>>().join(" ");
        }
        let known: HashSet<&[u8]> = parts(&known).collect();
        let there_still = |p: &[u8]| {
            let full = self.top.join(OsStr::from_bytes(p));
            full.symlink_metadata().is_ok()
        };
        let forced: HashSet<&[u8]> = parts(&forced).collect();
        // Kept so far, but a new rule ignores them.
        let mut dropped: HashSet<&[u8]> = parts(&kept)
            .filter(|p| !forced.contains(p) && !own.contains(*p))
            .collect();
        let not_theirs = known.iter().filter(|p| self.in_member(p));
        let not_theirs = not_theirs.filter(|p| !own.contains(**p) && there_still(p));
        dropped.extend(not_theirs.copied());
        let mut left_out: Vec<String> = dropped
            .iter()
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect();
        let mut gone: Vec<&[u8]> = dropped.iter().copied().collect();
        let mut there: Vec<(&[u8], u64)> = Vec::new();
        let mut seen = HashMap::new();
        let mut paths: BTreeSet<&[u8]> = parts(&changed).chain(forced.iter().copied()).collect();
        paths.retain(|p| !self.in_member(p) || own.contains(*p) || known.contains(p));
        paths.extend(own.iter().map(Vec::as_slice).filter(|p| !known.contains(p)));
        paths.retain(|p| !dropped.contains(p));
        for p in paths {
            // A repository of its own.
            if p.ends_with(b"/") {
                continue;
            }
            let full = self.top.join(OsStr::from_bytes(p));
            let meta = fs::symlink_metadata(&full)
                .ok()
                .filter(|m| (m.is_file() || m.is_symlink()) && self.reachable(p, &mut seen));
            let Some(m) = meta else {
                gone.push(p);
                continue;
            };
            if m.is_file() && (m.len() > MAX_FILE || !readable(&full)) {
                left_out.push(String::from_utf8_lossy(p).into_owned());
                gone.push(p);
                continue;
            }
            there.push((p, m.len()));
        }
        let too_many = |files: &[(&[u8], u64)]| {
            files.len() > MAX_NEW_FILES
                || files.iter().map(|(_, size)| size).sum::<u64>() > MAX_NEW_BYTES
        };
        if too_many(&there) {
            // What is in Git may be as big as it likes.
            let tracked = self.project(&["ls-files", "-z"], until)?;
            let tracked: HashSet<&[u8]> = parts(&tracked).collect();
            let theirs = self.members_files(&["ls-files", "-z"], until)?;
            let new = there
                .iter()
                .filter(|(p, _)| !tracked.contains(p) && !theirs.contains(*p));
            if too_many(&new.copied().collect::<Vec<_>>()) {
                return Err("Too many files here that aren't in Git".into());
            }
        }
        if !gone.is_empty() {
            let args = ["update-index", "-z", "--force-remove", "--stdin"];
            self.git(&args, Some(&joined(gone)), until)?;
        }
        for some in there.chunks(AT_ONCE) {
            let args = [
                "update-index",
                "-z",
                "--add",
                "--remove",
                "--replace",
                "--stdin",
            ];
            self.git(&args, Some(&joined(some.iter().map(|(p, _)| *p))), until)?;
        }
        Ok(Snap {
            tree: trimmed(self.git(&["write-tree"], None, until)?),
            head,
            left_out,
        })
    }

    /// Between the two Git put another version of the files there (another
    /// branch, a pull): not everything that differs is somebody's edit. To
    /// be asked right after `to` was taken.
    pub fn switched(&self, from: &Snap, to: &Snap) -> bool {
        if from.head == to.head {
            return false;
        }
        let args = ["log", "-g", "-n", "500", "--format=%H %gs", "HEAD", "--"];
        let until = Instant::now() + LOOK;
        if self.members.is_empty() {
            let log = self.project(&args, until).unwrap_or_default();
            return Folder::jumped(&trimmed(log), &from.head, &to.head);
        }
        let heads = |s: &Snap| s.head.split(' ').map(String::from).collect::<Vec<_>>();
        let (from, to, logs) = (heads(from), heads(to), self.members(&args, until));
        // One came or went.
        from.len() != to.len()
            || from.iter().zip(&to).zip(logs).any(|((from, to), log)| {
                from != to && Folder::jumped(&trimmed(log.unwrap_or_default()), from, to)
            })
    }

    /// Whether more than commits lies between the two in this history.
    fn jumped(log: &str, from: &str, to: &str) -> bool {
        let lines = log.lines().map(|l| l.split_once(' ').unwrap_or((l, "")));
        for (commit, what) in lines.skip_while(|(commit, _)| *commit != to) {
            if commit == from {
                return false;
            }
            if !what.starts_with("commit") || what.starts_with("commit (merge)") {
                return true;
            }
        }
        // Before the first commit there is nothing to find.
        !from.is_empty()
    }

    fn entries(&self, step: &Step, until: Instant) -> Result<Vec<Entry>, String> {
        let args = [
            "diff-tree",
            "-r",
            "-z",
            "--no-renames",
            "--raw",
            "--numstat",
            &step.from.tree,
            &step.to.tree,
        ];
        let out = self.look_up(&args, None, until)?;
        let mut all: Vec<Entry> = Vec::new();
        // The lines are counted in the same order.
        let mut at = 0;
        let mut it = parts(&out);
        while let Some(p) = it.next() {
            let text = String::from_utf8_lossy(p);
            if let Some(raw) = text.strip_prefix(':') {
                // ":100644 100755 <old> <new> M", then the path.
                let f: Vec<&str> = raw.split(' ').collect();
                let path = it.next().and_then(|p| std::str::from_utf8(p).ok());
                let ([m0, m1, o0, o1, ..], Some(path)) = (&f[..], path) else {
                    continue;
                };
                let side = |m: &str, o: &str| (m != "000000").then(|| (m.into(), o.into()));
                all.push(Entry {
                    path: path.to_string(),
                    old: side(m0, o0),
                    new: side(m1, o1),
                    added: 0,
                    removed: 0,
                    binary: false,
                });
                continue;
            }
            let mut f = text.splitn(3, '\t');
            let (a, r, path) = (f.next(), f.next(), f.next());
            if let Some(i) = all[at..].iter().position(|e| Some(&e.path[..]) == path) {
                at += i;
                let n = |s: Option<&str>| s.and_then(|s| s.parse().ok()).unwrap_or(0);
                (all[at].added, all[at].removed) = (n(a), n(r));
                all[at].binary = a == Some("-");
            }
        }
        let out = |p: &String| step.from.left_out.contains(p) || step.to.left_out.contains(p);
        let meant = |p: &String| step.only.as_ref().is_none_or(|o| o.contains(p));
        all.retain(|e| !out(&e.path) && meant(&e.path));
        Ok(all)
    }

    /// The changed files, with their lines while these are few. Paths are
    /// from the folder's top.
    pub fn changes(&self, step: &Step) -> Result<Vec<Diff>, String> {
        let until = Instant::now() + LOOK;
        let entries = self.entries(step, until)?;
        let mut left = SHOWN_LINES * 4;
        let mut shown: Vec<&str> = Vec::new();
        for e in entries.iter().take(SHOWN_FILES) {
            let n = e.added + e.removed;
            if n > 0 && n <= SHOWN_LINES && n <= left {
                left -= n;
                shown.push(&e.path);
            }
        }
        let mut lines: HashMap<String, Vec<String>> = HashMap::new();
        if !shown.is_empty() {
            let mut args = vec![
                "diff-tree",
                "-r",
                "-p",
                "-U3",
                "--no-renames",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                &step.from.tree,
                &step.to.tree,
                "--",
            ];
            args.extend(&shown);
            let d = diff::Diff::parse(self.look_up(&args, None, until)?, &[]);
            for f in &d.files {
                let mut out = Vec::new();
                for h in &f.hunks {
                    let of = |k| h.lines.iter().filter(|l| l.kind != k).count();
                    let (old, new) = (of(diff::Kind::Added), of(diff::Kind::Removed));
                    let mut head = format!("@@ -{},{old} +{},{new} @@", h.old, h.new);
                    if !h.section.is_empty() {
                        head.push(' ');
                        head.push_str(&h.section);
                    }
                    out.push(head);
                    out.extend(h.lines.iter().map(|l| {
                        let sign = match l.kind {
                            diff::Kind::Context => ' ',
                            diff::Kind::Added => '+',
                            diff::Kind::Removed => '-',
                        };
                        format!("{sign}{}", d.text(l))
                    }));
                }
                lines.insert(f.path.clone(), out);
            }
        }
        let all = entries.into_iter().map(|e| Diff {
            lines: lines.remove(&e.path).unwrap_or_default(),
            note: e.note().into(),
            added: e.added,
            removed: e.removed,
            path: e.path,
        });
        Ok(all.collect())
    }

    /// The step as `git diff` tells it.
    pub fn patch(&self, step: &Step, context: u32) -> Result<Vec<u8>, String> {
        let until = Instant::now() + LOOK;
        let context = format!("-U{context}");
        let args = [
            "diff-tree",
            "-r",
            "-p",
            "-M",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &context,
            &step.from.tree,
            &step.to.tree,
            "--",
        ];
        let whole = [&step.from, &step.to].iter().all(|s| s.left_out.is_empty());
        if whole && step.only.is_none() {
            return self.look_up(&args, None, until);
        }
        let mut out = Vec::new();
        for some in self.entries(step, until)?.chunks(500) {
            let mut args = args.to_vec();
            args.extend(some.iter().map(|e| e.path.as_str()));
            out.extend(self.look_up(&args, None, until)?);
        }
        Ok(out)
    }

    /// Whether both sides of a step are still kept.
    pub fn keeps(&self, step: &Step) -> bool {
        let until = Instant::now() + LOOK;
        [&step.from, &step.to].iter().all(|s| {
            let tree = format!("{}^{{tree}}", s.tree);
            self.look_up(&["cat-file", "-e", &tree], None, until)
                .is_ok()
        })
    }

    /// How the files of a step are now.
    pub fn now(&self, step: &Step) -> Result<HashMap<String, Now>, String> {
        let until = Instant::now() + LOOK;
        let entries = self.entries(step, until)?;
        let kinds: Vec<Option<&str>> = entries
            .iter()
            .map(|e| {
                let m = fs::symlink_metadata(self.top.join(&e.path)).ok()?;
                match m.permissions().mode() & 0o111 {
                    _ if m.is_symlink() => Some("120000"),
                    _ if !m.is_file() => None,
                    0 => Some("100644"),
                    _ => Some("100755"),
                }
            })
            .collect();
        // What a file is called by its content; a link's is its target.
        let mut names: HashMap<&str, String> = HashMap::new();
        let here = || entries.iter().zip(&kinds);
        let files = here().filter(|(_, k)| k.is_some_and(|k| k != "120000"));
        let files: Vec<&str> = files.map(|(e, _)| e.path.as_str()).collect();
        if !files.is_empty() {
            let ask: String = files
                .iter()
                .map(|p| format!("{}\n", diff::quoted(p)))
                .collect();
            let args = ["hash-object", "--no-filters", "--stdin-paths"];
            let out = self.git(&args, Some(ask.as_bytes()), until)?;
            let out = String::from_utf8_lossy(&out).into_owned();
            names.extend(files.into_iter().zip(out.lines().map(String::from)));
        }
        for (e, _) in here().filter(|(_, k)| **k == Some("120000")) {
            let to = fs::read_link(self.top.join(&e.path)).unwrap_or_default();
            let text = Some(to.as_os_str().as_bytes());
            let out = self.git(&["hash-object", "--stdin"], text, until)?;
            names.insert(&e.path, trimmed(out));
        }
        let mut all = HashMap::new();
        for (e, kind) in entries.iter().zip(&kinds) {
            let now = names.get(e.path.as_str()).zip(*kind);
            let is = |side: &Option<Kept>| match (now, side) {
                (None, None) => true,
                (Some((name, kind)), Some((mode, kept))) => name == kept && kind == mode,
                _ => false,
            };
            let state = match (is(&e.new), is(&e.old)) {
                (true, _) => Now::Done,
                (_, true) => Now::Undone,
                _ => Now::Changed,
            };
            all.insert(e.path.clone(), state);
        }
        Ok(all)
    }

    /// Puts a patch into the files, or takes it out (`back`), byte for
    /// byte: without what the project says about line endings and filters.
    pub fn apply(&self, patch: &[u8], back: bool) -> Result<(), String> {
        let until = Instant::now() + LOOK;
        let _lock = self.lock(until)?;
        let store = self.stores().into_iter().next();
        let store = store.ok_or("Nothing is kept of this folder")?;
        let mut args = vec!["apply", "--whitespace=nowarn"];
        args.extend(back.then_some("-R"));
        args.push("-");
        git(self.command_in(&store, &args), Some(patch), until).map(drop)
    }

    /// Which of these files (paths from the top) the last snapshot has.
    pub fn has(&self, paths: &[String]) -> Result<HashSet<String>, String> {
        let until = Instant::now() + LOOK;
        let mut all = HashSet::new();
        for some in paths.chunks(500) {
            let mut args = vec!["ls-files", "-z", "--"];
            args.extend(some.iter().map(String::as_str));
            let out = self.git(&args, None, until)?;
            all.extend(parts(&out).map(|p| String::from_utf8_lossy(p).into_owned()));
        }
        Ok(all)
    }

    /// The contents with these names; those that are gone are missing.
    fn contents(
        &self,
        names: &BTreeSet<&str>,
        until: Instant,
    ) -> Result<HashMap<String, Vec<u8>>, String> {
        let mut all = HashMap::new();
        if names.is_empty() {
            return Ok(all);
        }
        let ask: String = names.iter().map(|n| format!("{n}\n")).collect();
        let out = self.look_up(&["cat-file", "--batch"], Some(ask.as_bytes()), until)?;
        // "<name> blob <size>\n<bytes>\n", or "<name> missing\n".
        let mut rest = &out[..];
        while let Some(end) = rest.iter().position(|b| *b == b'\n') {
            let head = String::from_utf8_lossy(&rest[..end]).into_owned();
            rest = &rest[end + 1..];
            let mut f = head.split(' ');
            let (name, kind, size) = (f.next(), f.next(), f.next());
            if kind == Some("missing") {
                continue;
            }
            let size = size.and_then(|s| s.parse::<usize>().ok());
            let (Some(name), Some(size)) = (name, size.filter(|s| *s < rest.len())) else {
                return Err("Git gave an answer that makes no sense".into());
            };
            all.insert(name.to_string(), rest[..size].to_vec());
            rest = &rest[size + 1..];
        }
        Ok(all)
    }

    /// `now` without the change from `old` to `new`, keeping what else was
    /// changed there; None when the two don't fit together.
    fn merged(
        &self,
        now: &[u8],
        new: &[u8],
        old: &[u8],
        until: Instant,
    ) -> Result<Option<Vec<u8>>, String> {
        let dir = self.store.join("merge");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file = |name: &str, text: &[u8]| {
            let p = dir.join(name);
            fs::write(&p, text).map(|()| p).map_err(|e| e.to_string())
        };
        let files = [file("now", now)?, file("new", new)?, file("old", old)?];
        let mut c = self.command(&["merge-file", "-p", "-q"]);
        c.args(&files);
        let done = run(c, None, until);
        let _ = fs::remove_dir_all(&dir);
        // The exit code is the number of conflicts; 255 for binary files.
        let (code, out, _) = done?;
        Ok((code == 0).then_some(out))
    }

    /// One file, one step back. The error says why not.
    fn one_back(
        &self,
        now: &Version,
        e: &Entry,
        until: Instant,
    ) -> Result<Result<Version, &'static str>, String> {
        const CLASH: &str = "it was changed again since";
        let is = |side: &Option<Kept>| match (now, side) {
            (None, None) => true,
            (Some((m, Body::Kept(o))), Some((mode, name))) => m == mode && o == name,
            _ => false,
        };
        if is(&e.new) {
            let old = e.old.clone();
            return Ok(Ok(old.map(|(m, o)| (m, Body::Kept(o)))));
        }
        if is(&e.old) {
            return Ok(Ok(now.clone()));
        }
        let (Some((mode, body)), Some((m0, o0)), Some((m1, o1))) = (now, &e.old, &e.new) else {
            return Ok(Err(CLASH));
        };
        if [mode, m0, m1].iter().any(|m| !m.starts_with("100")) {
            return Ok(Err(CLASH));
        }
        let mut names = BTreeSet::from([o0.as_str(), o1.as_str()]);
        if let Body::Kept(o) = body {
            names.insert(o);
        }
        let all = self.contents(&names, until)?;
        let text = match body {
            Body::Kept(o) => all.get(o),
            Body::Merged(b) => Some(b),
        };
        let (Some(text), Some(old), Some(new)) = (text, all.get(o0), all.get(o1)) else {
            return Ok(Err(GONE));
        };
        let mode = if mode == m1 { m0 } else { mode };
        Ok(match self.merged(text, new, old, until)? {
            Some(b) => Ok(Some((mode.clone(), Body::Merged(b)))),
            None => Err(CLASH),
        })
    }

    /// Takes steps back, the newest first. What else was changed in the
    /// same files stays; a file where that isn't possible isn't touched.
    pub fn take_back(&self, steps: &[Step], limit: Duration) -> Result<Back, String> {
        let until = Instant::now() + limit;
        let _lock = self.lock(until)?;
        let mut steps_back = Vec::new();
        for s in steps {
            steps_back.push(self.entries(s, until)?);
        }
        let paths: BTreeSet<&str> = steps_back.iter().flatten().map(|e| &e.path[..]).collect();
        // Looked at before the snapshot: what differs from this when it is
        // written was changed after it.
        let looks: HashMap<&str, Look> = paths
            .iter()
            .map(|p| (*p, look(&self.top.join(p))))
            .collect();
        let before = self.take_locked(until)?;
        let listed = self.git(&["ls-files", "-s", "-z"], None, until)?;
        let mut now: BTreeMap<&str, Version> = paths.iter().map(|p| (*p, None)).collect();
        for l in parts(&listed) {
            // "100644 <name> 0\t<path>"
            let Ok(l) = std::str::from_utf8(l) else {
                continue;
            };
            let Some((head, path)) = l.split_once('\t') else {
                continue;
            };
            let mut f = head.split(' ');
            if let (Some(v), Some(mode), Some(name)) = (now.get_mut(path), f.next(), f.next()) {
                *v = Some((mode.to_string(), Body::Kept(name.to_string())));
            }
        }
        let was = now.clone();
        let mut left: BTreeMap<&str, &'static str> = BTreeMap::new();
        for e in steps_back.iter().flatten() {
            if left.contains_key(&e.path[..]) {
                continue;
            }
            match self.one_back(&now[&e.path[..]], e, until)? {
                Ok(v) => drop(now.insert(&e.path, v)),
                Err(why) => drop(left.insert(&e.path, why)),
            }
        }
        now.retain(|p, v| !left.contains_key(p) && was[p] != *v);
        let names = now.values().flatten().filter_map(|(_, b)| match b {
            Body::Kept(o) => Some(o.as_str()),
            Body::Merged(_) => None,
        });
        let contents = self.contents(&names.collect(), until)?;
        // Files that go first: one may be where a folder has to be.
        let (gone, there): (Vec<_>, Vec<_>) = now.iter().partition(|(_, v)| v.is_none());
        for (path, version) in gone.into_iter().rev().chain(there) {
            let bytes = match version {
                Some((_, Body::Merged(b))) => Some(b),
                Some((_, Body::Kept(o))) => match contents.get(o) {
                    Some(b) => Some(b),
                    None => {
                        left.insert(path, GONE);
                        continue;
                    }
                },
                None => None,
            };
            let to = version
                .as_ref()
                .zip(bytes)
                .map(|((mode, _), b)| (&mode[..], &b[..]));
            if let Err(why) = self.put(path, was[path].is_some(), &looks[path], to) {
                left.insert(path, why);
            }
        }
        // Whatever was done is known, also when time ran out.
        let after = self.take_locked(Instant::now() + LOOK.max(limit))?;
        let mut only: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
        only.retain(|p| !left.contains_key(&p[..]));
        Ok(Back {
            step: Step {
                from: before,
                to: after,
                only: Some(only),
            },
            left: left.iter().map(|(p, w)| (p.to_string(), *w)).collect(),
        })
    }

    /// Gives a file another content, or none. `kept`: the snapshot has what
    /// is there; `was`: how it looked before the snapshot.
    fn put(
        &self,
        path: &str,
        kept: bool,
        was: &Look,
        to: Option<(&str, &[u8])>,
    ) -> Result<(), &'static str> {
        let mut parts = Path::new(path).components();
        let own = |c: Component| match c {
            Component::Normal(n) => n.eq_ignore_ascii_case(".git"),
            _ => true,
        };
        if parts.any(own) {
            return Err("it isn't a file of this folder");
        }
        let full = self.top.join(path);
        let is = look(&full);
        // A folder may be one that is empty by now.
        if is != *was && is != Look::Nothing {
            return Err("it was changed just now");
        }
        if !kept && matches!(is, Look::Entry(_)) {
            return Err("another file is there now");
        }
        let failed = "it can't be written";
        // Links on the way would lead out of the folder.
        let mut dir = self.top.clone();
        for c in Path::new(path)
            .parent()
            .into_iter()
            .flat_map(Path::components)
        {
            dir.push(c);
            match look(&dir) {
                Look::Folder => {}
                Look::Nothing => break,
                Look::Entry(_) => return Err("its folder is something else now"),
            }
        }
        let Some((mode, bytes)) = to else {
            if is != Look::Nothing {
                fs::remove_file(&full).map_err(|_| "it can't be deleted")?;
            }
            // Folders that only had this.
            for d in full.ancestors().skip(1) {
                if d == self.top || fs::remove_dir(d).is_err() {
                    break;
                }
            }
            return Ok(());
        };
        if is == Look::Folder && fs::remove_dir(&full).is_err() {
            return Err("a folder is there now");
        }
        let dir = full.parent().ok_or(failed)?;
        fs::create_dir_all(dir).map_err(|_| failed)?;
        let tmp = dir.join(format!(".ring-{}.tmp", std::process::id()));
        let _ = fs::remove_file(&tmp);
        let written = if mode == "120000" {
            std::os::unix::fs::symlink(OsStr::from_bytes(bytes), &tmp)
        } else {
            let runs = mode == "100755";
            // Who may read it stays, whatever it is now.
            let old = fs::symlink_metadata(&full).ok().filter(|m| m.is_file());
            let old = old.map(|m| m.permissions().mode() & 0o777);
            let mode = match (old, runs) {
                (Some(m), true) => m | (m & 0o444) >> 2,
                (Some(m), false) => m & !0o111,
                (None, true) => 0o777,
                (None, false) => 0o666,
            };
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(mode)
                .open(&tmp)
                .and_then(|mut f| {
                    f.write_all(bytes)?;
                    match old {
                        Some(_) => f.set_permissions(fs::Permissions::from_mode(mode)),
                        None => Ok(()),
                    }
                })
        };
        written.and_then(|()| fs::rename(&tmp, &full)).map_err(|_| {
            let _ = fs::remove_file(&tmp);
            failed
        })
    }
}

const GONE: &str = "its old content is gone";

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::review::repo::tests::{Temp, commit, repo, write};

    const LONG: Duration = Duration::from_secs(60);

    /// A state folder of its own.
    pub fn state(name: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!("ring-snaps-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Temp(dir.canonicalize().unwrap())
    }

    fn open(s: &Temp, t: &Temp) -> Folder {
        Folder::open(&s.0, &t.0).unwrap()
    }

    fn take(f: &Folder) -> Snap {
        f.take(LONG).unwrap()
    }

    fn step(from: Snap, to: Snap) -> Step {
        let only = None;
        Step { from, to, only }
    }

    fn sh(t: &Temp, args: &[&str]) -> String {
        let mut c = plain_git(&t.0);
        c.args(args);
        trimmed(git(c, None, Instant::now() + LONG).unwrap())
    }

    fn read(t: &Temp, path: &str) -> String {
        match fs::read(t.0.join(path)) {
            Ok(b) => String::from_utf8(b).unwrap(),
            Err(_) => "(none)".into(),
        }
    }

    fn paths(f: &Folder, s: &Step) -> Vec<String> {
        let all = f.changes(s).unwrap();
        all.into_iter().map(|d| d.path).collect()
    }

    /// `n` numbered lines, with some of them said differently.
    fn text(n: usize, other: &[(usize, &str)]) -> String {
        let line = |i| match other.iter().find(|(at, _)| *at == i) {
            Some((_, s)) => format!("{s}\n"),
            None => format!("line {i}\n"),
        };
        (1..=n).map(line).collect()
    }

    #[test]
    fn what_a_sparse_checkout_leaves_out_is_not_gone() {
        let (s, t) = (state("sparse"), repo("snap-sparse"));
        write(&t, "web/a", "1\n");
        write(&t, "server/b", "1\n");
        commit(&t);
        sh(&t, &["sparse-checkout", "init", "--cone"]);
        sh(&t, &["sparse-checkout", "set", "--", "web"]);
        assert_eq!(read(&t, "server/b"), "(none)");
        let f = open(&s, &t);
        let from = take(&f);
        write(&t, "web/a", "2\n");
        let turn = step(from, take(&f));
        assert_eq!(paths(&f, &turn), ["web/a"]);
        f.take_back(&[turn], LONG).unwrap();
        assert_eq!(
            (read(&t, "web/a"), read(&t, "server/b")),
            ("1\n".into(), "(none)".into())
        );
        assert_eq!(sh(&t, &["status", "--porcelain"]), "");
    }

    #[test]
    fn keeps_every_byte_and_leaves_the_project_alone() {
        let (s, t) = (state("bytes"), repo("snap-bytes"));
        write(
            &t,
            ".gitattributes",
            "*.txt text eol=crlf\n*.bin filter=loud\n",
        );
        write(&t, "a.txt", "one\r\ntwo\r\n");
        write(&t, "b.bin", "payload");
        write(&t, "c.rs", "fn c() {}\n");
        commit(&t);
        // From here on a filter that would tell on us.
        let ran = s.0.join("ran");
        let loud = format!("touch '{}'; cat", ran.display());
        sh(&t, &["config", "filter.loud.clean", &loud]);
        sh(&t, &["config", "filter.loud.smudge", &loud]);
        write(&t, "a.txt", "one\nmixed\r\n");
        write(&t, "b.bin", "payload 2");
        write(&t, "new.txt", "n\r\n");
        let all_of_git = || {
            let mut all = Vec::new();
            let mut dirs = vec![t.0.join(".git")];
            while let Some(d) = dirs.pop() {
                for e in fs::read_dir(d).unwrap().flatten() {
                    match e.file_type().unwrap().is_dir() {
                        true => dirs.push(e.path()),
                        false => all.push((e.path(), fs::read(e.path()).unwrap())),
                    }
                }
            }
            all.sort();
            all
        };
        let before = all_of_git();
        let f = open(&s, &t);
        let one = take(&f);
        write(&t, "a.txt", "changed\n");
        write(&t, "b.bin", "other");
        fs::remove_file(t.0.join("new.txt")).unwrap();
        let two = take(&f);
        let turn = step(one, two);
        assert_eq!(paths(&f, &turn), ["a.txt", "b.bin", "new.txt"]);
        let back = f.take_back(&[turn], LONG).unwrap();
        assert!(back.left.is_empty(), "{:?}", back.left);
        assert_eq!(read(&t, "a.txt"), "one\nmixed\r\n");
        assert_eq!(read(&t, "b.bin"), "payload 2");
        assert_eq!(read(&t, "new.txt"), "n\r\n");
        assert!(!ran.exists(), "no filter of the project runs");
        assert!(before == all_of_git(), "the project's .git is as it was");
        let private = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o077;
        assert_eq!(private(f.store.parent().unwrap()), 0);
    }

    #[test]
    fn what_is_in_git_costs_no_space() {
        let (s, t) = (state("space"), repo("snap-space"));
        write(&t, "a.rs", "a\n");
        write(&t, "src/b.rs", "b\n");
        commit(&t);
        let f = open(&s, &t);
        let names = || {
            let args = ["count-objects"];
            trimmed(f.git(&args, None, Instant::now() + LONG).unwrap())
        };
        take(&f);
        assert!(names().starts_with("0 objects"), "{}", names());
        write(&t, "src/b.rs", "c\n");
        take(&f);
        // The file and its two folders.
        assert!(names().starts_with("3 objects"), "{}", names());
    }

    #[test]
    fn a_turn_is_taken_back_and_put_there_again() {
        let (s, t) = (state("turn"), repo("snap-turn"));
        write(&t, "edit.rs", &text(9, &[]));
        write(&t, "gone.rs", "bye\n");
        write(&t, "run.sh", "echo\n");
        write(&t, "dir/inner", "in a folder\n");
        write(&t, "file", "a file\n");
        write(&t, "logo", "a\0b\n");
        commit(&t);
        std::os::unix::fs::symlink("edit.rs", t.0.join("link")).unwrap();
        let f = open(&s, &t);
        let from = take(&f);
        // What an agent and its commands may do.
        write(&t, "edit.rs", &text(9, &[(5, "five")]));
        fs::remove_file(t.0.join("gone.rs")).unwrap();
        fs::set_permissions(t.0.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        write(&t, "deep/er/new.rs", "new\n");
        write(&t, "logo", "a\0c\n");
        fs::remove_file(t.0.join("link")).unwrap();
        std::os::unix::fs::symlink("run.sh", t.0.join("link")).unwrap();
        fs::remove_dir_all(t.0.join("dir")).unwrap();
        write(&t, "dir", "now a file\n");
        fs::remove_file(t.0.join("file")).unwrap();
        write(&t, "file/inner", "now a folder\n");
        let to = take(&f);
        let turn = step(from.clone(), to.clone());
        let all = f.changes(&turn).unwrap();
        let of = |p: &str| all.iter().find(|d| d.path == p).unwrap();
        assert_eq!((of("edit.rs").added, of("edit.rs").removed), (1, 1));
        assert_eq!(of("edit.rs").lines[0], "@@ -2,7 +2,7 @@ line 1");
        assert!(of("edit.rs").lines.contains(&"+five".to_string()));
        assert_eq!(of("deep/er/new.rs").lines, ["@@ -0,0 +1,1 @@", "+new"]);
        assert_eq!((of("run.sh").added, of("run.sh").removed), (0, 0));
        for (path, note) in [
            ("edit.rs", ""),
            ("gone.rs", "deleted"),
            ("run.sh", "executable now"),
            ("deep/er/new.rs", "new"),
            ("link", ""),
            ("logo", "binary"),
        ] {
            assert_eq!(of(path).note, note, "{path}");
        }

        let back = f.take_back(&[turn], LONG).unwrap();
        assert!(back.left.is_empty(), "{:?}", back.left);
        assert!(take(&f).same_files(&from));
        assert_eq!(read(&t, "edit.rs"), text(9, &[]));
        assert_eq!(read(&t, "gone.rs"), "bye\n");
        assert_eq!(read(&t, "dir/inner"), "in a folder\n");
        assert_eq!(read(&t, "file"), "a file\n");
        assert!(!t.0.join("deep").exists(), "no empty folders are left");
        let mode = |p: &str| fs::metadata(t.0.join(p)).unwrap().permissions().mode();
        assert_eq!(mode("run.sh") & 0o111, 0);
        assert_eq!(
            fs::read_link(t.0.join("link")).unwrap(),
            Path::new("edit.rs")
        );

        let again = f.take_back(&[back.step], LONG).unwrap();
        assert!(again.left.is_empty(), "{:?}", again.left);
        assert!(take(&f).same_files(&to));
        assert_eq!(mode("run.sh") & 0o111, 0o111);
        assert_eq!(read(&t, "file/inner"), "now a folder\n");
    }

    #[test]
    fn own_edits_since_then_stay() {
        let (s, t) = (state("own"), repo("snap-own"));
        for p in ["apart.rs", "clash.rs", "same.rs", "back.rs"] {
            write(&t, p, &text(20, &[]));
        }
        commit(&t);
        let f = open(&s, &t);
        let from = take(&f);
        for p in ["apart.rs", "clash.rs", "same.rs", "back.rs"] {
            write(&t, p, &text(20, &[(3, "the agent's")]));
        }
        write(&t, "made.rs", "made\n");
        write(&t, "made2.rs", "made\n");
        let turn = step(from, take(&f));
        // The person goes on in the same files.
        write(
            &t,
            "apart.rs",
            &text(20, &[(3, "the agent's"), (15, "mine")]),
        );
        write(&t, "clash.rs", &text(20, &[(3, "the agent's and mine")]));
        write(&t, "back.rs", &text(20, &[]));
        write(&t, "made2.rs", "made, then changed\n");
        write(&t, "own.rs", "own\n");
        let back = f.take_back(&[turn], LONG).unwrap();
        let why = "it was changed again since";
        assert_eq!(
            back.left,
            [("clash.rs".to_string(), why), ("made2.rs".to_string(), why)]
        );
        assert_eq!(read(&t, "apart.rs"), text(20, &[(15, "mine")]));
        assert_eq!(
            read(&t, "clash.rs"),
            text(20, &[(3, "the agent's and mine")])
        );
        assert_eq!(read(&t, "same.rs"), text(20, &[]));
        assert_eq!(read(&t, "back.rs"), text(20, &[]));
        assert_eq!(read(&t, "made.rs"), "(none)");
        assert_eq!(read(&t, "made2.rs"), "made, then changed\n");
        assert_eq!(read(&t, "own.rs"), "own\n");
        assert_eq!(paths(&f, &back.step), ["apart.rs", "made.rs", "same.rs"]);
        // Putting it there again keeps them too.
        f.take_back(&[back.step], LONG).unwrap();
        let both = [(3, "the agent's"), (15, "mine")];
        assert_eq!(read(&t, "apart.rs"), text(20, &both));
        assert_eq!(read(&t, "made.rs"), "made\n");
    }

    #[test]
    fn several_turns_go_back_and_edits_between_them_stay() {
        let (s, t) = (state("several"), repo("snap-several"));
        write(&t, "a.rs", &text(30, &[]));
        commit(&t);
        let f = open(&s, &t);
        let (mut turns, mut lines) = (Vec::new(), Vec::new());
        for (i, (agent, own)) in [(3, 9), (15, 21), (27, 24)].into_iter().enumerate() {
            let from = take(&f);
            lines.push((agent, "agent"));
            write(&t, "a.rs", &text(30, &lines));
            write(&t, &format!("turn{i}.rs"), "x\n");
            turns.insert(0, step(from, take(&f)));
            lines.push((own, "own"));
            write(&t, "a.rs", &text(30, &lines));
        }
        let back = f.take_back(&turns, LONG).unwrap();
        assert!(back.left.is_empty(), "{:?}", back.left);
        let own = [(9, "own"), (21, "own"), (24, "own")];
        assert_eq!(read(&t, "a.rs"), text(30, &own));
        assert_eq!(read(&t, "turn1.rs"), "(none)");
        let all = ["a.rs", "turn0.rs", "turn1.rs", "turn2.rs"];
        assert_eq!(paths(&f, &back.step), all);
    }

    #[test]
    fn what_git_ignores_and_other_repositories_are_not_kept() {
        let (s, t) = (state("ignored"), repo("snap-ignored"));
        write(&t, ".gitignore", "*.log\nbuild/\n");
        write(&t, "kept.log", "in Git anyway\n");
        write(&t, "a.rs", "a\n");
        sh(&t, &["add", "-f", "kept.log"]);
        commit(&t);
        fs::write(t.0.join(".git/info/exclude"), "secret\n").unwrap();
        let f = open(&s, &t);
        let from = take(&f);
        write(&t, "x.log", "x\n");
        write(&t, "build/out", "x\n");
        write(&t, "secret", "x\n");
        write(&t, "kept.log", "changed\n");
        write(&t, "inner/file", "x\n");
        sh(&t, &["init", "-q", "inner"]);
        let to = take(&f);
        assert_eq!(paths(&f, &step(from, to.clone())), ["kept.log"]);
        // A new rule for a file that was kept isn't its end.
        write(&t, "later.txt", "x\n");
        let with = take(&f);
        write(&t, ".gitignore", "*.log\nbuild/\nlater.txt\n");
        let turn = step(with, take(&f));
        assert_eq!(paths(&f, &turn), [".gitignore"]);
        f.take_back(&[turn], LONG).unwrap();
        assert_eq!(read(&t, "later.txt"), "x\n");
        assert_eq!(read(&t, ".gitignore"), "*.log\nbuild/\n");
    }

    #[test]
    fn a_folder_with_several_repositories() {
        use crate::taskfolder::tests::{acme, git, new, put};
        let s = state("members");
        let (t, a) = acme("snapshots");
        put(&a, "api/.gitignore", "*.log\n");
        put(&a, "api/kept.log", "in Git anyway\n");
        git(&a.join("api"), &["add", "-f", "-A"]);
        git(&a.join("api"), &["commit", "-qm", "logs"]);
        let two = ["api", "packages/web"].map(PathBuf::from);
        let p = crate::taskfolder::make(&new(&a, &t.0.join("trees"), &two)).unwrap();
        let web = p.join("packages/web");
        let f = Folder::open_in(&s.0, &p, "1").unwrap();
        assert_eq!((f.top.as_path(), f.members.len()), (p.as_path(), 2));
        let from = take(&f);
        // What is in Git costs nothing here either.
        let count = trimmed(
            f.git(&["count-objects"], None, Instant::now() + LONG)
                .unwrap(),
        );
        let objects: usize = count.split(' ').next().unwrap().parse().unwrap();
        assert!(objects <= 12, "{count}");
        put(&p, "api/src/main.rs", "fn main() { api() }\n");
        put(&p, "api/kept.log", "changed\n");
        put(&p, "api/x.log", "ignored\n");
        put(&p, "packages/web/new.rs", "new\n");
        put(&p, "notes.md", "beside them\n");
        let to = take(&f);
        assert!(!f.switched(&from, &to));
        let turn = step(from, to.clone());
        let four = [
            "api/kept.log",
            "api/src/main.rs",
            "notes.md",
            "packages/web/new.rs",
        ];
        assert_eq!(paths(&f, &turn), four);
        // Back and there again; Git in them saw nothing of it.
        f.take_back(std::slice::from_ref(&turn), LONG).unwrap();
        assert!(!p.join("notes.md").exists() && !web.join("new.rs").exists());
        assert_eq!(git(&p.join("api"), &["status", "--porcelain"]), "");
        assert!(p.join("api/x.log").is_file());
        let back = Step {
            from: turn.to.clone(),
            to: turn.from.clone(),
            ..turn.clone()
        };
        f.take_back(&[back], LONG).unwrap();
        assert_eq!(fs::read_to_string(web.join("new.rs")).unwrap(), "new\n");
        // Commits are no switch, another branch in one of them is.
        let from = take(&f);
        assert!(from.same_files(&to));
        git(&web, &["add", "-A"]);
        git(&web, &["commit", "-qm", "new"]);
        let to = take(&f);
        assert!(from.same_files(&to) && !f.switched(&from, &to));
        git(&web, &["checkout", "-q", "--detach", "main"]);
        let away = take(&f);
        assert!(!away.same_files(&to) && f.switched(&to, &away));
        // A new rule for a file that was kept isn't its end.
        put(&p, "api/later.txt", "x\n");
        let with = take(&f);
        put(&p, "api/.gitignore", "*.log\nlater.txt\n");
        let turn = step(with, take(&f));
        assert_eq!(paths(&f, &turn), ["api/.gitignore"]);
        // The folder they are from is kept as well.
        let f = Folder::open_in(&s.0, &a, "1").unwrap();
        let from = take(&f);
        put(&a, "tools/x.sh", "x\n");
        assert_eq!(paths(&f, &step(from, take(&f))), ["tools/x.sh"]);
    }

    #[test]
    fn a_file_that_is_too_big_is_left_out() {
        let (s, t) = (state("big"), repo("snap-big"));
        write(&t, "a.rs", "a\n");
        write(&t, "grows", "small\n");
        commit(&t);
        let f = open(&s, &t);
        let from = take(&f);
        for p in ["big", "grows"] {
            let big = File::create(t.0.join(p)).unwrap();
            big.set_len(MAX_FILE + 1).unwrap();
        }
        write(&t, "a.rs", "b\n");
        let to = take(&f);
        assert_eq!(to.left_out, ["big", "grows"]);
        let turn = step(from, to);
        assert_eq!(paths(&f, &turn), ["a.rs"]);
        let back = f.take_back(&[turn], LONG).unwrap();
        assert!(back.left.is_empty());
        assert_eq!(read(&t, "a.rs"), "a\n");
        assert!(t.0.join("big").exists());
    }

    #[test]
    fn a_folder_without_git_is_kept_too() {
        let (s, t) = (state("plain"), state("plain-files"));
        write(&t, "notes.md", "one\n");
        write(&t, "node_modules/x/index.js", "x\n");
        let f = open(&s, &t);
        assert_eq!(f.top, t.0);
        let from = take(&f);
        assert_eq!(from.head, "");
        write(&t, "notes.md", "two\n");
        write(&t, "node_modules/x/index.js", "y\n");
        let turn = step(from, take(&f));
        assert_eq!(paths(&f, &turn), ["notes.md"]);
        f.take_back(&[turn], LONG).unwrap();
        assert_eq!(read(&t, "notes.md"), "one\n");
        assert!(!t.0.join(".git").exists());
        // Everything somebody has isn't a project.
        let home = dirs::home_dir().unwrap();
        assert!(Folder::open(&s.0, &home).is_err());
        assert!(Folder::open(&s.0, Path::new("/")).is_err());
    }

    #[test]
    fn a_chat_in_a_lower_folder_keeps_the_whole_checkout() {
        let (s, t) = (state("lower"), repo("snap-lower"));
        write(&t, "src/a.rs", "a\n");
        write(&t, "b.rs", "b\n");
        commit(&t);
        let f = Folder::open(&s.0, &t.0.join("src")).unwrap();
        assert_eq!(f.top, t.0);
        let from = take(&f);
        write(&t, "b.rs", "c\n");
        let turn = step(from, take(&f));
        assert_eq!(paths(&f, &turn), ["b.rs"]);
        let own = ["b.rs", "src/a.rs", "no.rs"].map(String::from);
        let has = f.has(&own).unwrap();
        assert_eq!((has.len(), has.contains("no.rs")), (2, false));
    }

    #[test]
    fn knows_when_git_put_other_files_there() {
        let (s, t) = (state("switched"), repo("snap-switched"));
        write(&t, "a.rs", "a\n");
        let f = open(&s, &t);
        let none = take(&f);
        assert_eq!(none.head, "");
        commit(&t);
        let one = take(&f);
        assert!(!f.switched(&none, &one), "the first commit");
        write(&t, "a.rs", "b\n");
        commit(&t);
        write(&t, "a.rs", "c\n");
        commit(&t);
        let two = take(&f);
        assert!(!f.switched(&one, &two), "commits");
        sh(&t, &["checkout", "-q", "-b", "new"]);
        write(&t, "a.rs", "d\n");
        commit(&t);
        let three = take(&f);
        assert!(!f.switched(&two, &three), "a new branch");
        sh(&t, &["checkout", "-q", "main"]);
        let four = take(&f);
        assert!(f.switched(&three, &four), "another branch");
        assert!(!f.switched(&four, &four));
        sh(&t, &["merge", "-q", "new"]);
        assert!(f.switched(&four, &take(&f)), "a merge");
    }

    #[test]
    fn a_link_on_the_way_is_not_followed() {
        let (s, t) = (state("way"), repo("snap-way"));
        let outside = state("way-outside");
        write(&t, "dir/a.rs", "a\n");
        write(&t, "dir/gone.rs", "g\n");
        commit(&t);
        let f = open(&s, &t);
        let from = take(&f);
        write(&t, "dir/a.rs", "b\n");
        fs::remove_file(t.0.join("dir/gone.rs")).unwrap();
        write(&t, "dir/new.rs", "n\n");
        let turn = step(from, take(&f));
        // Since then the folder is somewhere else.
        fs::rename(t.0.join("dir"), outside.0.join("dir")).unwrap();
        std::os::unix::fs::symlink(outside.0.join("dir"), t.0.join("dir")).unwrap();
        let back = f.take_back(&[turn], LONG).unwrap();
        assert_eq!(back.left.len(), 2, "{:?}", back.left);
        assert_eq!(read(&outside, "dir/a.rs"), "b\n");
        assert_eq!(read(&outside, "dir/new.rs"), "n\n");
        assert!(!outside.0.join("dir/gone.rs").exists());
    }

    #[test]
    fn what_changes_while_it_is_written_is_left() {
        let (s, t) = (state("race"), repo("snap-race"));
        write(&t, "a.rs", "a\n");
        commit(&t);
        let f = open(&s, &t);
        let was = look(&t.0.join("a.rs"));
        write(&t, "a.rs", "somebody else's\n");
        let new = Some(("100644", &b"b\n"[..]));
        assert!(f.put("a.rs", true, &was, new).is_err());
        assert!(f.put("a.rs", true, &was, None).is_err());
        let was = look(&t.0.join("a.rs"));
        assert!(f.put("a.rs", false, &was, new).is_err(), "not kept");
        assert_eq!(read(&t, "a.rs"), "somebody else's\n");
        for p in [".git/config", "x/.GIT/config", "../a", "/tmp/a"] {
            assert!(f.put(p, true, &Look::Nothing, new).is_err(), "{p}");
        }
        f.put("a.rs", true, &was, new).unwrap();
        assert_eq!(read(&t, "a.rs"), "b\n");
    }

    #[test]
    fn a_snapshot_that_took_too_long_is_made_the_next_time() {
        let (s, t) = (state("late"), repo("snap-late"));
        write(&t, "a.rs", "a\n");
        commit(&t);
        let f = open(&s, &t);
        assert!(f.take(Duration::ZERO).is_err());
        // Whoever was stopped left this.
        f.prepare(Instant::now() + LONG).unwrap();
        fs::write(f.store.join("index.lock"), "").unwrap();
        let from = take(&f);
        write(&t, "a.rs", "b\n");
        assert_eq!(paths(&f, &step(from, take(&f))), ["a.rs"]);
        // Two chats in one folder take turns.
        let held = f.lock(Instant::now() + LONG).unwrap();
        let busy = f.take(Duration::from_millis(30)).unwrap_err();
        assert!(busy.contains("busy"), "{busy}");
        drop(held);
        take(&f);
    }

    #[test]
    fn turns_of_the_weeks_before_go_back_too() {
        let (s, t) = (state("weeks"), repo("snap-weeks"));
        let week = |n: &str| Folder::open_in(&s.0, &t.0, n).unwrap();
        write(&t, "a.rs", "0\n");
        let nothing = Snap::default();
        assert!(week("9").changes(&step(nothing.clone(), nothing)).is_err());
        let mut snaps = vec![take(&week("9"))];
        for n in ["9", "10", "11"] {
            write(&t, "a.rs", &format!("{n}\n"));
            write(&t, &format!("{n}.rs"), "x\n");
            snaps.push(take(&week(n)));
            week(n).note(n).unwrap();
        }
        assert_eq!(week("11").notes(), ["9", "10", "11"]);
        // Each of them from one week to the next.
        let pairs = snaps.windows(2).rev();
        let turns: Vec<Step> = pairs.map(|w| step(w[0].clone(), w[1].clone())).collect();
        let f = week("12");
        assert_eq!(paths(&f, &turns[0]), ["11.rs", "a.rs"]);
        let back = f.take_back(&turns, LONG).unwrap();
        assert!(back.left.is_empty(), "{:?}", back.left);
        assert_eq!(read(&t, "a.rs"), "0\n");
        assert!(!t.0.join("9.rs").exists());
        f.take_back(&[back.step], LONG).unwrap();
        assert_eq!(read(&t, "a.rs"), "11\n");
    }

    #[test]
    fn a_step_is_shown_and_known_by_its_name() {
        let (s, t) = (state("name"), repo("snap-name"));
        write(&t, "a.rs", &text(9, &[]));
        write(&t, "b \"b\".rs", "b\n");
        write(&t, "logo", "a\0b");
        write(&t, "gone", "x\n");
        commit(&t);
        std::os::unix::fs::symlink("a.rs", t.0.join("link")).unwrap();
        let f = open(&s, &t);
        let from = take(&f);
        write(&t, "a.rs", &text(9, &[(5, "five")]));
        write(&t, "b \"b\".rs", "b2\n");
        write(&t, "logo", "a\0c");
        write(&t, "new", "n\n");
        fs::remove_file(t.0.join("gone")).unwrap();
        fs::remove_file(t.0.join("link")).unwrap();
        std::os::unix::fs::symlink("new", t.0.join("link")).unwrap();
        let turn = step(from, take(&f));
        assert_eq!(Step::named(&turn.name()).unwrap().name(), turn.name());
        for no in ["", "a..b", "HEAD..HEAD", &turn.name()[1..]] {
            assert!(Step::named(no).is_none(), "{no}");
        }
        assert!(f.keeps(&turn));
        let gone = format!("{0}..{0}", "1".repeat(40));
        assert!(!f.keeps(&Step::named(&gone).unwrap()));

        let shown = |s: &Step, context| {
            let d = diff::Diff::parse(f.patch(s, context).unwrap(), &[]);
            let of = |f: &diff::File| (f.path.clone(), f.hunks.first().map(|h| h.lines.len()));
            d.files.iter().map(of).collect::<Vec<_>>()
        };
        let all = shown(&turn, 3);
        assert_eq!(all.len(), 6);
        assert_eq!(all[0], ("a.rs".into(), Some(8)));
        assert_eq!(shown(&turn, 0)[0], ("a.rs".into(), Some(2)));
        let mut part = turn.clone();
        part.only = Some(vec!["b \"b\".rs".into(), "a.rs".into()]);
        assert_eq!(shown(&part, 3).len(), 2);

        let how = |t: &Step| {
            let now = f.now(t).unwrap();
            ["a.rs", "b \"b\".rs", "logo", "new", "gone", "link"].map(|p| now[p])
        };
        assert_eq!(how(&turn), [Now::Done; 6]);
        // Half of it by hand.
        write(&t, "a.rs", &text(9, &[(5, "5"), (9, "nine")]));
        write(&t, "b \"b\".rs", "b\n");
        write(&t, "logo", "a\0b");
        fs::remove_file(t.0.join("new")).unwrap();
        write(&t, "gone", "y\n");
        fs::remove_file(t.0.join("link")).unwrap();
        std::os::unix::fs::symlink("a.rs", t.0.join("link")).unwrap();
        use Now::{Changed, Undone};
        assert_eq!(
            how(&turn),
            [Changed, Undone, Undone, Undone, Changed, Undone]
        );
        f.take_back(std::slice::from_ref(&turn), LONG).unwrap();
        assert_eq!(how(&turn)[4], Changed);
    }

    #[test]
    fn a_part_of_a_turn_is_taken_out_byte_for_byte() {
        let (s, t) = (state("part"), repo("snap-part"));
        write(&t, ".gitattributes", "* text=auto eol=lf\n");
        let crlf = |s: String| s.replace('\n', "\r\n");
        write(&t, "a.txt", &crlf(text(20, &[])));
        commit(&t);
        let f = open(&s, &t);
        let from = take(&f);
        write(&t, "a.txt", &crlf(text(20, &[(3, "three"), (17, "x")])));
        let turn = step(from, take(&f));
        let d = diff::Diff::parse(f.patch(&turn, 3).unwrap(), &[]);
        assert_eq!(d.files[0].hunks.len(), 2);
        let first = d.patch(0, 0, None, true).unwrap();
        f.apply(&first, true).unwrap();
        assert_eq!(read(&t, "a.txt"), crlf(text(20, &[(17, "x")])));
        assert!(f.apply(&first, true).is_err(), "it isn't there any more");
        f.apply(&first, false).unwrap();
        assert_eq!(
            read(&t, "a.txt"),
            crlf(text(20, &[(3, "three"), (17, "x")]))
        );
    }

    #[test]
    fn stores_nobody_uses_go() {
        let (s, t) = (state("sweep"), repo("snap-sweep"));
        write(&t, "a.rs", "a\n");
        let old = Folder::open_in(&s.0, &t.0, "1").unwrap();
        take(&old);
        let used = Folder::open_in(&s.0, &t.0, "2").unwrap();
        take(&used);
        let now = SystemTime::now();
        let head = File::open(old.store.join("HEAD")).unwrap();
        head.set_modified(now - KEPT - Duration::from_secs(60))
            .unwrap();
        sweep(&s.0, now);
        assert!(!old.store.exists());
        assert!(used.store.exists());
        sweep(&s.0, now + KEPT + Duration::from_secs(60));
        assert_eq!(fs::read_dir(s.0.join("snapshots")).unwrap().count(), 0);
        assert_eq!(read(&t, "a.rs"), "a\n");
    }
}
