//! The screen of `ring worktrees`: what it shows, its keys and mouse. No
//! I/O: what happens outside is a `Cmd` for the program around it.

use super::look::{Doomed, Facts, Fate, Held, Removed, many, names, not_asked, request};
use crate::chat::history::ago;
use crate::editor::keys::{K, Key, MouseKind, m};
use crate::pr::gh::Past;
use crate::pr::hub::Service;
use crate::projectsetup::Teardown;
use crate::spaceform::tilde;
use crate::tui::{
    ACCENT, Button, Colors, DIM, Entry, HelpLine, Ink, Presses, Rgb, Spot, Title, cells, head,
    is_yes, latin, light, mix, overlay, press, prose, put_buttons, put_help, put_message,
    put_question, tail,
};
use crate::worktree::Worktree;
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Quit,
    Reload,
    /// The window's New Worktree form.
    New,
    /// The settings of the automatic cleanup.
    Rules,
    /// The checkouts of every project, or of this repository.
    All(bool),
    Remove(Vec<Doomed>),
    /// Keep a checkout of the repository, or don't any more.
    Keep(PathBuf, PathBuf, bool),
    /// Show it as a space.
    Open(PathBuf),
    /// Its changes, in the review.
    Review(PathBuf),
    Copy(String),
}

/// A checkout and what is known about it so far.
#[derive(Clone, Debug)]
pub struct Tree {
    pub tree: Worktree,
    /// None: still being looked through.
    pub held: Option<Result<Held, String>>,
    pub programs: Vec<String>,
    pub pull: Option<Past>,
    /// Bytes on the disk.
    pub size: Option<u64>,
    /// A pinned space shows it.
    pub pinned: bool,
    /// Whoever asks is in it.
    pub here: bool,
}

impl Tree {
    pub fn new(tree: Worktree) -> Tree {
        Tree {
            tree,
            held: None,
            programs: Vec::new(),
            pull: None,
            size: None,
            pinned: false,
            here: false,
        }
    }

    pub fn facts(&self, now: i64) -> Option<Facts<'_>> {
        Some(Facts {
            tree: &self.tree,
            held: self.held.as_ref()?.as_ref().ok()?,
            programs: &self.programs,
            pull: self.pull.as_ref(),
            pinned: self.pinned,
            here: self.here,
            now,
        })
    }

    pub fn fate(&self, now: i64) -> Option<Fate> {
        match self.held.as_ref()? {
            Ok(_) => self.facts(now).map(|f| f.fate()),
            Err(e) => Some(Fate::Stays(e.clone())),
        }
    }

    /// Its branch, else its folder's name.
    pub fn name(&self) -> String {
        self.tree.branch.clone().unwrap_or_else(|| {
            let folder = self.tree.path.file_name().unwrap_or_default();
            format!("{} (no branch)", folder.to_string_lossy())
        })
    }

    fn touched(&self) -> i64 {
        let held = self.held.as_ref().and_then(|h| h.as_ref().ok());
        held.map_or(0, |h| h.touched)
    }
}

/// A repository with its checkouts, the main one not among them.
#[derive(Clone, Debug)]
pub struct Repo {
    pub root: PathBuf,
    pub trees: Vec<Tree>,
    /// Why GitHub wasn't asked, when that matters.
    pub note: Option<String>,
    /// What its `ringmaster.toml` runs before a worktree goes.
    pub teardown: Option<Teardown>,
}

enum Mode {
    Browse,
    /// The question, with what happens to each; scrolled to a row.
    Remove(Vec<Doomed>, usize),
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Row(usize),
    Pick(usize),
    Key(char),
    /// Yes to the question.
    Yes,
    /// A line of the list of keys.
    Help(char),
    /// The empty screen's way to a new worktree.
    New,
    /// What was removed by itself: the command that brings it back.
    Back(usize),
}

pub struct View {
    pub cmds: Vec<Cmd>,
    pub colors: Colors,
    pub home: PathBuf,
    pub now: i64,
    pub busy: Option<String>,
    /// Every project's, not only this repository's.
    pub all: bool,
    /// Whether there is a repository here to go back to.
    pub has_one: bool,
    /// None: still looking.
    repos: Option<Vec<Repo>>,
    problem: Option<String>,
    /// The checkout the cursor is on, and its place in the list.
    cursor: PathBuf,
    index: usize,
    /// Somebody moved it: before that it is at the top.
    moved: bool,
    picked: HashSet<PathBuf>,
    /// Their details are shown.
    open: HashSet<PathBuf>,
    /// What went, for the commit its branch was at.
    gone: Vec<(String, Removed)>,
    /// What Ringmaster removed by itself, the oldest first.
    pub log: Vec<super::clean::Entry>,
    pub log_open: bool,
    mode: Mode,
    message: Option<(String, bool, Instant)>,
    top: usize,
    total: usize,
    follow: bool,
    size: (usize, usize),
    hits: Vec<Spot<Hit>>,
    /// Where the mouse is.
    pointer: Option<(usize, usize)>,
    presses: Presses,
    help_top: usize,
}

const NOTE_FOR: Duration = Duration::from_secs(6);

/// "1.2 GB", like the Finder.
pub fn size_text(bytes: u64) -> String {
    let mut n = bytes as f64;
    for unit in ["bytes", "KB", "MB", "GB"] {
        if n < 1000.0 {
            return match unit {
                "bytes" | "KB" | "MB" => format!("{n:.0} {unit}"),
                _ => format!("{n:.1} {unit}"),
            };
        }
        n /= 1000.0;
    }
    format!("{n:.1} TB")
}

fn rank(f: Option<&Fate>) -> u8 {
    match f {
        Some(Fate::Done(_)) => 0,
        Some(Fate::Look(_)) => 1,
        Some(Fate::Stays(_)) | None => 2,
    }
}

impl View {
    pub fn new(home: PathBuf) -> View {
        View {
            cmds: Vec::new(),
            colors: Colors::default(),
            home,
            now: 0,
            busy: None,
            all: false,
            has_one: true,
            repos: None,
            problem: None,
            cursor: PathBuf::new(),
            index: 0,
            moved: false,
            picked: HashSet::new(),
            open: HashSet::new(),
            gone: Vec::new(),
            log: Vec::new(),
            log_open: false,
            mode: Mode::Browse,
            message: None,
            top: 0,
            total: 0,
            follow: true,
            size: (80, 24),
            hits: Vec::new(),
            pointer: None,
            presses: Presses::default(),
            help_top: 0,
        }
    }

    pub fn say(&mut self, text: impl Into<String>, bad: bool) {
        self.message = Some((text.into(), bad, Instant::now()));
    }

    /// When the message goes away.
    pub fn wake(&self) -> Option<Duration> {
        let (_, _, at) = self.message.as_ref()?;
        Some(NOTE_FOR.saturating_sub(at.elapsed()))
    }

    // ── What is known ───────────────────────────────────────────────────

    /// The checkouts there are now. What is known about one that is still
    /// the same stays until it was looked through again.
    pub fn set(&mut self, found: Result<Vec<Repo>, String>) {
        let mut list = match found {
            Ok(l) => l,
            Err(e) => {
                self.problem = Some(e);
                self.repos = Some(Vec::new());
                return;
            }
        };
        self.problem = None;
        for r in &mut list {
            let old = self.repos.iter().flatten().find(|o| o.root == r.root);
            let Some(old) = old else { continue };
            r.note = old.note.clone();
            for t in &mut r.trees {
                if let Some(o) = old.trees.iter().find(|o| o.tree == t.tree) {
                    *t = Tree {
                        here: t.here,
                        pinned: t.pinned,
                        ..o.clone()
                    };
                }
            }
        }
        list.retain(|r| !r.trees.is_empty());
        self.repos = Some(list);
        self.sort();
    }

