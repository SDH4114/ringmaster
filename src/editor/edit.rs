//! The editor's state and commands: open files, cursors (several at
//! once), moving, selecting and changing text, find and replace, go to
//! line, the file finder. No terminal here: `screen.rs` draws it and
//! `mod.rs` feeds it keys.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use super::buffer::{Buffer, Edit, Kind, Pos};
use super::keys::{K, Key, MouseKind, m};
use super::syntax::{self, Lang, State};

/// A selection: from `anchor` to `head` (the cursor). Empty = a cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sel {
    pub anchor: Pos,
    pub head: Pos,
    /// The display column up/down moves aim for.
    pub goal: Option<usize>,
}

impl Sel {
    pub fn at(p: Pos) -> Sel {
        Sel {
            anchor: p,
            head: p,
            goal: None,
        }
    }

    pub fn start(&self) -> Pos {
        self.anchor.min(self.head)
    }

    pub fn end(&self) -> Pos {
        self.anchor.max(self.head)
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    fn pair(&self) -> (Pos, Pos) {
        (self.anchor, self.head)
    }

    fn from_pair((anchor, head): (Pos, Pos)) -> Sel {
        Sel {
            anchor,
            head,
            goal: None,
        }
    }
}

/// Where the cursor goes after an edit, relative to its new text.
#[derive(Clone, Copy, Debug)]
enum After {
    /// After the new text.
    End,
    /// This many chars into it.
    At(usize),
    /// The new text selected.
    Select,
}

pub struct Doc {
    /// Which doc it is, while others open and close.
    pub id: u64,
    pub path: Option<PathBuf>,
    pub buf: Buffer,
    pub lang: &'static Lang,
    pub sels: Vec<Sel>,
    pub primary: usize,
    /// First line and first display column shown.
    pub top: usize,
    pub left: usize,
    pub crlf: bool,
    pub tabs: bool,
    pub indent_w: usize,
    /// Syntax state at the start of each line, known up to `states.len()`.
    states: Vec<State>,
    states_version: u64,
    pub mtime: Option<SystemTime>,
    /// The directory entry the doc was read from or last saved to: ⌘S
    /// writes only while the path still names it (or after a warning).
    pub entry: Option<Entry>,
    /// The file behind the entry: another one when that is a link.
    target: Option<Entry>,
    /// What a refused save warned about: ⌘S again while it's still so
    /// writes anyway.
    confirm: Option<(PathBuf, OnDisk)>,
    pub quiet: super::saving::Quiet,
    /// The poll already said the file is gone (a note only, no consent).
    pub gone_noted: bool,
    /// Where jumps (go to line, symbol, bracket, file start/end) left
    /// from, for Ctrl+- (back) and Ctrl+Shift+- (forward).
    back: Vec<Pos>,
    ahead: Vec<Pos>,
}

pub const TAB_W: usize = 4;

/// Why these bytes can't be edited as text, if they can't.
pub fn text_problem(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() > 64 << 20 {
        Some("too big to edit (over 64 MB)")
    } else if bytes.iter().take(8192).any(|b| *b == 0) {
        Some("a binary file")
    } else if std::str::from_utf8(bytes).is_err() {
        Some("not UTF-8 text")
    } else {
        None
    }
}

/// A directory entry as it was seen (lstat: a link is itself, not what
/// it points to).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Entry {
    dev: u64,
    ino: u64,
    mtime: Option<SystemTime>,
    len: u64,
    /// Hard links when opened: with several, a rename can't be told from
    /// another name that was there all along.
    links: u64,
}

/// A path's directory entry and the file it leads to.
type OnDisk = (Option<Entry>, Option<Entry>);

fn on_disk(path: &Path) -> OnDisk {
    let target = std::fs::metadata(path).ok();
    (Entry::at(path), target.as_ref().map(Entry::of))
}

impl Entry {
    fn at(path: &Path) -> Option<Entry> {
        std::fs::symlink_metadata(path).ok().as_ref().map(Entry::of)
    }

    fn of(m: &std::fs::Metadata) -> Entry {
        use std::os::unix::fs::MetadataExt;
        Entry {
            dev: m.dev(),
            ino: m.ino(),
            mtime: m.modified().ok(),
            len: m.len(),
            links: m.nlink(),
        }
    }

    fn inode(&self) -> (u64, u64) {
        (self.dev, self.ino)
    }

    /// The same file, unchanged (a rename keeps all of it; a reused inode or
    /// an edit elsewhere changes the time). Linux counts time in steps of some
    /// milliseconds and gives a freed inode away at once, so the size counts
    /// too.
    fn same(&self, other: &Entry) -> bool {
        self.inode() == other.inode() && self.mtime == other.mtime && self.len == other.len
    }
}

/// Display width of a char at display column `col`.
pub fn char_w(c: char, col: usize, tab: usize) -> usize {
    if c == '\t' {
        tab - col % tab
    } else {
        // Combining marks and joiners take no cell; controls draw as one
        // (a replacement mark).
        unicode_width::UnicodeWidthChar::width(c).unwrap_or(1)
    }
}

/// Display column of char column `col` in `line`.
pub fn display_col(line: &str, col: usize, tab: usize) -> usize {
    let mut x = 0;
    for c in line.chars().take(col) {
        x += char_w(c, x, tab);
    }
    x
}

/// Char column at display column `x` (the char that covers it).
pub fn char_col(line: &str, x: usize, tab: usize) -> usize {
    let mut at = 0;
    for (i, c) in line.chars().enumerate() {
        let w = char_w(c, at, tab);
        if at + w > x {
            // Past the middle of a wide char: after it.
            return if x - at > w / 2 && w > 1 { i + 1 } else { i };
        }
        at += w;
    }
    line.chars().count()
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[derive(PartialEq, Clone, Copy)]
enum Class {
    Space,
    Word,
    Punct,
}

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if is_word(c) {
        Class::Word
    } else {
        Class::Punct
    }
}

impl Doc {
    pub fn new(path: Option<PathBuf>, text: &str) -> Doc {
        let crlf = text.contains("\r\n");
        let text = if crlf {
            text.replace("\r\n", "\n")
        } else {
            text.to_string()
        };
        let lang = path
            .as_ref()
            .map_or(&syntax::PLAIN, |p| syntax::for_path(&p.to_string_lossy()));
        let buf = Buffer::new(&text);
        let (tabs, indent_w) = detect_indent(&buf, lang.tabs);
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Doc {
            id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            path,
            buf,
            lang,
            sels: vec![Sel::at(Pos::default())],
            primary: 0,
            top: 0,
            left: 0,
            crlf,
            tabs,
            indent_w,
            states: Vec::new(),
            states_version: u64::MAX,
            mtime: None,
            entry: None,
            target: None,
            confirm: None,
            quiet: Default::default(),
            gone_noted: false,
            back: Vec::new(),
            ahead: Vec::new(),
        }
    }

    pub fn open(path: &Path) -> Result<Doc, String> {
        // Looked at before reading: a change in between is noticed later.
        let meta = std::fs::metadata(path);
        let (entry, target) = on_disk(path);
        let text = match std::fs::read(path) {
            Ok(bytes) => {
                if let Some(problem) = text_problem(&bytes) {
                    return Err(format!("{}: {problem}", path.display()));
                }
                String::from_utf8(bytes).unwrap_or_default()
            }
            // A new file: empty until saved.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let mut d = Doc::new(Some(path.to_path_buf()), &text);
        d.mtime = meta.ok().and_then(|m| m.modified().ok());
        d.entry = entry;
        d.target = target;
        Ok(d)
    }

    /// The file was renamed in its folder (Files → Rename) while open:
    /// the doc takes the new name. None when the path still names it, or
    /// it isn't found as exactly one other entry of that folder.
    pub fn follow_rename(&mut self) -> Option<PathBuf> {
        let path = self.path.as_ref()?;
        let e = self.entry?;
        if e.links > 1 || Entry::at(path).is_some_and(|c| c.inode() == e.inode()) {
            return None;
        }
        let mut found = std::fs::read_dir(path.parent()?)
            .ok()?
            .flatten()
            .map(|d| d.path())
            .filter(|p| p != path && Entry::at(p).is_some_and(|c| c.same(&e)));
        let new = found.next()?;
        if found.next().is_some() {
            return None;
        }
        self.path = Some(new.clone());
        self.lang = syntax::for_path(&new.to_string_lossy());
        self.states.clear();
        self.gone_noted = false;
        Some(new)
    }

    pub fn name(&self) -> String {
        self.path.as_ref().map_or("untitled".into(), |p| {
            p.file_name()
                .map_or(p.to_string_lossy(), |n| n.to_string_lossy())
                .into_owned()
        })
    }

    /// Why the file on disk isn't the one this doc was read from or saved
    /// to: moved, deleted, replaced or made meanwhile (None: it is). Also
    /// how it is now.
    fn differs(&self, shown: &Path) -> (Option<String>, OnDisk) {
        let now = on_disk(shown);
        let same = |a: Option<Entry>, b: Option<Entry>| match (a, b) {
            (Some(a), Some(b)) => a.same(&b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if same(self.entry, now.0) && same(self.target, now.1) {
            return (None, now);
        }
        let name = self.name();
        let why = match (self.entry, now.0) {
            (_, None) => format!("{name} was moved or deleted"),
            (Some(_), Some(_)) => format!("{name} changed on disk"),
            (None, Some(_)) => format!("{name} now exists on disk"),
        };
        (Some(why), now)
    }

    /// Whether `save` would ask instead of writing.
    pub fn would_ask(&self) -> bool {
        self.path.as_ref().is_some_and(|p| {
            let (why, now) = self.differs(p);
            why.is_some() && self.confirm != Some((p.clone(), now))
        })
    }

    pub fn save(&mut self) -> Result<(), String> {
        self.follow_rename();
        let shown = self.path.clone().ok_or("no file name")?;
        // Write only over the file that was opened (or nothing, for a new
        // one). Anything else is said first; ⌘S again while it's still so
        // writes anyway.
        let (why, now) = self.differs(&shown);
        let seen = Some((shown.clone(), now));
        if let Some(why) = why
            && self.confirm != seen
        {
            self.confirm = seen;
            return Err(match now.0 {
                None => format!("{why}: ⌘S again writes it here"),
                Some(_) => format!("{why}: ⌘S again replaces it"),
            });
        }
        self.write(&shown, now)
    }

    /// Writes the file by itself: only over the one that was opened, or
    /// where a named new one is still missing. It never asks, and a yes
    /// given to ⌘S doesn't count here. `tidy` like ⌘S, but not in lines
    /// with a cursor.
    pub fn autosave(&mut self, tidy: bool) -> Result<(), String> {
        if self.path.is_none() {
            return Err("the file has no name yet (⌘S gives it one)".into());
        }
        self.follow_rename();
        let shown = self.path.clone().ok_or("no file name")?;
        let (why, now) = self.differs(&shown);
        if let Some(why) = why {
            return Err(format!("{why} (⌘S to decide)"));
        }
        if std::fs::metadata(&shown).is_ok_and(|m| m.permissions().readonly()) {
            return Err(format!("{} is read-only", self.name()));
        }
        if tidy {
            let busy = self.sels.iter().flat_map(|s| [s.anchor.line, s.head.line]);
            let busy: Vec<usize> = busy.collect();
            self.tidy_but(&busy, self.lang.name != "Markdown", true);
        }
        self.write(&shown, now)
    }

    /// Writes the text to `shown`, which was `now` when it was looked at.
    fn write(&mut self, shown: &Path, now: OnDisk) -> Result<(), String> {
        // Through a link: write the file it points to, keep the link.
        let path = std::fs::canonicalize(shown).unwrap_or_else(|_| shown.to_path_buf());
        let mut text = self.buf.text();
        if self.crlf {
            text = text.replace('\n', "\r\n");
        }
        // Write beside it, then move over it: never a half-written file.
        let dir = path.parent().unwrap_or(Path::new("."));
        let tmp = dir.join(format!(
            ".{}.ring-save",
            path.file_name()
                .map_or("file".into(), |n| n.to_string_lossy())
        ));
        std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", path.display()))?;
        if let Ok(meta) = std::fs::metadata(&path) {
            let _ = std::fs::set_permissions(&tmp, meta.permissions());
        }
        // Somebody else wrote it in the meantime.
        if on_disk(shown) != now {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("{} changed on disk just now", self.name()));
        }
        std::fs::rename(&tmp, &path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("{}: {e}", path.display())
        })?;
        self.buf.mark_saved();
        // The rename made a new file: remember that one.
        self.mtime = std::fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok());
        (self.entry, self.target) = on_disk(shown);
        self.confirm = None;
        self.gone_noted = false;
        if self.lang.name == "Text" {
            self.lang = syntax::for_path(&shown.to_string_lossy());
            self.states.clear();
        }
        Ok(())
    }

    pub fn head(&self) -> Pos {
        self.sels[self.primary].head
    }

    fn tab(&self) -> usize {
        if self.tabs {
            self.indent_w.max(1)
        } else {
            TAB_W
        }
    }

    pub fn tab_width(&self) -> usize {
        self.tab()
    }

    pub fn indent_unit(&self) -> String {
        if self.tabs {
            "\t".into()
        } else {
            " ".repeat(self.indent_w)
        }
    }

    /// Syntax state at the start of line `l` (lines above are colored on
    /// the way and remembered).
    pub fn state_at(&mut self, l: usize) -> State {
        if self.states_version != self.buf.version {
            let keep = self.buf.dirty_from.min(self.states.len());
            self.states.truncate(keep);
            self.buf.dirty_from = usize::MAX;
            self.states_version = self.buf.version;
        }
        if self.states.is_empty() {
            self.states.push(State::Normal);
        }
        while self.states.len() <= l && self.states.len() <= self.buf.line_count() {
            let i = self.states.len() - 1;
            let (_, next) = syntax::line(self.lang, self.buf.line(i), self.states[i]);
            self.states.push(next);
        }
        self.states.get(l).copied().unwrap_or_default()
    }

    /// Sorts selections and merges ones that overlap or meet.
    pub(super) fn normalize(&mut self) {
        let primary = self.sels[self.primary];
        let buf = &self.buf;
        for s in &mut self.sels {
            s.anchor = buf.clamp(s.anchor);
            s.head = buf.clamp(s.head);
        }
        self.sels.sort_by_key(|s| (s.start(), s.end()));
        let mut out: Vec<Sel> = Vec::with_capacity(self.sels.len());
        for s in self.sels.drain(..) {
            if let Some(last) = out.last_mut()
                && (s.start() < last.end()
                    || s.start() == last.start()
                    || (s.is_empty() && s.start() == last.end()))
            {
                let start = last.start().min(s.start());
                let end = last.end().max(s.end());
                let forward = last.head >= last.anchor;
                *last = if forward {
                    Sel {
                        anchor: start,
                        head: end,
                        goal: last.goal,
                    }
                } else {
                    Sel {
                        anchor: end,
                        head: start,
                        goal: last.goal,
                    }
                };
                continue;
            }
            out.push(s);
        }
        self.sels = out;
        self.primary = self
            .sels
            .iter()
            .position(|s| s.start() <= primary.head && primary.head <= s.end())
            .unwrap_or(self.sels.len() - 1);
    }

    fn pairs(&self) -> Vec<(Pos, Pos)> {
        self.sels.iter().map(Sel::pair).collect()
    }

    /// One edit per selection (from `f`), applied together as one undo
    /// step; cursors land where `After` says.
    fn change(&mut self, kind: Kind, f: impl Fn(&Doc, &Sel) -> Option<(Edit, After)>) {
        self.normalize();
        let mut planned: Vec<(usize, Edit, After)> = Vec::new();
        for (i, s) in self.sels.iter().enumerate() {
            if let Some((e, a)) = f(self, s) {
                planned.push((i, e, a));
            }
        }
        if planned.is_empty() {
            return;
        }
        planned.sort_by_key(|p| (p.1.start, p.1.end));
        // Edits that would overlap (two cursors deleting the same char)
        // are dropped after the first.
        let mut kept: Vec<(usize, Edit, After)> = Vec::new();
        for p in planned {
            if kept.last().is_some_and(|k| p.1.start < k.1.end) {
                continue;
            }
            kept.push(p);
        }
        let before = self.pairs();
        let edits: Vec<Edit> = kept.iter().map(|k| k.1.clone()).collect();
        // Cursors without an edit move with the text around them: by
        // offsets, through the length change of every edit before them.
        let moved: Vec<usize> = kept.iter().map(|k| k.0).collect();
        let spans: Vec<(usize, usize, usize)> = kept
            .iter()
            .map(|k| {
                (
                    self.buf.offset(k.1.start),
                    self.buf.offset(k.1.end),
                    k.1.text.chars().count(),
                )
            })
            .collect();
        let others: Vec<(usize, usize, usize)> = self
            .sels
            .iter()
            .enumerate()
            .filter(|(i, _)| !moved.contains(i))
            .map(|(i, s)| (i, self.buf.offset(s.anchor), self.buf.offset(s.head)))
            .collect();
        let ranges = self.buf.edit(&edits, before, kind);
        let shift = |at: usize| -> usize {
            let mut out = at as isize;
            for (a, b, n) in &spans {
                if *b <= at {
                    out += *n as isize - (*b - *a) as isize;
                }
            }
            out.max(0) as usize
        };
        let mut sels = self.sels.clone();
        for (k, r) in kept.iter().zip(&ranges) {
            let (start, end) = *r;
            sels[k.0] = match k.2 {
                After::End => Sel::at(end),
                After::At(n) => Sel::at(self.buf.pos(self.buf.offset(start) + n)),
                After::Select => Sel {
                    anchor: start,
                    head: end,
                    goal: None,
                },
            };
        }
        for (i, a, h) in others {
            sels[i] = Sel {
                anchor: self.buf.pos(shift(a)),
                head: self.buf.pos(shift(h)),
                goal: None,
            };
        }
        self.sels = sels;
        self.normalize();
        self.buf.seal(self.pairs());
    }

    fn set_sels(&mut self, pairs: Vec<(Pos, Pos)>) {
        if pairs.is_empty() {
            return;
        }
        self.sels = pairs.into_iter().map(Sel::from_pair).collect();
        self.primary = self.sels.len() - 1;
        self.normalize();
    }

