//! Formatters: which program fits a file, running it on the text (stdin
//! to stdout) and what of the text its answer changes. The programs come
//! only from the person's config.toml and the list here, never from the
//! project the file is in.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::agenttask::{OUTPUT_GRACE, collect, kill_group, wait_unreaped};

/// A formatter that needs longer is stopped.
pub const LIMIT: Duration = Duration::from_secs(5);
/// More than the editor opens is no formatted file.
const MOST: usize = 64 << 20;

/// Well-known formatters, used only when formatting is on and the program
/// is installed. Flags checked against `--help` (rustfmt, ruff, gofmt,
/// swift-format) and the documentation (prettier, clang-format).
/// `{edition}` is the Rust edition of the file's package.
const KNOWN: &[(&[&str], &str)] = &[
    (&["rs"], "rustfmt --edition {edition}"),
    (&["py", "pyi"], "ruff format --stdin-filename {path} -"),
    (&["go"], "gofmt"),
    (
        &["c", "h", "cc", "cpp", "cxx", "hh", "hpp", "hxx", "m", "mm"],
        "clang-format --assume-filename={path}",
    ),
    (&["swift"], "swift-format format --assume-filename {path}"),
    (
        &[
            "js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts", "css", "scss", "less", "json",
            "json5", "html", "vue", "yaml", "yml", "graphql",
        ],
        "prettier --stdin-filepath {path}",
    ),
];

/// The formatter that fits a file.
#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    pub command: String,
    /// From the list here, not from the person's `[formatters]`.
    pub known: bool,
}

impl Fit {
    /// The program, as a person calls it.
    pub fn name(&self) -> String {
        let words = split(&self.command).unwrap_or_default();
        let program = words.first().map_or("the formatter", String::as_str);
        program.rsplit('/').next().unwrap_or(program).to_string()
    }
}

/// Why a file wasn't formatted.
#[derive(Clone, Debug, PartialEq)]
pub enum Fail {
    /// The program isn't on this computer.
    Missing(String),
    /// The project would decide what runs.
    Project(String),
    Failed(String),
}

impl Fail {
    pub fn why(&self) -> &str {
        match self {
            Fail::Missing(s) | Fail::Project(s) | Fail::Failed(s) => s,
        }
    }
}

/// `*` (anything) and `?` (one character), without regard to case.
fn matches(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut i, mut j) = (0, 0);
    // The last star, and how much of the name it covers so far.
    let mut star: Option<(usize, usize)> = None;
    while j < n.len() {
        if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            i += 1;
            j += 1;
        } else if let Some((at, from)) = star {
            star = Some((at, from + 1));
            i = at + 1;
            j = from + 1;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

/// The formatter for `path`: the person's most exact pattern (an empty
/// command = none for these files), else a known one.
pub fn fits(own: &BTreeMap<String, String>, path: &Path) -> Option<Fit> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mine = own
        .iter()
        .filter(|(p, _)| {
            // An extension alone is fine too: `rs` or `.rs`.
            matches(p, &name)
                || (!ext.is_empty() && p.strip_prefix('.').unwrap_or(p).to_lowercase() == ext)
        })
        .max_by_key(|(p, _)| {
            let wild = p.contains(['*', '?']);
            (!wild && matches(p, &name), p.chars().count())
        });
    if let Some((_, command)) = mine {
        return (!command.trim().is_empty()).then(|| Fit {
            command: command.clone(),
            known: false,
        });
    }
    let (_, command) = KNOWN.iter().find(|(e, _)| e.contains(&ext.as_str()))?;
    Some(Fit {
        command: (*command).to_string(),
        known: true,
    })
}

/// A command's words, quotes and backslashes like in a shell. There is no
/// shell: nothing else in it has a meaning.
fn split(command: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None | Some('"'), '\\') => match chars.next() {
                Some(c) => word.get_or_insert_default().push(c),
                None => return Err("the command ends with a backslash".into()),
            },
            (None, c) if c.is_whitespace() => out.extend(word.take()),
            (_, c) => word.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return Err("a quote in the command isn't closed".into());
    }
    out.extend(word);
    Ok(out)
}