    fn tree_mut(&mut self, path: &Path) -> Option<&mut Tree> {
        let all = self.repos.iter_mut().flatten();
        all.flat_map(|r| &mut r.trees).find(|t| t.tree.path == path)
    }

    pub fn set_held(&mut self, tree: &Worktree, held: Result<Held, String>, runs: Vec<String>) {
        if let Some(t) = self.tree_mut(&tree.path).filter(|t| t.tree == *tree) {
            t.held = Some(held);
            t.programs = runs;
        }
        self.sort();
    }

    pub fn set_pulls(&mut self, root: &Path, found: Result<Vec<(PathBuf, Past)>, String>) {
        let Some(r) = self.repos.iter_mut().flatten().find(|r| r.root == root) else {
            return;
        };
        match found {
            Ok(l) => {
                r.note = None;
                for t in &mut r.trees {
                    let its = l.iter().find(|(path, _)| *path == t.tree.path);
                    t.pull = its.map(|(_, p)| p.clone());
                }
            }
            Err(e) => r.note = Some(e),
        }
        self.sort();
    }

    pub fn set_size(&mut self, path: &Path, bytes: u64) {
        if let Some(t) = self.tree_mut(path) {
            t.size = Some(bytes);
        }
    }

    /// The end of one removal.
    pub fn removed(&mut self, path: &Path, r: Result<Removed, String>) {
        let name = self.tree_mut(path).map(|t| t.name()).unwrap_or_default();
        match r {
            Ok(r) => {
                for repo in self.repos.iter_mut().flatten() {
                    repo.trees.retain(|t| t.tree.path != path);
                }
                if let Some(l) = &mut self.repos {
                    l.retain(|r| !r.trees.is_empty());
                }
                self.gone.push((name, r));
            }
            Err(e) => self.say(format!("{name}: {e}"), true),
        }
    }

    /// What can go comes first, the longest untouched before the rest.
    /// While something isn't known yet the rows keep their places.
    fn sort(&mut self) {
        let now = self.now;
        for r in self.repos.iter_mut().flatten() {
            if r.trees.iter().all(|t| t.held.is_some()) {
                r.trees
                    .sort_by_key(|t| (rank(t.fate(now).as_ref()), t.touched()));
            }
        }
        // What can't go any more isn't picked any more.
        let stays: Vec<PathBuf> = self
            .trees()
            .filter(|t| matches!(t.fate(now), Some(Fate::Stays(_))))
            .map(|t| t.tree.path.clone())
            .collect();
        self.picked.retain(|p| !stays.contains(p));
    }

    fn trees(&self) -> impl Iterator<Item = &Tree> {
        self.repos.iter().flatten().flat_map(|r| &r.trees)
    }

    fn at(&self) -> Option<&Tree> {
        self.trees().nth(self.index)
    }

    fn count(&self) -> usize {
        self.trees().count()
    }

    /// The ones that can go without a second thought.
    fn done(&self) -> Vec<PathBuf> {
        self.trees()
            .filter(|t| matches!(t.fate(self.now), Some(Fate::Done(_))))
            .map(|t| t.tree.path.clone())
            .collect()
    }

    /// Picks what the automatic cleanup asked about, if it can still go.
    pub fn pick_these(&mut self, paths: &[PathBuf]) {
        let done = self.done();
        self.picked = done.into_iter().filter(|p| paths.contains(p)).collect();
        if self.picked.is_empty() {
            self.say("None of them can go any more", false);
        }
    }

    // ── Keys ────────────────────────────────────────────────────────────

    pub fn key(&mut self, k: &Key) {
        self.message = None;
        let ctrl = k.mods & m::CTRL != 0;
        if ctrl && matches!(k.key, K::Char(c) if latin(c) == 'c') {
            return self.cmds.push(Cmd::Quit);
        }
        match &mut self.mode {
            Mode::Browse => self.browse(k),
            Mode::Help => self.mode = Mode::Browse,
            Mode::Remove(list, top) => match &k.key {
                K::Up => *top = top.saturating_sub(1),
                K::Down => *top += 1,
                _ => {
                    let list = std::mem::take(list);
                    self.mode = Mode::Browse;
                    if is_yes(k) {
                        self.picked.clear();
                        self.cmds.push(Cmd::Remove(list));
                    }
                }
            },
        }
    }

    fn browse(&mut self, k: &Key) {
        let cmd = k.mods & m::SUPER != 0;
        let ctrl = k.mods & m::CTRL != 0;
        let page = self.body().saturating_sub(2).max(1) as isize;
        let c = match &k.key {
            K::Up if cmd => return self.go(0),
            K::Down if cmd => return self.go(usize::MAX),
            K::Up => return self.go(self.index.saturating_sub(1)),
            K::Down => return self.go(self.index + 1),
            K::PageUp => return self.scroll(-page),
            K::PageDown => return self.scroll(page),
            K::Home => return self.go(0),
            K::End => return self.go(usize::MAX),
            K::Enter => '\n',
            K::Tab => '\t',
            K::Backspace | K::Delete => 'd',
            K::Esc => return self.picked.clear(),
            K::F(1) => '?',
            K::F(5) => 'r',
            K::Char(c) => {
                let typed = k.text.as_deref().and_then(|t| t.chars().next());
                latin(typed.unwrap_or(*c))
            }
            _ => return,
        };
        let c = match c {
            _ if ctrl => match c {
                'n' => 'j',
                'p' => 'k',
                'r' | 'q' => c,
                _ => return,
            },
            'c' if cmd => 'y',
            'r' if cmd => 'r',
            _ if cmd => return,
            c => c,
        };
        self.letter(c);
    }

    fn letter(&mut self, c: char) {
        match c {
            'j' => self.go(self.index + 1),
            'k' => self.go(self.index.saturating_sub(1)),
            'g' => self.go(0),
            'G' => self.go(usize::MAX),
            ' ' => {
                self.pick(self.index);
                self.go(self.index + 1);
            }
            'a' => {
                let done = self.done();
                if done.is_empty() {
                    return self.say("Nothing here is done with yet", false);
                }
                match done.iter().all(|p| self.picked.contains(p)) {
                    true => self.picked.clear(),
                    false => self.picked.extend(done),
                }
            }
            'd' => self.ask(),
            'c' => self.cmds.push(Cmd::Rules),
            'h' if self.log.is_empty() => {
                self.say("Nothing was removed automatically yet", false);
            }
            'h' => {
                self.log_open = !self.log_open;
                // It stands below the list.
                self.top = if self.log_open { usize::MAX / 2 } else { 0 };
            }
            '\n' => {
                let Some(path) = self.at().map(|t| t.tree.path.clone()) else {
                    return;
                };
                if !self.open.remove(&path) {
                    self.open.insert(path);
                }
                self.follow = true;
            }
            '\t' if self.all && !self.has_one => {
                self.say("There is no repository here: these are all projects", false);
            }
            '\t' => self.cmds.push(Cmd::All(!self.all)),
            'l' => self.keep(),
            'o' | 'v' | 'y' => {
                let Some(t) = self.at() else { return };
                let path = t.tree.path.clone();
                if c != 'y' && t.tree.gone {
                    return self.say("Its folder is gone", true);
                }
                self.cmds.push(match c {
                    'o' => Cmd::Open(path),
                    'v' => Cmd::Review(path),
                    _ => Cmd::Copy(path.to_string_lossy().into_owned()),
                });
                if c == 'y' {
                    self.say("The folder's path is copied", false);
                }
            }
            'r' | 'R' => self.cmds.push(Cmd::Reload),
            '?' => self.mode = Mode::Help,
            'q' => self.cmds.push(Cmd::Quit),
            _ => {}
        }
    }