    pub fn undo(&mut self) -> bool {
        match self.buf.undo() {
            Some(p) => {
                self.set_sels(p);
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self) -> bool {
        match self.buf.redo() {
            Some(p) => {
                self.set_sels(p);
                true
            }
            None => false,
        }
    }

    // --- Moving -------------------------------------------------------

    fn left(&self, p: Pos) -> Pos {
        if p.col > 0 {
            Pos::new(p.line, p.col - 1)
        } else if p.line > 0 {
            Pos::new(p.line - 1, self.buf.line_len(p.line - 1))
        } else {
            p
        }
    }

    fn right(&self, p: Pos) -> Pos {
        if p.col < self.buf.line_len(p.line) {
            Pos::new(p.line, p.col + 1)
        } else if p.line + 1 < self.buf.line_count() {
            Pos::new(p.line + 1, 0)
        } else {
            p
        }
    }

    /// The start of the word before `p` (macOS ⌥←): skips spaces, then
    /// one run of word chars or of punctuation.
    pub fn word_left(&self, p: Pos) -> Pos {
        if p.col == 0 {
            return self.left(p);
        }
        let chars: Vec<char> = self.buf.line(p.line).chars().collect();
        let mut i = p.col;
        while i > 0 && class(chars[i - 1]) == Class::Space {
            i -= 1;
        }
        if i == 0 {
            return Pos::new(p.line, 0);
        }
        let c = class(chars[i - 1]);
        while i > 0 && class(chars[i - 1]) == c {
            i -= 1;
        }
        Pos::new(p.line, i)
    }

    pub fn word_right(&self, p: Pos) -> Pos {
        let chars: Vec<char> = self.buf.line(p.line).chars().collect();
        if p.col >= chars.len() {
            return self.right(p);
        }
        let mut i = p.col;
        while i < chars.len() && class(chars[i]) == Class::Space {
            i += 1;
        }
        if i == chars.len() {
            return Pos::new(p.line, i);
        }
        let c = class(chars[i]);
        while i < chars.len() && class(chars[i]) == c {
            i += 1;
        }
        Pos::new(p.line, i)
    }

    fn first_non_blank(&self, line: usize) -> usize {
        self.buf
            .line(line)
            .chars()
            .take_while(|c| c.is_whitespace())
            .count()
    }

    /// ⌘← / Home: the first non-blank char, or the line's start when
    /// already there.
    fn smart_home(&self, p: Pos) -> Pos {
        let first = self.first_non_blank(p.line);
        Pos::new(p.line, if p.col == first { 0 } else { first })
    }

    fn vertical(&self, s: &Sel, lines: isize) -> (Pos, usize) {
        let p = s.head;
        let tab = self.tab();
        let goal = s
            .goal
            .unwrap_or_else(|| display_col(self.buf.line(p.line), p.col, tab));
        let target = p.line as isize + lines;
        if target < 0 {
            return (Pos::new(0, 0), goal);
        }
        if target as usize >= self.buf.line_count() {
            return (self.buf.last(), goal);
        }
        let l = target as usize;
        (Pos::new(l, char_col(self.buf.line(l), goal, tab)), goal)
    }

    /// Moves every cursor by `how`; `extend` keeps the anchors.
    fn motion(&mut self, extend: bool, how: impl Fn(&Doc, &Sel) -> (Pos, Option<usize>)) {
        self.buf.break_merge();
        let new: Vec<Sel> = self
            .sels
            .iter()
            .map(|s| {
                let (head, goal) = how(self, s);
                Sel {
                    anchor: if extend { s.anchor } else { head },
                    head,
                    goal,
                }
            })
            .collect();
        self.sels = new;
        self.normalize();
    }

    pub fn select_all(&mut self) {
        self.sels = vec![Sel {
            anchor: Pos::default(),
            head: self.buf.last(),
            goal: None,
        }];
        self.primary = 0;
    }

    /// One cursor (the main one), its selection kept; a second Esc
    /// drops the selection.
    pub fn collapse(&mut self) {
        if self.sels.len() > 1 {
            self.sels = vec![self.sels[self.primary]];
            self.primary = 0;
        } else {
            let h = self.sels[0].head;
            self.sels[0] = Sel::at(h);
        }
    }

    pub fn add_cursor_vertical(&mut self, lines: isize) {
        let s = if lines < 0 {
            *self
                .sels
                .iter()
                .min_by_key(|s| s.head)
                .unwrap_or(&self.sels[0])
        } else {
            *self
                .sels
                .iter()
                .max_by_key(|s| s.head)
                .unwrap_or(&self.sels[0])
        };
        let (p, goal) = self.vertical(&s, lines);
        if p.line == s.head.line {
            return;
        }
        self.sels.push(Sel {
            anchor: p,
            head: p,
            goal: Some(goal),
        });
        self.primary = self.sels.len() - 1;
        self.normalize();
    }

    // --- Words and occurrences ---------------------------------------

    /// ⌘D: selects the word at each cursor, or adds the next occurrence
    /// of the main selection.
    pub fn select_next(&mut self) -> bool {
        if self.sels.iter().all(Sel::is_empty) {
            for s in &mut self.sels {
                let (a, b) = Doc::word_at_static(&self.buf, s.head);
                *s = Sel {
                    anchor: a,
                    head: b,
                    goal: None,
                };
            }
            self.normalize();
            return true;
        }
        let s = self.sels[self.primary];
        let needle = self.buf.slice(s.start(), s.end());
        if needle.is_empty() {
            return false;
        }
        let last_end = self.sels.iter().map(Sel::end).max().unwrap_or(s.end());
        let found = self
            .find(&needle, last_end, true, true)
            .filter(|(a, _)| !self.sels.iter().any(|s| s.start() == *a));
        match found {
            Some((a, b)) => {
                self.sels.push(Sel {
                    anchor: a,
                    head: b,
                    goal: None,
                });
                self.primary = self.sels.len() - 1;
                self.normalize();
                true
            }
            None => false,
        }
    }

    fn word_at_static(buf: &Buffer, p: Pos) -> (Pos, Pos) {
        let chars: Vec<char> = buf.line(p.line).chars().collect();
        let is = |i: usize| chars.get(i).is_some_and(|c| is_word(*c));
        let mut a = p.col.min(chars.len());
        if !is(a) && a > 0 && is(a - 1) {
            a -= 1;
        }
        if !is(a) {
            return (p, p);
        }
        let mut b = a;
        while a > 0 && is(a - 1) {
            a -= 1;
        }
        while is(b) {
            b += 1;
        }
        (Pos::new(p.line, a), Pos::new(p.line, b))
    }

    /// ⌘⇧L: every occurrence of the main selection (or word) selected.
    pub fn select_all_occurrences(&mut self) {
        let s = self.sels[self.primary];
        let (a, b) = if s.is_empty() {
            Doc::word_at_static(&self.buf, s.head)
        } else {
            (s.start(), s.end())
        };
        let needle = self.buf.slice(a, b);
        if needle.is_empty() {
            return;
        }
        let all = self.find_all(&needle, true);
        if all.is_empty() {
            return;
        }
        self.sels = all
            .into_iter()
            .map(|(a, b)| Sel {
                anchor: a,
                head: b,
                goal: None,
            })
            .collect();
        self.primary = self.sels.iter().position(|x| x.start() == a).unwrap_or(0);
        self.normalize();
    }

    /// Smart case: a query with capitals matches case; else it doesn't.
    fn matcher(query: &str, exact: bool) -> (Vec<char>, bool) {
        let case = exact || query.chars().any(char::is_uppercase);
        let q: Vec<char> = if case {
            query.chars().collect()
        } else {
            query.to_lowercase().chars().collect()
        };
        (q, case)
    }

    fn line_hits(line: &str, q: &[char], case: bool) -> Vec<usize> {
        let chars: Vec<char> = if case {
            line.chars().collect()
        } else {
            line.chars().flat_map(char::to_lowercase).collect()
        };
        // Lowercasing can change length (rare); fall back to exact.
        let chars = if chars.len() == line.chars().count() {
            chars
        } else {
            line.chars().collect()
        };
        let mut out = Vec::new();
        if q.is_empty() || q.len() > chars.len() {
            return out;
        }
        let mut i = 0;
        while i + q.len() <= chars.len() {
            if chars[i..i + q.len()] == *q {
                out.push(i);
                i += q.len();
            } else {
                i += 1;
            }
        }
        out
    }

    /// Every match of a one-line `query`.
    pub fn find_all(&self, query: &str, exact: bool) -> Vec<(Pos, Pos)> {
        if query.is_empty() {
            return Vec::new();
        }
        if query.contains('\n') {
            return self.find_all_multiline(query);
        }
        let (q, case) = Self::matcher(query, exact);
        let mut out = Vec::new();
        for (l, line) in self.buf.lines.iter().enumerate() {
            for c in Self::line_hits(line, &q, case) {
                out.push((Pos::new(l, c), Pos::new(l, c + q.len())));
            }
        }
        out
    }

    fn find_all_multiline(&self, query: &str) -> Vec<(Pos, Pos)> {
        let text = self.buf.text();
        let n = query.chars().count();
        let mut out = Vec::new();
        let mut from = 0;
        while let Some(i) = text[from..].find(query) {
            let at = text[..from + i].chars().count();
            out.push((self.buf.pos(at), self.buf.pos(at + n)));
            from += i + query.len().max(1);
        }
        out
    }

    /// The next (or previous) match from `from`, wrapping around.
    pub fn find(&self, query: &str, from: Pos, forward: bool, exact: bool) -> Option<(Pos, Pos)> {
        let all = self.find_all(query, exact);
        if forward {
            all.iter()
                .find(|(a, _)| *a >= from)
                .or(all.first())
                .copied()
        } else {
            all.iter()
                .rev()
                .find(|(_, b)| *b < from)
                .or(all.last())
                .copied()
        }
    }

    // --- Changing -----------------------------------------------------

    /// Types `text` at every cursor (replacing selections), with bracket
    /// and quote pairs.
    pub fn type_text(&mut self, text: &str) {
        let one: Option<char> = {
            let mut it = text.chars();
            match (it.next(), it.next()) {
                (Some(c), None) => Some(c),
                _ => None,
            }
        };
        if let Some(c) = one {
            // Typing a closing char over the same one just steps over it.
            if matches!(c, ')' | ']' | '}' | '"' | '\'' | '`')
                && self
                    .sels
                    .iter()
                    .all(|s| s.is_empty() && self.buf.char_at(s.head) == Some(c))
                && (matches!(c, ')' | ']' | '}') || self.closer_was_typed(c))
            {
                self.motion(false, |d, s| (d.right(s.head), None));
                return;
            }
            let pair = match c {
                '(' => Some(')'),
                '[' => Some(']'),
                '{' => Some('}'),
                '"' => Some('"'),
                '`' => Some('`'),
                '\'' => Some('\''),
                _ => None,
            };
            if let Some(close) = pair {
                let lang = self.lang.name;
                self.change(Kind::Typing, |d, s| {
                    if !s.is_empty() {
                        // Wrap the selection.
                        let inner = d.buf.slice(s.start(), s.end());
                        return Some((
                            Edit {
                                start: s.start(),
                                end: s.end(),
                                text: format!("{c}{inner}{close}"),
                            },
                            After::Select,
                        ));
                    }
                    let next = d.buf.char_at(s.head);
                    let prev = d.buf.char_before(s.head);
                    let free = next
                        .is_none_or(|n| n.is_whitespace() || n == '\n' || ")]}>,;:".contains(n));
                    let quote = matches!(c, '"' | '\'' | '`');
                    let word_before = prev.is_some_and(is_word);
                    let skip_pair = !free
                        || (quote && word_before)
                        || (c == '\'' && matches!(lang, "Rust" | "Text" | "Markdown"))
                        || (c == '`' && lang == "Text");
                    let text = if skip_pair {
                        c.to_string()
                    } else {
                        format!("{c}{close}")
                    };
                    Some((
                        Edit {
                            start: s.head,
                            end: s.head,
                            text,
                        },
                        After::At(1),
                    ))
                });
                return;
            }
        }
        let text = text.to_string();
        self.change(Kind::Typing, move |_, s| {
            Some((
                Edit {
                    start: s.start(),
                    end: s.end(),
                    text: text.clone(),
                },
                After::End,
            ))
        });
    }

    /// The char after the cursor was put there by a pair (it closes an
    /// opener just before): typing it steps over.
    fn closer_was_typed(&self, c: char) -> bool {
        self.sels.iter().all(|s| {
            let line: Vec<char> = self.buf.line(s.head.line).chars().collect();
            line[..s.head.col].iter().filter(|x| **x == c).count() % 2 == 1
        })
    }

    /// Enter: a new line keeping the indent; one more after an opener,
    /// and the closer on its own line between a pair.
    pub fn newline(&mut self) {
        let unit = self.indent_unit();
        let lang = self.lang.name;
        self.change(Kind::Other, move |d, s| {
            let line = d.buf.line(s.start().line);
            let indent: String = line
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect();
            let before = d.buf.char_before(s.start()).filter(|c| *c != '\n');
            let after = d.buf.char_at(s.end());
            let opens = matches!(before, Some('{' | '[' | '('))
                || (lang == "Python" && before == Some(':'))
                || (lang == "Lua" && line.trim_end().ends_with("then"));
            let between = matches!(
                (before, after),
                (Some('{'), Some('}')) | (Some('['), Some(']')) | (Some('('), Some(')'))
            );
            let text = if between {
                let inner = format!("\n{indent}{unit}");
                return Some((
                    Edit {
                        start: s.start(),
                        end: s.end(),
                        text: format!("{inner}\n{indent}"),
                    },
                    After::At(inner.chars().count()),
                ));
            } else if opens {
                format!("\n{indent}{unit}")
            } else {
                format!("\n{indent}")
            };
            Some((
                Edit {
                    start: s.start(),
                    end: s.end(),
                    text,
                },
                After::End,
            ))
        });
    }

    /// Backspace: the selection, else the char before (both halves of an
    /// empty pair; an indent step in leading spaces).
    pub fn backspace(&mut self) {
        let w = self.indent_w.max(1);
        self.change(Kind::Deleting, move |d, s| {
            if !s.is_empty() {
                return Some((
                    Edit {
                        start: s.start(),
                        end: s.end(),
                        text: String::new(),
                    },
                    After::End,
                ));
            }
            let p = s.head;
            if p == Pos::default() {
                return None;
            }
            let prev = d.buf.char_before(p);
            let next = d.buf.char_at(p);
            let pair = matches!(
                (prev, next),
                (Some('('), Some(')'))
                    | (Some('['), Some(']'))
                    | (Some('{'), Some('}'))
                    | (Some('"'), Some('"'))
                    | (Some('\''), Some('\''))
                    | (Some('`'), Some('`'))
            );
            if pair {
                return Some((
                    Edit {
                        start: d.left(p),
                        end: d.right(p),
                        text: String::new(),
                    },
                    After::End,
                ));
            }
            let line = d.buf.line(p.line);
            let lead = line.chars().take(p.col).all(|c| c == ' ');
            if lead && p.col > 0 && !d.tabs {
                let back = match p.col % w {
                    0 => w,
                    r => r,
                };
                return Some((
                    Edit {
                        start: Pos::new(p.line, p.col - back.min(p.col)),
                        end: p,
                        text: String::new(),
                    },
                    After::End,
                ));
            }
            Some((
                Edit {
                    start: d.left(p),
                    end: p,
                    text: String::new(),
                },
                After::End,
            ))
        });
    }

    /// Deletes from each cursor to where `to` says (or the selection).
    fn delete_to(&mut self, to: impl Fn(&Doc, Pos) -> Pos) {
        self.change(Kind::Deleting, |d, s| {
            let (a, b) = if s.is_empty() {
                let t = to(d, s.head);
                (t.min(s.head), t.max(s.head))
            } else {
                (s.start(), s.end())
            };
            (a != b).then(|| {
                (
                    Edit {
                        start: a,
                        end: b,
                        text: String::new(),
                    },
                    After::End,
                )
            })
        });
    }

    /// Lines the selections cover, merged into blocks (a selection that
    /// ends at a line's start doesn't take that line).
    fn line_blocks(&self) -> Vec<(usize, usize)> {
        let mut blocks: Vec<(usize, usize)> = Vec::new();
        for s in &self.sels {
            let first = s.start().line;
            let mut last = s.end().line;
            if !s.is_empty() && s.end().col == 0 && last > first {
                last -= 1;
            }
            match blocks.last_mut() {
                Some(b) if first <= b.1 + 1 => b.1 = b.1.max(last),
                _ => blocks.push((first, last)),
            }
        }
        blocks
    }

    /// Replaces whole line blocks: `f` gets the block's lines and gives
    /// new lines; cursors move by `shift` lines (keeping columns).
    fn change_lines(
        &mut self,
        f: impl Fn(&Doc, usize, usize) -> Option<(usize, usize, Vec<String>, isize)>,
    ) {
        self.normalize();
        let blocks = self.line_blocks();
        let mut plans = Vec::new();
        for (a, b) in blocks {
            if let Some(p) = f(self, a, b) {
                plans.push(((a, b), p));
            }
        }
        if plans.is_empty() {
            return;
        }
        let before = self.pairs();
        let edits: Vec<Edit> = plans
            .iter()
            .map(|(_, (from, to, lines, _))| Edit {
                start: Pos::new(*from, 0),
                end: Pos::new(*to, self.buf.line_len(*to)),
                text: lines.join("\n"),
            })
            .collect();
        // Line counts after each block change shift the blocks below.
        let mut grow: Vec<(usize, isize, isize, (usize, usize))> = Vec::new();
        for (blk, (from, to, lines, shift)) in &plans {
            let delta = lines.len() as isize - (to - from + 1) as isize;
            grow.push((*from, delta, *shift, *blk));
        }
        self.buf.edit(&edits, before, Kind::Other);
        let move_line = |l: usize| -> isize {
            let mut d = 0;
            for (from, delta, shift, blk) in &grow {
                if l >= blk.0 && l <= blk.1 {
                    d += shift;
                } else if l > *from && l > blk.1 {
                    d += delta;
                }
            }
            d
        };
        // The end of a selection at the start of the line after a block
        // (`line_blocks` leaves that line out) belongs to the block.
        let new_line = |p: Pos, is_end: bool| -> usize {
            let l = if is_end && p.col == 0 && p.line > 0 {
                p.line as isize + move_line(p.line - 1)
            } else {
                p.line as isize + move_line(p.line)
            };
            l.max(0) as usize
        };
        for s in &mut self.sels {
            let empty = s.is_empty();
            let a_end = !empty && s.anchor > s.head;
            let h_end = !empty && s.head > s.anchor;
            s.anchor.line = new_line(s.anchor, a_end);
            s.head.line = new_line(s.head, h_end);
            s.goal = None;
        }
        self.normalize();
        self.buf.seal(self.pairs());
    }

    /// ⌥↑ / ⌥↓: moves the selected lines.
    pub fn move_lines(&mut self, down: bool) {
        let n = self.buf.line_count();
        self.change_lines(|d, a, b| {
            if down {
                if b + 1 >= n {
                    return None;
                }
                let mut lines = vec![d.buf.line(b + 1).to_string()];
                lines.extend((a..=b).map(|l| d.buf.line(l).to_string()));
                Some((a, b + 1, lines, 1))
            } else {
                if a == 0 {
                    return None;
                }
                let mut lines: Vec<String> = (a..=b).map(|l| d.buf.line(l).to_string()).collect();
                lines.push(d.buf.line(a - 1).to_string());
                Some((a - 1, b, lines, -1))
            }
        });
    }

    /// ⇧⌥↓ / ⌘⇧D: copies the selected lines below (or above).
    pub fn duplicate_lines(&mut self, down: bool) {
        self.change_lines(|d, a, b| {
            let block: Vec<String> = (a..=b).map(|l| d.buf.line(l).to_string()).collect();
            let mut lines = block.clone();
            lines.extend(block);
            let n = (b - a + 1) as isize;
            Some((a, b, lines, if down { n } else { 0 }))
        });
    }

    /// ⌘⇧K: deletes the lines the cursors are on.
    pub fn delete_lines(&mut self) {
        self.normalize();
        let blocks = self.line_blocks();
        let n = self.buf.line_count();
        self.change(Kind::Other, |d, s| {
            // Cursors in one block make the same edit; `change` keeps one.
            let (a, b) = *blocks
                .iter()
                .find(|(a, b)| s.start().line >= *a && s.start().line <= *b)?;
            let (start, end) = if b + 1 < n {
                (Pos::new(a, 0), Pos::new(b + 1, 0))
            } else if a > 0 {
                (
                    Pos::new(a - 1, d.buf.line_len(a - 1)),
                    Pos::new(b, d.buf.line_len(b)),
                )
            } else {
                (Pos::new(a, 0), Pos::new(b, d.buf.line_len(b)))
            };
            Some((
                Edit {
                    start,
                    end,
                    text: String::new(),
                },
                After::End,
            ))
        });
        // Cursors on the next line's indent, like Zed.
        let firsts: Vec<usize> = self.sels.iter().map(|s| s.head.line).collect();
        for (s, l) in self.sels.iter_mut().zip(firsts) {
            let col = self
                .buf
                .line(l)
                .chars()
                .take_while(|c| c.is_whitespace())
                .count();
            *s = Sel::at(Pos::new(l, col));
        }
    }

    /// ⌘] / ⌘[ / ⇥ on a multi-line selection: indents or outdents the
    /// selected lines.
    pub fn indent_lines(&mut self, outdent: bool) {
        let unit = self.indent_unit();
        let w = self.indent_w.max(1);
        self.normalize();
        // Lines that change, with their length before (indenting moves no
        // lines, so line numbers stay).
        let blocks = self.line_blocks();
        let before: Vec<(usize, usize)> = blocks
            .iter()
            .flat_map(|&(a, b)| a..=b)
            .map(|l| (l, self.buf.line_len(l)))
            .collect();
        // Cursors as they were: `change_lines` clamps columns to the
        // shorter lines.
        let (sels, primary) = (self.sels.clone(), self.primary);
        self.change_lines(|d, a, b| {
            let lines = (a..=b)
                .map(|l| {
                    let line = d.buf.line(l);
                    if outdent {
                        let strip = if line.starts_with('\t') {
                            1
                        } else {
                            line.chars().take(w).take_while(|c| *c == ' ').count()
                        };
                        line.chars().skip(strip).collect()
                    } else if line.trim().is_empty() {
                        line.to_string()
                    } else {
                        format!("{unit}{line}")
                    }
                })
                .collect();
            Some((a, b, lines, 0))
        });
        // Columns move by what was added to or taken from their line. A
        // selection's start at a line's start stays there (the line stays
        // selected whole); the end of a selection at the start of the
        // line after a block is not in the block.
        self.sels = sels;
        self.primary = primary;
        let buf = &self.buf;
        for s in &mut self.sels {
            let empty = s.is_empty();
            let (start, end) = (s.start(), s.end());
            for p in [&mut s.anchor, &mut s.head] {
                let Some(&(_, old)) = before.iter().find(|(l, _)| *l == p.line) else {
                    continue;
                };
                if !empty && p.col == 0 && (*p == start || *p == end) {
                    continue;
                }
                let delta = buf.line_len(p.line) as isize - old as isize;
                p.col = ((p.col as isize + delta).max(0) as usize).min(buf.line_len(p.line));
            }
        }
        self.normalize();
    }

    /// ⌘/: comments the selected lines out, or back in when all are.
    pub fn toggle_comment(&mut self) {
        let mark = self.lang.line_comment.first().copied().unwrap_or("");
        let block = match self.lang.name {
            "CSS" => Some(("/* ", " */")),
            "HTML" | "Markdown" => Some(("<!-- ", " -->")),
            _ => None,
        };
        if mark.is_empty() && block.is_none() {
            return;
        }
        self.change_lines(|d, a, b| {
            let lines: Vec<&str> = (a..=b).map(|l| d.buf.line(l)).collect();
            if let Some((open, close)) = block {
                // Each line wrapped on its own, after its indent.
                let split = |l: &str| -> (String, String) {
                    let lead = l.chars().take_while(|c| c.is_whitespace()).count();
                    (
                        l.chars().take(lead).collect(),
                        l.chars().skip(lead).collect(),
                    )
                };
                let all = lines
                    .iter()
                    .filter(|l| !l.trim().is_empty())
                    .all(|l| l.trim_start().starts_with(open.trim()));
                let new = lines
                    .iter()
                    .map(|l| {
                        let (indent, body) = split(l);
                        if body.is_empty() {
                            l.to_string()
                        } else if all {
                            let body = body
                                .strip_prefix(open)
                                .or_else(|| body.strip_prefix(open.trim()))
                                .unwrap_or(&body);
                            let body = body
                                .strip_suffix(close)
                                .or_else(|| body.strip_suffix(close.trim()))
                                .unwrap_or(body);
                            format!("{indent}{body}")
                        } else {
                            format!("{indent}{open}{body}{close}")
                        }
                    })
                    .collect();
                return Some((a, b, new, 0));
            }
            let code: Vec<&&str> = lines.iter().filter(|l| !l.trim().is_empty()).collect();
            if code.is_empty() {
                return None;
            }
            let all = code.iter().all(|l| l.trim_start().starts_with(mark));
            let indent = code
                .iter()
                .map(|l| l.chars().take_while(|c| c.is_whitespace()).count())
                .min()
                .unwrap_or(0);
            let new = lines
                .iter()
                .map(|l| {
                    if l.trim().is_empty() {
                        return l.to_string();
                    }
                    if all {
                        let lead = l.chars().take_while(|c| c.is_whitespace()).count();
                        let head: String = l.chars().take(lead).collect();
                        let rest: String = l.chars().skip(lead).collect();
                        let rest = rest.strip_prefix(mark).unwrap_or(&rest);
                        let rest = rest.strip_prefix(' ').unwrap_or(rest);
                        format!("{head}{rest}")
                    } else {
                        let head: String = l.chars().take(indent).collect();
                        let rest: String = l.chars().skip(indent).collect();
                        format!("{head}{mark} {rest}")
                    }
                })
                .collect();
            Some((a, b, new, 0))
        });
    }

    /// ⌘↩ / ⌘⇧↩: a new line below (above) the cursor's, cursor on it.
    pub fn open_line(&mut self, above: bool) {
        self.change(Kind::Other, |d, s| {
            let l = s.head.line;
            let indent: String = d
                .buf
                .line(l)
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect();
            if above {
                let text = format!("{indent}\n");
                Some((
                    Edit {
                        start: Pos::new(l, 0),
                        end: Pos::new(l, 0),
                        text,
                    },
                    After::At(indent.chars().count()),
                ))
            } else {
                let end = Pos::new(l, d.buf.line_len(l));
                Some((
                    Edit {
                        start: end,
                        end,
                        text: format!("\n{indent}"),
                    },
                    After::End,
                ))
            }
        });
    }

    /// ⌘L: the cursor's whole line selected; again: the next one too.
    pub fn select_lines(&mut self) {
        let last = self.buf.line_count() - 1;
        for s in &mut self.sels {
            let first = s.start().line;
            let end = s.end().line + 1;
            let head = if end > last {
                Pos::new(last, self.buf.line_len(last))
            } else {
                Pos::new(end, 0)
            };
            *s = Sel {
                anchor: Pos::new(first, 0),
                head,
                goal: None,
            };
        }
        self.normalize();
    }

    /// Text of the selections, one per line; without a selection, whole
    /// lines (`true`).
    pub fn copy_text(&self) -> (String, bool) {
        if self.sels.iter().all(Sel::is_empty) {
            let mut lines: Vec<usize> = self.sels.iter().map(|s| s.head.line).collect();
            lines.dedup();
            let text: Vec<&str> = lines.iter().map(|l| self.buf.line(*l)).collect();
            return (format!("{}\n", text.join("\n")), true);
        }
        let parts: Vec<String> = self
            .sels
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| self.buf.slice(s.start(), s.end()))
            .collect();
        (parts.join("\n"), false)
    }

    /// ⌘X: copies, then deletes the selections (whole lines without one).
    pub fn cut(&mut self) -> (String, bool) {
        let copied = self.copy_text();
        if copied.1 {
            self.delete_lines();
        } else {
            self.delete_to(|_, p| p);
        }
        copied
    }

    /// ⌘V: one piece per cursor when the counts match; a whole-line copy
    /// goes above the cursor's line.
    pub fn paste(&mut self, text: &str, whole_lines: bool) {
        let text = &text.replace("\r\n", "\n").replace('\r', "\n");
        let n = self.sels.len();
        let pieces: Vec<String> = text.split('\n').map(str::to_string).collect();
        let per_cursor = n > 1 && !whole_lines && pieces.len() == n;
        let cells: Vec<String> = if per_cursor {
            pieces
        } else {
            vec![text.to_string(); n]
        };
        self.normalize();
        let order: Vec<Pos> = self.sels.iter().map(|s| s.start()).collect();
        self.change(Kind::Other, |_, s| {
            let k = order.iter().position(|p| *p == s.start()).unwrap_or(0);
            let piece = cells.get(k).cloned().unwrap_or_default();
            if whole_lines && s.is_empty() {
                let at = Pos::new(s.head.line, 0);
                let n = piece.chars().count();
                return Some((
                    Edit {
                        start: at,
                        end: at,
                        text: piece,
                    },
                    After::At(n + s.head.col),
                ));
            }
            Some((
                Edit {
                    start: s.start(),
                    end: s.end(),
                    text: piece,
                },
                After::End,
            ))
        });
    }

    /// Replaces the main selection when it is a match of `query`, then
    /// selects the next match.
    pub fn replace_one(&mut self, query: &str, with: &str) {
        let s = self.sels[self.primary];
        let here = self.buf.slice(s.start(), s.end());
        let (q, case) = Self::matcher(query, false);
        let here_norm: Vec<char> = if case {
            here.chars().collect()
        } else {
            here.to_lowercase().chars().collect()
        };
        if !s.is_empty() && here_norm == q {
            self.sels = vec![s];
            self.primary = 0;
            let w = with.to_string();
            self.change(Kind::Other, move |_, s| {
                Some((
                    Edit {
                        start: s.start(),
                        end: s.end(),
                        text: w.clone(),
                    },
                    After::End,
                ))
            });
        }
        let from = self.head();
        if let Some((a, b)) = self.find(query, from, true, false) {
            self.sels = vec![Sel {
                anchor: a,
                head: b,
                goal: None,
            }];
            self.primary = 0;
        }
    }

    /// Every match of `query` replaced; returns how many.
    pub fn replace_all(&mut self, query: &str, with: &str) -> usize {
        let all = self.find_all(query, false);
        if all.is_empty() {
            return 0;
        }
        let edits: Vec<Edit> = all
            .iter()
            .map(|(a, b)| Edit {
                start: *a,
                end: *b,
                text: with.to_string(),
            })
            .collect();
        let before = self.pairs();
        let ranges = self.buf.edit(&edits, before, Kind::Other);
        let last = ranges.last().map(|r| r.1).unwrap_or_default();
        self.sels = vec![Sel::at(last)];
        self.primary = 0;
        self.buf.seal(self.pairs());
        all.len()
    }

    /// The bracket matching the one at (or just before) the cursor.
    pub fn matching_bracket(&self) -> Option<(Pos, Pos)> {
        let h = self.head();
        let try_at = |p: Pos| -> Option<(Pos, Pos)> {
            let c = self.buf.char_at(p)?;
            let (open, close, fwd) = match c {
                '(' => ('(', ')', true),
                '[' => ('[', ']', true),
                '{' => ('{', '}', true),
                ')' => ('(', ')', false),
                ']' => ('[', ']', false),
                '}' => ('{', '}', false),
                _ => return None,
            };
            let mut depth = 0i32;
            let mut q = p;
            // A few thousand lines at most.
            for _ in 0..200_000 {
                let ch = self.buf.char_at(q)?;
                if ch == open {
                    depth += if fwd { 1 } else { -1 };
                } else if ch == close {
                    depth += if fwd { -1 } else { 1 };
                }
                if depth == 0 {
                    return Some((p, q));
                }
                let next = if fwd { self.right(q) } else { self.left(q) };
                if next == q {
                    return None;
                }
                q = next;
            }
            None
        };
        try_at(h).or_else(|| {
            (h.col > 0)
                .then(|| try_at(Pos::new(h.line, h.col - 1)))
                .flatten()
        })
    }

    /// Scrolls so the main cursor is in view of `rows` x `cols`.
    pub fn scroll_into_view(&mut self, rows: usize, cols: usize) {
        let h = self.head();
        let margin = 3.min(rows / 3);
        if h.line < self.top + margin {
            self.top = h.line.saturating_sub(margin);
        } else if h.line + margin >= self.top + rows {
            self.top = (h.line + margin + 1).saturating_sub(rows);
        }
        self.top = self.top.min(self.buf.line_count().saturating_sub(1));
        let x = display_col(self.buf.line(h.line), h.col, self.tab());
        if x < self.left {
            self.left = x.saturating_sub(4);
        } else if x >= self.left + cols.saturating_sub(1) {
            self.left = x + 5 - cols.min(x + 5);
        }
    }
}

/// Tabs or spaces, and how many: from the first indented lines.
fn detect_indent(buf: &Buffer, default_tabs: bool) -> (bool, usize) {
    let mut tabs = 0;
    let mut spaces = [0usize; 9];
    for line in buf.lines.iter().take(2000) {
        if line.starts_with('\t') {
            tabs += 1;
        } else {
            let n = line.chars().take_while(|c| *c == ' ').count();
            if n > 0 && line.chars().nth(n).is_some_and(|c| !c.is_whitespace()) && n <= 8 {
                spaces[n] += 1;
            }
        }
    }
    let spaced: usize = spaces.iter().sum();
    if tabs > spaced || (tabs == 0 && spaced == 0 && default_tabs) {
        return (true, TAB_W);
    }
    // The smallest common step: 2 if most indents are even and some are 2.
    let w = if spaces[2] > 0 && spaces[2] * 3 >= spaced.max(1) / 2 && spaces[1] == 0 {
        2
    } else {
        4
    };
    (false, w)
}

// --- The editor around the docs -------------------------------------

pub trait Clipboard {
    fn get(&mut self) -> String;
    fn set(&mut self, text: &str);
}

/// A one-line text field (prompts).
#[derive(Clone, Debug, Default)]
pub struct Field {
    pub text: String,
    pub cursor: usize,
}

impl Field {
    pub fn with(text: &str) -> Field {
        Field {
            text: text.into(),
            cursor: text.chars().count(),
        }
    }