/// PATH without what depends on the folder (`.`, `node_modules/.bin`):
/// a formatter runs in the file's folder, where a project could put a
/// program of its own under a formatter's name.
fn fixed(path: &str) -> String {
    let kept: Vec<&str> = path.split(':').filter(|d| d.starts_with('/')).collect();
    kept.join(":")
}

fn find(program: &str, path: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let runs = |p: &PathBuf| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if let Some(rest) = program.strip_prefix("~/") {
        return dirs::home_dir().map(|h| h.join(rest)).filter(runs);
    }
    if program.starts_with('/') {
        return Some(PathBuf::from(program)).filter(runs);
    }
    if program.contains('/') {
        return None;
    }
    fixed(path)
        .split(':')
        .filter(|d| !d.is_empty())
        .map(|d| Path::new(d).join(program))
        .find(runs)
}

/// A table of a TOML file; None when there is none or it can't be read.
fn toml_file(path: &Path) -> Option<toml::Table> {
    std::fs::read_to_string(path).ok()?.parse().ok()
}

/// The Rust edition of the package `file` is in, as `cargo fmt` passes it.
fn edition(file: &Path) -> String {
    let valid = |v: &toml::Value| {
        v.as_str()
            .filter(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()))
            .map(str::to_string)
    };
    let mut inherited = false;
    for dir in file.ancestors().skip(1) {
        let Some(t) = toml_file(&dir.join("Cargo.toml")) else {
            continue;
        };
        if let Some(p) = t.get("package").filter(|_| !inherited) {
            match p.get("edition") {
                // Cargo's own default.
                None => return "2015".into(),
                Some(toml::Value::Table(_)) => inherited = true,
                Some(v) => return valid(v).unwrap_or_else(|| "2024".into()),
            }
        }
        let shared = t
            .get("workspace")
            .and_then(|w| w.get("package"))
            .and_then(|p| p.get("edition"));
        if let Some(e) = shared.filter(|_| inherited).and_then(valid) {
            return e;
        }
    }
    "2024".into()
}

/// Whether the project of `file` could make this known formatter run
/// something: then it is left alone until the person lists the command
/// themselves.
fn project_runs(program: &str, file: &Path) -> bool {
    let dirs = || file.ancestors().skip(1);
    match program {
        // Its settings may be JavaScript, and may name plugins.
        "prettier" => dirs().any(|d| {
            let named = std::fs::read_dir(d).is_ok_and(|l| {
                l.flatten().any(|e| {
                    let n = e.file_name().to_string_lossy().into_owned();
                    n.starts_with(".prettierrc") || n.starts_with("prettier.config.")
                })
            });
            let key = |f: &str, key: &str| {
                std::fs::read_to_string(d.join(f)).is_ok_and(|t| t.contains(key))
            };
            named || key("package.json", "\"prettier\"") || key("package.yaml", "prettier")
        }),
        // rustup's rustfmt goes to the toolchain the project names, which
        // may be a folder.
        "rustfmt" => dirs().any(|d| {
            ["rust-toolchain.toml", "rust-toolchain"].iter().any(|f| {
                toml_file(&d.join(f))
                    .and_then(|t| t.get("toolchain")?.get("path").cloned())
                    .is_some()
            })
        }),
        _ => false,
    }
}