    fn go(&mut self, to: usize) {
        self.moved = true;
        self.follow = true;
        self.stand(to);
    }

    fn stand(&mut self, to: usize) {
        self.index = to.min(self.count().saturating_sub(1));
        self.cursor = self.at().map(|t| t.tree.path.clone()).unwrap_or_default();
    }

    fn pick(&mut self, i: usize) {
        let Some(t) = self.trees().nth(i) else { return };
        let path = t.tree.path.clone();
        match t.fate(self.now) {
            None => self.say("Still looking through it", false),
            Some(Fate::Stays(why)) => self.say(format!("It stays: {why}"), false),
            _ if self.picked.remove(&path) => {}
            _ => drop(self.picked.insert(path)),
        }
    }

    /// Asks about the picked ones, else about the one at the cursor.
    fn ask(&mut self) {
        if self.busy.is_some() {
            return self.say("One thing at a time", false);
        }
        if self.picked.is_empty() {
            match self.at().map(|t| t.fate(self.now)) {
                None => return,
                Some(None) => return self.say("Still looking through it", false),
                Some(Some(Fate::Stays(why))) => {
                    return self.say(format!("It stays: {why}"), false);
                }
                _ => {}
            }
        }
        let mut list = Vec::new();
        for r in self.repos.iter().flatten() {
            for t in &r.trees {
                let wanted = match self.picked.is_empty() {
                    true => t.tree.path == self.cursor,
                    false => self.picked.contains(&t.tree.path),
                };
                if let Some(f) = t.facts(self.now).filter(|_| wanted) {
                    list.push(Doomed {
                        repo: r.root.clone(),
                        tree: t.tree.clone(),
                        held: f.held.clone(),
                        pull: t.pull.clone(),
                        with_branch: f.branch_goes(),
                        teardown: r.teardown.clone(),
                    });
                }
            }
        }
        if !list.is_empty() {
            self.mode = Mode::Remove(list, 0);
        }
    }

    fn keep(&mut self) {
        let Some(t) = self.at() else { return };
        let path = t.tree.path.clone();
        let kept = t.tree.locked.as_deref() == Some(super::look::KEPT);
        if let Some(why) = t.tree.locked.as_deref().filter(|_| !kept) {
            let why = if why.is_empty() { "" } else { ": " }.to_string() + why;
            return self.say(
                format!("Somebody locked it{why}. git worktree unlock undoes it"),
                false,
            );
        }
        let root = self
            .repos
            .iter()
            .flatten()
            .find(|r| r.trees.iter().any(|t| t.tree.path == path))
            .map(|r| r.root.clone());
        if let Some(root) = root {
            self.cmds.push(Cmd::Keep(root, path, !kept));
        }
    }