    /// Handles an editing key; false = not for the field.
    pub fn key(&mut self, k: &Key) -> bool {
        let n = self.text.chars().count();
        let byte = |s: &str, i: usize| s.char_indices().nth(i).map_or(s.len(), |(b, _)| b);
        match (&k.key, k.mods) {
            (K::Left, 0) => self.cursor = self.cursor.saturating_sub(1),
            (K::Right, 0) => self.cursor = (self.cursor + 1).min(n),
            (K::Left, m::SUPER) | (K::Home, _) => self.cursor = 0,
            (K::Right, m::SUPER) | (K::End, _) => self.cursor = n,
            (K::Char('a'), m::CTRL) => self.cursor = 0,
            (K::Char('e'), m::CTRL) => self.cursor = n,
            (K::Backspace, 0) if self.cursor > 0 => {
                let b = byte(&self.text, self.cursor - 1);
                self.text.remove(b);
                self.cursor -= 1;
            }
            (K::Backspace, m::SUPER) | (K::Char('u'), m::CTRL) => {
                let b = byte(&self.text, self.cursor);
                self.text.replace_range(..b, "");
                self.cursor = 0;
            }
            (K::Backspace, m::ALT) => {
                let chars: Vec<char> = self.text.chars().collect();
                let mut i = self.cursor;
                while i > 0 && chars[i - 1] == ' ' {
                    i -= 1;
                }
                while i > 0 && chars[i - 1] != ' ' {
                    i -= 1;
                }
                let (a, b) = (byte(&self.text, i), byte(&self.text, self.cursor));
                self.text.replace_range(a..b, "");
                self.cursor = i;
            }
            (K::Delete, 0) if self.cursor < n => {
                let b = byte(&self.text, self.cursor);
                self.text.remove(b);
            }
            (K::Backspace, _) | (K::Delete, _) => {}
            _ => match &k.text {
                Some(t) if k.mods & (m::CTRL | m::SUPER) == 0 => self.insert(t),
                _ => return false,
            },
        }
        true
    }