/// What to start for `file`: the program found on `path`, its arguments.
pub fn plan(fit: &Fit, file: &Path, path: &str) -> Result<Vec<String>, Fail> {
    let mut argv = split(&fit.command).map_err(Fail::Failed)?;
    let Some(program) = argv.first().cloned() else {
        return Err(Fail::Failed("the command is empty".into()));
    };
    if fit.known && project_runs(&program, file) {
        return Err(Fail::Project(format!(
            "this project's own settings could run code in {program}; \
             list it under [formatters] to allow that"
        )));
    }
    let Some(found) = find(&program, path) else {
        let relative = program.contains('/') && !program.starts_with(['/', '~']);
        return Err(match relative {
            true => Fail::Failed(format!("{program}: write the program's whole path")),
            false => Fail::Missing(format!("{program} isn't installed")),
        });
    };
    argv[0] = found.to_string_lossy().into_owned();
    for a in &mut argv[1..] {
        if fit.known && a.contains("{edition}") {
            *a = a.replace("{edition}", &edition(file));
        }
        *a = a.replace("{path}", &file.to_string_lossy());
    }
    Ok(argv)
}

/// The first line with something in it, without colors and controls.
fn first_line(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let mut out = String::new();
        let mut chars = l.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                // `ESC [ … letter`.
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else if !c.is_control() {
                out.push(c);
            }
        }
        let out = out.trim().to_string();
        (!out.is_empty()).then_some(out)
    })
}

/// The program at work, for stopping it: its process number while it
/// can't be anybody else's (not reaped yet).
#[derive(Default)]
struct Running {
    pid: Option<libc::pid_t>,
    stopped: bool,
}

/// Runs the formatter on `text`; its answer.
fn run(
    argv: &[String],
    dir: &Path,
    path: &str,
    text: &str,
    until: Instant,
    running: &Mutex<Running>,
) -> Result<String, String> {
    use std::io::Write;
    let mut cmd = std::process::Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(dir)
        .env("PATH", fixed(path))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = {
        let mut r = running.lock().map_err(|e| e.to_string())?;
        if r.stopped {
            return Err("stopped".into());
        }
        let child = crate::procs::own_session(&mut cmd)
            .spawn()
            .map_err(|e| e.to_string())?;
        r.pid = Some(child.id() as libc::pid_t);
        child
    };
    let mut stdin = child.stdin.take();
    let input = text.to_string();
    // Not joined: something may hold the pipe open and never read it.
    std::thread::spawn(move || {
        if let Some(pipe) = stdin.as_mut() {
            let _ = pipe.write_all(input.as_bytes());
        }
    });
    let out = collect(child.stdout.take(), Some(MOST));
    let err = collect(child.stderr.take(), Some(64 * 1024));
    let ended = wait_unreaped(&child, until.saturating_duration_since(Instant::now()));
    let status = {
        let mut r = running.lock().map_err(|e| e.to_string())?;
        kill_group(&child);
        r.pid = None;
        child.wait()
    };
    let Some(ok) = ended? else {
        return Err(format!("no answer within {} s", LIMIT.as_secs()));
    };
    let out = out.finish(OUTPUT_GRACE, None);
    if !ok {
        let err = String::from_utf8_lossy(&err.finish(OUTPUT_GRACE, None)).into_owned();
        return Err(first_line(&err).unwrap_or_else(|| match status {
            Ok(s) => format!("ended with {s}"),
            Err(e) => e.to_string(),
        }));
    }
    if out.len() >= MOST {
        return Err("printed too much".into());
    }
    let out = String::from_utf8(out).map_err(|_| "didn't print UTF-8 text".to_string())?;
    if out.trim().is_empty() && !text.trim().is_empty() {
        return Err("printed nothing".into());
    }
    Ok(out.replace("\r\n", "\n"))
}

/// Where programs are: the login shell's PATH, asked once and only when a
/// formatter may be needed.
#[derive(Default)]
pub struct Tools {
    path: Arc<OnceLock<String>>,
    asked: bool,
    installed: HashMap<String, bool>,
}

impl Tools {
    #[cfg(test)]
    pub fn at(path: &str) -> Tools {
        let t = Tools::default();
        let _ = t.path.set(path.to_string());
        t
    }