    pub fn mouse(&mut self, kind: MouseKind, col: usize, row: usize) {
        let wheel = match kind {
            MouseKind::WheelDown => 1,
            MouseKind::WheelUp => -1,
            MouseKind::Press => 0,
            // Moving, with a button or without one.
            MouseKind::Drag => return self.pointer = Some((col, row)),
            _ => return,
        };
        if wheel != 0 {
            return match &mut self.mode {
                Mode::Remove(_, top) => *top = top.saturating_add_signed(wheel),
                Mode::Help => self.help_top = self.help_top.saturating_add_signed(wheel),
                Mode::Browse => self.scroll(wheel * 3),
            };
        }
        self.message = None;
        let twice = self.presses.again(col, row);
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|(r, c, _)| *r == row && c.contains(&col))
            .map(|h| h.2);
        match (&self.mode, hit) {
            (Mode::Browse, _) => {}
            (Mode::Help, Some(Hit::Help(c))) => {
                self.mode = Mode::Browse;
                return self.key(&press(c));
            }
            // A double click on what asked is no answer.
            (Mode::Remove(..), _) if twice => return,
            (Mode::Remove(..), Some(Hit::Yes)) => return self.key(&press('y')),
            _ => return self.mode = Mode::Browse,
        }
        match hit {
            Some(Hit::Key(c)) => self.key(&press(c)),
            Some(Hit::New) => self.cmds.push(Cmd::New),
            Some(Hit::Back(i)) => {
                if let Some(back) = self.log.get(i).and_then(|e| e.back()) {
                    self.cmds.push(Cmd::Copy(back));
                    self.say("Copied: run it in the repository", false);
                }
            }
            Some(Hit::Pick(i)) => {
                self.go(i);
                self.pick(i);
            }
            Some(Hit::Row(i)) if i == self.index => self.letter('\n'),
            Some(Hit::Row(i)) => self.go(i),
            Some(Hit::Yes | Hit::Help(_)) | None => {}
        }
    }

    fn body(&self) -> usize {
        self.size.1.saturating_sub(3).max(1)
    }

    fn scroll(&mut self, by: isize) {
        let most = self.total.saturating_sub(self.body());
        self.top = self.top.saturating_add_signed(by).min(most);
    }

    // ── Drawing ─────────────────────────────────────────────────────────

    /// The rows of the screen and the caret's place (there is none).
    pub fn draw(&mut self, w: usize, h: usize) -> (Vec<String>, Option<(usize, usize)>) {
        let h = h.max(4);
        self.size = (w, h);
        if self
            .message
            .as_ref()
            .is_some_and(|m| m.2.elapsed() >= NOTE_FOR)
        {
            self.message = None;
        }
        // The cursor stays on its checkout, wherever that is now.
        let place = self.trees().position(|t| t.tree.path == self.cursor);
        match place.filter(|_| self.moved) {
            Some(i) => self.index = i,
            None if self.moved => self.stand(self.index),
            None => self.stand(0),
        }
        self.hits.clear();
        let mut rows = vec![self.draw_head(w), Ink::new(w).done(None)];
        let (lines, here) = Page::of(self, w);
        self.total = lines.len();
        if std::mem::take(&mut self.follow) {
            let body = self.body();
            if here.start < self.top + 1 {
                self.top = here.start.saturating_sub(1);
            } else if here.end > self.top + body {
                self.top = here.end.saturating_sub(body).min(here.start);
            }
        }
        self.scroll(0);
        let body = self.body();
        if lines.is_empty() {
            let at = rows.len();
            rows.extend(self.draw_empty(w, body, at));
        }
        for line in lines.into_iter().skip(self.top).take(body) {
            let row = rows.len();
            let hits = line.hits.into_iter().map(|(c, hit)| (row, c, hit));
            self.hits.extend(hits);
            rows.push(line.text);
        }
        rows.resize_with(h - 1, || Ink::new(w).done(None));
        rows.push(self.draw_foot(w, h - 1));
        self.draw_overlay(&mut rows, w);
        let browse = matches!(self.mode, Mode::Browse);
        light(&mut rows, &self.hits, self.pointer, &self.colors, |h| {
            browse || matches!(h, Hit::Help(_) | Hit::Yes)
        });
        (rows, None)
    }

    /// What there is to say without a worktree, and what to do then; `at`:
    /// the screen's row it starts on.
    fn draw_empty(&mut self, w: usize, n: usize, at: usize) -> Vec<String> {
        let text = match (&self.problem, &self.repos) {
            (Some(e), _) => e.clone(),
            (_, None) => "Looking for worktrees…".to_string(),
            _ if self.all => "No project has worktrees besides its main checkout".into(),
            _ => "This repository has no worktrees besides its main checkout".into(),
        };
        let cols = w.saturating_sub(4).min(70);
        let mut lines: Vec<(String, &str)> = prose(&text, cols)
            .into_iter()
            .map(|r| (text[r].trim_end().to_string(), ""))
            .collect();
        let mut buttons = Vec::new();
        if self.problem.is_some() {
            buttons.push(Button::new("Look Again", "r", Hit::Key('r')).main());
        } else if self.repos.is_some() {
            let what = "A worktree is a second checkout, for work beside the one you have \
                        open. This screen says which of them can go.";
            lines.push((String::new(), ""));
            let wide = prose(what, cols).into_iter();
            lines.extend(wide.map(|r| (what[r].trim_end().to_string(), DIM)));
            if self.has_one {
                buttons.push(Button::new("New Worktree", "", Hit::New).main());
                if !self.all {
                    buttons.push(Button::new("Show All Projects", "Tab", Hit::Key('\t')));
                }
            }
        }
        let tall = lines.len() + if buttons.is_empty() { 0 } else { 2 };
        let from = n.saturating_sub(tall) / 2;
        (0..n)
            .map(|r| {
                let mut ink = Ink::new(w);
                let i = r.checked_sub(from);
                if let Some((t, code)) = i.and_then(|i| lines.get(i)) {
                    ink.to(w.saturating_sub(cells(t)) / 2, None);
                    ink.put(t, code, None);
                } else if i == Some(lines.len() + 1) && !buttons.is_empty() {
                    let wide: usize = buttons.iter().map(|b| b.width(true) + 1).sum();
                    ink.to(w.saturating_sub(wide + 1) / 2, None);
                    let more = Some(Hit::Key('?'));
                    let hits = put_buttons(&mut ink, &buttons, more, &self.colors, None);
                    self.hits
                        .extend(hits.into_iter().map(|(c, h)| (at + r, c, h)));
                }
                ink.done(None)
            })
            .collect()
    }

    fn draw_head(&mut self, w: usize) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let mut ink = Ink::new(w);
        ink.put(" Worktrees", "1", bg);
        let done = self.done();
        let (button, sum) = match self.picked.len() {
            0 if done.is_empty() => (None, &done),
            0 => (
                Some(('a', format!(" Pick {} that can go  a ", done.len()))),
                &done,
            ),
            n => (Some(('d', format!(" Remove {n}  d "))), &done),
        };
        let bytes: u64 = self
            .trees()
            .filter(|t| match self.picked.is_empty() {
                true => sum.contains(&t.tree.path),
                false => self.picked.contains(&t.tree.path),
            })
            .filter_map(|t| t.size)
            .sum();
        let scope = match self.repos.as_deref() {
            Some([one]) if !self.all => {
                let name = one.root.file_name().unwrap_or_default();
                format!("  {}", name.to_string_lossy())
            }
            _ if self.all => "  all projects".into(),
            _ => String::new(),
        };
        ink.put(&scope, DIM, bg);
        let right = button.as_ref().map_or(0, |(_, b)| cells(b) + 1);
        let size = match bytes {
            0 => String::new(),
            n => format!("{}  ", size_text(n)),
        };
        if ink.col + right + cells(&size) + 2 < w {
            ink.to(w - right - cells(&size), bg);
            ink.put(&size, DIM, bg);
        }
        if let Some((c, text)) = button
            && ink.col + cells(&text) < w
        {
            ink.to(w - cells(&text) - 1, bg);
            let from = ink.col;
            ink.put(&text, "1;30;43", None);
            self.hits.push((0, from..ink.col, Hit::Key(c)));
        }
        ink.done(bg)
    }

    fn draw_foot(&mut self, w: usize, row: usize) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let mut ink = Ink::new(w);
        if let Mode::Remove(list, _) = &self.mode {
            let what = match list.as_slice() {
                [one] => one.name(),
                l => many(l.len(), "worktree"),
            };
            let ask = format!("Remove {what}?");
            let (yes, _) = put_question(&mut ink, w, &ask, "1;33", bg, &self.colors);
            self.hits.push((row, yes, Hit::Yes));
            return ink.done(bg);
        }
        if let Some((text, bad, _)) = &self.message {
            let code = if *bad { "31" } else { ACCENT };
            put_message(&mut ink, w, text, code, bg);
            return ink.done(bg);
        }
        if let Some(b) = &self.busy {
            ink.put(&format!(" {b}"), ACCENT, bg);
            return ink.done(bg);
        }
        let more = Some(Hit::Key('?'));
        let hits = put_buttons(&mut ink, &self.buttons(), more, &self.colors, bg);
        self.hits.extend(hits.into_iter().map(|(c, h)| (row, c, h)));
        ink.done(bg)
    }

    /// What can be done with the checkout at the cursor, and with the list.
    fn buttons(&self) -> Vec<Button<Hit>> {
        let key = |label: &str, key, c| Button::new(label, key, Hit::Key(c));
        let mut all = Vec::new();
        let at = self.at();
        let fate = at.and_then(|t| t.fate(self.now));
        let can_go = matches!(fate, Some(Fate::Done(_) | Fate::Look(_)));
        match self.picked.len() {
            0 if can_go => all.push(key("Remove", "d", 'd').danger()),
            0 => {}
            n => all.push(key(&format!("Remove {n}"), "d", 'd').danger()),
        }
        if let Some(t) = at {
            if can_go {
                let picked = self.picked.contains(&t.tree.path);
                let pick = if picked { "Unpick" } else { "Pick" };
                all.push(key(pick, "Space", ' '));
            }
            let open = self.open.contains(&t.tree.path);
            let details = if open { "Hide Details" } else { "Show Details" };
            all.push(key(details, "↩", '\n'));
            if !t.tree.gone {
                all.push(key("Review", "v", 'v'));
                all.push(key("Open as Space", "o", 'o'));
            }
            match t.tree.locked.as_deref() {
                None => all.push(key("Keep", "l", 'l')),
                Some(super::look::KEPT) => all.push(key("Stop Keeping", "l", 'l')),
                Some(_) => {}
            }
            if !t.tree.gone {
                all.push(key("Copy Path", "y", 'y'));
            }
        }
        let done = self.done();
        if done.iter().any(|p| !self.picked.contains(p)) {
            all.push(key("Pick All Done", "a", 'a'));
        }
        if !self.picked.is_empty() {
            all.push(key("Clear Picks", "Esc", '\x1b'));
        }
        if !self.all {
            all.push(key("Show All Projects", "Tab", '\t'));
        } else if self.has_one {
            all.push(key("Show This Repository", "Tab", '\t'));
        }
        all.push(key("Look Again", "r", 'r'));
        all.push(key("Clean Up Automatically…", "c", 'c'));
        if !self.log.is_empty() {
            let shown = ["Show Removed", "Hide Removed"][usize::from(self.log_open)];
            all.push(key(shown, "h", 'h'));
        }
        all.push(key("Help", "?", '?'));
        all.push(key("Close", "q", 'q'));
        all
    }

    fn draw_overlay(&mut self, rows: &mut [String], w: usize) {
        let room = rows.len().saturating_sub(5).max(1);
        match &mut self.mode {
            Mode::Browse => self.help_top = 0,
            Mode::Help => {
                let hits = put_help(rows, w, &self.colors, KEYS, &mut self.help_top);
                let hits = hits.into_iter().map(|(r, c, k)| (r, c, Hit::Help(k)));
                self.hits.extend(hits);
            }
            Mode::Remove(list, top) => {
                let cols = w.saturating_sub(16).clamp(16, 64);
                let mut all = Vec::new();
                for d in list.iter() {
                    all.push(Entry {
                        left: d.name(),
                        ..Entry::default()
                    });
                    let text = d.after(self.now);
                    all.extend(prose(&text, cols).into_iter().map(|r| Entry {
                        left: format!("    {}", text[r].trim_end()),
                        ..Entry::default()
                    }));
                }
                let n = all.len();
                *top = (*top).min(n.saturating_sub(room));
                let mut shown: Vec<Entry> = all.into_iter().skip(*top).take(room).collect();
                if n > room {
                    shown.push(Entry {
                        left: "↑ ↓ show the rest".into(),
                        ..Entry::default()
                    });
                }
                overlay(rows, w, &self.colors, Title::Text("What happens"), shown);
            }
        }
    }
}