    pub fn insert(&mut self, t: &str) {
        let t: String = t.chars().filter(|c| *c != '\n' && *c != '\r').collect();
        let b = self
            .text
            .char_indices()
            .nth(self.cursor)
            .map_or(self.text.len(), |(b, _)| b);
        self.text.insert_str(b, &t);
        self.cursor += t.chars().count();
    }
}

#[derive(Clone, Debug)]
pub enum Prompt {
    /// Find (and replace when `replace` is Some); `on_replace`: typing
    /// goes to the replace field.
    Find {
        query: Field,
        replace: Option<Field>,
        on_replace: bool,
        /// Cursors when find opened, for Esc.
        origin: Pos,
    },
    GotoLine(Field),
    SaveAs(Field),
    /// The file finder: open files first, then the folder's files.
    Finder {
        query: Field,
        selected: usize,
        mode: Pick,
    },
}

/// What the finder lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// Files: open ones first, then the folder's.
    Files,
    /// The command palette (F1).
    Commands,
    /// Definitions in this file (⌘⇧O).
    Symbols,
}

/// A finder row: its text, a dim note at the right, what it opens.
pub struct Item {
    pub label: String,
    pub detail: String,
    pub target: Target,
}

pub enum Target {
    File(PathBuf, Option<Pos>),
    Command(&'static str),
    Position(Pos),
}

/// Text for an agent: where it is (path relative to the project, one-based
/// lines) and the code in a fence one backtick longer than any run inside,
/// so the code can't close it early.
pub fn context_copy(path: &str, first: usize, last: usize, text: &str, lang: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat((longest + 1).max(3));
    let lines = if first == last {
        format!("Line: {first}")
    } else {
        format!("Lines: {first}-{last}")
    };
    let tag = match lang {
        "Text" => String::new(),
        "Shell" => "sh".into(),
        other => other.to_ascii_lowercase(),
    };
    let body = text.strip_suffix('\n').unwrap_or(text);
    format!("File: {path}\n{lines}\n{fence}{tag}\n{body}\n{fence}\n")
}

/// The command palette: id, title, keys.
pub const COMMANDS: &[(&str, &str, &str)] = &[
    ("save", "Save", "⌘S"),
    ("save_as", "Save As…", "⌘⇧S"),
    ("autosave", "Autosave: Off / On Leaving / After 1 s", ""),
    ("format", "Format File", "⌘⇧I"),
    ("format_on_save", "Format on Save", ""),
    ("settings", "Editor Settings…", ""),
    ("open", "Open File…", "⌘P"),
    ("symbol", "Go to Symbol…", "⌘⇧O"),
    ("line", "Go to Line…", "Ctrl+G"),
    ("find", "Find", "⌘F"),
    ("replace", "Find and Replace", "⌘⌥F"),
    ("bracket", "Go to Matching Bracket", "Ctrl+M"),
    ("back", "Go Back", "Ctrl+-"),
    ("forward", "Go Forward", "Ctrl+⇧-"),
    ("expand", "Expand Selection", "Ctrl+⇧→"),
    ("shrink", "Shrink Selection", "Ctrl+⇧←"),
    ("select_line", "Select Line", "⌘L"),
    ("select_next", "Add Next Occurrence", "⌘D"),
    ("skip_next", "Skip to Next Occurrence", "⌘K ⌘D"),
    ("select_all_occurrences", "Select All Occurrences", "⌘⇧L"),
    ("cursor_above", "Add Cursor Above", "Ctrl+⇧↑"),
    ("cursor_below", "Add Cursor Below", "Ctrl+⇧↓"),
    ("comment", "Toggle Comment", "⌘/"),
    ("duplicate", "Duplicate Line", "⌘⇧D"),
    ("delete_line", "Delete Line", "⌘⇧K"),
    ("move_up", "Move Line Up", "⌥↑"),
    ("move_down", "Move Line Down", "⌥↓"),
    ("join", "Join Lines", "Ctrl+J"),
    ("transpose", "Transpose Characters", "Ctrl+T"),
    ("indent", "Indent", "⌘]"),
    ("outdent", "Outdent", "⌘["),
    ("upper", "Convert to Upper Case", "⌘K ⌘U"),
    ("lower", "Convert to Lower Case", "⌘K ⌘L"),
    ("title", "Convert to Title Case", ""),
    ("snake", "Convert to snake_case", ""),
    ("kebab", "Convert to kebab-case", ""),
    ("camel", "Convert to camelCase", ""),
    ("pascal", "Convert to PascalCase", ""),
    ("sort", "Sort Lines", "F9"),
    ("sort_nocase", "Sort Lines (Ignore Case)", ""),
    ("reverse", "Reverse Lines", ""),
    ("unique", "Remove Duplicate Lines", ""),
    ("trim", "Trim Trailing Whitespace", "⌘K ⌘X"),
    ("copy_context", "Copy with File and Lines", "⌘K ⌘C"),
    ("to_agent", "Send to Agent…", "⌘>"),
    ("undo", "Undo", "⌘Z"),
    ("redo", "Redo", "⌘⇧Z"),
    ("next_file", "Next File", "Ctrl+PageDown"),
    ("prev_file", "Previous File", "Ctrl+PageUp"),
    ("close", "Close File", "Ctrl+⇧W"),
    ("quit", "Quit", "Ctrl+Q"),
];

pub struct Editor {
    pub docs: Vec<Doc>,
    pub cur: usize,
    pub prompt: Option<Prompt>,
    pub message: Option<(String, Instant)>,
    /// Something for the window to do (an action).
    pub ask: Option<String>,
    pub quit: bool,
    /// Autosave and formatters (saving.rs).
    pub saving: super::saving::Saving,
    /// The theme's colors, for the status row.
    pub colors: crate::tui::Colors,
    /// The status row's buttons (set by the screen): columns and command.
    pub buttons: Vec<(std::ops::Range<usize>, &'static str)>,
    /// Ctrl+Q once with unsaved changes arms it; again quits.
    quit_armed: bool,
    /// Ctrl+Shift+W once on a modified file arms it; again closes it.
    close_armed: bool,
    /// Save As onto another file that exists: Enter again overwrites it.
    overwrite_armed: Option<PathBuf>,
    /// What the last copy put on the clipboard, when it copied whole lines.
    line_clip: Option<String>,
    pub clipboard: Box<dyn Clipboard>,
    /// The folder the finder lists (the project).
    pub root: PathBuf,
    files: Option<Vec<String>>,
    /// Previously active buffer indices, newest first. Tab order stays fixed.
    recent: Vec<usize>,
    /// The last click (time, place, count) for double/triple clicks.
    click: Option<(Instant, Pos, u8)>,
    /// A mouse drag selecting text: the first selection's anchor range.
    drag: Option<(Pos, Pos, u8)>,
    /// Text area size (set by the screen).
    pub rows: usize,
    pub cols: usize,
    /// Gutter width (set by the screen) for mouse columns.
    pub gutter: usize,
    /// ⌘K was pressed: the next key finishes a chord.
    chord: bool,
    /// Selections before each Expand Selection, for Shrink, and the
    /// selections it made (a different selection forgets the stack).
    grown: Vec<Vec<Sel>>,
    grown_to: Vec<Sel>,
}

impl Editor {
    pub fn new(docs: Vec<Doc>, root: PathBuf, clipboard: Box<dyn Clipboard>) -> Editor {
        let docs = if docs.is_empty() {
            vec![Doc::new(None, "")]
        } else {
            docs
        };
        Editor {
            docs,
            cur: 0,
            prompt: None,
            message: None,
            ask: None,
            quit: false,
            saving: Default::default(),
            colors: Default::default(),
            buttons: Vec::new(),
            quit_armed: false,
            close_armed: false,
            overwrite_armed: None,
            line_clip: None,
            clipboard,
            root,
            files: None,
            recent: Vec::new(),
            click: None,
            drag: None,
            rows: 24,
            cols: 80,
            gutter: 0,
            chord: false,
            grown: Vec::new(),
            grown_to: Vec::new(),
        }
    }

    pub fn doc(&mut self) -> &mut Doc {
        &mut self.docs[self.cur]
    }

    pub fn doc_ref(&self) -> &Doc {
        &self.docs[self.cur]
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.message = Some((text.into(), Instant::now()));
    }

    /// The message line, if it is fresh.
    pub fn message(&self) -> Option<&str> {
        self.message
            .as_ref()
            .filter(|(_, at)| at.elapsed() < Duration::from_secs(6))
            .map(|(m, _)| m.as_str())
    }

    fn switch_to(&mut self, i: usize) {
        if self.cur != i {
            self.leaving_doc();
            self.recent.retain(|&index| index != i && index != self.cur);
            self.recent.insert(0, self.cur);
            self.cur = i;
        }
    }

    fn open(&mut self, path: &Path) -> bool {
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.root.join(path)
        };
        // Pictures and PDFs aren't text: the viewer shows them.
        if crate::viewer::handles(&path) && path.is_file() {
            let name = path
                .file_name()
                .map_or(String::new(), |n| n.to_string_lossy().into_owned());
            self.say(format!(
                "{name} is a picture or PDF: open it with ring view (or from the Files panel)"
            ));
            return false;
        }
        let canon = std::fs::canonicalize(&path).unwrap_or(path.clone());
        if let Some(i) = self.docs.iter().position(|d| {
            d.path
                .as_ref()
                .is_some_and(|p| std::fs::canonicalize(p).unwrap_or(p.clone()) == canon)
        }) {
            self.switch_to(i);
            return true;
        }
        match Doc::open(&path) {
            Ok(d) => {
                // An untouched empty "untitled" makes room.
                if self.docs.len() == 1
                    && self.docs[0].path.is_none()
                    && !self.docs[0].buf.modified()
                {
                    self.docs[0] = d;
                    self.cur = 0;
                } else {
                    self.docs.push(d);
                    self.switch_to(self.docs.len() - 1);
                }
                true
            }
            Err(e) => {
                self.say(e);
                false
            }
        }
    }

    /// Shows a file, at a line and column (from 1) when there are some.
    pub fn show(&mut self, path: &Path, at: Option<(usize, usize)>) {
        self.prompt = None;
        if self.open(path)
            && let Some((line, col)) = at
        {
            self.jump(Pos::new(line.saturating_sub(1), col.saturating_sub(1)));
        }
    }

    fn any_modified(&self) -> bool {
        self.docs.iter().any(|d| d.buf.modified())
    }

    /// Files under the root for the finder (found once).
    fn files(&mut self) -> &Vec<String> {
        if self.files.is_none() {
            self.files = Some(project_files(&self.root));
        }
        self.files.as_ref().unwrap_or_else(|| unreachable!())
    }

    /// What the finder shows for `query`: (label, path), best first.
    pub fn finder_items(&mut self, query: &str, mode: Pick) -> Vec<Item> {
        let items: Vec<Item> = match mode {
            Pick::Files => {
                let (path, place) = self.file_query(query);
                if path.is_empty()
                    && let Some(p) = place
                {
                    return vec![Item {
                        label: self.doc_ref().name(),
                        detail: "current".into(),
                        target: Target::Position(p),
                    }];
                }
                return self.file_items(path, place);
            }
            Pick::Commands => COMMANDS
                .iter()
                .map(|(id, title, keys)| Item {
                    label: (*title).into(),
                    detail: self.state_of(id).unwrap_or(keys).into(),
                    target: Target::Command(id),
                })
                .collect(),
            Pick::Symbols => self
                .doc_ref()
                .symbols()
                .into_iter()
                .map(|(l, text)| Item {
                    label: text,
                    detail: format!("{}", l + 1),
                    target: Target::Position(Pos::new(l, 0)),
                })
                .collect(),
        };
        if query.trim().is_empty() {
            return items.into_iter().take(200).collect();
        }
        let mut scored: Vec<(i32, usize)> = items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| Some((crate::palette::score(&it.label, query)?, i)))
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut items: Vec<Option<Item>> = items.into_iter().map(Some).collect();
        scored
            .into_iter()
            .take(200)
            .filter_map(|(_, i)| items[i].take())
            .collect()
    }