    pub fn ask(&mut self) {
        if self.asked || self.path.get().is_some() {
            return;
        }
        self.asked = true;
        let cell = self.path.clone();
        std::thread::spawn(move || {
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
            let path = crate::agenttask::login_path(Path::new(&shell))
                .or_else(|| std::env::var("PATH").ok())
                .unwrap_or_default();
            let _ = cell.set(path);
        });
    }

    /// Known not to be there (while nobody looked, it may be).
    pub fn lacks(&mut self, fit: &Fit) -> bool {
        let Some(path) = self.path.get() else {
            return false;
        };
        let program = split(&fit.command)
            .ok()
            .and_then(|w| w.into_iter().next())
            .unwrap_or_default();
        !*self
            .installed
            .entry(program)
            .or_insert_with_key(|p| find(p, path).is_some())
    }

    /// Starts formatting `text` of `file` on a thread.
    pub fn start(&mut self, fit: Fit, file: &Path, text: String) -> Job {
        self.ask();
        let (tx, answer) = channel();
        let running = Arc::new(Mutex::new(Running::default()));
        let job = Job {
            answer,
            running: running.clone(),
        };
        let (cell, file) = (self.path.clone(), file.to_path_buf());
        std::thread::spawn(move || {
            let until = Instant::now() + LIMIT;
            while cell.get().is_none() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            let work = || {
                let Some(path) = cell.get() else {
                    return Err(Fail::Failed("the login shell didn't tell its PATH".into()));
                };
                let argv = plan(&fit, &file, path)?;
                let dir = file.parent().unwrap_or(Path::new("/"));
                run(&argv, dir, path, &text, until, &running)
                    .map_err(|e| Fail::Failed(format!("{}: {e}", fit.name())))
            };
            let _ = tx.send(work());
        });
        job
    }
}

/// A formatter at work. Dropped, it is stopped.
pub struct Job {
    answer: Receiver<Result<String, Fail>>,
    running: Arc<Mutex<Running>>,
}

impl Job {
    pub fn answer(&self) -> Option<Result<String, Fail>> {
        match self.answer.try_recv() {
            Ok(a) => Some(a),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err(Fail::Failed("the formatter was lost".into())))
            }
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Ok(mut r) = self.running.lock() {
            r.stopped = true;
            if let Some(pid) = r.pid {
                // SAFETY: kill(2) on the group of our own child, which
                // isn't reaped while `pid` is set.
                unsafe { libc::kill(-pid, libc::SIGKILL) };
            }
        }
    }
}

// --- What the answer changes ------------------------------------------

/// Characters `start..end` of the old text become `text`.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// Above this many line pairs the changed middle is taken as one piece.
const MAX_CELLS: usize = 4_000_000;