impl Doomed {
    fn facts(&self, now: i64) -> Facts<'_> {
        Facts {
            tree: &self.tree,
            held: &self.held,
            programs: &[],
            pull: self.pull.as_ref(),
            pinned: false,
            here: false,
            now,
        }
    }

    fn name(&self) -> String {
        Tree::new(self.tree.clone()).name()
    }

    fn after(&self, now: i64) -> String {
        let mut all = self.facts(now).after();
        if let Some(t) = self.teardown.as_ref().filter(|_| !self.tree.gone) {
            let command = t.command.split_whitespace().collect::<Vec<_>>().join(" ");
            all.insert(0, format!("runs `{command}` in it first (ringmaster.toml)"));
        }
        all.join("; ")
    }
}

const KEYS: &[HelpLine] = &[
    ("↑ ↓  j k", "up, down", '\0'),
    ("Space", "pick one", ' '),
    ("a", "pick all that can go", 'a'),
    ("Esc", "pick none", '\x1b'),
    ("d", "remove the picked ones, or this one", 'd'),
    ("↩", "what is in it", '\n'),
    ("l", "keep it: it isn't offered any more", 'l'),
    ("v", "its changes, in the review", 'v'),
    ("o", "open it as a space", 'o'),
    ("y", "copy the folder's path", 'y'),
    ("Tab", "this repository, all projects", '\t'),
    ("r", "look again", 'r'),
    ("c", "clean up automatically, in Settings", 'c'),
    ("h", "what was removed automatically", 'h'),
    ("q", "close", 'q'),
];

// ── The page ────────────────────────────────────────────────────────────

struct Line {
    text: String,
    hits: Vec<(Range<usize>, Hit)>,
}

/// All rows of the list; the screen shows a part of them.
struct Page<'a> {
    v: &'a View,
    w: usize,
    lines: Vec<Line>,
    here: Range<usize>,
}

impl<'a> Page<'a> {
    /// The rows, and those of the checkout at the cursor.
    fn of(v: &'a View, w: usize) -> (Vec<Line>, Range<usize>) {
        let mut p = Page {
            v,
            w,
            lines: Vec::new(),
            here: 0..0,
        };
        let names = v.trees().map(|t| cells(&t.name())).max().unwrap_or(0);
        let names = names.clamp(8, (w / 3).clamp(8, 36));
        let mut i = 0;
        for r in v.repos.iter().flatten() {
            if i > 0 {
                p.blank();
            }
            if v.all || r.note.is_some() {
                p.repo(r);
            }
            for t in &r.trees {
                p.tree(i, t, names);
                i += 1;
            }
        }
        if !v.gone.is_empty() {
            p.blank();
            p.gone();
        }
        if v.log_open && !v.log.is_empty() {
            p.blank();
            p.log();
        }
        (p.lines, p.here)
    }

    fn line(&mut self, ink: Ink, bg: Option<Rgb>, hits: Vec<(Range<usize>, Hit)>) {
        self.lines.push(Line {
            text: ink.done(bg),
            hits,
        });
    }

    fn blank(&mut self) {
        self.line(Ink::new(self.w), None, Vec::new());
    }

    fn repo(&mut self, r: &Repo) {
        let mut ink = Ink::new(self.w);
        let name = r.root.file_name().unwrap_or_default().to_string_lossy();
        ink.put(&format!(" {name}"), "1", None);
        let room = self.w.saturating_sub(ink.col + 3);
        let place = tilde(&r.root, &self.v.home);
        ink.put(&format!("  {}", tail(&place, room)), DIM, None);
        self.line(ink, None, Vec::new());
        if let Some(e) = &r.note {
            let mut ink = Ink::new(self.w);
            // GitLab's name is in it already.
            let text = match e.starts_with("GitLab") {
                true => e.clone(),
                false => not_asked(Service::GitHub, e),
            };
            put_message(&mut ink, self.w, &text, DIM, None);
            self.line(ink, None, Vec::new());
        }
    }

    fn tree(&mut self, i: usize, t: &Tree, names: usize) {
        let (v, w) = (self.v, self.w);
        let from = self.lines.len();
        let on = i == v.index;
        let bg = on.then(|| mix(v.colors.bg, v.colors.fg, 0.12));
        let fate = t.fate(v.now);
        let picked = v.picked.contains(&t.tree.path);
        let (mark, code) = match &fate {
            Some(Fate::Done(_)) => (if picked { "☑ " } else { "☐ " }, "32"),
            Some(Fate::Look(_)) => (if picked { "☑ " } else { "☐ " }, ACCENT),
            _ => ("· ", DIM),
        };
        let (why, tone) = match &fate {
            None => ("looking…".to_string(), DIM),
            Some(Fate::Done(s)) => (s.clone(), "32"),
            Some(Fate::Look(s)) => (s.clone(), ""),
            Some(Fate::Stays(s)) => (s.clone(), DIM),
        };
        let mut ink = Ink::new(w);
        ink.put(if on { "▌" } else { " " }, ACCENT, bg);
        let boxed = ink.col..ink.col + 3;
        ink.put(" ", "", bg);
        ink.put(mark, code, bg);
        let bold = if on { "1" } else { "" };
        // The reason matters most: where it would be cut it gets a row of
        // its own.
        let narrow = w < 100;
        let age = match t.touched() {
            0 => String::new(),
            n => ago((v.now - n).max(0)),
        };
        let size = t.size.map(size_text).unwrap_or_default();
        let right = match narrow {
            false => format!("{age:>11}{size:>10} "),
            true => format!("{age:>11} "),
        };
        let edge = w.saturating_sub(cells(&right));
        let hits = vec![(0..w, Hit::Row(i)), (boxed, Hit::Pick(i))];
        if narrow {
            ink.put(&head(&t.name(), edge.saturating_sub(5)), bold, bg);
            ink.to(edge, bg);
            ink.put(&right, DIM, bg);
            self.line(ink, bg, hits);
            let mut ink = Ink::new(w);
            ink.put(if on { "▌" } else { " " }, ACCENT, bg);
            let size = format!("{size:>8} ");
            let edge = w.saturating_sub(cells(&size));
            ink.put(
                &format!("   {}", head(&why, edge.saturating_sub(5))),
                tone,
                bg,
            );
            ink.to(edge, bg);
            ink.put(&size, DIM, bg);
            self.line(ink, bg, vec![(0..w, Hit::Row(i))]);
        } else {
            let start = ink.col;
            ink.put(&head(&t.name(), names), bold, bg);
            ink.to(start + names + 3, bg);
            let room = edge.saturating_sub(ink.col + 1);
            ink.put(&head(&why, room), tone, bg);
            ink.to(edge, bg);
            ink.put(&right, DIM, bg);
            self.line(ink, bg, hits);
        }
        if v.open.contains(&t.tree.path) {
            self.details(i, t);
        }
        if on {
            self.here = from..self.lines.len();
        }
    }