    fn file_query<'a>(&self, query: &'a str) -> (&'a str, Option<Pos>) {
        let query = query.trim();
        let (path, place) = super::place_suffix(query);
        if place.is_some() && expand(query, &self.root).exists() {
            return (query, None);
        }
        (
            path.trim(),
            place.map(|(line, col)| Pos::new(line.saturating_sub(1), col.saturating_sub(1))),
        )
    }

    fn file_items(&mut self, query: &str, place: Option<Pos>) -> Vec<Item> {
        let root = self.root.clone();
        let mut open = std::collections::HashSet::new();
        let mut labels = Vec::new();
        for i in self.recent.iter().copied().chain(0..self.docs.len()) {
            if let Some(p) = &self.docs[i].path {
                let label = p
                    .strip_prefix(&root)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .into_owned();
                if open.insert(label.clone()) && (i != self.cur || !query.is_empty()) {
                    labels.push(label);
                }
            }
        }

        let parts: Vec<_> = query.split_whitespace().collect();
        let files = self.files();
        let candidates = labels
            .iter()
            .chain(files.iter().filter(|f| !open.contains(*f)));
        // Rank borrowed paths and allocate rows only for the visible results.
        let mut hits = Vec::new();
        for label in candidates {
            let name = label.rsplit('/').next().unwrap_or(label);
            let score = parts.iter().try_fold(0, |total, part| {
                let score = crate::palette::score(name, part)
                    .map(|score| score + 12)
                    .or_else(|| crate::palette::score(label, part))?;
                let exact = if name.eq_ignore_ascii_case(part) {
                    20
                } else {
                    0
                };
                Some(total + score + exact)
            });
            if let Some(score) = score {
                hits.push((label == query, score, label));
                if parts.is_empty() && hits.len() == 200 {
                    break;
                }
            }
        }
        hits.sort_by_key(|&(exact, score, _)| std::cmp::Reverse((exact, score)));
        hits.into_iter()
            .take(200)
            .map(|(_, _, label)| Item {
                label: label.clone(),
                detail: if open.contains(label) {
                    "open".into()
                } else {
                    String::new()
                },
                target: Target::File(root.join(label), place),
            })
            .collect()
    }

    /// Opens the finder in `mode`.
    fn finder(&mut self, mode: Pick) {
        self.prompt = Some(Prompt::Finder {
            query: Field::default(),
            selected: 0,
            mode,
        });
    }

    /// Moves the main cursor to `p` (one cursor), remembering where it
    /// was for Go Back, and shows it a third from the top.
    fn jump(&mut self, p: Pos) {
        let (rows, cols) = (self.rows, self.cols);
        let d = self.doc();
        d.remember();
        let p = d.buf.clamp(p);
        d.sels = vec![Sel::at(p)];
        d.primary = 0;
        if p.line < d.top || p.line >= d.top + rows {
            d.top = p.line.saturating_sub(rows / 3);
        }
        d.scroll_into_view(rows, cols);
    }

    /// Ctrl+- / Ctrl+Shift+-: back to where a jump left from, or forward.
    fn go_back(&mut self, forward: bool) {
        let (rows, cols) = (self.rows, self.cols);
        let d = self.doc();
        let here = d.head();
        let (from, to) = if forward {
            (&mut d.ahead, &mut d.back)
        } else {
            (&mut d.back, &mut d.ahead)
        };
        let Some(p) = from.pop() else {
            return;
        };
        to.push(here);
        let p = d.buf.clamp(p);
        d.sels = vec![Sel::at(p)];
        d.primary = 0;
        if p.line < d.top || p.line >= d.top + rows {
            d.top = p.line.saturating_sub(rows / 3);
        }
        d.scroll_into_view(rows, cols);
    }

    /// The selection (or the cursor's line): its file, first and last line.
    fn context(&self) -> (String, usize, usize, String) {
        let d = &self.docs[self.cur];
        let rel = match &d.path {
            Some(p) => p
                .strip_prefix(&self.root)
                .unwrap_or(p)
                .display()
                .to_string(),
            None => "untitled".into(),
        };
        let sel = d.sels[d.primary];
        let (start, end) = (sel.start(), sel.end());
        // A selection ending at a line's start doesn't take that line.
        let last = if end.line > start.line && end.col == 0 {
            end.line - 1
        } else {
            end.line
        };
        let text = if sel.is_empty() {
            d.buf.line(start.line).to_string()
        } else {
            d.buf.slice(start, end)
        };
        (rel, start.line + 1, last + 1, text)
    }

    /// ⌘K ⌘C: for an agent somewhere else.
    fn copy_context(&mut self) {
        let (path, first, last, text) = self.context();
        let lang = self.docs[self.cur].lang.name;
        let copied = context_copy(&path, first, last, &text, lang);
        self.clipboard.set(&copied);
        self.say("Copied with file and lines");
    }

    /// ⌘>: the window asks which agent gets it.
    fn offer(&mut self) {
        let (path, first, last, text) = self.context();
        let lines = match first == last {
            true => first.to_string(),
            false => format!("{first}-{last}"),
        };
        self.ask = Some(format!("offer_to_agent:{path}:{lines}\n{text}"));
    }

    /// Runs a palette command.
    pub fn run_command(&mut self, id: &str) {
        match id {
            "copy_context" => return self.copy_context(),
            "to_agent" => return self.offer(),
            "autosave" => return self.next_autosave(),
            "format" => return self.format_now(),
            "format_on_save" => {
                return self.set_format_on_save(!self.saving.prefs.format_on_save);
            }
            "settings" => {
                self.ask = Some("settings:editor".into());
                return;
            }
            _ => {}
        }
        let d = self.doc();
        match id {
            "save" => self.save(),
            "save_as" => self.prompt = Some(Prompt::SaveAs(Field::default())),
            "open" => self.finder(Pick::Files),
            "symbol" => self.finder(Pick::Symbols),
            "line" => self.prompt = Some(Prompt::GotoLine(Field::default())),
            "find" | "replace" => {
                let origin = d.head();
                self.prompt = Some(Prompt::Find {
                    query: Field::with(&self.last_query()),
                    replace: (id == "replace").then(Field::default),
                    on_replace: false,
                    origin,
                });
            }
            "bracket" => {
                d.remember();
                d.go_to_bracket(false);
            }
            "back" => self.go_back(false),
            "forward" => self.go_back(true),
            "expand" => self.expand(),
            "shrink" => self.shrink(),
            "select_line" => d.select_lines(),
            "select_next" => {
                d.select_next();
            }
            "skip_next" => d.skip_next(),
            "select_all_occurrences" => d.select_all_occurrences(),
            "cursor_above" => d.add_cursor_vertical(-1),
            "cursor_below" => d.add_cursor_vertical(1),
            "comment" => d.toggle_comment(),
            "duplicate" => d.duplicate_lines(true),
            "delete_line" => d.delete_lines(),
            "move_up" => d.move_lines(false),
            "move_down" => d.move_lines(true),
            "join" => d.join_lines(),
            "transpose" => d.transpose(),
            "indent" => d.indent_lines(false),
            "outdent" => d.indent_lines(true),
            "upper" => d.convert(Case::Upper),
            "lower" => d.convert(Case::Lower),
            "title" => d.convert(Case::Title),
            "snake" => d.convert(Case::Snake),
            "kebab" => d.convert(Case::Kebab),
            "camel" => d.convert(Case::Camel),
            "pascal" => d.convert(Case::Pascal),
            "sort" => d.reorder_lines(LineOrder::Sort),
            "sort_nocase" => d.reorder_lines(LineOrder::SortNoCase),
            "reverse" => d.reorder_lines(LineOrder::Reverse),
            "unique" => d.reorder_lines(LineOrder::Unique),
            "trim" => {
                let all = d.sels.clone();
                // Every line, the cursor's too.
                d.sels = vec![Sel::at(Pos::default())];
                let changed = d.tidy(true, false);
                d.sels = all.iter().map(|s| Sel::at(d.buf.clamp(s.head))).collect();
                d.primary = 0;
                d.normalize();
                if !changed {
                    self.say("No trailing whitespace");
                }
            }
            "undo" => {
                d.undo();
            }
            "redo" => {
                d.redo();
            }
            "next_file" | "prev_file" => {
                let n = self.docs.len();
                if n > 1 {
                    self.switch_to(if id == "next_file" {
                        (self.cur + 1) % n
                    } else {
                        (self.cur + n - 1) % n
                    });
                }
            }
            "close" => self.close_doc(),
            "quit" => self.key(&Key {
                key: K::Char('q'),
                mods: m::CTRL,
                text: None,
            }),
            _ => {}
        }
    }

    /// Expand Selection, remembering the selections for Shrink.
    fn expand(&mut self) {
        let before = self.doc_ref().sels.clone();
        if before != self.grown_to {
            self.grown.clear();
        }
        self.doc().expand_selection();
        let after = self.doc_ref().sels.clone();
        if after != before {
            self.grown.push(before);
            self.grown_to = after;
        }
    }

    fn shrink(&mut self) {
        if self.doc_ref().sels != self.grown_to {
            self.grown.clear();
            return;
        }
        if let Some(prev) = self.grown.pop() {
            let d = self.doc();
            d.sels = prev.clone();
            d.primary = d.sels.len() - 1;
            d.normalize();
            self.grown_to = self.doc_ref().sels.clone();
        }
    }

    // --- Input ----------------------------------------------------------

    pub fn key(&mut self, k: &Key) {
        if !(k.key == K::Char('q') && k.mods == m::CTRL) {
            self.quit_armed = false;
        }
        if !(k.key == K::Char('w') && k.mods == m::CTRL | m::SHIFT) {
            self.close_armed = false;
        }
        // Ctrl+Q quits from anywhere, an open prompt too.
        if self.prompt.is_some() && !(k.key == K::Char('q') && k.mods == m::CTRL) {
            self.prompt_key(k);
            return;
        }
        self.editor_key(k);
        let (rows, cols) = (self.rows, self.cols);
        self.doc().scroll_into_view(rows, cols);
    }

    fn editor_key(&mut self, k: &Key) {
        use K::*;
        const S: u8 = m::SUPER;
        const SH: u8 = m::SHIFT;
        const A: u8 = m::ALT;
        const C: u8 = m::CTRL;
        let shift = k.mods & SH != 0;
        let mods = k.mods & !SH;
        let page = self.rows.saturating_sub(2).max(1) as isize;
        // ⌘K chords (Zed's): ⌘K then ⌘U/⌘L/⌘D/⌘X (⌘ optional).
        if self.chord {
            self.chord = false;
            self.message = None;
            let id = match (&k.key, mods & !S) {
                (Char('u'), 0) => Some("upper"),
                (Char('l'), 0) => Some("lower"),
                (Char('d'), 0) => Some("skip_next"),
                (Char('x'), 0) => Some("trim"),
                (Char('c'), 0) => Some("copy_context"),
                (Char('p'), 0) => Some("commands"),
                _ => None,
            };
            match id {
                Some("commands") => self.finder(Pick::Commands),
                Some(id) => self.run_command(id),
                None => self.say("No ⌘K command on that key"),
            }
            return;
        }
        let command = match (&k.key, mods) {
            (Char('k'), S) if !shift => {
                self.chord = true;
                self.say(
                    "⌘K: U upper · L lower · D skip · X trim · C copy with lines · P commands",
                );
                return;
            }
            (Char('m'), C) => Some(if shift { "bracket_select" } else { "bracket" }),
            (Char('j'), C) if !shift => Some("join"),
            (Char('t'), C) if !shift => Some("transpose"),
            (Right, C) if shift => Some("expand"),
            (Left, C) if shift => Some("shrink"),
            (Char('-' | '_'), C) => Some(if shift { "forward" } else { "back" }),
            (F(9), 0) => Some("sort"),
            (Up | Down, S) if !shift => {
                self.doc().remember();
                None
            }
            _ => None,
        };
        if let Some(id) = command {
            if id == "bracket_select" {
                self.doc().go_to_bracket(true);
            } else {
                self.run_command(id);
            }
            return;
        }
        // Moves (⇧ extends).
        let moved = match (&k.key, mods) {
            (Left, 0) | (Right, 0) if !shift && !self.doc_ref().sels.iter().all(Sel::is_empty) => {
                let left = k.key == Left;
                self.doc()
                    .motion(false, |_, s| (if left { s.start() } else { s.end() }, None));
                true
            }
            (Left, 0) => {
                self.doc().motion(shift, |d, s| (d.left(s.head), None));
                true
            }
            (Right, 0) => {
                self.doc().motion(shift, |d, s| (d.right(s.head), None));
                true
            }
            (Left, A) => {
                self.doc().motion(shift, |d, s| (d.word_left(s.head), None));
                true
            }
            (Right, A) => {
                self.doc()
                    .motion(shift, |d, s| (d.word_right(s.head), None));
                true
            }
            (Left, S) | (Home, 0) | (Char('a'), C) => {
                self.doc()
                    .motion(shift, |d, s| (d.smart_home(s.head), None));
                true
            }
            (Right, S) | (End, 0) | (Char('e'), C) => {
                self.doc().motion(shift, |d, s| {
                    (Pos::new(s.head.line, d.buf.line_len(s.head.line)), None)
                });
                true
            }
            (Up, 0) => {
                self.doc().motion(shift, |d, s| {
                    let (p, g) = d.vertical(s, -1);
                    (p, Some(g))
                });
                true
            }
            (Down, 0) => {
                self.doc().motion(shift, |d, s| {
                    let (p, g) = d.vertical(s, 1);
                    (p, Some(g))
                });
                true
            }
            (PageUp, 0) => {
                self.doc().motion(shift, |d, s| {
                    let (p, g) = d.vertical(s, -page);
                    (p, Some(g))
                });
                let d = self.doc();
                d.top = d.top.saturating_sub(page as usize);
                true
            }
            (PageDown, 0) => {
                self.doc().motion(shift, |d, s| {
                    let (p, g) = d.vertical(s, page);
                    (p, Some(g))
                });
                let d = self.doc();
                d.top = (d.top + page as usize).min(d.buf.line_count().saturating_sub(1));
                true
            }
            (Up, S) | (Home, S) => {
                self.doc().motion(shift, |_, _| (Pos::default(), None));
                true
            }
            (Down, S) | (End, S) => {
                self.doc().motion(shift, |d, _| (d.buf.last(), None));
                true
            }
            _ => false,
        };
        if moved {
            return;
        }
        let d = self.doc();
        match (&k.key, k.mods) {
            (Up, x) if x == C | SH => d.add_cursor_vertical(-1),
            (Down, x) if x == C | SH => d.add_cursor_vertical(1),
            (Up, A) => d.move_lines(false),
            (Down, A) => d.move_lines(true),
            (Up, x) if x == A | SH => d.duplicate_lines(false),
            (Down, x) if x == A | SH => d.duplicate_lines(true),
            (Char('d'), x) if x == S | SH => d.duplicate_lines(true),
            (Char('k'), x) if x == S | SH => d.delete_lines(),
            (Enter, S) => d.open_line(false),
            (Enter, x) if x == S | SH => d.open_line(true),
            (Enter, _) => d.newline(),
            (Tab, 0) => {
                if d.sels.iter().any(|s| s.start().line != s.end().line) {
                    d.indent_lines(false);
                } else {
                    let unit = d.indent_unit();
                    if d.tabs {
                        d.type_text(&unit);
                    } else {
                        // To the next indent stop.
                        let w = d.indent_w.max(1);
                        let tab = d.tab_width();
                        let h = d.head();
                        let x = display_col(d.buf.line(h.line), h.col, tab);
                        d.type_text(&" ".repeat(w - x % w));
                    }
                }
            }
            (Tab, SH) => d.indent_lines(true),
            (Char(']'), S) => d.indent_lines(false),
            (Char('['), S) => d.indent_lines(true),
            (Char('/'), S) => d.toggle_comment(),
            (Backspace, 0) | (Backspace, SH) | (Char('h'), C) => d.backspace(),
            (Backspace, A) | (Char('w'), C) => d.delete_to(|d, p| d.word_left(p)),
            (Backspace, S) | (Char('u'), C) => d.delete_to(|d, p| {
                if p.col == 0 {
                    d.left(p)
                } else {
                    Pos::new(p.line, 0)
                }
            }),
            (Delete, 0) | (Char('d'), C) => d.delete_to(|d, p| d.right(p)),
            (Delete, A) => d.delete_to(|d, p| d.word_right(p)),
            (Char('k'), C) => d.delete_to(|d, p| {
                let end = d.buf.line_len(p.line);
                if p.col == end {
                    d.right(p)
                } else {
                    Pos::new(p.line, end)
                }
            }),
            (Char('z'), S) => {
                if !d.undo() {
                    self.say("Nothing to undo");
                }
            }
            (Char('z'), x) if x == S | SH => {
                if !d.redo() {
                    self.say("Nothing to redo");
                }
            }
            (Char('y'), S) => {
                d.redo();
            }
            (Char('a'), S) => d.select_all(),
            (Char('l'), S) => d.select_lines(),
            (Char('.' | '>'), x) if x == S | SH => self.offer(),
            (Char('d'), S) => {
                if !d.select_next() {
                    self.say("No more matches");
                }
            }
            (Char('l'), x) if x == S | SH => d.select_all_occurrences(),
            (Char('c'), S) => {
                let (text, lines) = d.copy_text();
                self.clipboard.set(&text);
                self.line_clip = lines.then_some(text);
            }
            (Char('x'), S) => {
                let (text, lines) = d.cut();
                self.clipboard.set(&text);
                self.line_clip = lines.then_some(text);
            }
            (Char('v'), S) => {
                let text = self.clipboard.get();
                let lines = self.line_clip.as_deref() == Some(text.as_str());
                self.doc().paste(&text, lines);
            }
            (Char('s'), S) => self.save(),
            (Char('i'), x) if x == S | SH => self.format_now(),
            (Char('s'), x) if x == S | SH => {
                let now = self
                    .doc_ref()
                    .path
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.prompt = Some(Prompt::SaveAs(Field::with(&now)));
            }
            (Char('f'), x) if x == S || x == S | A => {
                let replace = k.mods & A != 0;
                let d = self.doc_ref();
                let s = d.sels[d.primary];
                let seed = if !s.is_empty() && s.start().line == s.end().line {
                    d.buf.slice(s.start(), s.end())
                } else {
                    self.last_query()
                };
                let origin = d.head();
                self.prompt = Some(Prompt::Find {
                    query: Field::with(&seed),
                    replace: replace.then(Field::default),
                    on_replace: false,
                    origin,
                });
            }
            (Char('g'), S) => self.find_step(true),
            (Char('g'), x) if x == S | SH => self.find_step(false),
            (Char('g'), C) | (Char('l'), C) => {
                self.prompt = Some(Prompt::GotoLine(Field::default()))
            }
            (Char('p'), S) | (Char('o'), S) => self.finder(Pick::Files),
            (Char('o'), x) if x == S | SH => self.finder(Pick::Symbols),
            (F(1), _) => self.finder(Pick::Commands),
            (Char('a'), x) if x == S | SH => self.finder(Pick::Commands),
            (PageUp, C) => self.run_command("prev_file"),
            (PageDown, C) => self.run_command("next_file"),
            (Char('q'), C) => {
                self.settle(0..self.docs.len());
                if self.any_modified() && !self.quit_armed {
                    self.quit_armed = true;
                    self.say("Unsaved changes: ⌘S saves, Ctrl+Q again quits without saving");
                } else {
                    self.quit = true;
                }
            }
            (Char('w'), x) if x == C | SH => self.close_doc(),
            (Esc, _) => self.doc().collapse(),
            _ => {
                if let Some(t) = &k.text
                    && k.mods & (S | C) == 0
                {
                    let t = t.clone();
                    self.doc().type_text(&t);
                }
            }
        }
    }

    fn close_doc(&mut self) {
        self.settle(self.cur..self.cur + 1);
        if self.doc_ref().buf.modified() && !self.close_armed {
            self.close_armed = true;
            self.say("Unsaved changes: Ctrl+Shift+W again closes without saving");
            return;
        }
        self.close_armed = false;
        let name = self.doc_ref().name();
        self.docs.remove(self.cur);
        self.recent.retain_mut(|i| {
            if *i == self.cur {
                return false;
            }
            if *i > self.cur {
                *i -= 1;
            }
            true
        });
        self.say(format!("Closed {name}"));
        if self.docs.is_empty() {
            self.quit = true;
            self.docs.push(Doc::new(None, ""));
        }
        self.cur = self.cur.min(self.docs.len() - 1);
    }

    fn last_query(&self) -> String {
        LAST_QUERY.with(|q| q.borrow().clone())
    }

    fn find_step(&mut self, forward: bool) {
        let q = self.last_query();
        if q.is_empty() {
            return;
        }
        let d = self.doc_ref();
        let s = d.sels[d.primary];
        let from = if forward { s.end() } else { s.start() };
        let hit = d.find(&q, from, forward, false);
        match hit {
            Some((a, b)) => {
                let d = self.doc();
                d.sels = vec![Sel {
                    anchor: a,
                    head: b,
                    goal: None,
                }];
                d.primary = 0;
                let (rows, cols) = (self.rows, self.cols);
                self.doc().scroll_into_view(rows, cols);
            }
            None => self.say(format!("No match for {q}")),
        }
    }

    fn prompt_key(&mut self, k: &Key) {
        let Some(mut prompt) = self.prompt.take() else {
            return;
        };
        let close = k.key == K::Esc;
        match &mut prompt {
            Prompt::Find {
                query,
                replace,
                on_replace,
                origin,
            } => {
                if close {
                    // Esc keeps the match selected, like Zed; with nothing
                    // found the cursor goes back.
                    if query.text.is_empty() {
                        let o = *origin;
                        let d = self.doc();
                        d.sels = vec![Sel::at(o)];
                        d.primary = 0;
                    }
                    return;
                }
                let q = query.text.clone();
                match (&k.key, k.mods) {
                    (K::Tab, _) if replace.is_some() => *on_replace = !*on_replace,
                    (K::Enter, 0) | (K::Char('g'), m::SUPER)
                        if !*on_replace || replace.is_none() =>
                    {
                        LAST_QUERY.with(|l| *l.borrow_mut() = q.clone());
                        self.find_step(true);
                    }
                    (K::Enter, m::SHIFT) | (K::Char('g'), 9) => {
                        LAST_QUERY.with(|l| *l.borrow_mut() = q.clone());
                        self.find_step(false);
                    }
                    (K::Enter, 0) if replace.is_some() => {
                        let with = replace.as_ref().map(|r| r.text.clone()).unwrap_or_default();
                        LAST_QUERY.with(|l| *l.borrow_mut() = q.clone());
                        self.doc().replace_one(&q, &with);
                    }
                    (K::Enter, m::SUPER) if replace.is_some() => {
                        let with = replace.as_ref().map(|r| r.text.clone()).unwrap_or_default();
                        let n = self.doc().replace_all(&q, &with);
                        self.say(format!("Replaced {n}"));
                    }
                    _ => {
                        let typing_query = !*on_replace || replace.is_none();
                        let field = match (typing_query, replace.as_mut()) {
                            (false, Some(r)) => r,
                            _ => &mut *query,
                        };
                        if field.key(k) && typing_query {
                            // Search as you type, from where find opened.
                            let q = query.text.clone();
                            LAST_QUERY.with(|l| *l.borrow_mut() = q.clone());
                            let o = *origin;
                            let hit = self.doc_ref().find(&q, o, true, false);
                            if let Some((a, b)) = hit {
                                let d = self.doc();
                                d.sels = vec![Sel {
                                    anchor: a,
                                    head: b,
                                    goal: None,
                                }];
                                d.primary = 0;
                            }
                        }
                    }
                }
                let (rows, cols) = (self.rows, self.cols);
                self.doc().scroll_into_view(rows, cols);
            }
            Prompt::GotoLine(f) => {
                if close {
                    return;
                }
                if k.key == K::Enter {
                    let mut parts = f.text.split([':', ',', ' ']).filter(|s| !s.is_empty());
                    let line: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
                    let col: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
                    self.jump(Pos::new(line.saturating_sub(1), col.saturating_sub(1)));
                    let (rows, cols) = (self.rows, self.cols);
                    let d = self.doc();
                    d.top = d.head().line.saturating_sub(rows / 3);
                    d.scroll_into_view(rows, cols);
                    return;
                }
                if !(k
                    .text
                    .as_ref()
                    .is_some_and(|t| !t.chars().all(|c| c.is_ascii_digit() || ":, ".contains(c))))
                {
                    f.key(k);
                }
            }
            Prompt::SaveAs(f) => {
                if close {
                    return;
                }
                if k.key == K::Enter {
                    let t = f.text.trim();
                    if t.is_empty() {
                        return;
                    }
                    let path = expand(t, &self.root);
                    if self.overwrite_armed.as_ref().is_some_and(|p| *p != path) {
                        self.overwrite_armed = None;
                    }
                    let current = self.doc_ref().path.clone();
                    let other = current.as_ref() != Some(&path);
                    if other && path.exists() && self.overwrite_armed.as_ref() != Some(&path) {
                        self.say(format!(
                            "{} exists: Enter again replaces it",
                            path.display()
                        ));
                        self.overwrite_armed = Some(path);
                        self.prompt = Some(prompt);
                        return;
                    }
                    self.overwrite_armed = None;
                    // Another file now, and an existing one was confirmed
                    // in this prompt already.
                    let entry = self.doc().entry.take();
                    let target = self.doc().target.take();
                    self.doc().confirm = Some((path.clone(), on_disk(&path)));
                    self.doc().path = Some(path);
                    let name = self.doc_ref().name();
                    match self.doc().save() {
                        Ok(()) => self.say(format!("Saved {name}")),
                        Err(e) => {
                            // Keep the file it was (its name, ⌘S target)
                            // and the prompt, to fix the name.
                            self.doc().path = current;
                            self.doc().entry = entry;
                            self.doc().target = target;
                            self.doc().confirm = None;
                            self.say(format!("Not saved: {e}"));
                            self.prompt = Some(prompt);
                        }
                    }
                    return;
                }
                f.key(k);
            }
            Prompt::Finder {
                query,
                selected,
                mode,
            } => {
                if close {
                    return;
                }
                let mode = *mode;
                let items = self.finder_items(&query.text, mode);
                match k.key {
                    K::Up => *selected = selected.saturating_sub(1),
                    K::Down => *selected = (*selected + 1).min(items.len().saturating_sub(1)),
                    K::Enter => {
                        let mut target = items.into_iter().nth(*selected).map(|i| i.target);
                        // A path that isn't there yet: a new file.
                        if target.is_none() && mode == Pick::Files {
                            let (path, place) = self.file_query(&query.text);
                            if !path.is_empty() {
                                target = Some(Target::File(expand(path, &self.root), place));
                            }
                        }
                        match target {
                            Some(Target::File(path, place)) => {
                                if self.open(&path)
                                    && let Some(p) = place
                                {
                                    self.jump(p);
                                }
                            }
                            Some(Target::Command(id)) => self.run_command(id),
                            Some(Target::Position(p)) => self.jump(p),
                            None => {}
                        }
                        return;
                    }
                    _ => {
                        if query.key(k) {
                            *selected = 0;
                        }
                    }
                }
            }
        }
        self.prompt = Some(prompt);
    }

    pub fn paste_event(&mut self, text: &str) {
        match &mut self.prompt {
            Some(Prompt::Find {
                query,
                replace,
                on_replace,
                ..
            }) => match (on_replace, replace) {
                (true, Some(r)) => r.insert(text),
                _ => query.insert(text),
            },
            Some(Prompt::GotoLine(f) | Prompt::SaveAs(f))
            | Some(Prompt::Finder { query: f, .. }) => f.insert(text),
            None => {
                self.doc().paste(text, false);
                let (rows, cols) = (self.rows, self.cols);
                self.doc().scroll_into_view(rows, cols);
            }
        }
    }

    /// A mouse report at a screen cell (row 0 = the first text line).
    pub fn mouse(&mut self, kind: MouseKind, col: usize, row: usize, mods: u8) {
        if matches!(kind, MouseKind::WheelUp | MouseKind::WheelDown) {
            let d = self.doc();
            let step = 3;
            if kind == MouseKind::WheelUp {
                d.top = d.top.saturating_sub(step);
            } else {
                d.top = (d.top + step).min(d.buf.line_count().saturating_sub(1));
            }
            return;
        }
        if matches!(kind, MouseKind::WheelLeft | MouseKind::WheelRight) {
            let d = self.doc();
            if kind == MouseKind::WheelLeft {
                d.left = d.left.saturating_sub(4);
            } else {
                d.left += 4;
            }
            return;
        }
        if row >= self.rows {
            let hit = self.buttons.iter().find(|b| b.0.contains(&col));
            if kind == MouseKind::Press
                && row == self.rows
                && let Some(id) = hit.map(|b| b.1)
            {
                self.run_command(id);
            }
            return;
        }
        let gutter = self.gutter;
        let d = &mut self.docs[self.cur];
        let line = (d.top + row).min(d.buf.line_count() - 1);
        let in_gutter = col < gutter;
        let x = (col.saturating_sub(gutter)) + d.left;
        let tab = d.tab_width();
        let mut p = Pos::new(line, char_col(d.buf.line(line), x, tab));
        if d.top + row >= d.buf.line_count() {
            p = d.buf.last();
        }
        match kind {
            MouseKind::Press => {
                self.prompt = match self.prompt.take() {
                    Some(Prompt::Find { .. }) | None => None,
                    other => other,
                };
                let now = Instant::now();
                let count = match self.click {
                    Some((t, at, n))
                        if now.duration_since(t) < Duration::from_millis(400) && at == p =>
                    {
                        n % 3 + 1
                    }
                    _ => 1,
                };
                self.click = Some((now, p, count));
                let d = &mut self.docs[self.cur];
                d.buf.break_merge();
                let count = if in_gutter { 3 } else { count };
                let (a, b) = match count {
                    2 => Doc::word_at_static(&d.buf, p),
                    3 => {
                        let next = if line + 1 < d.buf.line_count() {
                            Pos::new(line + 1, 0)
                        } else {
                            Pos::new(line, d.buf.line_len(line))
                        };
                        (Pos::new(line, 0), next)
                    }
                    _ => (p, p),
                };
                if mods & m::ALT != 0 {
                    // ⌥-click adds a cursor.
                    d.sels.push(Sel {
                        anchor: a,
                        head: b,
                        goal: None,
                    });
                    d.primary = d.sels.len() - 1;
                    d.normalize();
                } else if mods & m::SHIFT != 0 {
                    let s = &mut d.sels[d.primary];
                    s.head = p;
                    s.goal = None;
                    let keep = d.sels[d.primary];
                    d.sels = vec![keep];
                    d.primary = 0;
                } else {
                    d.sels = vec![Sel {
                        anchor: a,
                        head: b,
                        goal: None,
                    }];
                    d.primary = 0;
                }
                self.drag = Some((a, b, count));
            }
            MouseKind::Drag => {
                let Some((a, b, count)) = self.drag else {
                    return;
                };
                let d = &mut self.docs[self.cur];
                let (pa, pb) = match count {
                    2 => Doc::word_at_static(&d.buf, p),
                    3 => {
                        let next = if line + 1 < d.buf.line_count() {
                            Pos::new(line + 1, 0)
                        } else {
                            Pos::new(line, d.buf.line_len(line))
                        };
                        (Pos::new(line, 0), next)
                    }
                    _ => (p, p),
                };
                let s = &mut d.sels[d.primary];
                if pa < a {
                    s.anchor = b;
                    s.head = pa;
                } else {
                    s.anchor = a;
                    s.head = pb.max(b);
                }
                s.goal = None;
                // Dragging past the top or bottom scrolls.
                if row == 0 {
                    d.top = d.top.saturating_sub(1);
                } else if row + 1 >= self.rows {
                    d.top = (d.top + 1).min(d.buf.line_count().saturating_sub(1));
                }
            }
            MouseKind::Release => self.drag = None,
            _ => {}
        }
    }
}

