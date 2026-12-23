//! The review screen: what it shows, its keys and mouse. Draws into rows
//! of text with SGR colors; everything outside (git, files, agents) is a
//! `Cmd` for the program around it.

use super::diff::{self, Change, Diff, Kind, Side};
use super::notes::{self, Note, Spot, Stage, Store};
use super::repo::{Act, Scope};
use crate::chat::field::{Field, Move};
use crate::editor::edit::char_w;
use crate::editor::keys::{K, Key, MouseKind, m};
use crate::editor::syntax::{self, Tok};
use crate::snapshots::Now;
use crate::tui::agents::{Choice, Menu, Picked, To};
use crate::tui::{
    ACCENT, Button, Colors, DIM, Entry, GREEN, HelpLine, Ink, Presses, RED, Rgb, TAB, Title,
    caret_at, cells, edit_key, head, is_yes, latin, light, mix, overlay, press, prose, put_buttons,
    put_help, put_message, put_question, put_row, tail, vertical,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::time::{Duration, Instant};

type NoteEdit = Box<dyn FnOnce(&mut Store)>;

pub enum Cmd {
    /// Read the diff again (another scope, more context).
    Reload,
    Notes(NoteEdit),
    /// `git apply` of a patch.
    Patch(Act, Vec<u8>, String),
    /// Whole files: stage or unstage them.
    Paths(Act, Vec<String>, String),
    /// Lines of a turn: undo them (a patch), or do them again (true).
    Part(Vec<u8>, bool, String),
    /// The same for whole files.
    Whole(Vec<String>, bool, String),
    Undo,
    Open(String, u32),
    Copy(String),
    /// Look for agents to send to (`View::agents` answers).
    Agents,
    Send(To, String, Vec<u32>),
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Item {
    Space,
    File(usize),
    /// A line about a file: binary, too long to show...
    Info(usize),
    Hunk(usize, usize),
    Line(usize, usize, usize),
    Pair(usize, usize, Option<usize>, Option<usize>),
    /// An index into the store's comments.
    Note(usize),
    Draft,
    /// Heads the comments on files without changes.
    Lost,
}

#[derive(Clone, Copy, Debug)]
struct Placed {
    item: Item,
    y: usize,
    h: usize,
}

struct Draft {
    field: Field,
    /// Where it goes; `text` is empty.
    note: Note,
    /// The comment it changes.
    id: Option<u32>,
}

enum Mode {
    Browse,
    Write,
    Find,
    Files { query: Field, sel: usize },
    Agents(Menu),
    Ask { text: String, yes: Option<Cmd> },
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Scope,
    Split,
    Send,
    Files,
    Help,
    Item(usize),
    Viewed(usize),
    Stage(usize, usize),
    Discard(usize, usize),
    Choice(usize),
    /// A button that does what a key does.
    Key(char),
    /// Yes to the question.
    Yes,
    /// A line of the list of keys.
    Press(char),
    /// Another line of the comment being written.
    NewLine,
    /// The next place the text was found, or the one before.
    Found(bool),
}

/// Files with more changed lines wait for Enter.
const LARGE: usize = 1500;
/// Narrower than this, both sides next to each other are unreadable.
const SPLIT_MIN: usize = 100;
const NOTE_FOR: Duration = Duration::from_secs(5);

pub struct View {
    pub root_name: String,
    pub scope: Scope,
    /// The branch `Scope::Branch` compares with.
    pub base: Option<String>,
    /// There is Git here, and there is a turn to show.
    pub git: bool,
    pub turn: bool,
    /// How each part of a turn's files is now.
    pub now: Vec<Vec<Now>>,
    /// Unchanged lines around a change.
    pub context: u32,
    pub colors: Colors,
    diff: Diff,
    loaded: bool,
    store: Store,
    split: bool,
    items: Vec<Placed>,
    total: usize,
    cursor: usize,
    anchor: Option<usize>,
    side: Side,
    top: usize,
    size: (usize, usize),
    built_for: usize,
    folded: HashSet<String>,
    unfolded: HashSet<String>,
    mode: Mode,
    draft: Option<Draft>,
    find: Field,
    found: Vec<usize>,
    message: Option<(String, bool, Instant)>,
    hits: Vec<(usize, Range<usize>, Hit)>,
    /// Where the mouse is.
    pointer: Option<(usize, usize)>,
    presses: Presses,
    help_top: usize,
    /// A press that may become a drag: (item, in the number column).
    press: Option<(usize, bool)>,
    states: HashMap<(usize, usize), Vec<syntax::State>>,
    /// The file to show first (`ring review a.rs:12`).
    pub go_to: Option<(String, u32)>,
    /// It was looked for in the branch's changes too.
    looked: bool,
    pub cmds: Vec<Cmd>,
}

/// A line of code in rows of `cols` cells (char ranges).
fn chunks(text: &str, cols: usize) -> Vec<Range<usize>> {
    let cols = cols.max(4);
    if cells(text) <= cols {
        return std::iter::once(0..text.chars().count()).collect();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let (mut from, mut x, mut n) = (0, 0, 0);
    // The last place between two words, when it doesn't leave the row
    // half empty.
    let mut gap = None;
    while n < chars.len() {
        let cw = char_w(chars[n], x, TAB);
        if x + cw > cols && n > from {
            let cut = gap.take().unwrap_or(n);
            out.push(from..cut);
            (from, n, x) = (cut, cut, 0);
            continue;
        }
        x += cw;
        n += 1;
        if chars[n - 1] == ' ' && x * 3 > cols * 2 {
            gap = Some(n);
        }
    }
    out.push(from..n);
    out
}

/// A line as it is shown: of a very long one only the start.
fn shown(line: String) -> String {
    /// Characters; minified files have a million of them in a line.
    const LONG: usize = 3000;
    match line.char_indices().nth(LONG) {
        None => line,
        Some((cut, _)) => {
            let more = line[cut..].chars().count();
            format!("{} … {more} more characters", &line[..cut])
        }
    }
}

fn tok_code(t: Tok) -> &'static str {
    match t {
        Tok::Plain => "",
        Tok::Comment => "3;90",
        Tok::String => "32",
        Tok::Number => "33",
        Tok::Keyword => "35",
        Tok::Type => "93",
        Tok::Function => "34",
        Tok::Constant => "36",
        Tok::Heading => "1;34",
        Tok::Key => "34",
        Tok::Meta => "95",
    }
}

/// What was done to a part of a turn.
fn undone(redo: bool) -> &'static str {
    if redo { "Done again:" } else { "Undone:" }
}

/// Files nobody reads line by line.
fn generated(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    matches!(
        name,
        "Cargo.lock"
            | "package-lock.json"
            | "yarn.lock"
            | "pnpm-lock.yaml"
            | "bun.lock"
            | "poetry.lock"
            | "uv.lock"
            | "Gemfile.lock"
            | "composer.lock"
            | "go.sum"
            | "flake.lock"
    ) || name.ends_with(".min.js")
        || name.ends_with(".min.css")
        || name.ends_with(".map")
}

impl View {
    pub fn new(root_name: String, scope: Scope, split: Option<bool>) -> View {
        View {
            root_name,
            scope,
            base: None,
            git: true,
            turn: false,
            now: Vec::new(),
            context: 3,
            colors: Colors::default(),
            diff: Diff::default(),
            loaded: false,
            store: Store::default(),
            split: split.unwrap_or(false),
            items: Vec::new(),
            total: 0,
            cursor: 0,
            anchor: None,
            side: Side::New,
            top: 0,
            size: (80, 24),
            built_for: 0,
            folded: HashSet::new(),
            unfolded: HashSet::new(),
            mode: Mode::Browse,
            draft: None,
            find: Field::default(),
            found: Vec::new(),
            message: None,
            hits: Vec::new(),
            pointer: None,
            presses: Presses::default(),
            help_top: 0,
            press: None,
            states: HashMap::new(),
            go_to: None,
            looked: false,
            cmds: Vec::new(),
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

    pub fn is_split(&self) -> bool {
        self.split && self.size.0 >= SPLIT_MIN
    }

    pub fn set_diff(&mut self, d: Diff) {
        // A picked range means other lines now.
        self.anchor = None;
        // Before the first changes there were only the comments.
        let keep = self.place().filter(|_| self.loaded);
        self.diff = d;
        self.loaded = true;
        self.states.clear();
        self.rebuild();
        if keep.is_none() {
            self.top = 0;
        }
        self.return_to(keep);
        let Some((file, line)) = self.go_to.take() else {
            return;
        };
        let here = self.diff.files.iter().any(|f| f.path == file);
        match self.scope {
            // Committed already? The branch has it then.
            Scope::All if !here && !self.looked && self.base.is_some() => {
                self.looked = true;
                self.go_to = Some((file, line));
                self.set_scope(Scope::Branch);
            }
            Scope::Branch if !here && self.looked => {
                self.go_to = Some((file, line));
                self.set_scope(Scope::All);
            }
            _ => self.jump_to(&file, line),
        }
    }

    /// Goes to a file once the changes were read again.
    pub fn show_file(&mut self, file: String, line: u32) {
        self.go_to = Some((file, line));
        self.looked = false;
        if self.scope != Scope::Branch {
            self.scope = Scope::All;
        }
        self.cmds.push(Cmd::Reload);
    }

    /// The turn the program has now, from this file on.
    pub fn show_turn(&mut self, file: String, line: u32) {
        self.go_to = (!file.is_empty()).then_some((file, line));
        self.turn = true;
        self.set_scope(Scope::Turn);
    }

    /// How a part of a turn is now.
    fn now_of(&self, f: usize, h: usize) -> Now {
        let file = self.now.get(f).filter(|_| self.scope == Scope::Turn);
        file.and_then(|f| f.get(h)).copied().unwrap_or_default()
    }

    /// The turn's changes in this file are all undone.
    fn is_undone(&self, f: usize) -> bool {
        let file = self.now.get(f).filter(|_| self.scope == Scope::Turn);
        file.is_some_and(|f| !f.is_empty() && f.iter().all(|n| *n == Now::Undone))
    }

    pub fn set_store(&mut self, s: Store) {
        if s == self.store {
            return;
        }
        let keep = self.place();
        self.store = s;
        self.rebuild();
        self.return_to(keep);
    }

    pub fn agents(&mut self, found: Vec<Choice>) {
        if let Mode::Agents(menu) = &mut self.mode {
            menu.list = Some(found);
        }
    }

    // ── Where things are ────────────────────────────────────────────────

    /// The cursor, the first row and where a picked range starts, in terms
    /// that survive a rebuild.
    fn place(&self) -> Option<Place> {
        let top = self.items.iter().rposition(|p| p.y <= self.top)?;
        Some(Place {
            cursor: self.anchor_of(self.cursor),
            top: self.anchor_of(top),
            off: self.top - self.items[top].y,
            from: self.anchor.map(|i| self.anchor_of(i)),
        })
    }

    fn anchor_of(&self, i: usize) -> Anchor {
        let Some(p) = self.items.get(i) else {
            return Anchor::default();
        };
        let path = |f: usize| self.diff.files[f].path.clone();
        let line = |f: usize, h: usize, l: usize| &self.diff.files[f].hunks[h].lines[l];
        match p.item {
            Item::File(f) | Item::Info(f) => (path(f), Part::File),
            Item::Hunk(f, h) => {
                let h = &self.diff.files[f].hunks[h];
                (path(f), Part::Line(h.old, h.new))
            }
            Item::Line(f, h, l) => {
                let l = line(f, h, l);
                (path(f), Part::Line(l.old, l.new))
            }
            Item::Pair(f, h, a, b) => {
                let old = a.map_or(0, |a| line(f, h, a).old);
                let new = b.map_or(0, |b| line(f, h, b).new);
                (path(f), Part::Line(old, new))
            }
            Item::Note(n) => (String::new(), Part::Note(self.store.notes[n].id)),
            Item::Draft => (String::new(), Part::Draft),
            Item::Space | Item::Lost => Anchor::default(),
        }
    }

    fn return_to(&mut self, keep: Option<Place>) {
        let Some(k) = keep else {
            self.cursor = self.first();
            return;
        };
        self.cursor = self.look_up(&k.cursor).unwrap_or_else(|| self.first());
        if let Some(t) = self.look_up(&k.top) {
            self.top = self.items[t].y + k.off.min(self.items[t].h.saturating_sub(1));
        }
        self.anchor = k.from.and_then(|a| self.look_up(&a)).filter(|i| {
            self.hunk_of(*i).is_some() && self.hunk_of(*i) == self.hunk_of(self.cursor)
        });
        self.clamp();
    }

    /// The item an anchor names now, else the closest line of its file.
    fn look_up(&self, a: &Anchor) -> Option<usize> {
        let exact = (0..self.items.len()).find(|i| self.anchor_of(*i) == *a);
        if exact.is_some() {
            return exact;
        }
        let Part::Line(old, new) = a.1 else {
            return self.file_item(&a.0);
        };
        (0..self.items.len())
            .filter_map(|i| {
                let (path, part) = self.anchor_of(i);
                let Part::Line(o, n) = part else { return None };
                if path != a.0 || !self.selectable(i) {
                    return None;
                }
                let far = match (new > 0 && n > 0, old > 0 && o > 0) {
                    (true, _) => n.abs_diff(new),
                    (_, true) => o.abs_diff(old),
                    _ => return None,
                };
                Some((far, i))
            })
            .min()
            .map(|(_, i)| i)
            .or_else(|| self.file_item(&a.0))
    }

    fn file_item(&self, path: &str) -> Option<usize> {
        self.items
            .iter()
            .position(|p| matches!(p.item, Item::File(f) if self.diff.files[f].path == path))
    }

    fn first(&self) -> usize {
        (0..self.items.len())
            .find(|i| self.selectable(*i))
            .unwrap_or(0)
    }

    fn selectable(&self, i: usize) -> bool {
        !matches!(
            self.items.get(i).map(|p| p.item),
            None | Some(Item::Space | Item::Lost | Item::Draft)
        )
    }

    fn body(&self) -> usize {
        self.size.1.saturating_sub(2).max(1)
    }

    fn clamp(&mut self) {
        let last = self.total.saturating_sub(self.body());
        self.top = self.top.min(last);
        self.cursor = self.cursor.min(self.items.len().saturating_sub(1));
    }

    /// Scrolls the least that shows item `i` whole.
    fn reveal(&mut self, i: usize) {
        let Some(p) = self.items.get(i).copied() else {
            return;
        };
        let body = self.body();
        // A little of what's around it.
        let pad = if body > 10 { 2 } else { 0 };
        if p.y < self.top + pad {
            self.top = p.y.saturating_sub(pad);
        } else if p.y + p.h + pad > self.top + body {
            self.top = (p.y + p.h + pad).saturating_sub(body).min(p.y);
        }
        self.clamp();
    }

    fn file_of(&self, i: usize) -> Option<usize> {
        match self.items.get(i)?.item {
            Item::File(f)
            | Item::Info(f)
            | Item::Hunk(f, _)
            | Item::Line(f, ..)
            | Item::Pair(f, ..) => Some(f),
            Item::Note(n) => match notes::find(&self.diff, &self.store.notes[n]).0 {
                Spot::Line(f, ..) | Spot::File(f) => Some(f),
                Spot::Nowhere => None,
            },
            _ => None,
        }
    }

    fn hunk_of(&self, i: usize) -> Option<(usize, usize)> {
        match self.items.get(i)?.item {
            Item::Hunk(f, h) | Item::Line(f, h, _) | Item::Pair(f, h, ..) => Some((f, h)),
            Item::Note(n) => match notes::find(&self.diff, &self.store.notes[n]).0 {
                Spot::Line(f, h, _) => Some((f, h)),
                _ => None,
            },
            _ => None,
        }
    }

    /// The hunk's line an item stands for, on the side the cursor is on.
    fn line_of(&self, i: usize, side: Side) -> Option<usize> {
        match self.items.get(i)?.item {
            Item::Line(_, _, l) => Some(l),
            Item::Pair(_, _, a, b) => match side {
                Side::Old => a,
                Side::New => b,
            },
            _ => None,
        }
    }

    fn is_folded(&self, f: usize) -> bool {
        let f = &self.diff.files[f];
        if self.unfolded.contains(&f.path) {
            return false;
        }
        self.folded.contains(&f.path) || self.is_viewed(f) || generated(&f.path)
    }

    fn is_viewed(&self, f: &diff::File) -> bool {
        self.store.viewed.get(&f.path) == Some(&f.hash)
    }

    fn is_held_back(&self, f: &diff::File) -> bool {
        f.added + f.removed > LARGE && !self.unfolded.contains(&f.path)
    }

    fn digits(&self) -> usize {
        let last = self
            .diff
            .files
            .iter()
            .flat_map(|f| &f.hunks)
            .filter_map(|h| h.lines.last().map(|l| l.old.max(l.new)))
            .max()
            .unwrap_or(0);
        last.to_string().len().max(3)
    }

    /// Cells for code: the whole width, or a half.
    fn code_cols(&self) -> usize {
        let d = self.digits();
        if self.is_split() {
            (self.size.0 / 2).saturating_sub(d + 4)
        } else {
            self.size.0.saturating_sub(2 * d + 5)
        }
    }

    fn note_cols(&self) -> usize {
        self.size.0.saturating_sub(12).min(96)
    }

    fn rebuild(&mut self) {
        let w = self.size.0;
        self.built_for = w;
        // Item numbers from before mean other items now.
        self.hits.clear();
        self.press = None;
        self.anchor = None;
        let cols = self.code_cols();
        let ncols = self.note_cols();
        // Comments by place.
        let mut at: HashMap<Spot, Vec<usize>> = HashMap::new();
        for (i, n) in self.store.notes.iter().enumerate() {
            at.entry(notes::find(&self.diff, n).0).or_default().push(i);
        }
        let writing = self
            .draft
            .as_ref()
            .map(|d| (notes::find(&self.diff, &d.note).0, d.id));
        let hidden = writing.and_then(|w| w.1);
        let note_h = |i: usize| 2 + prose(self.store.notes[i].text.trim(), ncols).len();
        let mut out: Vec<Placed> = Vec::new();
        let mut y = 0;
        let mut push = |item: Item, h: usize| {
            out.push(Placed { item, y, h });
            y += h;
        };
        let draft_h = self
            .draft
            .as_ref()
            .map_or(0, |d| 3 + prose(d.field.text(), ncols).len());
        let mut notes_at = |spot: Spot, push: &mut dyn FnMut(Item, usize)| {
            for i in at.remove(&spot).unwrap_or_default() {
                if hidden != Some(self.store.notes[i].id) {
                    push(Item::Note(i), note_h(i));
                }
            }
            if writing.is_some_and(|w| w.0 == spot) {
                push(Item::Draft, draft_h);
            }
        };
        for (fi, f) in self.diff.files.iter().enumerate() {
            if fi > 0 {
                push(Item::Space, 1);
            }
            push(Item::File(fi), 1);
            notes_at(Spot::File(fi), &mut push);
            if self.is_folded(fi) {
                // Only what's being written stays in sight.
                if let Some((Spot::Line(wf, wh, wl), _)) = writing
                    && wf == fi
                {
                    push(Item::Line(wf, wh, wl), 1);
                    push(Item::Draft, draft_h);
                }
                continue;
            }
            if f.binary || f.hunks.is_empty() || self.is_held_back(f) {
                push(Item::Info(fi), 1);
                continue;
            }
            for (hi, h) in f.hunks.iter().enumerate() {
                push(Item::Hunk(fi, hi), 1);
                let height = |l: usize| chunks(&shown(self.diff.text(&h.lines[l])), cols).len();
                if self.split && w >= SPLIT_MIN {
                    for (a, b) in diff::pairs(&h.lines) {
                        let n = a.map_or(1, &height).max(b.map_or(1, &height));
                        push(Item::Pair(fi, hi, a, b), n);
                        for l in [a, b.filter(|b| a != Some(*b))].into_iter().flatten() {
                            notes_at(Spot::Line(fi, hi, l), &mut push);
                        }
                    }
                } else {
                    for l in 0..h.lines.len() {
                        push(Item::Line(fi, hi, l), height(l));
                        notes_at(Spot::Line(fi, hi, l), &mut push);
                    }
                }
            }
        }
        let lost = at.remove(&Spot::Nowhere).unwrap_or_default();
        let lost: Vec<usize> = lost
            .into_iter()
            .filter(|i| hidden != Some(self.store.notes[*i].id))
            .collect();
        let write_lost = writing.is_some_and(|w| w.0 == Spot::Nowhere);
        if !lost.is_empty() || write_lost {
            if !self.diff.files.is_empty() {
                push(Item::Space, 1);
            }
            push(Item::Lost, 1);
            for i in lost {
                push(Item::Note(i), note_h(i));
            }
            if write_lost {
                push(Item::Draft, draft_h);
            }
        }
        self.items = out;
        self.total = y;
        self.search();
        self.clamp();
    }

    fn resize(&mut self, w: usize, h: usize) {
        if self.size == (w, h) {
            return;
        }
        let keep = self.place();
        self.size = (w, h);
        if self.built_for != w {
            self.rebuild();
            self.return_to(keep);
        }
        self.clamp();
    }

    // ── Actions ─────────────────────────────────────────────────────────

    fn step(&mut self, down: bool, extend: bool) {
        let next = if down {
            (self.cursor + 1..self.items.len()).find(|i| self.selectable(*i))
        } else {
            (0..self.cursor).rev().find(|i| self.selectable(*i))
        };
        let Some(next) = next else {
            // The first file's name may have something above it.
            self.top = if down { self.top } else { 0 };
            return;
        };
        self.move_to(next, extend);
    }

    fn move_to(&mut self, i: usize, extend: bool) {
        if extend {
            let from = self.anchor.unwrap_or(self.cursor);
            // A range stays inside one hunk.
            if self.hunk_of(i).is_none() || self.hunk_of(i) != self.hunk_of(from) {
                return;
            }
            self.anchor = Some(from);
        } else {
            self.anchor = None;
        }
        self.cursor = i;
        self.reveal(i);
    }

    fn jump(&mut self, i: usize) {
        // Nothing to go to before the changes are read, or without any.
        let Some(p) = self.items.get(i) else { return };
        self.anchor = None;
        self.cursor = i;
        // A few rows from the top: what follows is what's read.
        self.top = p.y.saturating_sub(1);
        self.clamp();
    }

    fn jump_where(&mut self, down: bool, what: impl Fn(&View, usize) -> bool) -> bool {
        let to = if down {
            (self.cursor + 1..self.items.len()).find(|i| what(self, *i))
        } else {
            (0..self.cursor).rev().find(|i| what(self, *i))
        };
        if let Some(i) = to {
            self.jump(i);
        }
        to.is_some()
    }

    fn hop(&mut self, down: bool, what: impl Fn(&View, usize) -> bool) {
        self.jump_where(down, what);
    }

    pub fn jump_to(&mut self, file: &str, line: u32) {
        if let Some(f) = self.diff.files.iter().find(|f| f.path == file)
            && line > 0
        {
            self.unfolded.insert(f.path.clone());
            self.rebuild();
        }
        let at = (file.to_string(), Part::Line(0, line));
        let to = if line > 0 {
            self.look_up(&at)
        } else {
            self.file_item(file)
        };
        match to {
            Some(i) => self.jump(i),
            None => self.say(format!("{file} has no changes here"), false),
        }
    }

    fn fold(&mut self, f: usize, fold: Option<bool>) {
        let now = self.is_folded(f) || self.is_held_back(&self.diff.files[f]);
        let fold = fold.unwrap_or(!now);
        let path = self.diff.files[f].path.clone();
        if fold {
            self.unfolded.remove(&path);
            self.folded.insert(path.clone());
        } else {
            self.folded.remove(&path);
            self.unfolded.insert(path.clone());
        }
        self.rebuild();
        if let Some(i) = self.file_item(&path) {
            self.anchor = None;
            self.cursor = i;
            self.reveal(i);
        }
    }

    fn toggle_viewed(&mut self, f: usize) {
        let file = &self.diff.files[f];
        let (path, hash) = (file.path.clone(), file.hash);
        let was = self.is_viewed(file);
        self.unfolded.remove(&path);
        self.folded.remove(&path);
        self.cmds.push(Cmd::Notes(Box::new({
            let path = path.clone();
            move |s| {
                if was {
                    s.viewed.remove(&path);
                } else {
                    s.viewed.insert(path, hash);
                }
            }
        })));
        // On to the next one.
        let next = (f + 1..self.diff.files.len())
            .find(|n| !self.is_viewed(&self.diff.files[*n]))
            .map(|n| self.diff.files[n].path.clone());
        if !was && let Some(i) = next.and_then(|p| self.file_item(&p)) {
            self.anchor = None;
            self.cursor = i;
            self.reveal(i);
        }
    }

    /// The hunk's lines picked with the cursor: all of them on one side.
    fn picked(&self) -> Option<(usize, usize, Vec<usize>)> {
        let (f, h) = self.hunk_of(self.cursor)?;
        let from = self.anchor.unwrap_or(self.cursor);
        let r = from.min(self.cursor)..=from.max(self.cursor);
        let mut lines: Vec<usize> = Vec::new();
        for i in r {
            match self.items[i].item {
                Item::Line(_, _, l) => lines.push(l),
                Item::Pair(_, _, a, b) => lines.extend(a.into_iter().chain(b)),
                _ => {}
            }
        }
        lines.sort_unstable();
        lines.dedup();
        (!lines.is_empty()).then_some((f, h, lines))
    }

    fn comment(&mut self) {
        match self.items.get(self.cursor).map(|p| p.item) {
            Some(Item::Note(n)) => {
                let note = self.store.notes[n].clone();
                let mut field = Field::default();
                field.insert(&note.text);
                self.write(Draft {
                    field,
                    id: Some(note.id),
                    note,
                });
                return;
            }
            Some(Item::File(f) | Item::Info(f)) => return self.comment_on_file(f),
            _ => {}
        }
        // On a hunk's head: everything that changed in it.
        if let Some(Item::Hunk(f, h)) = self.items.get(self.cursor).map(|p| p.item) {
            let lines = &self.diff.files[f].hunks[h].lines;
            let changed = |k: Option<Kind>| -> Vec<usize> {
                (0..lines.len())
                    .filter(|l| match k {
                        Some(k) => lines[*l].kind == k,
                        None => lines[*l].kind != Kind::Context,
                    })
                    .collect()
            };
            let mut all = changed(Some(Kind::Added));
            if all.is_empty() {
                all = changed(None);
            }
            if let (Some(a), Some(b)) = (all.first(), all.last()) {
                return self.comment_on(f, h, (*a..=*b).collect());
            }
        }
        // The cursor's side, else the other one of a side-by-side row.
        let here = |v: &View, side: Side| -> Option<Vec<usize>> {
            let from = v.anchor.unwrap_or(v.cursor);
            let r = from.min(v.cursor)..=from.max(v.cursor);
            let l: Vec<usize> = r.filter_map(|i| v.line_of(i, side)).collect();
            (!l.is_empty()).then_some(l)
        };
        let picked = here(self, self.side)
            .or_else(|| here(self, Side::New))
            .or_else(|| here(self, Side::Old));
        let (Some((f, h)), Some(lines)) = (self.hunk_of(self.cursor), picked) else {
            return self.say("Put the cursor on a line to comment on it", false);
        };
        self.comment_on(f, h, lines);
    }

    fn comment_on(&mut self, f: usize, h: usize, mut lines: Vec<usize>) {
        let file = &self.diff.files[f];
        let hunk = &file.hunks[h];
        // Added lines win: a comment is about the code as it is now.
        let old = lines.iter().all(|l| hunk.lines[*l].kind == Kind::Removed);
        let side = if old { Side::Old } else { Side::New };
        lines.retain(|l| hunk.lines[*l].number(side) > 0);
        let (Some(a), Some(b)) = (lines.first(), lines.last()) else {
            return;
        };
        let path = match (&file.before, old) {
            (Some(b), true) => b.clone(),
            _ => file.path.clone(),
        };
        let note = Note {
            file: path,
            old,
            start: hunk.lines[*a].number(side),
            end: hunk.lines[*b].number(side),
            lines: lines
                .iter()
                .map(|l| self.diff.text(&hunk.lines[*l]))
                .collect(),
            ..Note::default()
        };
        self.write(Draft {
            field: Field::default(),
            note,
            id: None,
        });
    }

    fn comment_on_file(&mut self, f: usize) {
        let note = Note {
            file: self.diff.files[f].path.clone(),
            ..Note::default()
        };
        self.write(Draft {
            field: Field::default(),
            note,
            id: None,
        });
    }

    fn write(&mut self, d: Draft) {
        let keep = self.place();
        self.draft = Some(d);
        self.mode = Mode::Write;
        self.rebuild();
        self.return_to(keep);
        self.reveal_draft();
    }

    fn reveal_draft(&mut self) {
        if let Some(i) = self.items.iter().position(|p| p.item == Item::Draft) {
            self.reveal(i);
        }
    }

    fn end_draft(&mut self, save: bool) {
        let Some(d) = self.draft.take() else { return };
        self.mode = Mode::Browse;
        self.anchor = None;
        let text = d.field.text().trim().to_string();
        let keep = self.place();
        if save && !text.is_empty() {
            let note = Note {
                text,
                stage: Stage::Open,
                ..d.note
            };
            self.cmds.push(Cmd::Notes(Box::new(move |s| {
                match d.id.and_then(|id| s.notes.iter_mut().find(|n| n.id == id)) {
                    // Changed words are news for the agent.
                    Some(n) => {
                        n.text = note.text;
                        n.stage = Stage::Open;
                    }
                    None => {
                        s.add(note);
                    }
                }
            })));
        }
        self.rebuild();
        self.return_to(keep);
    }

    fn remove_note(&mut self) {
        let Some(Item::Note(n)) = self.items.get(self.cursor).map(|p| p.item) else {
            return self.say("x deletes the comment under the cursor", false);
        };
        let id = self.store.notes[n].id;
        self.step(false, false);
        self.cmds.push(Cmd::Notes(Box::new(move |s| {
            s.notes.retain(|n| n.id != id)
        })));
    }

    fn set_done(&mut self) {
        let Some(Item::Note(n)) = self.items.get(self.cursor).map(|p| p.item) else {
            return self.say("d on a comment marks it as done; D discards changes", false);
        };
        let (id, was) = (self.store.notes[n].id, self.store.notes[n].stage);
        self.cmds.push(Cmd::Notes(Box::new(move |s| {
            if let Some(n) = s.notes.iter_mut().find(|n| n.id == id) {
                n.stage = if was == Stage::Done {
                    Stage::Open
                } else {
                    Stage::Done
                };
            }
        })));
    }

    fn clear_done(&mut self) {
        let done = self.count(Stage::Done);
        if done == 0 {
            return self.say("No finished comments to clear", false);
        }
        self.cmds.push(Cmd::Notes(Box::new(|s| {
            s.notes.retain(|n| n.stage != Stage::Done)
        })));
        self.say(format!("Cleared {done} finished"), false);
    }

    fn count(&self, s: Stage) -> usize {
        self.store.notes.iter().filter(|n| n.stage == s).count()
    }

    /// Stages (or unstages) what the cursor is on: a file, a hunk, or the
    /// picked lines.
    fn stage(&mut self) {
        let act = match self.scope {
            Scope::All | Scope::Unstaged => Act::Stage,
            Scope::Staged => Act::Unstage,
            _ => {
                return self.say("Staging works with All, Unstaged and Staged (Tab)", false);
            }
        };
        match self.items.get(self.cursor).map(|p| p.item) {
            Some(Item::File(f) | Item::Info(f)) => self.stage_file(f, act),
            _ => self.change_lines(act),
        }
    }

    fn stage_file(&mut self, f: usize, act: Act) {
        let f = &self.diff.files[f];
        let mut paths = vec![f.path.clone()];
        if f.change == Change::Renamed {
            paths.extend(f.before.clone());
        }
        let said = format!("{} {}", act.done(), f.path);
        self.cmds.push(Cmd::Paths(act, paths, said));
    }

    fn change_lines(&mut self, act: Act) {
        let Some((f, h)) = self.hunk_of(self.cursor) else {
            return self.say("Put the cursor on a change", false);
        };
        let pick = self.anchor.and_then(|_| self.picked()).map(|(_, _, l)| l);
        self.change_hunk(f, h, pick, act);
    }

    fn change_hunk(&mut self, f: usize, h: usize, pick: Option<Vec<usize>>, act: Act) {
        let what = match &pick {
            Some(l) if l.len() == 1 => "the line".to_string(),
            Some(l) => format!("{} lines", l.len()),
            None => "the hunk".to_string(),
        };
        // Side by side, a picked block has all its lines: one range.
        let range = pick.map(|l| l[0]..l[l.len() - 1] + 1);
        // What a turn did and somebody undid is done again.
        let turn = self.scope == Scope::Turn;
        let redo = turn && self.now_of(f, h) == Now::Undone;
        let Some(patch) = self.diff.patch(f, h, range, act.reverse() && !redo) else {
            return self.say("No changed lines there", false);
        };
        let path = self.diff.files[f].path.clone();
        if turn {
            let said = format!("{} {what} in {path}", undone(redo));
            self.cmds.push(Cmd::Part(patch, redo, said));
            self.anchor = None;
            return;
        }
        let said = format!("{} {what} in {path}", act.done());
        let cmd = Cmd::Patch(act, patch, said);
        if act == Act::Discard {
            self.mode = Mode::Ask {
                text: format!("Discard {what} in {path}?"),
                yes: Some(cmd),
            };
        } else {
            self.cmds.push(cmd);
        }
        self.anchor = None;
    }

    /// Undoes what a turn did where the cursor is, or does it again.
    fn undo_turn(&mut self) {
        let Some(Item::File(f) | Item::Info(f)) = self.items.get(self.cursor).map(|p| p.item)
        else {
            return self.change_lines(Act::Discard);
        };
        let file = &self.diff.files[f];
        let mut paths = vec![file.path.clone()];
        if file.change == Change::Renamed {
            paths.extend(file.before.clone());
        }
        let redo = self.is_undone(f);
        let said = format!("{} {}", undone(redo), file.path);
        self.cmds.push(Cmd::Whole(paths, redo, said));
    }

    fn discard(&mut self) {
        if self.scope == Scope::Turn {
            return self.undo_turn();
        }
        if !matches!(self.scope, Scope::All | Scope::Unstaged) {
            return self.say("Discarding works with All and Unstaged (Tab)", false);
        }
        match self.items.get(self.cursor).map(|p| p.item) {
            Some(Item::File(f) | Item::Info(f)) => {
                let path = self.diff.files[f].path.clone();
                match self.diff.file_patch(f) {
                    Some(p) => {
                        self.mode = Mode::Ask {
                            text: format!("Discard all changes in {path}?"),
                            yes: Some(Cmd::Patch(Act::Discard, p, format!("Discarded {path}"))),
                        }
                    }
                    None => self.say("This file can't be put back from its diff: use Git", true),
                }
            }
            _ => self.change_lines(Act::Discard),
        }
    }

    fn open_file(&mut self) {
        let Some(f) = self.file_of(self.cursor) else {
            return;
        };
        let file = &self.diff.files[f];
        if file.change == Change::Deleted {
            return self.say("The file is deleted", false);
        }
        let line = match self.items[self.cursor].item {
            Item::Hunk(_, h) => file.hunks[h].new,
            Item::Line(..) | Item::Pair(..) => {
                let (_, h) = self.hunk_of(self.cursor).unwrap_or_default();
                // A removed line opens where it was.
                let at = self
                    .line_of(self.cursor, Side::New)
                    .or_else(|| self.line_of(self.cursor, Side::Old))
                    .unwrap_or(0);
                file.hunks[h].lines[..=at]
                    .iter()
                    .rev()
                    .find(|l| l.new > 0)
                    .map_or(1, |l| l.new)
            }
            _ => file.hunks.first().map_or(1, |h| h.new),
        };
        self.cmds.push(Cmd::Open(file.path.clone(), line.max(1)));
    }

    fn copy(&mut self) {
        let text = match self.items.get(self.cursor).map(|p| p.item) {
            Some(Item::Note(n)) => self.store.notes[n].text.clone(),
            Some(Item::File(f) | Item::Info(f)) => self.diff.files[f].path.clone(),
            _ => match self.picked() {
                Some((f, h, lines)) => {
                    let hunk = &self.diff.files[f].hunks[h];
                    let of = |l: &usize| self.diff.text(&hunk.lines[*l]);
                    lines.iter().map(of).collect::<Vec<_>>().join("\n")
                }
                None => return,
            },
        };
        self.cmds.push(Cmd::Copy(text));
        self.say("Copied", false);
    }

    fn send(&mut self) {
        if self.count(Stage::Open) == 0 {
            let text = if self.store.notes.is_empty() {
                "No comments yet: c writes one on the line under the cursor"
            } else {
                "Every comment is sent already (Enter on one changes it)"
            };
            return self.say(text, false);
        }
        self.mode = Mode::Agents(Menu::default());
        self.cmds.push(Cmd::Agents);
    }

    fn deliver(&mut self, to: To) {
        self.mode = Mode::Browse;
        // In the order of the diff, with the numbers of now.
        let mut open: Vec<(Spot, Note)> = self
            .store
            .notes
            .iter()
            .filter(|n| n.stage == Stage::Open)
            .map(|n| {
                let (spot, moved) = notes::find(&self.diff, n);
                let mut n = n.clone();
                if let Some((a, b)) = moved {
                    (n.start, n.end) = (a, b);
                }
                (spot, n)
            })
            .collect();
        open.sort_by_key(|(s, n)| (*s, n.id));
        let list: Vec<&Note> = open.iter().map(|(_, n)| n).collect();
        let what = match &self.scope {
            Scope::Branch => "the changes of this branch".to_string(),
            Scope::Range(r) => format!("the changes in {r}"),
            Scope::Turn => "what one turn of a chat changed".to_string(),
            _ => "the changes in this repository".to_string(),
        };
        let ids = list.iter().map(|n| n.id).collect();
        let text = notes::message(&list, &what);
        self.cmds.push(Cmd::Send(to, text, ids));
    }

    fn search(&mut self) {
        self.found.clear();
        let q = self.find.text();
        if q.is_empty() {
            return;
        }
        let exact = q.chars().any(char::is_uppercase);
        let q = if exact {
            q.to_string()
        } else {
            q.to_lowercase()
        };
        let has = |t: &str| {
            if exact {
                t.contains(&q)
            } else {
                t.to_lowercase().contains(&q)
            }
        };
        self.found = (0..self.items.len())
            .filter(|i| match self.items[*i].item {
                Item::File(f) => has(&self.diff.files[f].path),
                Item::Note(n) => has(&self.store.notes[n].text),
                Item::Line(f, h, l) => has(&self.diff.text(&self.diff.files[f].hunks[h].lines[l])),
                Item::Pair(f, h, a, b) => a
                    .into_iter()
                    .chain(b)
                    .any(|l| has(&self.diff.text(&self.diff.files[f].hunks[h].lines[l]))),
                _ => false,
            })
            .collect();
    }

    fn next_found(&mut self, down: bool, stay: bool) {
        let next = if down {
            self.found
                .iter()
                .find(|i| **i > self.cursor || stay && **i == self.cursor)
                .or(self.found.first())
        } else {
            self.found
                .iter()
                .rev()
                .find(|i| **i < self.cursor)
                .or(self.found.last())
        };
        match next.copied() {
            Some(i) => self.move_to(i, false),
            None if !self.find.is_empty() => self.say("Nothing found", false),
            None => {}
        }
    }

    fn files_matching(&self, q: &str) -> Vec<usize> {
        let q = q.to_lowercase();
        (0..self.diff.files.len())
            .filter(|f| {
                let p = self.diff.files[*f].path.to_lowercase();
                q.split_whitespace().all(|w| p.contains(w))
            })
            .collect()
    }

    fn set_scope(&mut self, s: Scope) {
        self.scope = s;
        self.anchor = None;
        self.cmds.push(Cmd::Reload);
    }

    fn next_scope(&mut self, back: bool) {
        let mut all = vec![Scope::All, Scope::Unstaged, Scope::Staged];
        if self.base.is_some() {
            all.push(Scope::Branch);
        }
        if self.turn {
            all.push(Scope::Turn);
        }
        if !self.git {
            return self.say("Without Git there is only this turn to look at", false);
        }
        if matches!(self.scope, Scope::Range(_)) {
            return self.say("Showing a range: open Review without one to switch", false);
        }
        let n = all.len();
        let at = all.iter().position(|s| *s == self.scope).unwrap_or(0);
        let to = if back { (at + n - 1) % n } else { (at + 1) % n };
        self.set_scope(all.swap_remove(to));
    }

    fn set_context(&mut self, more: bool) {
        const STEPS: [u32; 5] = [0, 3, 10, 30, 100_000];
        let at = STEPS.iter().position(|s| *s >= self.context).unwrap_or(1);
        let to = if more {
            (at + 1).min(4)
        } else {
            at.saturating_sub(1)
        };
        if STEPS[to] == self.context {
            return;
        }
        self.context = STEPS[to];
        self.say(
            match self.context {
                100_000 => "Whole files".to_string(),
                n => format!("{n} lines around each change"),
            },
            false,
        );
        self.cmds.push(Cmd::Reload);
    }

    fn toggle_split(&mut self) {
        if self.size.0 < SPLIT_MIN {
            return self.say(format!("Side by side needs {SPLIT_MIN} columns"), false);
        }
        let keep = self.place();
        self.split = !self.split;
        self.side = Side::New;
        self.rebuild();
        self.return_to(keep);
        self.reveal(self.cursor);
    }

    // ── Keys and mouse ──────────────────────────────────────────────────

    pub fn key(&mut self, k: &Key) {
        self.message = None;
        match &mut self.mode {
            Mode::Browse => self.browse(k),
            Mode::Write => self.write_key(k),
            Mode::Help => self.mode = Mode::Browse,
            Mode::Ask { yes, .. } => {
                let cmd = yes.take().filter(|_| is_yes(k));
                self.cmds.extend(cmd);
                self.mode = Mode::Browse;
            }
            Mode::Find => match k.key {
                K::Esc => {
                    self.find.set("");
                    self.found.clear();
                    self.mode = Mode::Browse;
                }
                K::Enter => {
                    if self.find.is_empty() {
                        self.mode = Mode::Browse;
                    } else {
                        self.next_found(k.mods & m::SHIFT == 0, false);
                    }
                }
                K::Down => self.next_found(true, false),
                K::Up => self.next_found(false, false),
                K::Char('g') if k.mods & m::SUPER != 0 => {
                    self.next_found(k.mods & m::SHIFT == 0, false)
                }
                _ => {
                    if edit_key(&mut self.find, k) {
                        self.search();
                        self.next_found(true, true);
                    }
                }
            },
            Mode::Files { query, sel } => match k.key {
                K::Esc => self.mode = Mode::Browse,
                K::Up => *sel = sel.saturating_sub(1),
                K::Down => *sel += 1,
                K::Enter => {
                    let (q, sel) = (query.text().to_string(), *sel);
                    self.mode = Mode::Browse;
                    let list = self.files_matching(&q);
                    if let Some(f) = list.get(sel.min(list.len().saturating_sub(1))) {
                        self.jump_to(&self.diff.files[*f].path.clone(), 0);
                    }
                }
                _ => {
                    if edit_key(query, k) {
                        *sel = 0;
                    }
                }
            },
            Mode::Agents(menu) => {
                let picked = menu.key(k);
                self.picked_agent(picked);
            }
        }
    }

    fn picked_agent(&mut self, p: Picked) {
        match p {
            Picked::To(to) => self.deliver(to),
            Picked::Close => self.mode = Mode::Browse,
            Picked::Nothing => {}
        }
    }

    fn write_key(&mut self, k: &Key) {
        let cols = self.note_cols();
        let Some(d) = &mut self.draft else {
            self.mode = Mode::Browse;
            return;
        };
        let shift = k.mods & m::SHIFT != 0;
        match k.key {
            K::Esc => return self.end_draft(false),
            K::Enter if k.mods & (m::SHIFT | m::ALT) != 0 => d.field.insert("\n"),
            K::Enter => return self.end_draft(true),
            K::Up | K::Down => {
                let down = k.key == K::Down;
                if !vertical(&mut d.field, cols, down, shift) {
                    let end = if down { Move::End } else { Move::Start };
                    d.field.go(end, shift);
                }
            }
            K::Char('c') if k.mods & m::SUPER != 0 => {
                self.cmds.push(Cmd::Copy(d.field.selected().to_string()));
                return;
            }
            _ => {
                if !edit_key(&mut d.field, k) {
                    return;
                }
            }
        }
        self.draft_changed();
    }

    fn draft_changed(&mut self) {
        let keep = self.place();
        self.rebuild();
        self.return_to(keep);
        self.reveal_draft();
    }

    pub fn paste(&mut self, t: &str) {
        match &mut self.mode {
            Mode::Write => {
                if let Some(d) = &mut self.draft {
                    d.field.insert(t);
                    self.draft_changed();
                }
            }
            Mode::Find => {
                self.find.insert(t.lines().next().unwrap_or(""));
                self.search();
                self.next_found(true, true);
            }
            Mode::Files { query, .. } => query.insert(t.lines().next().unwrap_or("")),
            _ => {}
        }
    }

    fn browse(&mut self, k: &Key) {
        let shift = k.mods & m::SHIFT != 0;
        let alt = k.mods & m::ALT != 0;
        let cmd = k.mods & m::SUPER != 0;
        let ctrl = k.mods & m::CTRL != 0;
        let is_hunk = |v: &View, i: usize| matches!(v.items[i].item, Item::Hunk(..));
        let is_file = |v: &View, i: usize| matches!(v.items[i].item, Item::File(_));
        let is_note = |v: &View, i: usize| matches!(v.items[i].item, Item::Note(_));
        let page = self.body().saturating_sub(2).max(1);
        let c = match &k.key {
            K::Up if cmd => return self.jump(self.first()),
            K::Down if cmd => return self.go_last(),
            K::Up if alt => return self.hop(false, is_hunk),
            K::Down if alt => return self.hop(true, is_hunk),
            K::Up => return self.step(false, shift),
            K::Down => return self.step(true, shift),
            K::PageUp => return self.page(false, page),
            K::PageDown => return self.page(true, page),
            K::Home => return self.jump(self.first()),
            K::End => return self.go_last(),
            K::Left | K::Right => {
                let right = k.key == K::Right;
                if let Some(Item::File(f)) = self.items.get(self.cursor).map(|p| p.item) {
                    return self.fold(f, Some(!right));
                }
                if self.is_split() {
                    self.side = if right { Side::New } else { Side::Old };
                }
                return;
            }
            K::Enter => {
                return match self.items.get(self.cursor).map(|p| p.item) {
                    Some(Item::File(f) | Item::Info(f)) => self.fold(f, None),
                    Some(Item::Hunk(..)) => self.step(true, false),
                    _ => self.comment(),
                };
            }
            K::Tab => return self.next_scope(shift),
            K::Esc => {
                if self.anchor.take().is_none() && !self.find.is_empty() {
                    self.find.set("");
                    self.found.clear();
                }
                return;
            }
            K::Backspace | K::Delete => return self.remove_note(),
            K::Char(c) => *c,
            K::F(1) => 'h',
            _ => return,
        };
        // The letter as typed (⇧ makes it a capital), on a US layout.
        let typed = k.text.as_deref().and_then(|t| t.chars().next());
        let c = latin(typed.unwrap_or(c));
        if cmd {
            match c.to_ascii_lowercase() {
                'c' => self.copy(),
                'f' => self.mode = Mode::Find,
                'g' => self.next_found(!shift, false),
                'z' => self.cmds.push(Cmd::Undo),
                _ => {}
            }
            return;
        }
        if ctrl {
            match c.to_ascii_lowercase() {
                'd' => self.page(true, page / 2),
                'u' => self.page(false, page / 2),
                'f' => self.page(true, page),
                'b' => self.page(false, page),
                'n' => self.step(true, false),
                'p' => self.step(false, false),
                'c' | 'q' => self.cmds.push(Cmd::Quit),
                _ => {}
            }
            return;
        }
        match c {
            'j' => self.step(true, false),
            'k' => self.step(false, false),
            'J' => self.step(true, true),
            'K' => self.step(false, true),
            'g' => self.jump(self.first()),
            'G' => self.go_last(),
            'n' => self.hop(true, is_hunk),
            'p' => self.hop(false, is_hunk),
            'N' | '}' => self.hop(true, is_file),
            'P' | '{' => self.hop(false, is_file),
            ']' | '[' => {
                if !self.jump_where(c == ']', is_note) {
                    self.say("No more comments that way", false);
                }
            }
            'c' => self.comment(),
            'C' => match self.file_of(self.cursor) {
                Some(f) => self.comment_on_file(f),
                None => self.say("Put the cursor in a file", false),
            },
            'x' => self.remove_note(),
            'd' => self.set_done(),
            'X' => self.clear_done(),
            'a' => self.send(),
            ' ' => self.stage(),
            'S' => {
                let act = if self.scope == Scope::Staged {
                    Act::Unstage
                } else {
                    Act::Stage
                };
                match self.file_of(self.cursor) {
                    Some(f) if self.scope.stages() => self.stage_file(f, act),
                    _ => self.stage(),
                }
            }
            'D' => self.discard(),
            'z' => self.cmds.push(Cmd::Undo),
            'm' => {
                if let Some(f) = self.file_of(self.cursor) {
                    self.toggle_viewed(f);
                }
            }
            's' => self.toggle_split(),
            'e' | 'o' => self.open_file(),
            'y' => self.copy(),
            'f' => {
                self.mode = Mode::Files {
                    query: Field::default(),
                    sel: 0,
                }
            }
            '/' | '.' => {
                self.find.select_all();
                self.mode = Mode::Find;
            }
            '+' | '=' => self.set_context(true),
            '-' | '_' => self.set_context(false),
            'r' => self.cmds.push(Cmd::Reload),
            '?' | ',' | 'h' => self.mode = Mode::Help,
            'q' => self.cmds.push(Cmd::Quit),
            _ => {}
        }
    }

    fn go_last(&mut self) {
        if let Some(i) = (0..self.items.len()).rev().find(|i| self.selectable(*i)) {
            self.move_to(i, false);
            self.top = self.total;
            self.clamp();
        }
    }

    fn page(&mut self, down: bool, by: usize) {
        self.anchor = None;
        let Some(y) = self.items.get(self.cursor).map(|p| p.y) else {
            return;
        };
        let to = if down { y + by } else { y.saturating_sub(by) };
        let at = self.items.partition_point(|p| p.y + p.h <= to);
        let i = (at..self.items.len())
            .find(|i| self.selectable(*i))
            .or_else(|| (0..self.items.len()).rev().find(|i| self.selectable(*i)));
        if let Some(i) = i {
            self.top = if down {
                self.top + by
            } else {
                self.top.saturating_sub(by)
            };
            self.clamp();
            self.cursor = i;
            self.reveal(i);
        }
    }

    pub fn mouse(&mut self, kind: MouseKind, col: usize, row: usize, mods: u8) {
        let mut hit = self
            .hits
            .iter()
            .rev()
            .find(|(r, c, _)| *r == row && c.contains(&col))
            .map(|h| h.2);
        // Moving, with a button or without one.
        if kind == MouseKind::Drag {
            self.pointer = Some((col, row));
        }
        match kind {
            MouseKind::WheelDown if matches!(self.mode, Mode::Help) => self.help_top += 1,
            MouseKind::WheelUp if matches!(self.mode, Mode::Help) => {
                self.help_top = self.help_top.saturating_sub(1);
            }
            MouseKind::WheelDown => {
                self.top += 3;
                self.clamp();
            }
            MouseKind::WheelUp => self.top = self.top.saturating_sub(3),
            MouseKind::Press => {
                self.message = None;
                self.press = None;
                let twice = self.presses.again(col, row);
                match (&self.mode, hit) {
                    (Mode::Help, Some(Hit::Press(c))) => {
                        self.mode = Mode::Browse;
                        return self.key(&press(c));
                    }
                    // A double click on what asked is no answer.
                    (Mode::Ask { .. }, _) if twice => return,
                    (Mode::Ask { .. }, Some(Hit::Yes)) => return self.key(&press('y')),
                    (Mode::Write, Some(Hit::Key(c))) => return self.key(&press(c)),
                    (Mode::Write, Some(Hit::NewLine)) => return self.paste("\n"),
                    (Mode::Find, Some(Hit::Found(on))) => return self.next_found(on, false),
                    (Mode::Find, Some(Hit::Key(c))) => return self.key(&press(c)),
                    _ => {}
                }
                if let Mode::Agents(_) | Mode::Files { .. } | Mode::Help | Mode::Ask { .. } =
                    self.mode
                {
                    match hit {
                        Some(Hit::Choice(i)) => match &mut self.mode {
                            Mode::Agents(menu) => {
                                let picked = menu.pick(i);
                                self.picked_agent(picked);
                            }
                            Mode::Files { sel, .. } => {
                                *sel = i;
                                self.key(&Key {
                                    key: K::Enter,
                                    mods: 0,
                                    text: None,
                                });
                            }
                            _ => {}
                        },
                        _ => self.mode = Mode::Browse,
                    }
                    return;
                }
                if matches!(self.mode, Mode::Write) {
                    // A click elsewhere keeps what was written.
                    let empty = self.draft.as_ref().is_none_or(|d| d.field.is_empty());
                    if !empty {
                        return;
                    }
                    // The rows below move up: the click is for what it hit.
                    let at = match hit {
                        Some(Hit::Item(i)) => Some(self.anchor_of(i)),
                        _ => None,
                    };
                    self.end_draft(false);
                    if let Some(a) = at {
                        hit = self.look_up(&a).map(Hit::Item);
                    }
                }
                match hit {
                    Some(Hit::Scope) => self.next_scope(mods & m::SHIFT != 0),
                    Some(Hit::Split) => self.toggle_split(),
                    Some(Hit::Send) => self.send(),
                    Some(Hit::Help) => self.mode = Mode::Help,
                    Some(Hit::Files) => {
                        self.mode = Mode::Files {
                            query: Field::default(),
                            sel: 0,
                        }
                    }
                    Some(Hit::Viewed(f)) => self.toggle_viewed(f),
                    Some(Hit::Stage(f, h)) => {
                        let act = if self.scope == Scope::Staged {
                            Act::Unstage
                        } else {
                            Act::Stage
                        };
                        self.change_hunk(f, h, None, act);
                    }
                    Some(Hit::Discard(f, h)) => self.change_hunk(f, h, None, Act::Discard),
                    Some(Hit::Item(i)) => self.press_item(i, col, mods),
                    Some(Hit::Key(c)) => self.key(&press(c)),
                    Some(
                        Hit::Choice(_) | Hit::Yes | Hit::Press(_) | Hit::NewLine | Hit::Found(_),
                    )
                    | None => {}
                }
            }
            MouseKind::Drag => {
                let Some((from, _)) = self.press else { return };
                // Past the edges the list scrolls.
                if row == 0 {
                    self.top = self.top.saturating_sub(1);
                } else if row > self.body() {
                    self.top += 1;
                    self.clamp();
                }
                let y = self.top + row.clamp(1, self.body()) - 1;
                let i = self.items.partition_point(|p| p.y + p.h <= y);
                if i < self.items.len()
                    && self.hunk_of(i).is_some()
                    && self.hunk_of(i) == self.hunk_of(from)
                    && self
                        .line_of(i, Side::New)
                        .or(self.line_of(i, Side::Old))
                        .is_some()
                {
                    self.anchor = (i != from).then_some(from);
                    self.cursor = i;
                }
            }
            MouseKind::Release => {
                if let Some((_, true)) = self.press.take() {
                    self.comment();
                }
            }
            _ => {}
        }
    }

    fn press_item(&mut self, i: usize, col: usize, mods: u8) {
        if !self.selectable(i) {
            return;
        }
        if let Item::File(f) = self.items[i].item {
            return self.fold(f, None);
        }
        if let Item::Info(f) = self.items[i].item {
            return self.fold(f, Some(false));
        }
        if mods & m::SHIFT != 0 {
            return self.move_to(i, true);
        }
        // Clicking a comment again opens it for changes.
        if matches!(self.items[i].item, Item::Note(_)) && self.cursor == i {
            return self.comment();
        }
        self.anchor = None;
        self.cursor = i;
        let d = self.digits();
        let half = self.size.0 / 2;
        let gutter = if self.is_split() {
            self.side = if col >= half { Side::New } else { Side::Old };
            col % half.max(1) < d + 2
        } else {
            col < 2 * d + 3
        };
        if self.line_of(i, self.side).is_some() {
            self.press = Some((i, gutter));
        }
    }

    // ── Drawing ─────────────────────────────────────────────────────────

    /// The screen as rows, and where the text cursor is.
    pub fn draw(&mut self, w: usize, h: usize) -> (Vec<String>, Option<(usize, usize)>) {
        let h = h.max(4);
        self.resize(w, h);
        if self
            .message
            .as_ref()
            .is_some_and(|m| m.2.elapsed() >= NOTE_FOR)
        {
            self.message = None;
        }
        self.hits.clear();
        let mut rows = vec![self.draw_head(w)];
        let mut caret = None;
        let body = self.body();
        if self.items.is_empty() {
            let at = rows.len();
            rows.extend(self.draw_empty(w, body, at));
        } else {
            let mut i = self.items.partition_point(|p| p.y + p.h <= self.top);
            let mut y = self.top;
            while rows.len() < body + 1 {
                let Some(p) = self.items.get(i).copied() else {
                    rows.push(Ink::new(w).done(None));
                    continue;
                };
                for part in y - p.y..p.h {
                    if rows.len() > body {
                        break;
                    }
                    self.hits.push((rows.len(), 0..w, Hit::Item(i)));
                    let (row, at) = self.draw_item(i, p.item, part, w, rows.len());
                    if let Some(x) = at {
                        caret = Some((x, rows.len()));
                    }
                    rows.push(row);
                }
                y = p.y + p.h;
                i += 1;
            }
        }
        rows.truncate(h - 1);
        rows.push(self.draw_foot(w, h - 1, &mut caret));
        self.draw_overlay(&mut rows, w, &mut caret);
        let (mode, items) = (&self.mode, &self.items);
        light(&mut rows, &self.hits, self.pointer, &self.colors, |h| {
            match h {
                Hit::Press(_) | Hit::Yes => true,
                Hit::Choice(_) => !matches!(mode, Mode::Browse),
                Hit::Key(_) | Hit::NewLine | Hit::Found(_) => {
                    matches!(mode, Mode::Browse | Mode::Write | Mode::Find)
                }
                // Lines of code aren't buttons.
                Hit::Item(i) => {
                    matches!(mode, Mode::Browse)
                        && matches!(
                            items.get(*i).map(|p| p.item),
                            Some(Item::File(_) | Item::Note(_))
                        )
                }
                _ => matches!(mode, Mode::Browse),
            }
        });
        (rows, caret)
    }

    /// What there is to say without changes; `at`: the screen's row it
    /// starts on.
    fn draw_empty(&mut self, w: usize, n: usize, at: usize) -> Vec<String> {
        let text = match (&self.scope, self.loaded) {
            (_, false) => "Reading the changes…",
            (Scope::Staged, _) => "Nothing is staged",
            (Scope::Unstaged, _) => "No unstaged changes",
            (Scope::Branch | Scope::Range(_), _) => "No differences",
            (Scope::Turn, _) => "The turn changed no files",
            _ => "No changes",
        };
        let cols = w.saturating_sub(4).min(70);
        let mut lines = vec![text.to_string()];
        if self.loaded {
            let what = "Changes are read here, with comments on lines for an agent.";
            lines.push(String::new());
            lines.extend(
                prose(what, cols)
                    .into_iter()
                    .map(|r| what[r].trim_end().into()),
            );
        }
        let tall = lines.len() + if self.loaded { 2 } else { 0 };
        let from = n.saturating_sub(tall) / 2;
        (0..n)
            .map(|r| {
                let mut ink = Ink::new(w);
                let i = r.checked_sub(from);
                if let Some(t) = i.and_then(|i| lines.get(i)) {
                    ink.to(w.saturating_sub(cells(t)) / 2, None);
                    ink.put(t, DIM, None);
                } else if self.loaded && i == Some(lines.len() + 1) {
                    let other = [
                        Button::new("Show Other Changes", "Tab", Hit::Key('\t')).main(),
                        Button::new("Look Again", "r", Hit::Key('r')),
                    ];
                    let wide: usize = other.iter().map(|b| b.width(true) + 1).sum();
                    ink.to(w.saturating_sub(wide + 1) / 2, None);
                    let more = Some(Hit::Help);
                    let hits = put_buttons(&mut ink, &other, more, &self.colors, None);
                    self.hits
                        .extend(hits.into_iter().map(|(c, h)| (at + r, c, h)));
                }
                ink.done(None)
            })
            .collect()
    }

    fn draw_head(&mut self, w: usize) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let chip = Some(mix(self.colors.bg, self.colors.fg, 0.16));
        let mut ink = Ink::new(w);
        ink.put(" ", "", bg);
        let from = ink.col;
        let scope = match &self.scope {
            Scope::Branch => format!("Branch vs {}", self.base.as_deref().unwrap_or("?")),
            s => s.label(),
        };
        ink.put(&format!(" {scope} ▾ "), "1", chip);
        self.hits.push((0, from..ink.col, Hit::Scope));
        let (n, a, r) = self
            .diff
            .files
            .iter()
            .fold((0, 0, 0), |s, f| (s.0 + 1, s.1 + f.added, s.2 + f.removed));
        let from = ink.col;
        let files = if n == 1 { "file" } else { "files" };
        ink.put(&format!("  {n} {files} "), "", bg);
        self.hits.push((0, from..ink.col, Hit::Files));
        ink.put(&format!(" +{a}"), "32", bg);
        ink.put(&format!(" −{r}"), "31", bg);
        let seen = self.diff.files.iter().filter(|f| self.is_viewed(f)).count();
        if seen > 0 {
            ink.put(&format!("   {seen}/{n} viewed"), DIM, bg);
        }
        // From the right: send, side by side.
        let open = self.count(Stage::Open);
        let send = match open {
            0 => " Send to agent ".to_string(),
            1 => " Send 1 comment ".to_string(),
            n => format!(" Send {n} comments "),
        };
        let split = if self.is_split() {
            " Side by side "
        } else {
            " Unified "
        };
        let at = w.saturating_sub(cells(&send) + cells(split) + 3);
        if at > ink.col {
            ink.to(at, bg);
            let from = ink.col;
            ink.put(split, "", chip);
            self.hits.push((0, from..ink.col, Hit::Split));
            ink.put(" ", "", bg);
            let from = ink.col;
            ink.put(
                &send,
                if open > 0 { "1;30;43" } else { DIM },
                chip.filter(|_| open == 0),
            );
            self.hits.push((0, from..ink.col, Hit::Send));
        }
        ink.done(bg)
    }

    fn draw_foot(&mut self, w: usize, row: usize, caret: &mut Option<(usize, usize)>) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let mut ink = Ink::new(w);
        if let Mode::Ask { text, .. } = &self.mode {
            let (yes, _) = put_question(&mut ink, w, text, "1;31", bg, &self.colors);
            self.hits.push((row, yes, Hit::Yes));
            return ink.done(bg);
        }
        if matches!(self.mode, Mode::Find) {
            ink.put(" Find: ", DIM, bg);
            let x = ink.col + cells(&self.find.text()[..self.find.caret()]);
            ink.put(self.find.text(), "", bg);
            *caret = Some((x.min(w.saturating_sub(1)), row));
            let at = self.found.iter().position(|i| *i == self.cursor);
            let n = match (self.find.is_empty(), at) {
                (true, _) => String::new(),
                (_, Some(i)) => format!("{} of {}", i + 1, self.found.len()),
                _ => format!("{} found", self.found.len()),
            };
            let buttons = [
                Button::new("Previous", "⇧↩", Hit::Found(false)),
                Button::new("Next", "↩", Hit::Found(true)),
                Button::new("Close", "Esc", Hit::Key('\x1b')),
            ];
            // Right of the count, where the text leaves room: with the keys
            // if there is that much.
            let wide = |keys| {
                let cells_of = |b: &Button<Hit>| b.width(keys) + 1;
                buttons.iter().map(cells_of).sum::<usize>() + cells(&n) + 3
            };
            let room = [wide(true), wide(false)]
                .into_iter()
                .find(|room| ink.col + room < w);
            if let Some(room) = room {
                ink.to(w - room, bg);
                ink.put(&n, DIM, bg);
                let hits = put_buttons(&mut ink, &buttons, None, &self.colors, bg);
                self.hits.extend(hits.into_iter().map(|(c, h)| (row, c, h)));
            } else {
                ink.to(w.saturating_sub(cells(&n) + 1), bg);
                ink.put(&n, DIM, bg);
            }
            return ink.done(bg);
        }
        if let Some((text, bad, _)) = &self.message {
            let code = if *bad { "31" } else { ACCENT };
            put_message(&mut ink, w, text, code, bg);
            return ink.done(bg);
        }
        // A comment being written would take the letters.
        let more = (!matches!(self.mode, Mode::Write)).then_some(Hit::Help);
        let hits = put_buttons(&mut ink, &self.buttons(), more, &self.colors, bg);
        self.hits.extend(hits.into_iter().map(|(c, h)| (row, c, h)));
        ink.done(bg)
    }

    /// What can be done with the line at the cursor, then with the review.
    fn buttons(&self) -> Vec<Button<Hit>> {
        let key = |label: &str, key, c| Button::new(label, key, Hit::Key(c));
        if matches!(self.mode, Mode::Write) {
            return vec![
                key("Save", "↩", '\n').main(),
                Button::new("New Line", "⇧↩", Hit::NewLine),
                key("Cancel", "Esc", '\x1b'),
            ];
        }
        let mut all = Vec::new();
        let item = self.items.get(self.cursor).map(|p| p.item);
        let file = self.file_of(self.cursor);
        let stages = self.scope.stages();
        let turn = self.scope == Scope::Turn;
        let staged = self.scope == Scope::Staged;
        let stage = if staged { "Unstage" } else { "Stage" };
        // ⇧D: discards a change, or undoes what a turn did.
        let discard = match (&self.scope, item) {
            (Scope::All | Scope::Unstaged, _) => Some("Discard"),
            (Scope::Turn, Some(Item::File(f) | Item::Info(f))) if self.is_undone(f) => Some("Redo"),
            (Scope::Turn, Some(Item::Hunk(f, h) | Item::Line(f, h, _)))
                if self.now_of(f, h) == Now::Undone =>
            {
                Some("Redo")
            }
            (Scope::Turn, _) => Some("Undo"),
            _ => None,
        };
        let discard = discard.map(|label| key(label, "⇧D", 'D').danger());
        match item {
            Some(Item::Note(n)) => {
                all.push(key("Edit", "↩", '\n').main());
                let done = self.store.notes[n].stage == Stage::Done;
                let what = if done { "Not Done" } else { "Done" };
                all.push(key(what, "d", 'd'));
                all.push(key("Delete", "x", 'x').danger());
            }
            Some(Item::File(f) | Item::Info(f)) => {
                all.push(key("Comment File", "c", 'c').main());
                let folded = self.is_folded(f);
                let fold = if folded { "Open File" } else { "Close File" };
                all.push(key(fold, "↩", '\n'));
                if stages {
                    all.push(key(&format!("{stage} File"), "Space", ' '));
                }
                all.extend(discard);
            }
            Some(Item::Hunk(..) | Item::Line(..) | Item::Pair(..)) => {
                all.push(key("Comment", "c", 'c').main());
                if stages {
                    all.push(key(stage, "Space", ' '));
                    all.push(key(&format!("{stage} File"), "⇧S", 'S'));
                }
                all.extend(discard);
                if file.is_some() {
                    all.push(key("Comment File", "⇧C", 'C'));
                }
            }
            _ => {}
        }
        if self.count(Stage::Open) > 0 {
            all.push(key("Send", "a", 'a'));
        }
        if let Some(f) = file {
            let seen = self.is_viewed(&self.diff.files[f]);
            let what = if seen { "Not Viewed" } else { "Mark Viewed" };
            all.push(key(what, "m", 'm'));
        }
        if !self.items.is_empty() {
            all.push(key("Next Change", "n", 'n'));
            all.push(key("Previous Change", "p", 'p'));
            if self.diff.files.len() > 1 {
                all.push(key("Next File", "⇧N", 'N'));
                all.push(key("Previous File", "⇧P", 'P'));
            }
            if !self.store.notes.is_empty() {
                all.push(key("Next Comment", "]", ']'));
                all.push(key("Previous Comment", "[", '['));
            }
            all.push(key("Go to File", "f", 'f'));
            all.push(key("Find", "/", '/'));
        }
        if self.count(Stage::Done) > 0 {
            all.push(key("Clear Done", "⇧X", 'X'));
        }
        if stages || turn {
            all.push(key("Take Back", "z", 'z'));
        }
        if !self.items.is_empty() {
            if self.size.0 >= SPLIT_MIN {
                let split = if self.is_split() {
                    "Unified"
                } else {
                    "Side by Side"
                };
                all.push(key(split, "s", 's'));
            }
            all.push(key("More Context", "+", '+'));
            if self.context > 0 {
                all.push(key("Less Context", "-", '-'));
            }
        }
        if file.is_some() {
            all.push(key("Open in Editor", "e", 'e'));
            all.push(key("Copy", "y", 'y'));
        }
        all.push(key("What to Show", "Tab", '\t'));
        all.push(key("Look Again", "r", 'r'));
        all.push(key("Help", "?", '?'));
        all.push(key("Close", "q", 'q'));
        all
    }

    fn draw_item(
        &mut self,
        i: usize,
        item: Item,
        part: usize,
        w: usize,
        row: usize,
    ) -> (String, Option<usize>) {
        let here = i == self.cursor && !matches!(self.mode, Mode::Write);
        let picked = self
            .anchor
            .is_some_and(|a| (a.min(self.cursor)..=a.max(self.cursor)).contains(&i));
        let bar = if here { "▌" } else { " " };
        match item {
            Item::Space => (Ink::new(w).done(None), None),
            Item::Lost => {
                let mut ink = Ink::new(w);
                ink.put(" On files without changes here", DIM, None);
                (ink.done(None), None)
            }
            Item::File(f) => (self.draw_file(f, here, w, row), None),
            Item::Info(f) => {
                let file = &self.diff.files[f];
                let mut ink = Ink::new(w);
                ink.put(bar, ACCENT, None);
                let text = if file.binary {
                    "  Binary file".to_string()
                } else if self.is_held_back(file) {
                    format!(
                        "  {} changed lines. Enter shows them",
                        file.added + file.removed
                    )
                } else if !file.note.is_empty() {
                    format!("  {}", file.note)
                } else if file.change == Change::Renamed {
                    "  Only the name changed".to_string()
                } else {
                    "  Empty file".to_string()
                };
                ink.put(&text, DIM, None);
                (ink.done(None), None)
            }
            Item::Hunk(f, h) => {
                let hunk = &self.diff.files[f].hunks[h];
                let bg = Some(mix(self.colors.bg, self.colors.fg, 0.035));
                let mut ink = Ink::new(w);
                ink.put(bar, ACCENT, bg);
                ink.put(&format!(" Line {}", hunk.new.max(hunk.old)), DIM, bg);
                let now = self.now_of(f, h);
                let mark = match now {
                    Now::Done => "",
                    Now::Undone => "undone",
                    Now::Changed => "changed since",
                };
                let mut right: Vec<(&str, Hit)> = match self.scope {
                    Scope::Staged => vec![("Unstage", Hit::Stage(f, h))],
                    Scope::Turn => match now {
                        Now::Done => vec![("Undo", Hit::Discard(f, h))],
                        Now::Undone => vec![("Redo", Hit::Discard(f, h))],
                        Now::Changed => Vec::new(),
                    },
                    _ if self.scope.stages() => {
                        vec![("Stage", Hit::Stage(f, h)), ("Discard", Hit::Discard(f, h))]
                    }
                    _ => Vec::new(),
                };
                let mut need: usize = right.iter().map(|r| r.0.len() + 3).sum();
                if w <= need + 30 {
                    right.clear();
                    need = 0;
                }
                if !mark.is_empty() && w > need + 40 {
                    ink.put(&format!("  {mark}"), ACCENT, bg);
                }
                // The function it's in, as far as the buttons let it.
                let room = w.saturating_sub(need + ink.col + 3);
                if !hunk.section.is_empty() && room > 0 {
                    ink.put("  ", "", bg);
                    ink.put(&head(&hunk.section, room), DIM, bg);
                }
                ink.to(w - need, bg);
                for (text, hit) in right {
                    let from = ink.col;
                    ink.put(&format!(" {text} "), if here { "" } else { DIM }, bg);
                    self.hits.push((row, from..ink.col, hit));
                    ink.put(" ", "", bg);
                }
                (ink.done(bg), None)
            }
            Item::Line(f, h, l) => (self.draw_line(f, h, l, part, here, picked, w), None),
            Item::Pair(f, h, a, b) => {
                let mark = |s: Side| here && (self.side == s || a.is_none() || b.is_none());
                let (ma, mb) = (mark(Side::Old), mark(Side::New));
                let half = w / 2;
                let mut s = self.draw_half(f, h, a, Side::Old, part, (ma, picked), half);
                s.push_str(&self.draw_half(f, h, b, Side::New, part, (mb, picked), w - half));
                (s, None)
            }
            Item::Note(n) => (self.draw_note(n, part, here, w), None),
            Item::Draft => self.draw_draft(part, w),
        }
    }

    fn draw_file(&mut self, f: usize, here: bool, w: usize, row: usize) -> String {
        let bg = Some(mix(
            self.colors.bg,
            self.colors.fg,
            if here { 0.16 } else { 0.10 },
        ));
        let file = &self.diff.files[f];
        let mut ink = Ink::new(w);
        ink.put(if here { "▌" } else { " " }, ACCENT, bg);
        let folded = self.is_folded(f) || self.is_held_back(file);
        ink.put(if folded { "▸ " } else { "▾ " }, DIM, bg);
        let color = match file.change {
            Change::Added | Change::Untracked => "32",
            Change::Deleted => "31",
            Change::Renamed | Change::Copied => "36",
            Change::Modified => ACCENT,
        };
        ink.put(&format!("{} ", file.change.mark()), color, bg);
        let viewed = self.is_viewed(file);
        let count = self
            .store
            .notes
            .iter()
            .filter(|n| n.file == file.path && n.stage != Stage::Done)
            .count();
        let mut right = String::new();
        if count > 0 && folded {
            right.push_str(&format!("{count} \u{201c}\u{201d}  "));
        }
        let nums = format!("+{} −{}  ", file.added, file.removed);
        let seen = if viewed { "✓ Viewed " } else { "Viewed " };
        let need = cells(&right) + cells(&nums) + cells(seen);
        let room = w.saturating_sub(ink.col + need + 2);
        let mut name = file.path.clone();
        if let Some(b) = &file.before {
            name = format!("{b} → {name}");
        }
        let name = tail(&name, room);
        let (dir, base) = name.rsplit_once('/').map_or(("", &name[..]), |(d, _)| {
            (&name[..d.len() + 1], &name[d.len() + 1..])
        });
        ink.put(dir, DIM, bg);
        ink.put(base, "1", bg);
        if !file.note.is_empty() {
            ink.put(&format!("  {}", file.note), DIM, bg);
        }
        if self.is_undone(f) {
            ink.put("  undone", ACCENT, bg);
        }
        if w > need + 20 {
            ink.to(w - need, bg);
            ink.put(&right, ACCENT, bg);
            ink.put(&format!("+{} ", file.added), "32", bg);
            ink.put(&format!("−{}  ", file.removed), "31", bg);
            let from = ink.col;
            ink.put(seen, if viewed { "32" } else { DIM }, bg);
            self.hits.push((row, from..ink.col, Hit::Viewed(f)));
        }
        ink.done(bg)
    }

    /// The highlighter's state at each line of a hunk, for both versions.
    fn state(&mut self, f: usize, h: usize, l: usize) -> syntax::State {
        let diff = &self.diff;
        let all = self.states.entry((f, h)).or_insert_with(|| {
            let lang = syntax::for_path(&diff.files[f].path);
            let (mut old, mut new) = (syntax::State::default(), syntax::State::default());
            diff.files[f].hunks[h]
                .lines
                .iter()
                .map(|l| {
                    let text = diff.text(l);
                    let at = if l.kind == Kind::Removed { old } else { new };
                    let (_, next) = syntax::line(lang, &text, at);
                    if l.kind != Kind::Added {
                        old = next;
                    }
                    if l.kind != Kind::Removed {
                        new = next;
                    }
                    at
                })
                .collect()
        });
        all[l]
    }

    /// The other version of a changed line, when they stand side by side.
    fn partner(&self, f: usize, h: usize, l: usize) -> Option<usize> {
        let lines = &self.diff.files[f].hunks[h].lines;
        let kind = lines[l].kind;
        let mut a = l;
        while a > 0 && lines[a - 1].kind != Kind::Context {
            a -= 1;
        }
        let mut b = l;
        while b + 1 < lines.len() && lines[b + 1].kind != Kind::Context {
            b += 1;
        }
        let at = (a..l).filter(|i| lines[*i].kind == kind).count();
        (a..=b)
            .filter(|i| lines[*i].kind != kind)
            .nth(at)
            .filter(|_| kind != Kind::Context)
    }

    #[allow(clippy::too_many_arguments)]
    fn code(
        &mut self,
        ink: &mut Ink,
        (f, h, l): (usize, usize, usize),
        part: usize,
        cols: usize,
        bg: Option<Rgb>,
        strong: Option<Rgb>,
    ) {
        let state = self.state(f, h, l);
        let lines = &self.diff.files[f].hunks[h].lines;
        let text = shown(self.diff.text(&lines[l]));
        let Some(chunk) = chunks(&text, cols).get(part).cloned() else {
            return;
        };
        let words = self
            .partner(f, h, l)
            .map(|p| {
                let other = shown(self.diff.text(&lines[p]));
                if lines[l].kind == Kind::Removed {
                    diff::changed_words(&text, &other).0
                } else {
                    diff::changed_words(&other, &text).1
                }
            })
            .unwrap_or_default();
        let lang = syntax::for_path(&self.diff.files[f].path);
        let (toks, _) = syntax::line(lang, &text, state);
        let found = self.found_in(&text);
        let gone = self.now_of(f, h) == Now::Undone;
        let start = ink.col;
        let mut run = String::new();
        let mut look: (&str, Option<Rgb>) = ("", bg);
        let mut col = 0;
        for (i, c) in text.chars().enumerate().skip(chunk.start).take(chunk.len()) {
            let tok = toks
                .iter()
                .find(|t| t.0 <= i && i < t.1)
                .map_or("", |t| tok_code(t.2));
            let tok = if gone { DIM } else { tok };
            let now = if found.iter().any(|r| r.contains(&i)) {
                ("30;43", None)
            } else if words.iter().any(|r| r.contains(&i)) {
                (tok, strong)
            } else {
                (tok, bg)
            };
            if now != look {
                ink.put(&run, look.0, look.1);
                run.clear();
                look = now;
            }
            let cw = char_w(c, col, TAB);
            if c == '\t' {
                run.push_str(&" ".repeat(cw));
            } else {
                run.push(c);
            }
            col += cw;
        }
        ink.put(&run, look.0, look.1);
        ink.to(start + cols, bg);
    }

    fn found_in(&self, text: &str) -> Vec<Range<usize>> {
        let q: Vec<char> = self.find.text().chars().collect();
        if q.is_empty() {
            return Vec::new();
        }
        let exact = q.iter().any(|c| c.is_uppercase());
        let same = |a: char, b: char| a == b || !exact && a.to_lowercase().eq(b.to_lowercase());
        let t: Vec<char> = text.chars().collect();
        (0..(t.len() + 1).saturating_sub(q.len()))
            .filter(|i| q.iter().zip(&t[*i..]).all(|(a, b)| same(*a, *b)))
            .map(|i| i..i + q.len())
            .collect()
    }

    /// The colors of a changed line: its row and its changed words.
    fn tint(&self, k: Option<Kind>, here: bool, picked: bool) -> (Option<Rgb>, Option<Rgb>) {
        let bg = self.colors.bg;
        let (row, strong) = match k {
            Some(Kind::Added) => (Some(mix(bg, GREEN, 0.14)), Some(mix(bg, GREEN, 0.38))),
            Some(Kind::Removed) => (Some(mix(bg, RED, 0.14)), Some(mix(bg, RED, 0.38))),
            _ => (None, None),
        };
        if picked {
            let base = row.unwrap_or(bg);
            return (Some(mix(base, self.colors.fg, 0.18)), strong);
        }
        if here {
            let base = row.unwrap_or(bg);
            return (Some(mix(base, self.colors.fg, 0.08)), strong);
        }
        (row, strong)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_line(
        &mut self,
        f: usize,
        h: usize,
        l: usize,
        part: usize,
        here: bool,
        picked: bool,
        w: usize,
    ) -> String {
        let d = self.digits();
        let line = &self.diff.files[f].hunks[h].lines[l];
        let (kind, old, new) = (line.kind, line.old, line.new);
        let gone = self.now_of(f, h) == Now::Undone;
        let (bg, strong) = self.tint((!gone).then_some(kind), here, picked);
        let mut ink = Ink::new(w);
        ink.put(if here { "▌" } else { " " }, ACCENT, bg);
        let num = |n: u32| match (n, part) {
            (0, _) | (_, 1..) => " ".repeat(d),
            (n, _) => format!("{n:>d$}"),
        };
        ink.put(&format!("{} {} ", num(old), num(new)), DIM, bg);
        let (sign, color) = match (kind, part) {
            (Kind::Added, 0) => ("+ ", "32"),
            (Kind::Removed, 0) => ("− ", "31"),
            _ => ("  ", ""),
        };
        let color = if gone { DIM } else { color };
        ink.put(sign, color, bg);
        let cols = self.code_cols();
        self.code(&mut ink, (f, h, l), part, cols, bg, strong);
        ink.done(bg)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_half(
        &mut self,
        f: usize,
        h: usize,
        l: Option<usize>,
        side: Side,
        part: usize,
        (here, picked): (bool, bool),
        w: usize,
    ) -> String {
        let d = self.digits();
        let mut ink = Ink::new(w);
        let Some(l) = l else {
            // Nothing on this side.
            let bg = Some(mix(self.colors.bg, self.colors.fg, 0.03));
            return ink.done(bg);
        };
        let line = &self.diff.files[f].hunks[h].lines[l];
        let (kind, n) = (line.kind, line.number(side));
        let gone = self.now_of(f, h) == Now::Undone;
        let (bg, strong) = self.tint((!gone).then_some(kind), here, picked);
        ink.put(if here { "▌" } else { " " }, ACCENT, bg);
        let num = if part == 0 {
            format!("{n:>d$} ")
        } else {
            " ".repeat(d + 1)
        };
        ink.put(&num, DIM, bg);
        let (sign, color) = match (kind, part) {
            (Kind::Added, 0) => ("+ ", "32"),
            (Kind::Removed, 0) => ("− ", "31"),
            _ => ("  ", ""),
        };
        let color = if gone { DIM } else { color };
        ink.put(sign, color, bg);
        let cols = self.code_cols();
        self.code(&mut ink, (f, h, l), part, cols, bg, strong);
        ink.done(bg)
    }

    fn draw_note(&self, n: usize, part: usize, here: bool, w: usize) -> String {
        let note = &self.store.notes[n];
        let done = note.stage == Stage::Done;
        let edge = if here { ACCENT } else { DIM };
        let bg = Some(mix(
            self.colors.bg,
            self.colors.fg,
            if here { 0.09 } else { 0.05 },
        ));
        let cols = self.note_cols();
        let mut ink = Ink::new(w);
        ink.to(4, None);
        let rows = prose(note.text.trim(), cols);
        if part == 0 {
            ink.put("▎ ", edge, bg);
            let who = if note.author.is_empty() {
                "You"
            } else {
                &note.author
            };
            ink.put(who, if done { DIM } else { "1" }, bg);
            let at = notes::find(&self.diff, note);
            let mut about = match (note.end, at.1) {
                (0, _) => "the file".to_string(),
                (_, Some((a, b))) if a == b => format!("line {a}"),
                (_, Some((a, b))) => format!("lines {a}–{b}"),
                (b, None) if b == note.start => format!("line {b}"),
                (b, None) => format!("lines {}–{b}", note.start),
            };
            match at.0 {
                Spot::Nowhere => about = note.place(),
                Spot::File(_) if note.end > 0 => about.push_str(", not in these changes any more"),
                _ => {}
            }
            ink.put(&format!("  {about}"), DIM, bg);
            match note.stage {
                Stage::Open => {}
                Stage::Sent => ink.put("  sent", "36", bg),
                Stage::Done => ink.put("  ✓ done", "32", bg),
            }
        } else if let Some(r) = rows.get(part - 1) {
            ink.put("▎ ", edge, bg);
            ink.put(
                &note.text.trim()[r.clone()],
                if done { DIM } else { "" },
                bg,
            );
        } else {
            return ink.done(None);
        }
        ink.to(4 + 2 + cols + 1, bg);
        ink.done(None)
    }

    fn draw_draft(&self, part: usize, w: usize) -> (String, Option<usize>) {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.10));
        let cols = self.note_cols();
        let mut ink = Ink::new(w);
        let Some(d) = &self.draft else {
            return (ink.done(None), None);
        };
        ink.to(4, None);
        let text = d.field.text();
        let rows = prose(text, cols);
        let mut caret = None;
        if part == 0 {
            ink.put("▎ ", ACCENT, bg);
            let what = match (d.id, d.note.start, d.note.end) {
                (Some(_), ..) => "Change the comment".to_string(),
                (_, _, 0) => "Comment on the file".to_string(),
                (_, a, b) if a == b => format!("Comment on line {a}"),
                (_, a, b) => format!("Comment on lines {a}–{b}"),
            };
            ink.put(&what, DIM, bg);
        } else if let Some(r) = rows.get(part - 1) {
            ink.put("▎ ", ACCENT, bg);
            let (row, x) = caret_at(text, &rows, d.field.caret());
            if row == part - 1 {
                caret = Some(ink.col + x);
            }
            put_row(&mut ink, &d.field, r, bg);
        } else if part == rows.len() + 1 {
            ink.put("▎ ", ACCENT, bg);
            ink.put("↩ save  ⇧↩ new line  Esc cancel", DIM, bg);
        } else {
            return (ink.done(None), None);
        }
        ink.to(4 + 2 + cols + 1, bg);
        (ink.done(None), caret)
    }

    fn draw_overlay(&mut self, rows: &mut [String], w: usize, caret: &mut Option<(usize, usize)>) {
        if let Mode::Help = self.mode {
            let hits = put_help(rows, w, &self.colors, KEYS, &mut self.help_top);
            let hits = hits.into_iter().map(|(r, c, k)| (r, c, Hit::Press(k)));
            return self.hits.extend(hits);
        }
        self.help_top = 0;
        let typed;
        let (title, list) = match &self.mode {
            Mode::Agents(menu) => {
                let n = self.count(Stage::Open);
                typed = format!("Send {n} comment{} to", if n == 1 { "" } else { "s" });
                (Title::Text(&typed), menu.entries())
            }
            Mode::Files { query, sel } => {
                let found = self.files_matching(query.text());
                let sel = (*sel).min(found.len().saturating_sub(1));
                let room = rows.len().saturating_sub(8).max(1);
                let from = (sel + 1).saturating_sub(room);
                let l = found.iter().enumerate().skip(from).take(room);
                let l = l.map(|(i, f)| {
                    let f = &self.diff.files[*f];
                    let seen = if self.is_viewed(f) { "✓ " } else { "" };
                    Entry {
                        left: format!("{} {}", f.change.mark(), f.path),
                        right: format!("{seen}+{} −{}", f.added, f.removed),
                        choice: Some(i),
                        lit: i == sel,
                    }
                });
                (Title::Typed("Go to file", query.text()), l.collect())
            }
            _ => return,
        };
        let (hits, at) = overlay(rows, w, &self.colors, title, list);
        *caret = at;
        let hits = hits.into_iter().map(|(r, c, i)| (r, c, Hit::Choice(i)));
        self.hits.extend(hits);
    }
}

const KEYS: &[HelpLine] = &[
    ("↑ ↓  j k", "line up, down (⇧ picks several)", '\0'),
    ("n  ⌥↓", "the next change", 'n'),
    ("p  ⌥↑", "the previous change", 'p'),
    ("⇧N", "the next file", 'N'),
    ("⇧P", "the previous file", 'P'),
    ("]", "the next comment", ']'),
    ("[", "the previous comment", '['),
    ("f", "go to a file", 'f'),
    ("/", "find text (⌘G next)", '/'),
    ("c", "comment on the line or lines", 'c'),
    ("⇧C", "comment on the file", 'C'),
    ("↩", "edit a comment, open or close a file", '\n'),
    ("d", "comment done", 'd'),
    ("x", "delete the comment", 'x'),
    ("⇧X", "clear the done ones", 'X'),
    ("a", "send the comments to an agent", 'a'),
    ("Space", "stage the change or picked lines", ' '),
    ("⇧S", "stage the file", 'S'),
    ("⇧D", "discard or undo the change", 'D'),
    ("z", "take the last step back", 'z'),
    ("m", "file viewed: closed until it changes", 'm'),
    (
        "Tab",
        "all, unstaged, staged, the branch, the chat's turn",
        '\t',
    ),
    ("s", "side by side", 's'),
    ("+", "more around changes", '+'),
    ("−", "less around changes", '-'),
    ("e", "open in the editor", 'e'),
    ("y", "copy", 'y'),
    ("q", "close", 'q'),
];

/// An item in terms of its file: (path, part).
type Anchor = (String, Part);

/// Where the reader is (`View::place`).
struct Place {
    cursor: Anchor,
    top: Anchor,
    /// Rows of the top item above the edge.
    off: usize,
    from: Option<Anchor>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Part {
    #[default]
    None,
    File,
    Line(u32, u32),
    Note(u32),
    Draft,
}

#[cfg(test)]
mod tests {
    use super::super::repo::{self, Step, tests as r};
    use super::*;
    use crate::tui::plain;

    /// A review of a real repository with the comments in memory.
    struct Bench {
        t: r::Temp,
        v: View,
        store: Store,
        w: usize,
        said: Vec<String>,
    }

    /// What an agent has committed already is in the branch's changes.
    /// Clicks a button of the last row.
    fn button(b: &mut Bench, what: &str) {
        let s = b.screen();
        let line = s.last().unwrap();
        let at = line
            .find(what)
            .unwrap_or_else(|| panic!("no {what}: {line}"));
        b.v.mouse(MouseKind::Press, cells(&line[..at]), s.len() - 1, 0);
        b.work();
    }

    #[test]
    fn buttons_do_what_their_keys_do() {
        let mut b = Bench::new("view-buttons");
        b.w = 600;
        b.typed("jj");
        button(&mut b, "Comment  c");
        assert!(b.has("Comment on line 1"));
        b.v.paste("one");
        button(&mut b, "New Line");
        b.v.paste("two");
        button(&mut b, "Save  ↩");
        assert_eq!(b.store.notes[0].text, "one\ntwo");
        button(&mut b, "Send  a");
        assert!(b.has("1 Codex"));
        b.key(K::Esc, 0);
        button(&mut b, "Find  /");
        b.v.paste("extra");
        button(&mut b, "Close  Esc");
        b.typed("g");
        b.typed("jj");
        button(&mut b, "Discard  ⇧D");
        assert!(b.has("Discard"), "it asks");
        assert!(b.said.is_empty());
        button(&mut b, "y or ↩ yes");
        assert!(b.said.pop().unwrap().starts_with("Discarded"));
        b.w = 20;
        button(&mut b, "More…");
        assert!(b.has("Keys"));
    }

    #[test]
    fn a_file_asked_for_is_found_in_the_branch() {
        let mut b = Bench::new("go_to");
        let base = repo::git(&b.t.0, &["rev-parse", "HEAD"], None).unwrap();
        let base = String::from_utf8(base).unwrap();
        r::commit(&b.t);
        let load = |b: &mut Bench| {
            let base = Some(base.trim());
            let d = repo::read(&b.t.0, &b.v.scope, base, 3, &[]).unwrap();
            b.v.base = base.map(String::from);
            b.v.set_diff(d);
        };
        b.v.go_to = Some(("src/a.rs".into(), 0));
        load(&mut b);
        assert!(matches!(b.v.cmds.pop(), Some(Cmd::Reload)));
        load(&mut b);
        assert_eq!(b.v.scope, Scope::Branch);
        let l = b.screen();
        let at = l.iter().find(|r| r.starts_with('▌')).unwrap();
        assert!(at.contains("src/a.rs"), "{at}");
        // In neither: what is changed now stays on the screen.
        b.v.scope = Scope::All;
        b.v.looked = false;
        b.v.go_to = Some(("README".into(), 0));
        (0..3).for_each(|_| load(&mut b));
        assert_eq!(b.v.scope, Scope::All);
        assert!(
            b.screen()
                .iter()
                .any(|l| l.contains("README has no changes"))
        );
    }

    impl Bench {
        fn new(name: &str) -> Bench {
            let t = r::repo(name);
            let body: String = (1..=40).map(|i| format!("let v{i} = {i};\n")).collect();
            r::write(&t, "src/a.rs", &body);
            r::write(&t, "b.txt", "one\ntwo\n");
            r::commit(&t);
            let body = body.replace("let v5 = 5;", "let v5 = five();").replace(
                "let v30 = 30;\n",
                "let v30 = 30;\nlet extra = 1;\nlet more = 2;\n",
            );
            r::write(&t, "src/a.rs", &body);
            r::write(&t, "b.txt", "two\n");
            let v = View::new("x".into(), Scope::All, None);
            let mut b = Bench {
                t,
                v,
                store: Store::default(),
                w: 90,
                said: Vec::new(),
            };
            b.load();
            b
        }

        fn load(&mut self) {
            let d = repo::read(&self.t.0, &self.v.scope, None, self.v.context, &[]).unwrap();
            self.v.set_diff(d);
        }

        fn work(&mut self) {
            for c in std::mem::take(&mut self.v.cmds) {
                match c {
                    Cmd::Reload => self.load(),
                    Cmd::Notes(f) => {
                        f(&mut self.store);
                        self.v.set_store(self.store.clone());
                    }
                    Cmd::Patch(act, p, said) => {
                        Step::Patch(act, p).run(&self.t.0, false).unwrap();
                        self.said.push(said);
                        self.load();
                    }
                    Cmd::Paths(act, p, said) => {
                        Step::Paths(act, p).run(&self.t.0, false).unwrap();
                        self.said.push(said);
                        self.load();
                    }
                    Cmd::Agents => self.v.agents(vec![Choice {
                        label: "Codex".into(),
                        detail: "idle".into(),
                        to: To::Terminal("t1".into()),
                    }]),
                    Cmd::Send(to, text, ids) => {
                        self.said.push(format!("{to:?} {ids:?}\n{text}"));
                        for n in &mut self.store.notes {
                            n.stage = Stage::Sent;
                        }
                        self.v.set_store(self.store.clone());
                    }
                    Cmd::Open(f, l) => self.said.push(format!("open {f}:{l}")),
                    Cmd::Copy(t) => self.said.push(format!("copy {t}")),
                    Cmd::Part(..) | Cmd::Whole(..) | Cmd::Undo | Cmd::Quit => {
                        self.said.push("other".into())
                    }
                }
            }
        }

        fn key(&mut self, key: K, mods: u8) {
            self.screen();
            self.v.key(&Key {
                key,
                mods,
                text: None,
            });
            self.work();
        }

        /// Letters as typed.
        fn typed(&mut self, s: &str) {
            for c in s.chars() {
                self.screen();
                self.v.key(&Key {
                    key: K::Char(c.to_lowercase().next().unwrap()),
                    mods: if c.is_uppercase() { m::SHIFT } else { 0 },
                    text: Some(c.to_string()),
                });
                self.work();
            }
        }

        fn screen(&mut self) -> Vec<String> {
            let (rows, _) = self.v.draw(self.w, 60);
            crate::appview::tests::keep(&rows, self.w);
            assert_eq!(rows.len(), 60);
            for r in &rows {
                let p = plain(r);
                assert!(cells(&p) <= self.w + 60, "{p}");
            }
            rows.iter().map(|r| plain(r)).collect()
        }

        fn click(&mut self, text: &str, kind: MouseKind) {
            let s = self.screen();
            let (row, col) = s
                .iter()
                .enumerate()
                .find_map(|(i, r)| Some((i, cells(&r[..r.find(text)?]))))
                .unwrap_or_else(|| panic!("no {text}: {s:#?}"));
            self.v.mouse(kind, col, row, 0);
            self.work();
        }

        fn has(&mut self, text: &str) -> bool {
            self.screen().iter().any(|r| r.contains(text))
        }
    }

    #[test]
    fn a_comment_is_written_kept_and_sent() {
        let mut b = Bench::new("view-comment");
        let s = b.screen();
        assert!(
            s[0].contains("All changes ▾") && s[0].contains("2 files  +3 −2"),
            "{}",
            s[0]
        );
        // b.txt first: its name, the hunk, "− one".
        b.typed("jjc");
        assert!(b.has("Comment on line 1"));
        b.typed("why gone?");
        b.key(K::Enter, m::SHIFT);
        b.typed("really");
        b.key(K::Enter, 0);
        assert_eq!(b.store.notes.len(), 1);
        let n = b.store.notes[0].clone();
        assert_eq!((n.file.as_str(), n.old, n.end), ("b.txt", true, 1));
        assert_eq!(n.text, "why gone?\nreally");
        assert!(b.has("You  line 1"));
        // Two added lines, picked with the keyboard.
        b.typed("N");
        b.typed("/extra");
        b.key(K::Esc, 0);
        b.typed("Jc");
        assert!(b.has("Comment on lines 31–32"), "{:#?}", b.screen());
        b.v.paste("one line is enough");
        b.key(K::Enter, 0);
        assert!(b.has("Send 2 comments"));
        b.typed("a");
        assert!(b.has("1 Codex"));
        b.key(K::Enter, 0);
        let sent = b.said.pop().unwrap();
        assert!(sent.starts_with("Terminal(\"t1\") [1, 2]\n"), "{sent}");
        assert!(sent.contains("1. b.txt:1 (removed lines"), "{sent}");
        assert!(
            sent.contains("2. src/a.rs:31-32 [comment 2]\n```\nlet extra = 1;\nlet more = 2;\n```\none line is enough"),
            "{sent}"
        );
        assert!(b.has("sent"));
        // An agent adds lines above: the comment stays with its lines.
        let f = b.t.0.join("src/a.rs");
        let text = std::fs::read_to_string(&f).unwrap();
        std::fs::write(&f, format!("// new\n{text}")).unwrap();
        b.load();
        assert!(b.has("lines 32–33"), "{:#?}", b.screen());
    }

    #[test]
    fn a_long_function_name_leaves_room_for_the_buttons() {
        let mut b = Bench::new("view-section");
        for w in [120, 78, 60, 50] {
            b.w = w;
            let name = "x".repeat(80);
            b.v.diff.files[1].hunks[0].section = format!("fn {name}()");
            let s = b.screen();
            let row = s.iter().find(|r| r.contains("fn xxx")).unwrap();
            assert!(cells(row) <= w, "{row}");
            assert!(row.contains("Stage   Discard"), "{w}: {row}");
            assert_eq!(row.contains('…'), w < 120, "{w}: {row}");
        }
        assert_eq!(head("abc", 3), "abc");
        assert_eq!(head("abcd", 3), "ab…");
        assert_eq!(head("日本語", 5), "日本…");
    }

    #[test]
    fn picked_lines_stay_picked_when_rows_move() {
        let mut b = Bench::new("view-range");
        // Two added lines, then a comment of someone else above them and
        // a wider window with both sides.
        b.typed("N/extra");
        b.key(K::Esc, 0);
        b.typed("J");
        let picked = b.v.picked();
        assert_eq!(picked.as_ref().map(|p| p.2.len()), Some(2));
        let mut store = b.store.clone();
        store.last = 7;
        store.notes.push(Note {
            id: 7,
            file: "b.txt".into(),
            old: true,
            start: 1,
            end: 1,
            lines: vec!["one".into()],
            text: "above".into(),
            ..Note::default()
        });
        b.v.set_store(store);
        assert_eq!(b.v.picked(), picked);
        b.w = 140;
        b.typed("s");
        b.screen();
        assert!(b.v.is_split());
        assert_eq!(b.v.picked(), picked);
        // Clicking past a comment nobody wrote closes it; the line under
        // the mouse is the one that gets the cursor.
        b.typed("s");
        b.key(K::Esc, 0);
        b.typed("c");
        assert!(b.has("Comment on"));
        b.click("let more = 2;", MouseKind::Press);
        assert!(!b.has("Comment on"));
        let at = b.v.line_of(b.v.cursor, Side::New);
        let (f, h) = b.v.hunk_of(b.v.cursor).unwrap();
        let line = &b.v.diff.files[f].hunks[h].lines[at.unwrap()];
        assert_eq!(b.v.diff.text(line), "let more = 2;");
    }

    #[test]
    fn nothing_typed_or_clicked_breaks_it() {
        let mut b = Bench::new("view-anything");
        let full = repo::read(&b.t.0, &Scope::All, None, 3, &[]).unwrap();
        let wide = repo::read(&b.t.0, &Scope::All, None, 30, &[]).unwrap();
        let keys = [
            K::Up,
            K::Down,
            K::Left,
            K::Right,
            K::Home,
            K::End,
            K::PageUp,
            K::PageDown,
            K::Enter,
            K::Tab,
            K::Esc,
            K::Backspace,
        ];
        let letters: Vec<char> = "jkJKgGnpNP[]cCxdXa SDzmseyf/+-r?".chars().collect();
        let kinds = [
            MouseKind::Press,
            MouseKind::Drag,
            MouseKind::Release,
            MouseKind::WheelDown,
            MouseKind::WheelUp,
        ];
        // The same "random" order every time.
        let mut seed = 1u32;
        let mut dice = move |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as usize % n
        };
        // First everything on a review whose changes aren't there yet.
        b.v = View::new("x".into(), Scope::All, None);
        let (mut w, mut h) = (90, 30);
        for round in 0..12_000 {
            match dice(12) {
                0..=2 => b.v.key(&Key {
                    key: keys[dice(keys.len())].clone(),
                    mods: [0, 0, m::SHIFT, m::ALT, m::SUPER, m::CTRL][dice(6)],
                    text: None,
                }),
                3..=6 => {
                    let c = letters[dice(letters.len())];
                    b.v.key(&Key {
                        key: K::Char(c.to_ascii_lowercase()),
                        mods: 0,
                        text: Some(c.to_string()),
                    });
                }
                // Several clicks can come between two frames.
                7 | 8 => b.v.mouse(
                    kinds[dice(kinds.len())],
                    dice(w + 3),
                    dice(h + 3),
                    [0, 0, m::SHIFT][dice(3)],
                ),
                9 => {
                    w = [1, 12, 40, 90, 130, 220][dice(6)];
                    h = [1, 4, 10, 30, 80][dice(5)];
                }
                10 if round > 1000 => match dice(8) {
                    0 => b.v.set_diff(Diff::default()),
                    1..=3 => b.v.set_diff(wide.clone()),
                    _ => b.v.set_diff(full.clone()),
                },
                _ => {
                    let (rows, _) = b.v.draw(w, h);
                    assert_eq!(rows.len(), h.max(4));
                }
            }
            for c in std::mem::take(&mut b.v.cmds) {
                match c {
                    Cmd::Notes(f) => {
                        f(&mut b.store);
                        b.v.set_store(b.store.clone());
                    }
                    Cmd::Agents => b.v.agents(Vec::new()),
                    _ => {}
                }
            }
        }
        assert!(b.store.last > 0, "it wrote comments on the way");
    }

    #[test]
    fn a_draft_survives_new_changes() {
        let mut b = Bench::new("view-draft");
        b.typed("N");
        b.typed("njjjj");
        b.typed("c");
        b.typed("half a tho");
        r::write(&b.t, "aaa.txt", "new\n");
        b.load();
        b.typed("ught");
        assert!(b.has("half a thought"));
        b.key(K::Enter, 0);
        assert_eq!(b.store.notes[0].text, "half a thought");
        // Escape drops it, and an empty one is no comment.
        b.typed("c");
        b.key(K::Esc, 0);
        b.typed("c");
        b.key(K::Enter, 0);
        assert_eq!(b.store.notes.len(), 1);
    }

    #[test]
    fn stages_hunks_and_lines_from_the_keyboard() {
        let mut b = Bench::new("view-stage");
        b.typed("N");
        b.typed("/extra");
        b.key(K::Esc, 0);
        b.key(K::Down, m::SHIFT);
        b.key(K::Up, m::SHIFT);
        // One picked line only.
        b.v.anchor = Some(b.v.cursor);
        b.typed(" ");
        assert_eq!(b.said, ["Staged the line in src/a.rs"]);
        b.key(K::Tab, 0);
        b.key(K::Tab, 0);
        assert_eq!(b.v.scope, Scope::Staged);
        assert!(b.has("1 file  +1 −0"), "{:#?}", b.screen());
        assert!(b.has("Unstage"));
        b.typed("S");
        assert!(b.has("Nothing is staged"));
        b.key(K::Tab, 0);
        // Discarding asks; any other key keeps it.
        b.typed("D");
        assert!(b.has("Discard all changes in b.txt?"));
        b.typed("n");
        assert_eq!(b.said.len(), 2);
        b.typed("D");
        // The same key on a Russian layout.
        b.typed("н");
        assert_eq!(b.said.pop().unwrap(), "Discarded b.txt");
        assert!(!b.has("b.txt"));
    }

    #[test]
    fn a_turn_is_undone_in_parts() {
        let (t, _state, turn) = r::turn("view-turn");
        let mut v = View::new("x".into(), Scope::Turn, None);
        v.turn = true;
        let load = |v: &mut View| {
            let (raw, now) = turn.read(v.context).unwrap();
            v.set_diff(Diff::parse(raw, &[]));
            v.now = now;
        };
        load(&mut v);
        let typed = |v: &mut View, c: char| {
            v.draw(100, 60);
            v.key(&Key {
                key: K::Char(c.to_lowercase().next().unwrap()),
                mods: if c.is_uppercase() { m::SHIFT } else { 0 },
                text: Some(c.to_string()),
            });
            let mut said = Vec::new();
            for c in std::mem::take(&mut v.cmds) {
                let (mut step, words) = match c {
                    Cmd::Part(p, redo, words) => (Step::Part(turn.clone(), p, redo), words),
                    Cmd::Whole(p, redo, words) => (Step::Whole(turn.clone(), p, redo, None), words),
                    Cmd::Reload => {
                        said.push(format!("read {:?}", v.scope));
                        continue;
                    }
                    _ => panic!(),
                };
                step.run(&t.0, false).unwrap();
                said.push(words);
                load(v);
            }
            said.join("; ")
        };
        let screen = |v: &mut View| {
            let rows = v.draw(100, 60).0;
            rows.iter().map(|r| plain(r)).collect::<Vec<_>>()
        };
        let line = |v: &mut View, t: &str| {
            let rows = screen(v);
            let found = rows.iter().find(|r| r.contains(t));
            found.unwrap_or_else(|| panic!("{t}: {rows:#?}")).clone()
        };
        assert!(line(&mut v, "One turn").contains("3 files"));
        assert!(line(&mut v, "Line 17").contains("Undo"));
        let color = |v: &mut View, t: &str| {
            let rows = v.draw(100, 60).0;
            let row = rows.iter().find(|r| plain(r).contains(t)).unwrap();
            row.contains("48;2;")
        };
        assert!(color(&mut v, "+ TWENTY"));
        typed(&mut v, 'n');
        typed(&mut v, 'n');
        assert_eq!(typed(&mut v, 'D'), "Undone: the hunk in a.rs");
        let l = line(&mut v, "Line 17");
        assert!(l.contains("undone") && l.contains("Redo"), "{l}");
        assert!(!color(&mut v, "+ TWENTY"), "pale");
        assert!(line(&mut v, "Line 1 ").contains("Undo"));
        assert_eq!(typed(&mut v, 'D'), "Done again: the hunk in a.rs");
        assert!(line(&mut v, "Line 17").contains("Undo"));
        // A picture has no lines to pick: the whole file.
        typed(&mut v, 'N');
        assert_eq!(typed(&mut v, 'D'), "Undone: logo");
        assert!(line(&mut v, "M logo").contains("undone"));
        assert_eq!(typed(&mut v, 'D'), "Done again: logo");
        typed(&mut v, 'N');
        assert_eq!(typed(&mut v, 'D'), "Undone: new name.rs");
        assert!(t.0.join("old name.rs").exists());
        // Nothing is staged from here; Tab goes on to the other changes.
        assert_eq!(typed(&mut v, ' '), "");
        assert!(line(&mut v, "Staging works with").contains("Tab"));
        let tab = |v: &mut View| {
            v.key(&Key {
                key: K::Tab,
                mods: 0,
                text: None,
            });
            v.cmds.clear();
            v.scope.clone()
        };
        assert_eq!(tab(&mut v), Scope::All);
        (0..3).for_each(|_| drop(tab(&mut v)));
        assert_eq!(v.scope, Scope::Turn);
        v.git = false;
        assert_eq!(tab(&mut v), Scope::Turn);
        // The panel asks for a file: that is another question.
        v.show_file("a.rs".into(), 0);
        assert_eq!(v.scope, Scope::All);
        v.show_turn("a.rs".into(), 0);
        assert_eq!(v.scope, Scope::Turn);
    }

    #[test]
    fn viewed_files_close_until_they_change() {
        let mut b = Bench::new("view-seen");
        b.typed("m");
        let s = b.screen();
        assert!(
            s[1].contains("▸ M b.txt") && s[1].contains("✓ Viewed"),
            "{}",
            s[1]
        );
        assert!(s[0].contains("1/2 viewed"));
        // The cursor went on to the next file.
        b.typed("e");
        assert_eq!(b.said.pop().unwrap(), "open src/a.rs:2");
        r::write(&b.t, "b.txt", "three\n");
        b.load();
        assert!(b.has("▾ M b.txt"));
    }

    #[test]
    fn side_by_side_and_clicks() {
        let mut b = Bench::new("view-split");
        b.w = 140;
        b.typed("s");
        let s = b.screen();
        let row = s.iter().find(|r| r.contains("five()")).unwrap();
        assert!(
            row.contains("5 − let v5 = 5;") && row.contains("5 + let v5 = five();"),
            "{row}"
        );
        // A click in the number column opens a comment on release.
        b.click("5 + let v5", MouseKind::Press);
        b.click("5 + let v5", MouseKind::Release);
        assert!(b.has("Comment on line 5"));
        b.typed("x");
        b.key(K::Enter, 0);
        assert!(!b.store.notes[0].old);
        // The left half is the old version.
        b.click("5 − let v5", MouseKind::Press);
        b.click("5 − let v5", MouseKind::Release);
        b.typed("y");
        b.key(K::Enter, 0);
        assert!(b.store.notes[1].old);
        b.click("Side by side", MouseKind::Press);
        assert!(!b.v.is_split());
        b.click("▾ M src/a.rs", MouseKind::Press);
        assert!(b.has("▸ M src/a.rs") && !b.has("five()"));
    }

    #[test]
    fn finds_text_and_files() {
        let mut b = Bench::new("view-find");
        b.typed("/v3");
        assert!(b.has("1 of "), "{:#?}", b.screen().last());
        b.key(K::Esc, 0);
        b.typed("f");
        b.typed("a.r");
        assert!(b.has("Go to file: a.r"));
        b.key(K::Enter, 0);
        b.typed("y");
        assert_eq!(b.said.pop().unwrap(), "copy src/a.rs");
        b.v.jump_to("src/a.rs", 31);
        b.typed("y");
        assert_eq!(b.said.pop().unwrap(), "copy let extra = 1;");
        b.typed("?");
        assert!(b.has("the next change"));
    }

    #[test]
    fn long_lines_wrap_and_nothing_steers_the_terminal() {
        let t = r::repo("view-wrap");
        r::write(&t, "a", "x\n");
        r::commit(&t);
        let long = format!("{}\x1b[31mred\tтекст\n", "слово ".repeat(40));
        r::write(&t, "a", &long);
        let mut v = View::new("x".into(), Scope::All, None);
        v.set_diff(repo::read(&t.0, &Scope::All, None, 3, &[]).unwrap());
        for w in [30, 81, 160] {
            let (rows, _) = v.draw(w, 40);
            for row in &rows {
                assert!(cells(&plain(row)) <= w);
                assert!(!row.contains("\x1b[31mred"));
            }
            let all: String = rows.iter().map(|r| plain(r)).collect();
            let all: String = all.split_whitespace().collect();
            assert!(all.contains("red"), "{all}");
        }
    }

    #[test]
    fn a_comment_on_a_hunk_covers_what_changed() {
        let mut b = Bench::new("view-hunk");
        b.typed("Nnn");
        b.typed("c");
        assert!(b.has("Comment on lines 31–32"), "{:#?}", b.screen());
        // Only removed lines: the old side.
        b.key(K::Esc, 0);
        b.typed("gjc");
        assert!(b.has("Comment on line 1"));
        b.typed("x");
        b.key(K::Enter, 0);
        assert!(b.store.notes[0].old);
    }

    #[test]
    fn code_breaks_between_words_near_the_edge() {
        let rows = |t: &str, n| -> Vec<String> {
            let c: Vec<char> = t.chars().collect();
            chunks(t, n)
                .into_iter()
                .map(|r| c[r].iter().collect())
                .collect()
        };
        assert_eq!(rows("let abc = def;", 12), ["let abc = ", "def;"]);
        assert_eq!(rows("a bcdefghijklmnop", 10), ["a bcdefghi", "jklmnop"]);
        assert_eq!(rows("\tab", 4), ["\t", "ab"]);
    }

    /// Minified files: rows and rows of them say nothing, and each took as
    /// long to draw as the whole line.
    #[test]
    fn a_very_long_line_is_cut() {
        let line = "abc, ".repeat(20_000);
        let diff = format!(
            "diff --git a/x.json b/x.json\nindex 1..2 100644\n--- a/x.json\n+++ b/x.json\n\
             @@ -1 +1 @@\n-{line}\n+{line}end\n"
        );
        let mut v = View::new("x".into(), Scope::All, None);
        v.set_diff(Diff::parse(diff.into_bytes(), &[]));
        let (rows, _) = v.draw(100, 200);
        let rows: Vec<String> = rows.iter().map(|r| crate::tui::plain(r)).collect();
        assert!(v.total < 100, "{} rows", v.total);
        let more = rows
            .iter()
            .filter(|r| r.contains("more characters"))
            .count();
        assert_eq!(more, 2, "{rows:#?}");
        // Copied whole.
        v.key(&Key {
            key: K::Down,
            mods: 0,
            text: None,
        });
        v.key(&Key {
            key: K::Down,
            mods: 0,
            text: None,
        });
        v.key(&Key {
            key: K::Char('y'),
            mods: 0,
            text: Some("y".into()),
        });
        let copied = v.cmds.iter().find_map(|c| match c {
            Cmd::Copy(t) => Some(t.len()),
            _ => None,
        });
        assert_eq!(copied, Some(line.len()));
    }

    /// The comments are read before the changes are.
    #[test]
    fn opens_at_the_top_with_comments() {
        let b = Bench::new("open-top");
        let mut store = Store::default();
        store.add(Note {
            file: "src/a.rs".into(),
            start: 30,
            end: 30,
            lines: vec!["let v30 = 30;".into()],
            text: "why?".into(),
            ..Note::default()
        });
        let mut v = View::new("x".into(), Scope::All, None);
        v.set_store(store);
        v.draw(90, 12);
        v.set_diff(repo::read(&b.t.0, &Scope::All, None, 3, &[]).unwrap());
        v.draw(90, 12);
        assert_eq!((v.top, v.items[v.cursor].item), (0, Item::File(0)));
    }
}