    fn details(&mut self, i: usize, t: &Tree) {
        let mut rows = vec![("folder", tilde(&t.tree.path, &self.v.home))];
        if let Some(f) = t.facts(self.v.now) {
            let h = f.held;
            rows.extend([
                ("changes", names(&h.changed, 8)),
                ("only here", names(&h.ignored, 8)),
                ("made again", names(&h.remade, 8)),
            ]);
            let base = h.base.trim_start_matches("origin/");
            if h.ahead > 0 {
                let mut s = format!("{} that {base} doesn't have", many(h.ahead, "commit"));
                match f.unpushed() {
                    _ if h.landed => {
                        s = format!("{}, as changes all in {base}", many(h.ahead, "commit"));
                    }
                    Some(0) => s.push_str(", all pushed"),
                    Some(n) => s.push_str(&format!(", {n} not pushed")),
                    None => {}
                }
                rows.push(("commits", s));
            }
            if let Some(p) = f.pull {
                let state = p.state.label().to_lowercase();
                rows.push((p.service.name(), format!("{}, {state}", request(p))));
            }
            rows.push(("running", names(f.programs, 8)));
            if !matches!(f.fate(), Fate::Stays(_)) {
                rows.push(("if it goes", f.after().join("; ")));
            }
        }
        let cols = self.w.saturating_sub(20).max(8);
        for (label, text) in rows {
            if text.is_empty() {
                continue;
            }
            for (n, r) in prose(&text, cols).into_iter().enumerate() {
                let mut ink = Ink::new(self.w);
                ink.to(5, None);
                ink.put(if n == 0 { label } else { "" }, DIM, None);
                ink.to(17, None);
                ink.put(text[r].trim_end(), "", None);
                self.line(ink, None, vec![(0..self.w, Hit::Row(i))]);
            }
        }
    }

    /// The newest first: what, when, why, and the way back.
    fn log(&mut self) {
        let mut ink = Ink::new(self.w);
        ink.put(" Removed automatically", "1", None);
        self.line(ink, None, Vec::new());
        let cols = self.w.saturating_sub(6).max(8);
        for (i, e) in self.v.log.iter().enumerate().rev() {
            let repo = e.repo.file_name().unwrap_or_default().to_string_lossy();
            let when = ago((self.v.now - e.when).max(0));
            let commit: String = e.commit.chars().take(9).collect();
            let text = match e.failed {
                true => format!("{} in {repo} stayed, {when}: {}", e.name(), e.why),
                false => format!("{} in {repo} at {commit}, {when}: {}", e.name(), e.why),
            };
            let (mark, code) = if e.failed {
                ("   ! ", ACCENT)
            } else {
                ("   ✓ ", "32")
            };
            for (n, row) in prose(&text, cols).into_iter().enumerate() {
                let mut ink = Ink::new(self.w);
                ink.put(if n == 0 { mark } else { "     " }, code, None);
                ink.put(text[row].trim_end(), "", None);
                self.line(ink, None, Vec::new());
            }
            if e.failed {
                continue;
            }
            let mut ink = Ink::new(self.w);
            let (text, hits) = match e.back() {
                Some(b) => (format!("{b}   Copy"), vec![(0..self.w, Hit::Back(i))]),
                None if e.branch.is_empty() => ("it had no branch".into(), Vec::new()),
                None => ("its branch is still there".into(), Vec::new()),
            };
            ink.put(&format!("     {}", head(&text, cols)), DIM, None);
            self.line(ink, None, hits);
        }
    }