thread_local! {
    /// The last find query (⌘G repeats it).
    static LAST_QUERY: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// `~/x` and relative paths made absolute.
fn expand(text: &str, root: &Path) -> PathBuf {
    if let Some(rest) = text.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    let p = PathBuf::from(text);
    if p.is_absolute() { p } else { root.join(p) }
}

/// Folders the finder never lists.
const SKIP: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    "dist",
    "build",
    ".next",
    ".cache",
    ".idea",
    ".vscode",
    "DerivedData",
    ".build",
    "Pods",
];

/// The files of a project, sorted. Of the home folder only what lies in
/// it: a walk would read everything there is and make macOS ask about
/// Documents, Desktop and the rest.
pub(crate) fn project_files(root: &Path) -> Vec<String> {
    let above_home = dirs::home_dir().is_some_and(|h| h.starts_with(root));
    let mut out = Vec::new();
    walk(root, root, &mut out, if above_home { DEEPEST } else { 0 });
    out.sort();
    out
}

const DEEPEST: usize = 12;

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>, depth: usize) {
    if depth > DEEPEST || out.len() >= 30_000 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            if name.starts_with('.') && name != ".github" || SKIP.contains(&name.as_str()) {
                continue;
            }
            walk(root, &e.path(), out, depth + 1);
        } else if t.is_file() || t.is_symlink() {
            if name == ".DS_Store" {
                continue;
            }
            if let Ok(rel) = e.path().strip_prefix(root) {
                out.push(rel.to_string_lossy().into_owned());
            }
        }
    }
}

/// Text case conversions (Zed's "convert to ..." commands).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    Upper,
    Lower,
    Title,
    Snake,
    Kebab,
    Camel,
    Pascal,
}