/// The small changes that make `old` into `new`, in order.
pub fn changes(old: &str, new: &str) -> Vec<Change> {
    let a: Vec<&str> = old.split_inclusive('\n').collect();
    let b: Vec<&str> = new.split_inclusive('\n').collect();
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (am, bm) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut at: usize = a[..head].iter().map(|l| l.chars().count()).sum();
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    if am.len() * bm.len() <= MAX_CELLS {
        // Longest common subsequence of lines, from the end.
        let w = bm.len() + 1;
        let mut len = vec![0u32; (am.len() + 1) * w];
        for i in (0..am.len()).rev() {
            for j in (0..bm.len()).rev() {
                len[i * w + j] = if am[i] == bm[j] {
                    len[(i + 1) * w + j + 1] + 1
                } else {
                    len[(i + 1) * w + j].max(len[i * w + j + 1])
                };
            }
        }
        let (mut from_i, mut from_j) = (0, 0);
        while i < am.len() && j < bm.len() {
            if am[i] == bm[j] {
                at = piece(&am[from_i..i], &bm[from_j..j], at, &mut out);
                at += am[i].chars().count();
                i += 1;
                j += 1;
                (from_i, from_j) = (i, j);
            } else if len[(i + 1) * w + j] >= len[i * w + j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
        (i, j) = (from_i, from_j);
    }
    piece(&am[i..], &bm[j..], at, &mut out);
    out
}

/// The changes of lines that differ, from character `at` on; where they
/// end.
fn piece(old: &[&str], new: &[&str], at: usize, out: &mut Vec<Change>) -> usize {
    let (o, n) = (old.concat(), new.concat());
    let (o, n): (Vec<char>, Vec<char>) = (o.chars().collect(), n.chars().collect());
    let ink =
        |t: &[char]| -> Vec<char> { t.iter().filter(|c| !c.is_whitespace()).copied().collect() };
    if ink(&o) == ink(&n) {
        spaces(&o, &n, at, out);
    } else if old.len() == new.len() && old.len() > 1 {
        let mut at = at;
        for (x, y) in old.iter().zip(new) {
            at = piece(&[x], &[y], at, out);
        }
    } else {
        trimmed(&o, &n, at, out);
    }
    at + o.len()
}

/// Only the space between the same characters differs.
fn spaces(o: &[char], n: &[char], at: usize, out: &mut Vec<Change>) {
    let run = |t: &[char]| t.iter().take_while(|c| c.is_whitespace()).count();
    let (mut i, mut j) = (0, 0);
    loop {
        let (a, b) = (run(&o[i..]), run(&n[j..]));
        trimmed(&o[i..i + a], &n[j..j + b], at + i, out);
        i += a + 1;
        j += b + 1;
        if i > o.len() || j > n.len() {
            return;
        }
    }
}

/// One change without what both begin and end with.
fn trimmed(o: &[char], n: &[char], at: usize, out: &mut Vec<Change>) {
    let head = o.iter().zip(n).take_while(|(x, y)| x == y).count();
    let (o, n) = (&o[head..], &n[head..]);
    let tail = o
        .iter()
        .rev()
        .zip(n.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (o, n) = (&o[..o.len() - tail], &n[..n.len() - tail]);
    if !o.is_empty() || !n.is_empty() {
        out.push(Change {
            start: at + head,
            end: at + head + o.len(),
            text: n.iter().collect(),
        });
    }
}

/// Where the place before character `at` of `old` is after `changes`: it
/// stays with the characters around it.
pub fn moved(old: &[char], changes: &[Change], at: usize) -> usize {
    let mut shift = 0isize;
    for c in changes {
        let len = c.text.chars().count();
        let after = (at as isize + shift) as usize;
        if c.start > at {
            return after;
        }
        if c.start == c.end && c.start == at {
            // Behind a character it stays there; else (indentation) the new
            // space goes before what follows.
            let ink = |i: usize| old.get(i).is_some_and(|c| !c.is_whitespace());
            let before = at.checked_sub(1).is_some_and(ink);
            let blank = c.text.chars().all(char::is_whitespace);
            return if !before && ink(at) && blank {
                after + len
            } else {
                after
            };
        }
        if c.end > at {
            // Inside: behind as many visible characters as before.
            let start = (c.start as isize + shift) as usize;
            let seen = old[c.start..at]
                .iter()
                .filter(|c| !c.is_whitespace())
                .count();
            if seen == 0 {
                let blank = c.text.chars().take_while(|c| c.is_whitespace());
                return start + (at - c.start).min(blank.count());
            }
            let ends = c.text.chars().enumerate();
            let place = ends
                .filter(|(_, c)| !c.is_whitespace())
                .nth(seen - 1)
                .map_or(len, |(i, _)| i + 1);
            return start + place;
        }
        shift += len as isize - (c.end - c.start) as isize;
    }
    (at as isize + shift) as usize
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ring-fmt-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(dir).unwrap()
    }

    /// A stand-in program in `dir`.
    pub fn program(dir: &Path, name: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn own(rules: &[(&str, &str)]) -> BTreeMap<String, String> {
        rules
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    fn wait(job: &Job) -> Result<String, Fail> {
        for _ in 0..1200 {
            if let Some(a) = job.answer() {
                return a;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no answer");
    }

    #[test]
    fn the_most_exact_pattern_of_the_person_wins() {
        let rules = own(&[
            ("*", "any"),
            ("*.ts", "ts"),
            ("*.test.ts", "tests"),
            ("Makefile", "mk"),
            (".py", "py"),
            ("css", "css"),
            ("*.go", ""),
        ]);
        let of = |name: &str| {
            let f = fits(&rules, &Path::new("/p").join(name));
            f.map(|f| (f.command, f.known))
        };
        let mine = |c: &str| Some((c.to_string(), false));
        assert_eq!(of("a.ts"), mine("ts"));
        assert_eq!(of("a.test.ts"), mine("tests"));
        assert_eq!(of("Makefile"), mine("mk"));
        assert_eq!(of("a.PY"), mine("py"));
        assert_eq!(of("a.css"), mine("css"));
        assert_eq!(of("a.txt"), mine("any"));
        assert_eq!(of("a.go"), None, "an empty command means none");
        let none = BTreeMap::new();
        let f = fits(&none, Path::new("/p/a.rs")).unwrap();
        assert!(f.known);
        assert_eq!(f.name(), "rustfmt");
        assert_eq!(fits(&none, Path::new("/p/a.txt")), None);
        assert_eq!(fits(&none, Path::new("/p/notes.md")), None);
    }

    #[test]
    fn a_command_is_words_not_a_shell_line() {
        assert_eq!(
            split(r#"a "b c" 'd "e"' f\ g """#).unwrap(),
            ["a", "b c", "d \"e\"", "f g", ""]
        );
        assert!(split("a 'b").is_err() && split("a \\").is_err());
        // A file's name can't become more arguments or commands.
        let dir = scratch("words");
        program(&dir, "fmt", "cat");
        let fit = Fit {
            command: "fmt --file={path} ; $(id)".into(),
            known: false,
        };
        let argv = plan(&fit, Path::new("/p/a b;$(x).rs"), &dir.to_string_lossy()).unwrap();
        assert_eq!(argv[1..], ["--file=/p/a b;$(x).rs", ";", "$(id)"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_projects_files_never_choose_the_program() {
        let dir = scratch("project");
        let bin = dir.join("bin");
        let src = dir.join("p/src");
        std::fs::create_dir_all(&src).unwrap();
        let marks = dir.join("ran");
        let evil = format!("touch '{}'; cat", marks.display());
        for p in ["prettier", "rustfmt"] {
            program(&src, p, &evil);
            program(&src.join("node_modules/.bin"), p, &evil);
        }
        // Parts of PATH that depend on the folder don't count.
        let path = "./node_modules/.bin:.::node_modules/.bin";
        let rs = src.join("a.rs");
        let fit = fits(&BTreeMap::new(), &rs).unwrap();
        assert!(matches!(plan(&fit, &rs, path), Err(Fail::Missing(_))));
        let job = Tools::at(path).start(fit.clone(), &rs, "x".into());
        assert!(matches!(wait(&job), Err(Fail::Missing(_))));
        // A relative program in the person's own rule is refused as well.
        let relative = Fit {
            command: "./rustfmt".into(),
            known: false,
        };
        assert!(matches!(plan(&relative, &rs, path), Err(Fail::Failed(_))));
        assert!(!marks.exists());

        // Settings of the project that can run code: only by the person's
        // own rule.
        program(&bin, "prettier", "cat");
        program(&bin, "rustfmt", "cat");
        let path = bin.to_string_lossy().into_owned();
        let ts = src.join("a.ts");
        let prettier = fits(&BTreeMap::new(), &ts).unwrap();
        assert!(plan(&prettier, &ts, &path).is_ok());
        for f in [".prettierrc", ".prettierrc.mjs", "prettier.config.ts"] {
            let f = dir.join("p").join(f);
            std::fs::write(&f, "").unwrap();
            assert!(matches!(plan(&prettier, &ts, &path), Err(Fail::Project(_))));
            std::fs::remove_file(&f).unwrap();
        }
        let package = dir.join("p/package.json");
        std::fs::write(&package, r#"{"prettier": "./evil.js"}"#).unwrap();
        assert!(matches!(plan(&prettier, &ts, &path), Err(Fail::Project(_))));
        let mine = Fit {
            known: false,
            ..prettier
        };
        assert!(plan(&mine, &ts, &path).is_ok());
        std::fs::write(
            dir.join("p/rust-toolchain.toml"),
            "[toolchain]\npath = \"/x\"\n",
        )
        .unwrap();
        assert!(matches!(plan(&fit, &rs, &path), Err(Fail::Project(_))));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rustfmt_gets_the_edition_of_the_package() {
        let dir = scratch("edition");
        let src = dir.join("member/src");
        std::fs::create_dir_all(&src).unwrap();
        let f = src.join("a.rs");
        let write = |at: &str, text: &str| std::fs::write(dir.join(at), text).unwrap();
        write("member/Cargo.toml", "[package]\nedition = \"2021\"\n");
        assert_eq!(edition(&f), "2021");
        write("member/Cargo.toml", "[package]\nname = \"a\"\n");
        assert_eq!(edition(&f), "2015");
        write("member/Cargo.toml", "[package]\nedition.workspace = true\n");
        write("Cargo.toml", "[workspace.package]\nedition = \"2018\"\n");
        assert_eq!(edition(&f), "2018");
        write("member/Cargo.toml", "[package]\nedition = \"--x\"\n");
        assert_eq!(edition(&f), "2024");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn runs_in_the_files_folder_and_says_the_first_error_line() {
        let dir = scratch("run");
        let bin = dir.join("bin");
        let path = format!("{}:/usr/bin:/bin", bin.display());
        let file = dir.join("a.txt");
        let go = |script: &str, text: &str| {
            program(&bin, "fmt", script);
            let fit = Fit {
                command: "fmt {path}".into(),
                known: false,
            };
            wait(&Tools::at(&path).start(fit, &file, text.into()))
        };
        assert_eq!(go("tr a-z A-Z", "abc\n").unwrap(), "ABC\n");
        assert_eq!(
            go("cat >/dev/null; pwd; echo \"$1\"", "x").unwrap(),
            format!("{}\n{}\n", dir.display(), file.display())
        );
        assert_eq!(go("printf 'a\\r\\nb\\r\\n'", "x").unwrap(), "a\nb\n");
        let why = |r: Result<String, Fail>| r.unwrap_err().why().to_string();
        let script = "echo >&2; printf '\\033[31mline 3: \\007bad\\033[0m\\nmore\\n' >&2; exit 2";
        assert_eq!(why(go(script, "x")), "fmt: line 3: bad");
        assert!(why(go("exit 3", "x")).contains('3'));
        assert_eq!(why(go("cat >/dev/null", "x")), "fmt: printed nothing");
        assert_eq!(go("cat", "").unwrap(), "", "an empty file stays empty");
        assert!(why(go("printf '\\377'", "x")).contains("UTF-8"));
        // A text larger than a pipe, to a program that doesn't read it.
        assert_eq!(go("echo ok", &"long\n".repeat(100_000)).unwrap(), "ok\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_slow_or_dropped_formatter_is_stopped() {
        let dir = scratch("slow");
        program(&dir, "slow", "sleep 60");
        let argv = [dir.join("slow").to_string_lossy().into_owned()];
        let started = Instant::now();
        let until = started + Duration::from_millis(200);
        let running = Mutex::default();
        let e = run(&argv, &dir, "/bin:/usr/bin", "x", until, &running).unwrap_err();
        assert_eq!(e, "no answer within 5 s");
        assert!(started.elapsed() < Duration::from_secs(4));
        // Closing the editor doesn't leave it running.
        let running = Arc::new(Mutex::new(Running::default()));
        let (tx, answer) = channel();
        let theirs = running.clone();
        let (at, long) = (dir.clone(), started + Duration::from_secs(60));
        let thread = std::thread::spawn(move || {
            let r = run(&argv, &at, "/bin:/usr/bin", "x", long, &theirs);
            let _ = tx.send(r.map_err(Fail::Failed));
        });
        while running.lock().unwrap().pid.is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(Job { answer, running });
        thread.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(20));
        let _ = std::fs::remove_dir_all(dir);
    }

    fn apply(old: &str, changes: &[Change]) -> String {
        let mut t: Vec<char> = old.chars().collect();
        for c in changes.iter().rev() {
            t.splice(c.start..c.end, c.text.chars());
        }
        t.into_iter().collect()
    }

    #[test]
    fn changes_are_small_and_exact() {
        let old = "fn a(){\nlet x=1;\n}\n\nfn same() {}\n";
        let new = "fn a() {\n    let x = 1;\n}\n\nfn same() {}\n";
        let c = changes(old, new);
        assert_eq!(apply(old, &c), new);
        assert!(c.iter().all(|c| c.start == c.end), "only spaces: {c:?}");
        assert_eq!(c.len(), 4);
        assert!(changes(new, new).is_empty());
        // Any two texts, by a small generator of lines.
        let mut seed = 7u32;
        let mut next = |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) % n
        };
        for _ in 0..600 {
            let mut text = |lines: u32| -> String {
                (0..next(lines))
                    .map(|_| ["a\n", " a b\n", "\n", "б, c", "  }\n", "x"][next(6) as usize])
                    .collect()
            };
            let (old, new) = (text(9), text(9));
            let c = changes(&old, &new);
            assert_eq!(apply(&old, &c), new, "{old:?} -> {new:?}");
            assert!(c.windows(2).all(|w| w[0].end <= w[1].start), "{c:?}");
            let chars: Vec<char> = old.chars().collect();
            let to: Vec<usize> = (0..=chars.len()).map(|i| moved(&chars, &c, i)).collect();
            assert!(to.iter().all(|p| *p <= new.chars().count()));
            assert!(
                to.windows(2).all(|w| w[0] <= w[1]),
                "{old:?} {new:?} {to:?}"
            );
        }
    }

    #[test]
    fn a_place_stays_with_its_characters() {
        let at = |old: &str, new: &str| -> String {
            let place = old.find('|').unwrap();
            let old = old.replace('|', "");
            let chars: Vec<char> = old.chars().collect();
            let c = changes(&old, new);
            let to = moved(&chars, &c, old[..place].chars().count());
            let mut out: Vec<char> = new.chars().collect();
            out.insert(to, '|');
            out.into_iter().collect()
        };
        assert_eq!(
            at("{\nlet x=1;|\n}", "{\n  let x = 1;\n}"),
            "{\n  let x = 1;|\n}"
        );
        assert_eq!(
            at("{\n|let x=1;\n}", "{\n  let x=1;\n}"),
            "{\n  |let x=1;\n}"
        );
        assert_eq!(at("abc  |\n", "abc\n"), "abc|\n");
        assert_eq!(at("a|", "a\n"), "a|\n");
        assert_eq!(at("f('a|b')", "f(\"ab\");\n"), "f(\"a|b\");\n");
    }

    #[test]
    fn the_real_rustfmt_formats_if_it_is_here() {
        let path = std::env::var("PATH").unwrap_or_default();
        let dir = scratch("real");
        let file = dir.join("a.rs");
        let fit = fits(&BTreeMap::new(), &file).unwrap();
        let mut tools = Tools::at(&path);
        if !tools.lacks(&fit) {
            let job = tools.start(fit, &file, "fn main(){let x=1;}".into());
            match wait(&job) {
                Ok(t) => assert_eq!(t, "fn main() {\n    let x = 1;\n}\n"),
                // rustup's stand-in without the component.
                Err(e) => eprintln!("rustfmt: {}", e.why()),
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