    fn gone(&mut self) {
        for (name, r) in &self.v.gone {
            let text = format!("{name}: {}", r.text());
            let cols = self.w.saturating_sub(6).max(8);
            for (n, row) in prose(&text, cols).into_iter().enumerate() {
                let mut ink = Ink::new(self.w);
                ink.put(if n == 0 { "   ✓ " } else { "     " }, DIM, None);
                ink.put(text[row].trim_end(), DIM, None);
                self.line(ink, None, Vec::new());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::look::KEPT;
    use super::*;
    use crate::pr::gh::State;
    use crate::tui::plain;

    const DAY: i64 = 24 * 60 * 60;
    const NOW: i64 = 1000 * DAY;

    fn tree(name: &str) -> Tree {
        Tree {
            held: Some(Ok(Held {
                base: "origin/main".into(),
                touched: NOW - 3 * DAY,
                ..Held::default()
            })),
            size: Some(1_240_000_000),
            ..Tree::new(Worktree {
                path: format!("/home/me/trees/{name}").into(),
                branch: Some(name.into()),
                head: "0123456789abcdef".into(),
                ..Worktree::default()
            })
        }
    }

    fn held(t: &mut Tree) -> &mut Held {
        t.held.as_mut().unwrap().as_mut().unwrap()
    }

    /// Merged, with work, and in use.
    fn three() -> Vec<Tree> {
        let mut busy = tree("busy");
        busy.programs = vec!["Claude Code".into()];
        let mut work = tree("feat/work");
        *held(&mut work) = Held {
            changed: vec!["src/a.rs".into(), "b.rs".into()],
            ignored: vec![".env".into()],
            remade: vec!["target/".into()],
            ahead: 2,
            unpushed: Some(1),
            ..held(&mut work).clone()
        };
        let mut done = tree("done");
        (held(&mut done).ahead, held(&mut done).landed) = (2, true);
        vec![busy, work, done]
    }

    struct Bench {
        v: View,
        w: usize,
        h: usize,
    }

    impl Bench {
        fn new(trees: Vec<Tree>) -> Bench {
            let mut v = View::new("/home/me".into());
            v.now = NOW;
            let mut b = Bench { v, w: 100, h: 24 };
            b.set(trees);
            b
        }

        fn set(&mut self, trees: Vec<Tree>) {
            self.v.set(Ok(vec![Repo {
                root: "/home/me/ring".into(),
                trees,
                note: None,
                teardown: None,
            }]));
        }

        fn screen(&mut self) -> Vec<String> {
            let (rows, _) = self.v.draw(self.w, self.h);
            crate::appview::tests::keep(&rows, self.w);
            assert_eq!(rows.len(), self.h);
            let rows: Vec<String> = rows.iter().map(|r| plain(r)).collect();
            let long = rows.iter().map(|r| cells(r)).max().unwrap();
            assert!(long <= self.w, "{long} in {}: {rows:#?}", self.w);
            rows
        }

        fn has(&mut self, text: &str) -> bool {
            self.screen().iter().any(|r| r.contains(text))
        }

        fn row(&mut self, text: &str) -> String {
            let l = self.screen();
            let found = l.iter().find(|r| r.contains(text)).cloned();
            found.unwrap_or_else(|| panic!("no {text} in {l:#?}"))
        }

        fn key(&mut self, key: K, text: Option<&str>) -> Vec<Cmd> {
            self.screen();
            self.v.key(&Key {
                key,
                mods: 0,
                text: text.map(String::from),
            });
            self.screen();
            std::mem::take(&mut self.v.cmds)
        }

        fn typed(&mut self, text: &str) -> Vec<Cmd> {
            text.chars()
                .flat_map(|c| self.key(K::Char(c), Some(&c.to_string())))
                .collect()
        }

        fn click(&mut self, text: &str, at: usize) -> Vec<Cmd> {
            let l = self.screen();
            let row = l.iter().position(|r| r.contains(text)).unwrap();
            self.v.mouse(MouseKind::Press, at, row);
            std::mem::take(&mut self.v.cmds)
        }
    }

    /// Clicks a button of the last row.
    fn button(b: &mut Bench, what: &str) -> Vec<Cmd> {
        let rows = b.screen();
        let line = rows.last().unwrap();
        let at = line
            .find(what)
            .unwrap_or_else(|| panic!("no {what}: {line}"));
        b.v.mouse(MouseKind::Press, cells(&line[..at]), rows.len() - 1);
        b.screen();
        std::mem::take(&mut b.v.cmds)
    }

    #[test]
    fn buttons_do_what_their_keys_do() {
        let mut b = Bench::new(three());
        b.w = 300;
        b.typed("j");
        assert!(b.row("done").contains("done"));
        for (what, key) in [
            ("Review  v", "v"),
            ("Open as Space", "o"),
            ("Copy Path", "y"),
        ] {
            let clicked = button(&mut b, what);
            assert!(!clicked.is_empty(), "{what}");
            assert_eq!(clicked, b.typed(key), "{what}");
        }
        // A message stands where the buttons are, until the next key.
        b.v.message = None;
        button(&mut b, "Pick All Done");
        assert!(b.has("Remove 1  d"));
        button(&mut b, "Clear Picks");
        assert!(!b.has("Remove 1  d"));
        button(&mut b, "Pick All Done");
        assert_eq!(button(&mut b, "Remove 1  d"), []);
        assert!(b.screen().last().unwrap().contains("Remove done?"));
        assert_eq!(button(&mut b, "other key no"), []);
        button(&mut b, "Remove 1  d");
        assert!(matches!(
            &button(&mut b, "y or ↩ yes")[..],
            [Cmd::Remove(_)]
        ));
        b.w = 20;
        button(&mut b, "More…");
        assert!(b.has("Keys"));
    }

    #[test]
    fn automatic_cleanup_is_a_click_away_and_says_what_it_did() {
        let mut b = Bench::new(three());
        b.w = 300;
        assert_eq!(button(&mut b, "Clean Up Automatically…"), [Cmd::Rules]);
        assert!(!b.screen().last().unwrap().contains("Show Removed"));
        let entry = |branch: &str| super::super::clean::Entry {
            when: NOW - DAY,
            repo: "/home/me/ring".into(),
            path: format!("/home/me/trees/{branch}").into(),
            branch: branch.into(),
            commit: "0123456789abcdef".into(),
            branch_went: true,
            why: "merged into main".into(),
            failed: false,
        };
        let failed = super::super::clean::Entry {
            failed: true,
            why: "its teardown script failed".into(),
            ..entry("db")
        };
        let kept = super::super::clean::Entry {
            branch_went: false,
            ..entry("pushed")
        };
        b.v.log = vec![entry("old"), kept, failed];
        for w in [300, 60, 30] {
            b.w = w;
            b.screen();
        }
        b.w = 300;
        assert!(!b.has("Removed automatically"));
        button(&mut b, "Show Removed");
        assert!(b.has("old in ring at 012345678, 1 d ago: merged into main"));
        assert!(b.has("db in ring stayed, 1 d ago: its teardown script failed"));
        assert!(b.has("its branch is still there"));
        let back = "git branch old 012345678";
        assert_eq!(b.click(back, 10), [Cmd::Copy(back.into())]);
        b.v.message = None;
        button(&mut b, "Hide Removed");
        assert!(!b.has(back));
    }

    #[test]
    fn a_question_opens_with_its_picks() {
        let mut b = Bench::new(three());
        let at = |n: &str| PathBuf::from(format!("/home/me/trees/{n}"));
        b.v.pick_these(&[at("done"), at("busy"), at("nowhere")]);
        assert_eq!(b.v.picked.iter().collect::<Vec<_>>(), [&at("done")]);
        // A pin holds it, and the screen says so.
        let mut l = three();
        l[2].pinned = true;
        b.set(l);
        b.w = 160;
        assert!(b.v.picked.is_empty());
        assert!(b.row("done").contains("kept: its space is pinned"));
        b.v.pick_these(&[at("done")]);
        assert!(b.has("None of them can go any more"));
    }

    #[test]
    fn an_empty_repository_offers_a_worktree() {
        let mut b = Bench::new(Vec::new());
        assert!(b.has("second checkout"));
        let rows = b.screen();
        let at = rows
            .iter()
            .position(|r| r.contains("New Worktree"))
            .unwrap();
        let col = cells(&rows[at][..rows[at].find("New Worktree").unwrap()]);
        b.v.mouse(MouseKind::Press, col, at);
        assert_eq!(std::mem::take(&mut b.v.cmds), [Cmd::New]);
    }

    #[test]
    fn what_can_go_comes_first() {
        let mut b = Bench::new(three());
        let l = b.screen();
        let at = |t: &str| l.iter().position(|r| r.contains(t)).unwrap();
        assert!(at("done") < at("feat/work") && at("feat/work") < at("busy"));
        let done = b.row("merged into main");
        assert!(
            done.contains("☐ done") && done.contains("3 d ago"),
            "{done}"
        );
        assert!(done.ends_with("1.2 GB"), "{done}");
        let work = b.row("feat/work");
        assert!(work.contains("2 changes not committed, .env only here"));
        assert!(b.row("busy").contains("· busy") && b.has("Claude Code runs in it"));
        assert!(b.has("Pick 1 that can go") && b.has("Worktrees  ring"));
        // Narrower the reason has its own row, whole, and the size there.
        b.w = 60;
        assert!(b.row("☐ done").ends_with("3 d ago"));
        let why = b.row("only here");
        assert!(why.starts_with("    2 changes not committed, .env only here"));
        assert!(why.ends_with("1.2 GB"), "{why}");
    }

    #[test]
    fn says_what_happens_before_it_does() {
        let mut b = Bench::new(three());
        assert_eq!(b.typed("a"), []);
        assert!(b.has("☑ done") && b.has("Remove 1  d"));
        // One with files is picked by hand.
        assert_eq!(b.typed("j d"), []);
        assert!(b.has("Remove 2 worktrees?"));
        assert!(b.has("its branch goes too: merged into main"));
        assert!(b.has("its folder goes to the Trash with 2 changes, .env; the branch"));
        assert!(b.has("stays with its 2 commits"));
        // No is no, and the picks stay.
        assert_eq!(b.typed("n"), []);
        assert!(b.has("Remove 2  d"));
        b.typed("d");
        let Some(Cmd::Remove(l)) = b.typed("y").pop() else {
            panic!("no removal");
        };
        let what: Vec<(&str, bool)> = l
            .iter()
            .map(|d| (d.tree.branch.as_deref().unwrap(), d.with_branch))
            .collect();
        assert_eq!(what, [("done", true), ("feat/work", false)]);
        assert_eq!(l[0].repo, Path::new("/home/me/ring"));
        assert!(!b.has("Remove 2"));
    }

    #[test]
    fn what_stays_can_not_be_picked() {
        let mut b = Bench::new(three());
        b.typed("G ");
        assert!(b.has("It stays: Claude Code runs in it"));
        assert_eq!(b.typed("d"), []);
        assert!(b.has("It stays") && !b.has("What happens"));
        // Something started in a picked one: it isn't picked any more.
        b.typed("gga");
        assert!(b.has("☑ done"));
        let t = three().pop().unwrap();
        let h = t.held.clone().unwrap();
        b.v.set_held(&t.tree, h, vec!["vim".into()]);
        assert!(!b.has("☑") && b.has("vim runs in it"));
        assert_eq!(b.typed("a"), []);
        assert!(b.has("Nothing here is done with yet"));
    }

    #[test]
    fn details_tell_the_whole_story() {
        let mut b = Bench::new(three());
        b.typed("j");
        b.key(K::Enter, None);
        for text in [
            "folder      ~/trees/feat/work",
            "changes     src/a.rs, b.rs",
            "only here   .env",
            "made again  target/",
            "commits     2 commits that main doesn't have, 1 not pushed",
            "if it goes  its folder goes to the Trash with 2 changes, .env;",
        ] {
            assert!(b.has(text), "{text}: {:#?}", b.screen());
        }
        b.key(K::Enter, None);
        assert!(!b.has("folder"));
        // A click on the row at the cursor does the same.
        b.click("feat/work", 30);
        assert!(b.has("only here"));
    }

    #[test]
    fn the_cursor_stays_on_its_checkout() {
        let mut b = Bench::new(three());
        b.typed("j");
        assert!(b.row("▌").contains("feat/work"));
        let first = |b: &mut Bench| b.v.at().unwrap().name();
        // Another one is done now and moves up.
        let mut l = three();
        l[0].programs.clear();
        for t in &l {
            b.v.set_held(&t.tree, t.held.clone().unwrap(), t.programs.clone());
        }
        b.screen();
        assert_eq!(first(&mut b), "feat/work");
        // Gone (it was the last of done, busy, feat/work): its neighbour.
        let path = PathBuf::from("/home/me/trees/feat/work");
        b.v.removed(&path, Ok(Removed::default()));
        b.screen();
        assert_eq!(b.v.count(), 2);
        assert_eq!(first(&mut b), "busy");
        assert!(b.has("✓ feat/work: removed, its branch stays"));
        // The way back is never cut.
        let r = Removed {
            branch: Some(("done".into(), "0123456789abcdef".into())),
            ..Removed::default()
        };
        b.v.removed(Path::new("/home/me/trees/done"), Ok(r));
        b.w = 50;
        assert!(b.has("✓ done: removed, its branch too: git branch"));
        assert!(b.has("     done 012345678 brings it back"));
    }

    #[test]
    fn starts_at_the_top_of_the_sorted_list() {
        let fresh = |t: Tree| Tree { held: None, ..t };
        let mut b = Bench::new(three().into_iter().map(fresh).collect());
        assert!(b.row("▌").contains("busy") && b.has("looking…"));
        for t in three() {
            b.v.set_held(&t.tree, t.held.clone().unwrap(), t.programs.clone());
            b.screen();
        }
        assert!(b.row("▌").contains("done"));
        // Once somebody went somewhere it stays with them.
        b.v.set(Ok(Vec::new()));
        b.set(three().into_iter().map(fresh).collect());
        b.typed("j");
        assert!(b.row("▌").contains("feat/work"));
        for t in three() {
            b.v.set_held(&t.tree, t.held.clone().unwrap(), t.programs.clone());
            b.screen();
        }
        assert!(b.row("▌").contains("feat/work"));
    }

    #[test]
    fn keeps_and_opens() {
        let mut b = Bench::new(three());
        let root = PathBuf::from("/home/me/ring");
        let path = PathBuf::from("/home/me/trees/done");
        let keep = Cmd::Keep(root.clone(), path.clone(), true);
        assert_eq!(b.typed("l"), [keep]);
        assert_eq!(b.typed("o"), [Cmd::Open(path.clone())]);
        assert_eq!(b.typed("v"), [Cmd::Review(path.clone())]);
        assert_eq!(b.typed("y"), [Cmd::Copy("/home/me/trees/done".into())]);
        assert_eq!(b.typed("r"), [Cmd::Reload]);
        assert_eq!(b.key(K::Tab, None), [Cmd::All(true)]);
        let mut l = three();
        l[2].tree.locked = Some(KEPT.into());
        b.set(l.clone());
        // Only the lock is new, but what was known isn't about this state.
        assert!(b.has("kept"));
        b.typed("G");
        while b.v.at().unwrap().name() != "done" {
            b.typed("k");
        }
        assert_eq!(b.typed("l"), [Cmd::Keep(root, path, false)]);
        l[2].tree.locked = Some("on a stick".into());
        b.set(l);
        assert_eq!(b.typed("l"), []);
        assert!(b.has("Somebody locked it: on a stick"));
        assert_eq!(b.typed("q"), [Cmd::Quit]);
    }

    #[test]
    fn github_is_a_reason_too() {
        let mut b = Bench::new(three());
        let root = Path::new("/home/me/ring");
        let mut l = three();
        held(&mut l[1]).changed.clear();
        held(&mut l[1]).ignored.clear();
        let t = &l[1];
        b.v.set_held(&t.tree, t.held.clone().unwrap(), Vec::new());
        assert!(b.has("2 commits, 1 not pushed"));
        let p = Past {
            service: Default::default(),
            number: 12,
            state: State::Merged,
            head: "feat/work".into(),
            commit: t.tree.head.clone(),
            fork: false,
        };
        b.v.set_pulls(root, Ok(vec![(t.tree.path.clone(), p)]));
        assert!(b.has("pull request #12 is merged") && b.has("Pick 2 that can go"));
        b.v.set_pulls(root, Err("Sign in to GitHub first".into()));
        assert!(b.has("GitHub wasn't asked: Sign in to GitHub first"));
    }

    #[test]
    fn says_why_the_list_is_empty() {
        let mut b = Bench::new(Vec::new());
        assert!(b.has("no worktrees besides its main checkout"));
        b.v.all = true;
        b.v.has_one = false;
        assert!(b.has("No project has worktrees"));
        assert_eq!(b.key(K::Tab, None), []);
        assert_eq!(b.typed("d lo"), []);
        b.v.set(Err("no projects".into()));
        assert!(b.has("no projects"));
        b.v = View::new(PathBuf::new());
        assert!(b.has("Looking for worktrees"));
    }

    #[test]
    fn a_long_question_scrolls() {
        let l = (0..20).map(|i| {
            let mut t = tree(&format!("b{i:02}"));
            held(&mut t).landed = true;
            held(&mut t).ahead = 1;
            t
        });
        let mut b = Bench::new(l.collect());
        b.h = 14;
        b.typed("ad");
        assert!(b.has("Remove 20 worktrees?") && b.has("↑ ↓ show the rest"));
        assert!(b.has("  b00") && !b.has("  b19"));
        for _ in 0..50 {
            b.key(K::Down, None);
        }
        assert!(b.row("b19").starts_with(' ') && b.has("Remove 20 worktrees?"));
        assert!(matches!(b.typed("y").as_slice(), [Cmd::Remove(l)] if l.len() == 20));
    }

    #[test]
    fn sizes_are_short() {
        let all = [0, 999, 1500, 340_000_000, 1_240_000_000, 3_000_000_000_000];
        let all: Vec<String> = all.iter().map(|n| size_text(*n)).collect();
        assert_eq!(
            all,
            ["0 bytes", "999 bytes", "2 KB", "340 MB", "1.2 GB", "3.0 TB"]
        );
    }

    #[test]
    fn survives_anything() {
        // Random events on random sizes: nothing may panic or overflow.
        let mut seed = 11u64;
        let mut next = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) % n
        };
        let keys = [
            K::Up,
            K::Down,
            K::Enter,
            K::PageDown,
            K::End,
            K::Esc,
            K::Home,
        ];
        for _ in 0..60 {
            let mut b = Bench::new(three());
            for _ in 0..40 {
                b.w = 10 + next(140) as usize;
                b.h = 4 + next(40) as usize;
                match next(7) {
                    0 | 1 => drop(b.key(keys[next(7) as usize].clone(), None)),
                    2 => {
                        let c = b"jkgG adlovyr?q"[next(14) as usize] as char;
                        b.typed(&c.to_string());
                    }
                    3 => {
                        b.screen();
                        let kinds = [MouseKind::Press, MouseKind::WheelDown, MouseKind::WheelUp];
                        let (x, y) = (next(b.w as u64), next(b.h as u64));
                        b.v.mouse(kinds[next(3) as usize], x as usize, y as usize);
                    }
                    4 => {
                        let mut l = three();
                        l.truncate(next(4) as usize);
                        b.set(l);
                    }
                    5 => {
                        let t = three().swap_remove(next(3) as usize);
                        b.v.removed(&t.tree.path, Ok(Removed::default()));
                    }
                    _ => b.v.all = next(2) == 0,
                }
                b.screen();
            }
        }
    }
}