/// Words of an identifier or phrase: splits at `_`, `-`, spaces and
/// lower-to-upper steps (`fooBar` -> foo, Bar).
fn ident_words(s: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in s.chars() {
        if c == '_' || c == '-' || c.is_whitespace() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        cur.push(c);
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

fn capitalized(w: &str) -> String {
    let mut c = w.chars();
    match c.next() {
        Some(f) => f
            .to_uppercase()
            .chain(c.flat_map(char::to_lowercase))
            .collect(),
        None => String::new(),
    }
}

pub fn convert_case(s: &str, case: Case) -> String {
    match case {
        Case::Upper => s.to_uppercase(),
        Case::Lower => s.to_lowercase(),
        // Title keeps the spacing of a phrase.
        Case::Title => {
            let mut out = String::new();
            let mut start = true;
            for c in s.chars() {
                if start && c.is_alphabetic() {
                    out.extend(c.to_uppercase());
                    start = false;
                } else {
                    if c.is_whitespace() {
                        start = true;
                    }
                    out.extend(c.to_lowercase());
                }
            }
            out
        }
        Case::Snake | Case::Kebab | Case::Camel | Case::Pascal => {
            // Only an identifier-like run is rewritten; leading and
            // trailing spaces stay.
            let lead: String = s.chars().take_while(|c| c.is_whitespace()).collect();
            let trail: String = s.chars().rev().take_while(|c| c.is_whitespace()).collect();
            let words = ident_words(s);
            let lower: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
            let body = match case {
                Case::Snake => lower.join("_"),
                Case::Kebab => lower.join("-"),
                Case::Camel => lower
                    .iter()
                    .enumerate()
                    .map(|(i, w)| if i == 0 { w.clone() } else { capitalized(w) })
                    .collect(),
                _ => lower.iter().map(|w| capitalized(w)).collect(),
            };
            if body.is_empty() {
                return s.to_string();
            }
            format!("{lead}{body}{}", trail.chars().rev().collect::<String>())
        }
    }
}

/// How lines are reordered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineOrder {
    Sort,
    SortNoCase,
    Reverse,
    Unique,
}

fn is_open(c: char) -> bool {
    matches!(c, '(' | '[' | '{')
}

fn closer_of(c: char) -> char {
    match c {
        '(' => ')',
        '[' => ']',
        _ => '}',
    }
}

impl Doc {
    /// Notes the main cursor before a jump (Go Back returns there).
    fn remember(&mut self) {
        let h = self.head();
        if self.back.last() != Some(&h) {
            self.back.push(h);
            if self.back.len() > 100 {
                self.back.remove(0);
            }
        }
        self.ahead.clear();
    }

    /// ⌘K ⌘D: the main selection moves on to the next occurrence instead
    /// of adding it.
    pub fn skip_next(&mut self) {
        let old = self.sels[self.primary];
        if old.is_empty() {
            self.select_next();
            return;
        }
        if self.select_next() && self.sels.len() > 1 {
            let next = self.sels[self.primary];
            self.sels.retain(|s| *s != old);
            self.primary = self.sels.iter().position(|s| *s == next).unwrap_or(0);
        }
    }

    /// The bracket matching the one at `p` (either side).
    fn bracket_match(&self, p: Pos) -> Option<Pos> {
        let c = self.buf.char_at(p)?;
        let (open, close, fwd) = match c {
            '(' | '[' | '{' => (c, closer_of(c), true),
            ')' => ('(', ')', false),
            ']' => ('[', ']', false),
            '}' => ('{', '}', false),
            _ => return None,
        };
        let mut depth = 0i32;
        let mut q = p;
        for _ in 0..200_000 {
            let ch = self.buf.char_at(q)?;
            if ch == open {
                depth += if fwd { 1 } else { -1 };
            } else if ch == close {
                depth += if fwd { -1 } else { 1 };
            }
            if depth == 0 {
                return Some(q);
            }
            let next = if fwd { self.right(q) } else { self.left(q) };
            if next == q {
                return None;
            }
            q = next;
        }
        None
    }

    /// The nearest bracket pair around `[a, b)`: (open, close) positions.
    fn enclosing(&self, a: Pos, b: Pos) -> Option<(Pos, Pos)> {
        let mut q = a;
        // Closers met on the way left that still need their opener.
        let mut waiting: Vec<char> = Vec::new();
        for _ in 0..200_000 {
            let prev = self.left(q);
            if prev == q {
                return None;
            }
            q = prev;
            let Some(c) = self.buf.char_at(q) else {
                continue;
            };
            if matches!(c, ')' | ']' | '}') {
                waiting.push(c);
            } else if is_open(c) {
                if waiting.last() == Some(&closer_of(c)) {
                    waiting.pop();
                } else if waiting.is_empty() {
                    let close = self.bracket_match(q)?;
                    if close >= b {
                        return Some((q, close));
                    }
                }
            }
        }
        None
    }

    /// Ctrl+M: the cursors jump to the matching bracket, or to the
    /// bracket of the pair they're in (Zed's move to enclosing bracket).
    pub fn go_to_bracket(&mut self, extend: bool) {
        self.motion(extend, |d, s| {
            let h = s.head;
            let at = |p: Pos| d.bracket_match(p);
            let to = at(h)
                .or_else(|| {
                    (h.col > 0)
                        .then(|| at(Pos::new(h.line, h.col - 1)))
                        .flatten()
                })
                .or_else(|| d.enclosing(h, h).map(|(_, close)| close));
            (to.unwrap_or(h), None)
        });
    }

    /// The next bigger range around `[a, b)`: word, inside quotes, inside
    /// brackets, with the brackets, the lines, everything.
    fn grow(&self, a: Pos, b: Pos) -> (Pos, Pos) {
        let bigger = |x: Pos, y: Pos| x <= a && y >= b && (x, y) != (a, b);
        if a == b {
            let (x, y) = Doc::word_at_static(&self.buf, a);
            if x != y {
                return (x, y);
            }
        }
        // Inside quotes on this line.
        if a.line == b.line {
            let line: Vec<char> = self.buf.line(a.line).chars().collect();
            for q in ['"', '\'', '`'] {
                let left = (0..a.col.min(line.len())).rev().find(|&i| line[i] == q);
                let right = (b.col..line.len()).find(|&i| line[i] == q);
                if let (Some(l), Some(r)) = (left, right) {
                    // An odd count of quotes before = inside a string.
                    let before = line[..l].iter().filter(|&&c| c == q).count();
                    if before % 2 == 0 {
                        let inner = (Pos::new(a.line, l + 1), Pos::new(a.line, r));
                        if bigger(inner.0, inner.1) {
                            return inner;
                        }
                        let outer = (Pos::new(a.line, l), Pos::new(a.line, r + 1));
                        if bigger(outer.0, outer.1) {
                            return outer;
                        }
                    }
                }
            }
        }
        if let Some((open, close)) = self.enclosing(a, b) {
            let inner = (self.right(open), close);
            if bigger(inner.0, inner.1) {
                return inner;
            }
            return (open, self.right(close));
        }
        // Around a pair right at the selection's edges.
        if let (Some(o), Some(c)) = (self.buf.char_before(a), self.buf.char_at(b))
            && is_open(o)
            && c == closer_of(o)
        {
            return (self.left(a), self.right(b));
        }
        let lines = (
            Pos::new(a.line, 0),
            Pos::new(b.line, self.buf.line_len(b.line)),
        );
        if bigger(lines.0, lines.1) {
            return lines;
        }
        let last = self.buf.line_count() - 1;
        (Pos::new(0, 0), Pos::new(last, self.buf.line_len(last)))
    }

    /// Ctrl+Shift+→: every selection grows to the next bigger range.
    pub fn expand_selection(&mut self) {
        self.buf.break_merge();
        let grown: Vec<Sel> = self
            .sels
            .iter()
            .map(|s| {
                let (a, b) = self.grow(s.start(), s.end());
                Sel {
                    anchor: a,
                    head: b,
                    goal: None,
                }
            })
            .collect();
        self.sels = grown;
        self.normalize();
    }

    /// Ctrl+J: each selection's lines (or a cursor's line and the next)
    /// joined into one, separated by a space.
    pub fn join_lines(&mut self) {
        let n = self.buf.line_count();
        self.change(Kind::Other, |d, s| {
            let a = s.start().line;
            let mut b = s.end().line;
            if s.is_empty() || b == a {
                b = a + 1;
            }
            if b >= n {
                return None;
            }
            let first = d.buf.line(a).trim_end().to_string();
            let mut text = first.clone();
            for l in a + 1..=b {
                let t = d.buf.line(l).trim();
                if t.is_empty() {
                    continue;
                }
                if !text.is_empty() && !text.ends_with(' ') {
                    text.push(' ');
                }
                text.push_str(t);
            }
            let at = first.chars().count();
            Some((
                Edit {
                    start: Pos::new(a, 0),
                    end: Pos::new(b, d.buf.line_len(b)),
                    text,
                },
                After::At(at),
            ))
        });
    }

    /// Ctrl+T: swaps the characters around each cursor (at a line's end,
    /// the last two).
    pub fn transpose(&mut self) {
        self.change(Kind::Other, |d, s| {
            if !s.is_empty() {
                return None;
            }
            let h = s.head;
            let len = d.buf.line_len(h.line);
            if len < 2 || h.col == 0 {
                return None;
            }
            let col = h.col.min(len - 1);
            let line: Vec<char> = d.buf.line(h.line).chars().collect();
            let text: String = [line[col], line[col - 1]].iter().collect();
            Some((
                Edit {
                    start: Pos::new(h.line, col - 1),
                    end: Pos::new(h.line, col + 1),
                    text,
                },
                After::End,
            ))
        });
    }

    /// Converts each selection (or the word at a cursor), keeping it
    /// selected.
    pub fn convert(&mut self, case: Case) {
        self.change(Kind::Other, |d, s| {
            let (a, b) = if s.is_empty() {
                Doc::word_at_static(&d.buf, s.head)
            } else {
                (s.start(), s.end())
            };
            if a == b {
                return None;
            }
            let old = d.buf.slice(a, b);
            let text = if a.line == b.line {
                convert_case(&old, case)
            } else {
                // Line by line, so identifiers never join across lines.
                old.split('\n')
                    .map(|l| convert_case(l, case))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            if text == old {
                return None;
            }
            Some((
                Edit {
                    start: a,
                    end: b,
                    text,
                },
                After::Select,
            ))
        });
    }

    /// Sorts, reverses or dedups the selected lines (a cursor alone: the
    /// whole file).
    pub fn reorder_lines(&mut self, how: LineOrder) {
        let whole = self.sels.len() == 1 && self.sels[0].start().line == self.sels[0].end().line;
        if whole {
            let last = self.buf.line_count() - 1;
            let keep = self.sels.clone();
            self.sels = vec![Sel {
                anchor: Pos::new(0, 0),
                head: Pos::new(last, self.buf.line_len(last)),
                goal: None,
            }];
            self.reorder_blocks(how);
            self.sels = keep
                .into_iter()
                .map(|s| Sel::at(self.buf.clamp(s.head)))
                .collect();
            self.primary = 0;
            self.normalize();
            return;
        }
        self.reorder_blocks(how);
    }

    fn reorder_blocks(&mut self, how: LineOrder) {
        self.change_lines(|d, a, b| {
            let mut lines: Vec<String> = (a..=b).map(|l| d.buf.line(l).to_string()).collect();
            let before = lines.clone();
            match how {
                LineOrder::Sort => lines.sort(),
                LineOrder::SortNoCase => lines.sort_by_key(|l| l.to_lowercase()),
                LineOrder::Reverse => lines.reverse(),
                LineOrder::Unique => {
                    let mut seen = std::collections::HashSet::new();
                    lines.retain(|l| seen.insert(l.clone()));
                }
            }
            (lines != before).then_some((a, b, lines, 0))
        });
    }

    /// Removes spaces and tabs at line ends (not on lines a cursor sits
    /// at the end of: that's typing in progress) and makes sure the file
    /// ends with a newline. One undo step; false = nothing to do.
    pub fn tidy(&mut self, trim: bool, final_newline: bool) -> bool {
        let busy: Vec<usize> = self
            .sels
            .iter()
            .filter(|s| s.is_empty() && s.head.col == self.buf.line_len(s.head.line))
            .map(|s| s.head.line)
            .collect();
        self.tidy_but(&busy, trim, final_newline)
    }

    /// `tidy` that leaves the spaces at the end of the lines `busy`.
    fn tidy_but(&mut self, busy: &[usize], trim: bool, final_newline: bool) -> bool {
        let mut edits = Vec::new();
        let n = self.buf.line_count();
        for l in 0..n {
            if !trim || busy.contains(&l) {
                continue;
            }
            let line = self.buf.line(l);
            let kept = line.trim_end_matches([' ', '\t']).chars().count();
            let len = line.chars().count();
            if kept < len {
                edits.push(Edit {
                    start: Pos::new(l, kept),
                    end: Pos::new(l, len),
                    text: String::new(),
                });
            }
        }
        let last = n - 1;
        if final_newline && !(n == 1 && self.buf.line_len(0) == 0) && self.buf.line_len(last) > 0 {
            let end = Pos::new(last, self.buf.line_len(last));
            match edits.last_mut() {
                // That line's trailing spaces go too: one edit.
                Some(e) if e.start.line == last => e.text.push('\n'),
                _ => edits.push(Edit {
                    start: end,
                    end,
                    text: "\n".into(),
                }),
            }
        }
        if edits.is_empty() {
            return false;
        }
        let before = self.pairs();
        self.buf.edit(&edits, before, Kind::Other);
        let sels: Vec<Sel> = self
            .sels
            .iter()
            .map(|s| Sel {
                anchor: self.buf.clamp(s.anchor),
                head: self.buf.clamp(s.head),
                goal: None,
            })
            .collect();
        self.sels = sels;
        self.normalize();
        self.buf.seal(self.pairs());
        true
    }

    /// Lines that start a definition (functions, types, headings), for
    /// Go to Symbol: (line, text).
    pub fn symbols(&self) -> Vec<(usize, String)> {
        const STARTS: &[&str] = &[
            "fn ",
            "pub fn ",
            "pub(crate) fn ",
            "async fn ",
            "pub async fn ",
            "struct ",
            "pub struct ",
            "enum ",
            "pub enum ",
            "trait ",
            "pub trait ",
            "impl ",
            "impl<",
            "mod ",
            "pub mod ",
            "type ",
            "pub type ",
            "macro_rules!",
            "def ",
            "async def ",
            "class ",
            "function ",
            "async function ",
            "export ",
            "interface ",
            "func ",
            "const ",
            "pub const ",
            "static ",
            "pub static ",
            "let ",
            "var ",
        ];
        let markdown = self.lang.name == "Markdown";
        let mut out = Vec::new();
        for (l, line) in self.buf.lines.iter().enumerate() {
            let t = line.trim_start();
            let depth = line.len() - t.len();
            let hit = if markdown {
                t.starts_with('#')
            } else {
                // Definitions near the top level; `let`/`var` only at it.
                depth <= 8
                    && STARTS.iter().any(|s| t.starts_with(s))
                    && !(depth > 0 && (t.starts_with("let ") || t.starts_with("var ")))
            };
            if hit {
                let text: String = t
                    .trim_end_matches(['{', ' ', ':'])
                    .chars()
                    .take(120)
                    .collect();
                out.push((l, text));
            }
        }
        out
    }
}

#[cfg(test)]
impl Doc {
    fn replace_all_preview(&self, q: &str) -> usize {
        self.find_all(q, false).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Clip(String);
    impl Clipboard for Clip {
        fn get(&mut self) -> String {
            self.0.clone()
        }
        fn set(&mut self, t: &str) {
            self.0 = t.into();
        }
    }

    fn ed(text: &str) -> Editor {
        let mut e = Editor::new(
            vec![Doc::new(Some("/tmp/x.rs".into()), text)],
            "/tmp".into(),
            Box::new(Clip(String::new())),
        );
        e.rows = 20;
        e.cols = 80;
        e
    }

    fn press(e: &mut Editor, key: K, mods: u8) {
        e.key(&Key {
            key,
            mods,
            text: None,
        });
    }

    fn typ(e: &mut Editor, s: &str) {
        for c in s.chars() {
            let key = match c {
                '\n' => K::Enter,
                c => K::Char(c),
            };
            e.key(&Key {
                key,
                mods: 0,
                text: (c != '\n').then(|| c.to_string()),
            });
        }
    }

    fn cursor(e: &Editor) -> (usize, usize) {
        let h = e.doc_ref().head();
        (h.line, h.col)
    }

    fn text(e: &Editor) -> String {
        e.doc_ref().buf.text()
    }

    #[test]
    fn types_with_pairs_and_indents() {
        let mut e = ed("");
        typ(&mut e, "fn main() {\nlet x = (1");
        assert_eq!(text(&e), "fn main() {\n    let x = (1)\n}");
        typ(&mut e, ")");
        assert_eq!(
            text(&e),
            "fn main() {\n    let x = (1)\n}",
            "steps over the closer"
        );
        assert_eq!(cursor(&e), (1, 15));
        press(&mut e, K::Backspace, 0);
        typ(&mut e, ")");
        assert_eq!(text(&e), "fn main() {\n    let x = (1)\n}");
        // Undo takes back the typing.
        press(&mut e, K::Char('z'), m::SUPER);
        assert!(text(&e).len() < 30);
    }

    #[test]
    fn word_moves_like_macos() {
        let mut e = ed("let foo_bar = baz(1);");
        press(&mut e, K::Right, m::ALT);
        assert_eq!(cursor(&e), (0, 3));
        press(&mut e, K::Right, m::ALT);
        assert_eq!(cursor(&e), (0, 11));
        press(&mut e, K::Right, m::ALT);
        assert_eq!(cursor(&e), (0, 13));
        press(&mut e, K::Left, m::ALT | m::SHIFT);
        assert_eq!(e.doc_ref().sels[0].anchor, Pos::new(0, 13));
        assert_eq!(cursor(&e), (0, 12));
        press(&mut e, K::Backspace, m::ALT);
        assert_eq!(text(&e), "let foo_bar  baz(1);", "deletes the selection");
    }

    #[test]
    fn cmd_d_adds_next_occurrences_and_types_at_all() {
        let mut e = ed("a x a y a");
        press(&mut e, K::Char('d'), m::SUPER);
        assert_eq!(e.doc_ref().sels.len(), 1);
        press(&mut e, K::Char('d'), m::SUPER);
        press(&mut e, K::Char('d'), m::SUPER);
        assert_eq!(e.doc_ref().sels.len(), 3);
        typ(&mut e, "bb");
        assert_eq!(text(&e), "bb x bb y bb");
        press(&mut e, K::Esc, 0);
        assert_eq!(e.doc_ref().sels.len(), 1);
        press(&mut e, K::Char('z'), m::SUPER);
        assert_eq!(text(&e), "a x a y a");
    }

    #[test]
    fn line_moves_duplicates_and_deletes() {
        let mut e = ed("one\ntwo\nthree");
        press(&mut e, K::Down, m::ALT);
        assert_eq!(text(&e), "two\none\nthree");
        assert_eq!(cursor(&e), (1, 0));
        press(&mut e, K::Down, m::ALT | m::SHIFT);
        assert_eq!(text(&e), "two\none\none\nthree");
        assert_eq!(cursor(&e).0, 2);
        press(&mut e, K::Char('k'), m::SUPER | m::SHIFT);
        assert_eq!(text(&e), "two\none\nthree");
        press(&mut e, K::Char('z'), m::SUPER);
        assert_eq!(text(&e), "two\none\none\nthree");
    }

    #[test]
    fn comments_and_indents_lines() {
        let mut e = ed("    a();\n    b();");
        press(&mut e, K::Char('a'), m::SUPER);
        press(&mut e, K::Char('/'), m::SUPER);
        assert_eq!(text(&e), "    // a();\n    // b();");
        press(&mut e, K::Char('/'), m::SUPER);
        assert_eq!(text(&e), "    a();\n    b();");
        press(&mut e, K::Char(']'), m::SUPER);
        assert_eq!(text(&e), "        a();\n        b();");
        press(&mut e, K::Tab, m::SHIFT);
        assert_eq!(text(&e), "    a();\n    b();");
    }

    #[test]
    fn copies_code_with_its_file_and_lines() {
        assert_eq!(
            context_copy("src/a.md", 3, 4, "x ```` y\nz\n", "Markdown"),
            "File: src/a.md\nLines: 3-4\n`````markdown\nx ```` y\nz\n`````\n"
        );
        let mut e = Editor::new(
            vec![Doc::new(
                Some("/tmp/proj/src/main.rs".into()),
                "fn a() {}\nfn b() {}\nfn c() {}",
            )],
            "/tmp/proj".into(),
            Box::new(Clip(String::new())),
        );
        press(&mut e, K::Down, 0);
        press(&mut e, K::Down, m::SHIFT);
        press(&mut e, K::Char('k'), m::SUPER);
        press(&mut e, K::Char('c'), m::SUPER);
        assert_eq!(
            e.clipboard.get(),
            "File: src/main.rs\nLine: 2\n```rust\nfn b() {}\n```\n"
        );
        // ⌘> hands it to the window, which asks for whom.
        press(&mut e, K::Char('.'), m::SUPER | m::SHIFT);
        let asked = e.ask.take().unwrap();
        assert_eq!(asked, "offer_to_agent:src/main.rs:2\nfn b() {}\n");
        press(&mut e, K::Up, 0);
        press(&mut e, K::Up, 0);
        press(&mut e, K::Down, m::SHIFT);
        press(&mut e, K::Down, m::SHIFT);
        press(&mut e, K::Char('.'), m::SUPER | m::SHIFT);
        let asked = e.ask.take().unwrap();
        assert_eq!(
            asked,
            "offer_to_agent:src/main.rs:1-2\nfn a() {}\nfn b() {}\n"
        );
    }

    #[test]
    fn block_comments_for_markup() {
        let mut e = Editor::new(
            vec![Doc::new(Some("/tmp/a.html".into()), "  <b>x</b>")],
            "/tmp".into(),
            Box::new(Clip(String::new())),
        );
        press(&mut e, K::Char('/'), m::SUPER);
        assert_eq!(text(&e), "  <!-- <b>x</b> -->");
        press(&mut e, K::Char('/'), m::SUPER);
        assert_eq!(text(&e), "  <b>x</b>");
    }

    #[test]
    fn copy_cut_paste_lines_and_selections() {
        let mut e = ed("alpha\nbeta");
        press(&mut e, K::Char('c'), m::SUPER);
        press(&mut e, K::Down, 0);
        press(&mut e, K::Char('v'), m::SUPER);
        assert_eq!(text(&e), "alpha\nalpha\nbeta", "a line copy pastes above");
        assert_eq!(cursor(&e), (2, 0), "the cursor stays on its line");
        press(&mut e, K::Char('x'), m::SUPER);
        assert_eq!(
            text(&e),
            "alpha\nalpha",
            "⌘X without a selection cuts the line"
        );
        assert_eq!(e.clipboard.get(), "beta\n");
        // A selection: copied as it is.
        press(&mut e, K::Up, 0);
        press(&mut e, K::Right, m::SUPER | m::SHIFT);
        press(&mut e, K::Char('c'), m::SUPER);
        assert_eq!(e.clipboard.get(), "alpha");
    }

    #[test]
    fn find_replace_and_goto() {
        let mut e = ed("foo bar foo\nFoo");
        press(&mut e, K::Char('f'), m::SUPER);
        typ(&mut e, "foo");
        assert_eq!(e.doc_ref().sels[0].start(), Pos::new(0, 0));
        press(&mut e, K::Enter, 0);
        assert_eq!(e.doc_ref().sels[0].start(), Pos::new(0, 8));
        press(&mut e, K::Enter, 0);
        assert_eq!(e.doc_ref().sels[0].start(), Pos::new(1, 0), "smart case");
        press(&mut e, K::Esc, 0);
        assert!(e.prompt.is_none());
        assert_eq!(e.doc_ref().replace_all_preview("foo"), 3);
        e.prompt = Some(Prompt::Find {
            query: Field::with("foo"),
            replace: Some(Field::with("x")),
            on_replace: true,
            origin: Pos::default(),
        });
        press(&mut e, K::Enter, m::SUPER);
        assert_eq!(text(&e), "x bar x\nx");
        press(&mut e, K::Esc, 0);
        press(&mut e, K::Char('g'), m::CTRL);
        typ(&mut e, "2");
        press(&mut e, K::Enter, 0);
        assert_eq!(cursor(&e), (1, 0));
    }

    #[test]
    fn mouse_clicks_select() {
        let mut e = ed("hello world\nsecond");
        e.gutter = 4;
        e.mouse(MouseKind::Press, 4 + 7, 0, 0);
        e.mouse(MouseKind::Release, 4 + 7, 0, 0);
        assert_eq!(cursor(&e), (0, 7));
        e.mouse(MouseKind::Press, 4 + 7, 0, 0);
        let s = e.doc_ref().sels[0];
        assert_eq!(
            (s.start(), s.end()),
            (Pos::new(0, 6), Pos::new(0, 11)),
            "double click: word"
        );
        e.mouse(MouseKind::Press, 4 + 2, 1, m::ALT);
        assert_eq!(e.doc_ref().sels.len(), 2, "⌥-click adds a cursor");
    }

    #[test]
    fn saves_atomically_and_keeps_crlf() {
        let dir = std::env::temp_dir().join(format!("ring-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.txt");
        std::fs::write(&f, "one\r\ntwo\r\n").unwrap();
        let mut d = Doc::open(&f).unwrap();
        assert!(d.crlf);
        d.type_text("X");
        assert!(d.buf.modified());
        d.save().unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "Xone\r\ntwo\r\n");
        assert!(!d.buf.modified());
        let _ = std::fs::remove_dir_all(dir);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ring-edit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn saving_a_renamed_file_follows_its_new_name() {
        // Files → Rename while the file is open, then ⌘S.
        let dir = scratch("renamed");
        let old = dir.join("образец copy.txt");
        let new = dir.join("образец copy.txt.renamed");
        std::fs::write(&old, "one\n").unwrap();
        let mut d = Doc::open(&old).unwrap();
        d.save().unwrap(); // a save makes a new file: its id must follow
        std::fs::rename(&old, &new).unwrap();
        d.sels = vec![Sel::at(Pos::new(1, 0))];
        d.type_text("two\n");
        d.save().unwrap();
        assert!(!old.exists(), "the old name must not come back");
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "one\ntwo\n");
        assert_eq!(d.path.as_deref(), Some(new.as_path()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn saving_a_deleted_file_warns_first() {
        let dir = scratch("deleted");
        let f = dir.join("a.txt");
        std::fs::write(&f, "one\n").unwrap();
        let mut d = Doc::open(&f).unwrap();
        std::fs::remove_file(&f).unwrap();
        d.type_text("X");
        let e = d.save().unwrap_err();
        assert!(e.contains("moved or deleted"), "{e}");
        assert!(!f.exists());
        d.save().unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "Xone\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    fn disk(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    #[test]
    fn a_new_file_under_the_old_name_is_left_alone() {
        // Rename A → B, make another A, ⌘S before the poll sees it.
        let dir = scratch("reused");
        let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
        std::fs::write(&a, "one\n").unwrap();
        let mut d = Doc::open(&a).unwrap();
        std::fs::rename(&a, &b).unwrap();
        std::fs::write(&a, "other\n").unwrap();
        d.type_text("X");
        d.save().unwrap();
        assert_eq!(disk(&a), "other\n");
        assert_eq!(disk(&b), "Xone\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_replaced_or_new_file_is_only_overwritten_after_a_warning() {
        let dir = scratch("replaced");
        let a = dir.join("a.txt");
        std::fs::write(&a, "one\n").unwrap();
        let mut d = Doc::open(&a).unwrap();
        std::fs::remove_file(&a).unwrap();
        std::fs::write(&a, "other\n").unwrap();
        d.type_text("X");
        let e = d.save().unwrap_err();
        assert!(e.contains("changed on disk"), "{e}");
        assert_eq!(disk(&a), "other\n");
        d.save().unwrap();
        assert_eq!(disk(&a), "Xone\n");
        // Opened before it existed, made meanwhile by someone else.
        let n = dir.join("new.txt");
        let mut d = Doc::open(&n).unwrap();
        d.type_text("mine");
        std::fs::write(&n, "theirs\n").unwrap();
        let e = d.save().unwrap_err();
        assert!(e.contains("now exists"), "{e}");
        assert_eq!(disk(&n), "theirs\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn other_names_of_a_deleted_file_are_not_written() {
        let dir = scratch("aliases");
        // A hard link: its other name is not a rename.
        let (a, c) = (dir.join("a.txt"), dir.join("c.txt"));
        std::fs::write(&c, "one\n").unwrap();
        std::fs::hard_link(&c, &a).unwrap();
        let mut d = Doc::open(&a).unwrap();
        std::fs::remove_file(&a).unwrap();
        d.type_text("X");
        assert!(d.save().unwrap_err().contains("moved or deleted"));
        assert_eq!(disk(&c), "one\n");
        // A link removed: not its target.
        let (l, t) = (dir.join("link.txt"), dir.join("target.txt"));
        std::fs::write(&t, "one\n").unwrap();
        std::os::unix::fs::symlink(&t, &l).unwrap();
        let mut d = Doc::open(&l).unwrap();
        std::fs::remove_file(&l).unwrap();
        d.type_text("X");
        assert!(d.save().unwrap_err().contains("moved or deleted"));
        assert_eq!(disk(&t), "one\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_renamed_link_stays_a_link() {
        let dir = scratch("link-renamed");
        let (l, t, l2) = (dir.join("l.txt"), dir.join("t.txt"), dir.join("l2.txt"));
        std::fs::write(&t, "one\n").unwrap();
        std::os::unix::fs::symlink(&t, &l).unwrap();
        let mut d = Doc::open(&l).unwrap();
        std::fs::rename(&l, &l2).unwrap();
        d.type_text("X");
        d.save().unwrap();
        assert_eq!(d.path.as_deref(), Some(l2.as_path()));
        assert!(std::fs::symlink_metadata(&l2).unwrap().is_symlink());
        assert_eq!(disk(&t), "Xone\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_rename_to_markdown_keeps_hard_breaks_when_saved_at_once() {
        let dir = scratch("md");
        let (a, b) = (dir.join("a.txt"), dir.join("b.md"));
        std::fs::write(&a, "").unwrap();
        let mut e = Editor::new(
            vec![Doc::open(&a).unwrap()],
            dir.clone(),
            Box::new(Clip(String::new())),
        );
        e.doc().type_text("line  \nnext");
        std::fs::rename(&a, &b).unwrap();
        e.run_command("save");
        assert_eq!(disk(&b), "line  \nnext\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn text_problems() {
        assert_eq!(text_problem(b"test\n"), None);
        assert_eq!(text_problem(b"\xfftest\n"), Some("not UTF-8 text"));
        assert_eq!(text_problem(b"a\0b"), Some("a binary file"));
    }

    fn select(e: &mut Editor, a: (usize, usize), b: (usize, usize)) {
        e.doc().sels = vec![Sel {
            anchor: Pos::new(a.0, a.1),
            head: Pos::new(b.0, b.1),
            goal: None,
        }];
    }

    #[test]
    fn moving_a_whole_line_selection_keeps_it() {
        let mut e = ed("one\ntwo\nthree\nfour\n");
        e.doc().sels = vec![Sel::at(Pos::new(2, 0))];
        press(&mut e, K::Char('l'), m::SUPER);
        press(&mut e, K::Up, m::ALT);
        typ(&mut e, "Z");
        assert_eq!(text(&e), "one\nZtwo\nfour\n");
        let mut e = ed("one\ntwo\nthree\nfour\n");
        e.doc().sels = vec![Sel::at(Pos::new(1, 0))];
        press(&mut e, K::Char('l'), m::SUPER);
        press(&mut e, K::Down, m::ALT);
        typ(&mut e, "Z");
        assert_eq!(text(&e), "one\nthree\nZfour\n");
        // Copying a line up keeps the selection on the upper copy.
        let mut e = ed("one\ntwo\n");
        e.doc().sels = vec![Sel::at(Pos::new(0, 0))];
        press(&mut e, K::Char('l'), m::SUPER);
        press(&mut e, K::Up, m::ALT | m::SHIFT);
        typ(&mut e, "Z");
        assert_eq!(text(&e), "Zone\ntwo\n");
    }

    #[test]
    fn indent_moves_columns_by_what_changed() {
        let mut e = ed("one\ntwo\nthree");
        select(&mut e, (0, 0), (2, 0));
        press(&mut e, K::Char(']'), m::SUPER);
        assert_eq!(text(&e), "    one\n    two\nthree");
        let s = e.doc_ref().sels[0];
        assert_eq!((s.start(), s.end()), (Pos::new(0, 0), Pos::new(2, 0)));
        let mut e = ed(" b cde");
        e.doc().sels = vec![Sel::at(Pos::new(0, 6))];
        press(&mut e, K::Tab, m::SHIFT);
        typ(&mut e, "Z");
        assert_eq!(text(&e), "b cdeZ");
        // A cursor inside the indent stays at the line start.
        let mut e = ed("    x");
        e.doc().sels = vec![Sel::at(Pos::new(0, 2))];
        press(&mut e, K::Char('['), m::SUPER);
        assert_eq!(cursor(&e), (0, 0));
    }

    #[test]
    fn ctrl_q_quits_with_a_prompt_open() {
        let mut e = ed("x");
        press(&mut e, K::Char('f'), m::SUPER);
        press(&mut e, K::Char('q'), m::CTRL);
        assert!(e.quit);
    }

    #[test]
    fn cmd_enter_in_plain_find_replaces_nothing() {
        let mut e = ed("foo bar foo\nfoo");
        press(&mut e, K::Char('f'), m::SUPER);
        typ(&mut e, "foo");
        press(&mut e, K::Enter, m::SUPER);
        assert_eq!(text(&e), "foo bar foo\nfoo");
    }

    #[test]
    fn close_file_asks_once_then_closes() {
        let mut e = Editor::new(
            vec![
                Doc::new(Some("/tmp/a.rs".into()), "a"),
                Doc::new(Some("/tmp/b.rs".into()), "b"),
            ],
            "/tmp".into(),
            Box::new(Clip(String::new())),
        );
        typ(&mut e, "x");
        press(&mut e, K::Char('w'), m::CTRL | m::SHIFT);
        assert_eq!(e.docs.len(), 2, "asks first");
        press(&mut e, K::Char('w'), m::CTRL | m::SHIFT);
        assert_eq!(e.docs.len(), 1);
    }

    #[test]
    fn save_as_asks_before_overwriting_and_keeps_the_path_on_failure() {
        let dir = std::env::temp_dir().join(format!("ring-saveas-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("old.txt");
        let other = dir.join("other.txt");
        std::fs::write(&old, "mine").unwrap();
        std::fs::write(&other, "keep me").unwrap();
        let mut e = Editor::new(
            vec![Doc::open(&old).unwrap()],
            dir.clone(),
            Box::new(Clip(String::new())),
        );
        e.prompt = Some(Prompt::SaveAs(Field::default()));
        typ(&mut e, "other.txt");
        press(&mut e, K::Enter, 0);
        assert_eq!(
            std::fs::read_to_string(&other).unwrap(),
            "keep me",
            "asks first"
        );
        press(&mut e, K::Enter, 0);
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "mine");
        // A save that fails leaves the file's path as it was.
        e.prompt = Some(Prompt::SaveAs(Field::default()));
        typ(&mut e, "no/such/dir.txt");
        press(&mut e, K::Enter, 0);
        assert_eq!(e.doc_ref().path.as_deref(), Some(other.as_path()));
        assert!(e.prompt.is_some(), "stays open to fix the name");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn saving_through_a_link_writes_its_target() {
        let dir = std::env::temp_dir().join(format!("ring-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let real = dir.join("real.txt");
        let link = dir.join("link.txt");
        std::fs::write(&real, "a\n").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut d = Doc::open(&link).unwrap();
        d.type_text("X");
        d.save().unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "Xa\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pasted_windows_line_ends_become_plain() {
        let mut e = ed("");
        e.clipboard = Box::new(Clip("a\r\nb\rc".into()));
        press(&mut e, K::Char('v'), m::SUPER);
        assert_eq!(text(&e), "a\nb\nc");
    }

    #[test]
    fn combining_marks_take_no_column() {
        assert_eq!(display_col("e\u{301}x", 3, 4), 2);
        assert_eq!(char_w('\u{1}', 0, 4), 1, "controls draw as one cell");
    }

    fn at(e: &mut Editor, line: usize, col: usize) {
        e.doc().sels = vec![Sel::at(Pos::new(line, col))];
        e.doc().primary = 0;
    }

    fn selected(e: &Editor) -> String {
        let d = e.doc_ref();
        let s = d.sels[d.primary];
        d.buf.slice(s.start(), s.end())
    }

    #[test]
    fn case_conversions() {
        assert_eq!(convert_case("fooBarBaz", Case::Snake), "foo_bar_baz");
        assert_eq!(convert_case("foo_bar", Case::Camel), "fooBar");
        assert_eq!(convert_case("foo-bar", Case::Pascal), "FooBar");
        assert_eq!(convert_case("FooBar", Case::Kebab), "foo-bar");
        assert_eq!(
            convert_case("hello wide world", Case::Title),
            "Hello Wide World"
        );
        assert_eq!(convert_case("abc", Case::Upper), "ABC");
        let mut e = ed("let my_var = 1;");
        at(&mut e, 0, 6);
        press(&mut e, K::Char('k'), m::SUPER);
        press(&mut e, K::Char('u'), m::SUPER);
        assert_eq!(text(&e), "let MY_VAR = 1;");
        assert_eq!(selected(&e), "MY_VAR");
        e.run_command("camel");
        assert_eq!(text(&e), "let myVar = 1;");
    }

    #[test]
    fn join_transpose_and_sort() {
        let mut e = ed("a(\n    b,\n    c\n)");
        at(&mut e, 0, 0);
        press(&mut e, K::Char('j'), m::CTRL);
        assert_eq!(text(&e), "a( b,\n    c\n)");
        assert_eq!(cursor(&e), (0, 2));
        let mut e = ed("ab");
        at(&mut e, 0, 1);
        press(&mut e, K::Char('t'), m::CTRL);
        assert_eq!(text(&e), "ba");
        let mut e = ed("c\nb\na\nb");
        press(&mut e, K::F(9), 0);
        assert_eq!(text(&e), "a\nb\nb\nc");
        e.run_command("unique");
        assert_eq!(text(&e), "a\nb\nc");
        e.run_command("reverse");
        assert_eq!(text(&e), "c\nb\na");
        // Undo takes the whole sort back in one step.
        press(&mut e, K::Char('z'), m::SUPER);
        assert_eq!(text(&e), "a\nb\nc");
    }

    #[test]
    fn brackets_and_expanding_selection() {
        let mut e = ed("f(a, g(\"hi there\"), b)");
        // Inside the string: word, string, quotes, call args, call...
        at(&mut e, 0, 10);
        let steps = [
            "hi",
            "hi there",
            "\"hi there\"",
            "(\"hi there\")",
            "a, g(\"hi there\"), b",
            "(a, g(\"hi there\"), b)",
            "f(a, g(\"hi there\"), b)",
        ];
        for want in steps {
            press(&mut e, K::Right, m::CTRL | m::SHIFT);
            assert_eq!(selected(&e), want);
        }
        // Shrink walks back.
        press(&mut e, K::Left, m::CTRL | m::SHIFT);
        assert_eq!(selected(&e), "(a, g(\"hi there\"), b)");
        press(&mut e, K::Left, m::CTRL | m::SHIFT);
        assert_eq!(selected(&e), "a, g(\"hi there\"), b");
        // Ctrl+M: to the matching bracket and back; from inside, to the
        // enclosing pair's closer.
        at(&mut e, 0, 1);
        press(&mut e, K::Char('m'), m::CTRL);
        assert_eq!(cursor(&e), (0, 21));
        press(&mut e, K::Char('m'), m::CTRL);
        assert_eq!(cursor(&e), (0, 1));
        at(&mut e, 0, 3);
        press(&mut e, K::Char('m'), m::CTRL);
        assert_eq!(cursor(&e), (0, 21));
        // Go back returns to where the jump started.
        press(&mut e, K::Char('-'), m::CTRL);
        assert_eq!(cursor(&e), (0, 3));
    }

    #[test]
    fn skip_occurrence_and_palette() {
        let mut e = ed("x x x");
        at(&mut e, 0, 0);
        press(&mut e, K::Char('d'), m::SUPER);
        assert_eq!(selected(&e), "x");
        press(&mut e, K::Char('k'), m::SUPER);
        press(&mut e, K::Char('d'), m::SUPER);
        let d = e.doc_ref();
        assert_eq!(d.sels.len(), 1);
        assert_eq!(d.sels[0].start(), Pos::new(0, 2));
        // F1 lists commands; typing filters; Enter runs one.
        let mut e = ed("b\na");
        press(&mut e, K::F(1), 0);
        typ(&mut e, "sort lines");
        let items = e.finder_items("sort lines", Pick::Commands);
        assert_eq!(items[0].label, "Sort Lines");
        press(&mut e, K::Enter, 0);
        assert!(e.prompt.is_none());
        assert_eq!(text(&e), "a\nb");
    }

    #[test]
    fn quick_open_matches_parts_in_any_order_and_prefers_file_names() {
        let mut e = ed("");
        e.files = Some(vec![
            "editor/parser.rs/fixtures.txt".into(),
            "src/editor/parser.rs".into(),
            "other/parser.rs".into(),
        ]);
        let hits = e.finder_items("prs.rs edi:19:3", Pick::Files);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].label, "src/editor/parser.rs");
        assert_eq!(
            e.finder_items("other/parser.rs", Pick::Files)[0].label,
            "other/parser.rs"
        );
    }

    #[test]
    fn quick_open_remembers_buffers_and_jumps_in_unsaved_text() {
        let mut e = ed("");
        e.files = Some(vec!["a.rs".into(), "b.rs".into()]);
        for name in ["a.rs", "b.rs"] {
            e.docs.push(Doc::new(Some(e.root.join(name)), "one\ntwo"));
        }
        press(&mut e, K::PageUp, m::CTRL);
        typ(&mut e, "!");
        press(&mut e, K::PageDown, m::CTRL);
        let hits = e.finder_items("", Pick::Files);
        assert_eq!(hits[0].label, "b.rs");
        assert_eq!(hits.len(), 2);
        press(&mut e, K::Char('p'), m::SUPER);
        typ(&mut e, "b.rs:2:3\n");
        assert_eq!(text(&e), "!one\ntwo");
        assert_eq!(e.doc_ref().head(), Pos::new(1, 2));
        assert!(e.doc_ref().buf.modified());
        press(&mut e, K::Char('p'), m::SUPER);
        typ(&mut e, ":1\n");
        assert_eq!(e.doc_ref().head(), Pos::new(0, 0));
        assert_eq!(e.cur, 2);
    }

    #[test]
    fn quick_open_keeps_literal_colons_and_never_jumps_on_failure() {
        let dir = std::env::temp_dir().join(format!("ring-finder-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("file:12"), "literal").unwrap();
        std::fs::write(dir.join("bad.bin"), [0]).unwrap();
        let mut e = ed("original\ntext");
        e.root = dir.clone();
        press(&mut e, K::Char('p'), m::SUPER);
        typ(&mut e, "bad.bin:2\n");
        assert_eq!(e.doc_ref().head(), Pos::new(0, 0));
        assert_eq!(e.cur, 0);
        press(&mut e, K::Char('p'), m::SUPER);
        typ(&mut e, "file:12\n");
        assert_eq!(text(&e), "literal");
        e.close_doc();
        assert!(
            e.finder_items("", Pick::Files)
                .iter()
                .all(|it| it.detail.is_empty())
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn symbols_list_definitions() {
        let e = ed(
            "use x;\n\npub fn main() {\n    let a = 1;\n}\nstruct S;\nimpl S {\n    fn go(&self) {}\n}",
        );
        let names: Vec<String> = e.doc_ref().symbols().into_iter().map(|s| s.1).collect();
        assert_eq!(
            names,
            ["pub fn main()", "struct S;", "impl S", "fn go(&self) {}"]
        );
    }

    #[test]
    fn tidy_trims_and_ends_with_a_newline() {
        let mut e = ed("a  \nb\t\nc");
        at(&mut e, 0, 0);
        assert!(e.doc().tidy(true, true));
        assert_eq!(text(&e), "a\nb\nc\n");
        assert!(!e.doc().tidy(true, true));
        // The line being typed at its end keeps its spaces.
        let mut e = ed("a  \nb  ");
        at(&mut e, 1, 3);
        e.doc().tidy(true, true);
        assert_eq!(text(&e), "a\nb  \n");
    }
}
