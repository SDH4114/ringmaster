//! The screen of `ring conflicts`: what it shows, its keys and mouse. No
//! I/O: what happens outside is a `Cmd` for the program around it.

use super::look::{Body, File, Go, Side, State, Text};
use crate::agenttask::{GitOp, conflict_prompt};
use crate::editor::keys::{K, Key, MouseKind, m};
use crate::tui::agents::{Choice, Menu, Picked, To};
use crate::tui::{
    ACCENT, Colors, DIM, Entry, GREEN, Ink, Rgb, Spot, Title, cells, head, is_yes, latin, mix,
    overlay, prose, put_keys, put_message, put_question, tail,
};
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Quit,
    Reload,
    /// Take the last step back.
    Undo,
    Open(String, u32),
    Copy(String),
    /// One side of these places of a file, whose text was this.
    Take(String, Text, Range<usize>, Side),
    /// The same for a whole file.
    Whole(File, Side),
    Resolve(Vec<String>),
    /// Go on with this run, once these files are marked as resolved.
    Go(Go, String, Vec<String>),
    /// Look for agents to send to (`View::agents` answers).
    Agents,
    Send(To, String),
}

/// A file's heading, or one of its places.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct At {
    file: usize,
    place: Option<usize>,
}

enum Mode {
    Browse,
    /// A question and what a yes does.
    Ask(String, Cmd),
    Agents(Menu),
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    At(At),
    Take(At, Side),
    Key(char),
    Choice(usize),
}

pub struct View {
    pub cmds: Vec<Cmd>,
    pub colors: Colors,
    pub root: PathBuf,
    pub busy: Option<String>,
    /// None: still looking.
    state: Option<State>,
    problem: Option<String>,
    at: At,
    /// Files of this stop that are settled.
    settled: Vec<String>,
    /// A file to go to once it is there.
    wanted: Option<String>,
    mode: Mode,
    message: Option<(String, bool, Instant)>,
    top: usize,
    total: usize,
    /// The rows of the item at the cursor.
    here: Range<usize>,
    follow: bool,
    size: (usize, usize),
    hits: Vec<Spot<Hit>>,
}

const NOTE_FOR: Duration = Duration::from_secs(8);
const BLUE: Rgb = (56, 139, 253);
/// Lines shown around a place.
const AROUND: usize = 2;

pub fn many(n: usize, what: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {what}{s}")
}

impl State {
    /// "merging feat/x into main".
    fn about(&self) -> String {
        let (ours, theirs, commit) = (&self.ours, &self.theirs, &self.commit);
        match self.op {
            Some(GitOp::Merge) => format!("merging {theirs} into {ours}"),
            Some(GitOp::Rebase) => {
                let step = self.step.map(|(n, of)| format!(" · step {n} of {of}"));
                let step = step.unwrap_or_default();
                format!("rebasing {theirs} onto {ours}{step} · {commit}")
            }
            Some(GitOp::CherryPick) => format!("picking {commit} onto {ours}"),
            Some(GitOp::Revert) => format!("reverting {commit} on {ours}"),
            None => String::new(),
        }
    }

    fn what(&self, f: &File) -> String {
        let (ours, theirs) = (&self.ours, &self.theirs);
        match (f.base, f.ours, f.theirs) {
            (true, true, true) => "both changed it".into(),
            (false, true, true) => "both added it".into(),
            (true, true, false) => format!("{ours} changed it, {theirs} deleted it"),
            (true, false, true) => format!("{theirs} changed it, {ours} deleted it"),
            // The other name of a file that was renamed.
            (false, true, false) => format!("only {ours} has it"),
            (false, false, true) => format!("only {theirs} has it"),
            (_, false, false) => "both deleted it".into(),
        }
    }

    fn side(&self, s: Side) -> &str {
        match s {
            Side::Theirs => &self.theirs,
            _ => &self.ours,
        }
    }
}

impl View {
    pub fn new(root: PathBuf) -> View {
        View {
            cmds: Vec::new(),
            colors: Colors::default(),
            root,
            busy: None,
            state: None,
            problem: None,
            at: At::default(),
            settled: Vec::new(),
            wanted: None,
            mode: Mode::Browse,
            message: None,
            top: 0,
            total: 0,
            here: 0..0,
            follow: true,
            size: (80, 24),
            hits: Vec::new(),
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

    pub fn agents(&mut self, found: Vec<Choice>) {
        if let Mode::Agents(menu) = &mut self.mode {
            menu.list = Some(found);
        }
    }

    /// The file at the cursor.
    pub fn path(&self) -> &str {
        self.file().map_or("", |f| &f.path)
    }

    /// Goes to a file, also one that isn't there yet.
    pub fn show_file(&mut self, path: &str) {
        self.wanted = Some(path.to_string());
        self.go_to_wanted();
    }

    fn go_to_wanted(&mut self) {
        let Some(w) = self.wanted.clone() else { return };
        if self.state.is_none() {
            return;
        }
        self.wanted = None;
        match self.files().iter().position(|f| f.path == w) {
            Some(i) => self.stand_in(i),
            None => self.say(format!("Nothing to settle in {w}"), false),
        }
    }

    /// How it stands now. The cursor stays with its file, on the next
    /// place where one was settled.
    pub fn set(&mut self, now: Result<State, String>) {
        let now = match now {
            Ok(s) => s,
            Err(e) => {
                self.problem = Some(e);
                self.state = None;
                return;
            }
        };
        self.problem = None;
        let was = self.state.take();
        let first = was.is_none();
        if let Some(was) = &was {
            if was.run != now.run {
                self.settled.clear();
            } else {
                let gone = was.files.iter().map(|f| &f.path);
                let gone = gone.filter(|p| now.files.iter().all(|f| f.path != **p));
                self.settled.extend(gone.cloned());
            }
            self.settled
                .retain(|p| now.files.iter().all(|f| f.path != *p));
            let path = was.files.get(self.at.file).map(|f| f.path.as_str());
            let place = now.files.iter().position(|f| Some(&f.path[..]) == path);
            match place {
                Some(i) => {
                    let n = now.files[i].places().len();
                    // The next place has the number of a settled one.
                    let place = self.at.place.and(n.checked_sub(1));
                    let place = place.map(|last| last.min(self.at.place.unwrap_or(0)));
                    self.at = At { file: i, place };
                }
                None => {
                    let last = now.files.len().saturating_sub(1);
                    self.at.file = self.at.file.min(last);
                    self.at.place = None;
                }
            }
            self.follow |= *was != now;
        }
        let moved_on = was.as_ref().is_some_and(|w| w.run != now.run);
        self.state = Some(now);
        if moved_on {
            self.stand_in(0);
        } else if first
            || self.at.place.is_none() && was.is_some_and(|w| w.files.len() > self.files().len())
        {
            self.stand_in(self.at.file);
        }
        self.go_to_wanted();
    }

    /// What a side is called.
    pub fn name(&self, side: Side) -> &str {
        self.state.as_ref().map_or("", |s| s.side(side))
    }

    fn files(&self) -> &[File] {
        self.state.as_ref().map_or(&[], |s| &s.files)
    }

    fn file(&self) -> Option<&File> {
        self.files().get(self.at.file)
    }

    /// On the first place of a file, or its heading.
    fn stand_in(&mut self, file: usize) {
        let place = self.files().get(file).filter(|f| !f.places().is_empty());
        self.at = At {
            file,
            place: place.map(|_| 0),
        };
        self.follow = true;
    }

    fn items(&self) -> Vec<At> {
        let all = self.files().iter().enumerate();
        all.flat_map(|(file, f)| {
            let places = (0..f.places().len()).map(Some);
            std::iter::once(None)
                .chain(places)
                .map(move |place| At { file, place })
        })
        .collect()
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
            Mode::Agents(menu) => {
                let picked = menu.key(k);
                self.picked(picked);
            }
            Mode::Ask(..) => {
                if let Mode::Ask(_, cmd) = std::mem::replace(&mut self.mode, Mode::Browse)
                    && is_yes(k)
                {
                    self.cmds.push(cmd);
                }
            }
        }
    }

    fn picked(&mut self, p: Picked) {
        match p {
            Picked::Nothing => {}
            Picked::Close => self.mode = Mode::Browse,
            Picked::To(to) => {
                self.mode = Mode::Browse;
                let Some(s) = &self.state else { return };
                let Some(op) = s.op else { return };
                let files: Vec<(&str, String)> = s
                    .files
                    .iter()
                    .map(|f| (f.git_says(), f.path.clone()))
                    .collect();
                let task = conflict_prompt(op, &self.root, &files);
                self.cmds.push(Cmd::Send(to, task));
            }
        }
    }

    fn browse(&mut self, k: &Key) {
        let cmd = k.mods & m::SUPER != 0;
        let ctrl = k.mods & m::CTRL != 0;
        let page = self.body().saturating_sub(2).max(1) as isize;
        let c = match &k.key {
            K::Up if cmd => 'g',
            K::Down if cmd => 'G',
            K::Up => 'k',
            K::Down => 'j',
            K::PageUp => return self.scroll(-page),
            K::PageDown => return self.scroll(page),
            K::Home => 'g',
            K::End => 'G',
            K::Enter => 'e',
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
            'g' | 'G' if cmd => c,
            _ if cmd => return,
            c => c,
        };
        self.letter(c);
    }

    fn letter(&mut self, c: char) {
        if self.busy.is_some() && "123szucSx ".contains(c) {
            return self.say("One thing at a time", false);
        }
        match c {
            'j' => self.step(true),
            'k' => self.step(false),
            'n' | 'p' => self.jump(c == 'n'),
            'N' | 'P' => {
                let last = self.files().len().saturating_sub(1);
                let to = match c {
                    'N' => (self.at.file + 1).min(last),
                    _ => self.at.file.saturating_sub(1),
                };
                self.stand_in(to);
            }
            'g' => self.go(0),
            'G' => self.go(usize::MAX),
            '1' => self.take(Side::Ours),
            '2' => self.take(Side::Theirs),
            '3' => self.take(Side::Both),
            's' | ' ' => self.resolve(),
            'z' | 'u' => self.cmds.push(Cmd::Undo),
            'c' => self.go_on(),
            'S' | 'x' => self.ask_to_leave(c == 'S'),
            'a' => {
                if self.state.as_ref().is_some_and(|s| s.op.is_some()) {
                    self.mode = Mode::Agents(Menu::default());
                    self.cmds.push(Cmd::Agents);
                } else {
                    self.say("No merge, rebase or cherry-pick is stopped here", false);
                }
            }
            'e' => {
                let Some(f) = self.file() else { return };
                if f.body == Body::Gone {
                    return self.say("It isn't in the folder", false);
                }
                let place = self.at.place.and_then(|n| f.places().get(n));
                let line = place.map_or(1, |p| p.start as u32 + 1);
                self.cmds.push(Cmd::Open(f.path.clone(), line));
            }
            'y' => {
                let Some(f) = self.file() else { return };
                self.cmds.push(Cmd::Copy(f.path.clone()));
                self.say("The path is copied", false);
            }
            'r' | 'R' => self.cmds.push(Cmd::Reload),
            '?' => self.mode = Mode::Help,
            'q' => self.cmds.push(Cmd::Quit),
            _ => {}
        }
    }

    /// The next item; one longer than the screen is read to its end first.
    fn step(&mut self, down: bool) {
        let body = self.body();
        let half = (body / 2).max(1) as isize;
        if down && self.here.end > self.top + body && self.here.len() > body {
            let rest = (self.here.end - self.top - body) as isize;
            return self.scroll(half.min(rest));
        }
        if !down && self.here.start < self.top && self.here.len() > body {
            let rest = (self.top - self.here.start) as isize;
            return self.scroll(-half.min(rest));
        }
        let i = self.items().iter().position(|a| *a == self.at).unwrap_or(0);
        self.go(if down { i + 1 } else { i.saturating_sub(1) });
    }

    /// The next place, in whichever file; files to decide on count too.
    fn jump(&mut self, on: bool) {
        let items = self.items();
        let i = items.iter().position(|a| *a == self.at).unwrap_or(0);
        let open = |a: &At| a.place.is_some() || self.files()[a.file].whole();
        let to = match on {
            true => (i + 1..items.len()).find(|i| open(&items[*i])),
            false => (0..i).rev().find(|i| open(&items[*i])),
        };
        match to {
            Some(i) => self.go(i),
            None => self.say(
                if on {
                    "That was the last"
                } else {
                    "That is the first"
                },
                false,
            ),
        }
    }

    fn go(&mut self, to: usize) {
        let items = self.items();
        if let Some(a) = items.get(to).or(items.last()) {
            self.at = *a;
            self.follow = true;
        }
    }

    fn take(&mut self, side: Side) {
        let Some(f) = self.file() else { return };
        let cmd = match &f.body {
            Body::Submodule => {
                return self.say("Check out the commit it should be at, then s", false);
            }
            _ if f.whole() && side == Side::Both => {
                return self.say("1 or 2: the file is one side's", false);
            }
            _ if f.whole() => Cmd::Whole(f.clone(), side),
            Body::Text(t) if !t.places.is_empty() => {
                let at = self.at.place.map_or(0..t.places.len(), |n| n..n + 1);
                Cmd::Take(f.path.clone(), t.clone(), at, side)
            }
            _ => return self.say("Nothing to choose here: s marks it as resolved", false),
        };
        self.cmds.push(cmd);
    }

    fn resolve(&mut self) {
        let Some(f) = self.file() else { return };
        let still = match &f.body {
            _ if f.ours != f.theirs => {
                return self.say("1 or 2 says whether the file stays", false);
            }
            Body::Text(t) if !t.places.is_empty() => {
                format!("{} still in it", many(t.places.len(), "conflict"))
            }
            Body::Text(t) if t.stray.is_some() => {
                format!(
                    "A conflict marker is left in line {}",
                    t.stray.unwrap_or(0) + 1
                )
            }
            Body::Long => "It is too long to look through".into(),
            _ => String::new(),
        };
        let cmd = Cmd::Resolve(vec![f.path.clone()]);
        match still.is_empty() {
            true => self.cmds.push(cmd),
            false => self.mode = Mode::Ask(format!("{still}. Resolved anyway?"), cmd),
        }
    }

    fn go_on(&mut self) {
        let Some(s) = &self.state else { return };
        if s.op.is_none() {
            return self.say("Nothing is stopped here: s marks a file as resolved", false);
        }
        let open = s.files.iter().filter(|f| !f.looks_done()).count();
        if open > 0 {
            let verb = if open == 1 { "isn't" } else { "aren't" };
            return self.say(format!("{} {verb} settled yet", many(open, "file")), false);
        }
        let paths: Vec<String> = s.files.iter().map(|f| f.path.clone()).collect();
        let n = paths.len();
        let cmd = Cmd::Go(Go::Continue, s.run.clone(), paths);
        match n {
            0 => self.cmds.push(cmd),
            n => {
                let q = format!("Resolve {} and continue?", many(n, "file"));
                self.mode = Mode::Ask(q, cmd);
            }
        }
    }

    fn ask_to_leave(&mut self, skip: bool) {
        let Some(s) = &self.state else { return };
        let (q, how) = match s.op {
            None => return self.say("No merge, rebase or cherry-pick is stopped here", false),
            Some(GitOp::Merge) if skip => {
                return self.say("A merge has nothing to skip: x aborts it", false);
            }
            Some(_) if skip => (format!("Leave out {}?", s.commit), Go::Skip),
            Some(op) => (
                format!("Abort the {}? What was settled in it is lost.", op.name()),
                Go::Abort,
            ),
        };
        self.mode = Mode::Ask(q, Cmd::Go(how, s.run.clone(), Vec::new()));
    }

    pub fn mouse(&mut self, kind: MouseKind, col: usize, row: usize) {
        match kind {
            MouseKind::WheelDown => return self.scroll(3),
            MouseKind::WheelUp => return self.scroll(-3),
            MouseKind::Press => {}
            _ => return,
        }
        self.message = None;
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|(r, c, _)| *r == row && c.contains(&col))
            .map(|h| h.2);
        if let (Mode::Agents(menu), Some(Hit::Choice(i))) = (&self.mode, hit) {
            let picked = menu.pick(i);
            return self.picked(picked);
        }
        if !matches!(self.mode, Mode::Browse) {
            return self.mode = Mode::Browse;
        }
        match hit {
            Some(Hit::Key(c)) => self.letter(c),
            Some(Hit::At(a)) => {
                self.at = a;
                self.follow = true;
            }
            Some(Hit::Take(a, side)) => {
                self.at = a;
                self.letter(if side == Side::Ours { '1' } else { '2' });
            }
            Some(Hit::Choice(_)) | None => {}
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
        let old = |m: &(String, bool, Instant)| m.2.elapsed() >= NOTE_FOR;
        if self.message.as_ref().is_some_and(old) {
            self.message = None;
        }
        self.hits.clear();
        let mut rows = vec![self.draw_head(w), Ink::new(w).done(None)];
        let (lines, here) = Page::of(self, w);
        self.total = lines.len();
        self.here = here.clone();
        let body = self.body();
        if std::mem::take(&mut self.follow) {
            if here.start < self.top + 1 {
                // The file's name stays in sight above its first place.
                self.top = here.start.saturating_sub(1);
            } else if here.end > self.top + body {
                self.top = here.end.saturating_sub(body).min(here.start);
            }
        }
        self.scroll(0);
        if lines.is_empty() {
            rows.extend(self.draw_empty(w, body));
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
        (rows, None)
    }

    fn draw_empty(&self, w: usize, n: usize) -> Vec<String> {
        let text = match (&self.problem, &self.state) {
            (Some(e), _) => e.as_str(),
            (_, None) => "Looking for conflicts…",
            _ => "Nothing conflicts here",
        };
        let wide = prose(text, w.saturating_sub(4).min(70));
        let from = (n / 2).saturating_sub(wide.len() / 2);
        (0..n)
            .map(|r| {
                let mut ink = Ink::new(w);
                if let Some(t) = r.checked_sub(from).and_then(|i| wide.get(i)) {
                    let t = text[t.clone()].trim_end();
                    ink.to(w.saturating_sub(cells(t)) / 2, None);
                    ink.put(t, DIM, None);
                }
                ink.done(None)
            })
            .collect()
    }

    fn draw_head(&mut self, w: usize) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let mut ink = Ink::new(w);
        ink.put(" Conflicts", "1", bg);
        let Some(s) = &self.state else {
            return ink.done(bg);
        };
        let ready = s.files.iter().all(File::looks_done);
        let about = s.about();
        let button = match s.op {
            Some(_) if ready => Some(('c', " Continue  c ")),
            Some(_) if cells(&about) + 48 < w => Some(('a', " Give to an agent  a ")),
            Some(_) => Some(('a', " Agent  a ")),
            None => None,
        };
        let left = match (s.files.len(), s.op) {
            (0, None) => String::new(),
            (0, _) => "all settled".into(),
            (n, _) => format!("{} left", many(n, "file")),
        };
        let edge = w.saturating_sub(button.map_or(0, |(_, b)| cells(b) + 1));
        let room = edge.saturating_sub(ink.col + 3);
        ink.put(&format!("  {}", head(&about, room)), DIM, bg);
        if ink.col + cells(&left) + 3 < edge {
            ink.to(edge - cells(&left) - 2, bg);
            ink.put(&left, if ready { "32" } else { ACCENT }, bg);
        }
        if let Some((c, text)) = button
            && ink.col < edge
        {
            ink.to(edge, bg);
            let from = ink.col;
            ink.put(text, "1;30;43", None);
            self.hits.push((0, from..ink.col, Hit::Key(c)));
        }
        ink.done(bg)
    }

    fn draw_foot(&mut self, w: usize, row: usize) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let mut ink = Ink::new(w);
        if let Mode::Ask(q, _) = &self.mode {
            put_question(&mut ink, w, q, "1;33", bg, &self.colors);
            return ink.done(bg);
        }
        if let Some(b) = &self.busy {
            ink.put(&format!(" {b}"), ACCENT, bg);
            return ink.done(bg);
        }
        if let Some((text, bad, _)) = &self.message {
            let code = if *bad { "31" } else { ACCENT };
            put_message(&mut ink, w, text, code, bg);
            return ink.done(bg);
        }
        let mut keys: Vec<(&str, &str)> = Vec::new();
        let (mut one, mut two) = (String::new(), String::new());
        if let Some(s) = &self.state {
            (one, two) = (head(&s.ours, 20), head(&s.theirs, 20));
            match self.file() {
                Some(f) if f.whole() => keys.extend([("1", &one[..]), ("2", &two)]),
                Some(f) if !f.places().is_empty() => {
                    keys.extend([("1", &one[..]), ("2", &two), ("3", "both"), ("↩", "edit")]);
                }
                Some(_) => keys.extend([("s", "resolved"), ("↩", "edit")]),
                None => {}
            }
            if s.op.is_some() {
                keys.extend([("c", "continue"), ("x", "abort")]);
            }
        }
        keys.extend([("z", "take back"), ("?", "keys")]);
        put_keys(&mut ink, &keys, bg);
        drop((one, two));
        self.hits.push((row, 0..w, Hit::Key('?')));
        ink.done(bg)
    }

    fn draw_overlay(&mut self, rows: &mut [String], w: usize) {
        match &self.mode {
            Mode::Browse | Mode::Ask(..) => {}
            Mode::Help => {
                let l = KEYS.iter().map(|(k, t)| Entry {
                    left: format!("{k:<10}{t}"),
                    ..Entry::default()
                });
                overlay(rows, w, &self.colors, Title::Text("Keys"), l.collect());
            }
            Mode::Agents(menu) => {
                let title = Title::Text("Give the conflicts to");
                let (hits, _) = overlay(rows, w, &self.colors, title, menu.entries());
                let hits = hits.into_iter().map(|(r, c, i)| (r, c, Hit::Choice(i)));
                self.hits.extend(hits);
            }
        }
    }
}

const KEYS: &[(&str, &str)] = &[
    ("↑ ↓  j k", "down, up"),
    ("n p", "next, previous conflict"),
    ("⇧N ⇧P", "next, previous file"),
    ("1 2 3", "take the first side, the second, both"),
    ("", "(on a file's name: in all of it)"),
    ("↩  e", "open the file in the editor, at the conflict"),
    ("s", "the file is resolved as it is now"),
    ("z", "take the last step back"),
    ("a", "give the conflicts to an agent"),
    ("c", "continue the merge, rebase, cherry-pick"),
    ("⇧S   x", "leave this commit out, abort all of it"),
    ("y   r   q", "copy the path, look again, close"),
];

// ── The page ────────────────────────────────────────────────────────────

struct Line {
    text: String,
    hits: Vec<(Range<usize>, Hit)>,
}

/// All rows of the list; the screen shows a part of them.
struct Page<'a> {
    v: &'a View,
    s: &'a State,
    w: usize,
    lines: Vec<Line>,
    here: Range<usize>,
}

impl<'a> Page<'a> {
    /// The rows, and those of the item at the cursor.
    fn of(v: &'a View, w: usize) -> (Vec<Line>, Range<usize>) {
        let Some(s) = &v.state else {
            return (Vec::new(), 0..0);
        };
        let mut p = Page {
            v,
            s,
            w,
            lines: Vec::new(),
            here: 0..0,
        };
        for (i, f) in s.files.iter().enumerate() {
            if i > 0 {
                p.blank();
            }
            p.file(i, f);
        }
        if s.files.is_empty()
            && let Some(op) = s.op
        {
            let text = format!("Everything is settled. c continues the {}.", op.name());
            p.note(&text, "32");
        }
        if !v.settled.is_empty() {
            p.blank();
            for path in &v.settled {
                p.note(&format!("✓ {path}"), DIM);
            }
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

    fn note(&mut self, text: &str, code: &str) {
        let mut ink = Ink::new(self.w);
        ink.put(
            &format!("  {}", head(text, self.w.saturating_sub(3))),
            code,
            None,
        );
        self.line(ink, None, Vec::new());
    }

    /// The mark of the cursor at the edge.
    fn edge(&self, ink: &mut Ink, at: At, bg: Option<Rgb>) {
        ink.put(if at == self.v.at { "▌" } else { " " }, ACCENT, bg);
    }

    fn file(&mut self, i: usize, f: &File) {
        let at = At {
            file: i,
            place: None,
        };
        let from = self.lines.len();
        let on = at == self.v.at;
        let bg = on.then(|| mix(self.v.colors.bg, self.v.colors.fg, 0.12));
        let line = |t: &Text| t.stray.unwrap_or(0) + 1;
        // What is left, and the same where there is little room.
        let (mark, long, short) = match &f.body {
            _ if f.whole() => (ACCENT, String::new(), String::new()),
            Body::Text(t) if !t.places.is_empty() => {
                let n = t.places.len();
                (ACCENT, many(n, "conflict"), n.to_string())
            }
            Body::Text(t) if t.stray.is_some() => (
                "31",
                format!("a marker is left in line {}", line(t)),
                format!("line {}", line(t)),
            ),
            Body::Long => (
                ACCENT,
                "too long to show: ↩ opens it".into(),
                "too long".into(),
            ),
            Body::Submodule => (
                ACCENT,
                "a submodule: set its commit, then s".into(),
                "submodule".into(),
            ),
            _ => (
                "32",
                "nothing is left in it: s marks it as resolved".into(),
                "s: resolved".into(),
            ),
        };
        let fits = cells(&long) + cells(&f.path) + 6 <= self.w;
        let state = if fits { long } else { short };
        let mut ink = Ink::new(self.w);
        self.edge(&mut ink, at, bg);
        ink.put("● ", mark, bg);
        let edge = self.w.saturating_sub(cells(&state) + 2);
        ink.put(&tail(&f.path, edge.saturating_sub(5)), "1", bg);
        let what = format!("  {}", self.s.what(f));
        ink.put(&head(&what, edge.saturating_sub(ink.col + 2)), DIM, bg);
        if ink.col < edge {
            ink.to(edge, bg);
            ink.put(&state, mark, bg);
        }
        self.line(ink, bg, vec![(0..self.w, Hit::At(at))]);
        if f.whole() {
            for side in [Side::Ours, Side::Theirs] {
                // Both deleted it: one answer is enough.
                if side == Side::Ours || f.ours || f.theirs {
                    let what = match (f.has(side), f.ours && f.theirs) {
                        (true, true) => "its version",
                        (true, false) => "keep the file",
                        (false, _) => "delete the file",
                    };
                    self.side(at, side, what);
                }
            }
        }
        if on {
            self.here = from..self.lines.len();
        }
        if let Body::Text(t) = &f.body {
            self.places(i, t);
        }
    }

    /// A side's name above its lines, with a button that takes it.
    fn side(&mut self, at: At, side: Side, what: &str) {
        let tint = if side == Side::Ours { GREEN } else { BLUE };
        let bg = Some(mix(self.v.colors.bg, tint, 0.34));
        let key = if side == Side::Ours { "1" } else { "2" };
        let button = format!(" Take  {key} ");
        let mut ink = Ink::new(self.w);
        self.edge(&mut ink, at, bg);
        let edge = self.w.saturating_sub(cells(&button) + 1);
        let name = head(self.s.side(side), edge.saturating_sub(cells(what) + 6));
        ink.put(&format!(" {name}"), "1", bg);
        if !what.is_empty() {
            ink.put(&format!("  {what}"), "", bg);
        }
        let mut hits = vec![(0..self.w, Hit::At(at))];
        if ink.col < edge {
            ink.to(edge, bg);
            let from = ink.col;
            ink.put(&button, "1", Some(mix(self.v.colors.bg, tint, 0.6)));
            hits.push((from..ink.col, Hit::Take(at, side)));
        }
        self.line(ink, bg, hits);
    }

    fn places(&mut self, file: usize, t: &Text) {
        let text: Vec<&[u8]> = t.bytes.split_inclusive(|b| *b == b'\n').collect();
        let digits = text.len().to_string().len().max(3);
        let mut shown = 0;
        for (n, p) in t.places.iter().enumerate() {
            let at = At {
                file,
                place: Some(n),
            };
            let from = self.lines.len();
            let above = p.start.saturating_sub(AROUND).max(shown);
            if n > 0 && above > shown {
                self.note("⋯", DIM);
            }
            let next = t.places.get(n + 1).map_or(text.len(), |p| p.start);
            let below = p.end + 1..(p.end + 1 + AROUND).min(next);
            let put = |page: &mut Self, r: Range<usize>, tint: Option<Rgb>, code: &str| {
                for i in r {
                    let mut ink = Ink::new(page.w);
                    let bg = tint.map(|t| mix(page.v.colors.bg, t, 0.15));
                    page.edge(&mut ink, at, bg);
                    ink.put(&format!("{:>digits$}  ", i + 1), DIM, bg);
                    let l = String::from_utf8_lossy(text[i]);
                    let l = l.trim_end_matches(['\n', '\r']);
                    ink.put(&head(l, page.w.saturating_sub(ink.col)), code, bg);
                    page.line(ink, bg, vec![(0..page.w, Hit::At(at))]);
                }
            };
            put(self, above..p.start, None, DIM);
            let nothing = |r: &Range<usize>| if r.is_empty() { "nothing here" } else { "" };
            self.side(at, Side::Ours, nothing(&p.ours()));
            put(self, p.ours(), Some(GREEN), "");
            if p.base.is_some() {
                let mut ink = Ink::new(self.w);
                self.edge(&mut ink, at, None);
                ink.put(" before both", DIM, None);
                self.line(ink, None, vec![(0..self.w, Hit::At(at))]);
                put(self, p.before(), None, DIM);
            }
            self.side(at, Side::Theirs, nothing(&p.theirs()));
            put(self, p.theirs(), Some(BLUE), "");
            shown = below.end;
            put(self, below, None, DIM);
            if at == self.v.at {
                self.here = from..self.lines.len();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::keys::Key;
    use crate::tui::plain;

    const TWO: &str = "fn a() {\n<<<<<<< HEAD\nours 1\n=======\ntheirs 1\n>>>>>>> feat/x\n}\n\nmid\n\nfn b() {\n<<<<<<< HEAD\n=======\ntheirs 2\n>>>>>>> feat/x\n}\n";

    fn file(path: &str, sides: (bool, bool, bool), body: Body) -> File {
        File {
            path: path.into(),
            base: sides.0,
            ours: sides.1,
            theirs: sides.2,
            body,
        }
    }

    fn text(s: &str) -> Body {
        Body::Text(Text::new(s.as_bytes().to_vec()))
    }

    fn state(files: Vec<File>) -> State {
        State {
            op: Some(GitOp::Merge),
            ours: "main".into(),
            theirs: "feat/x".into(),
            run: "one".into(),
            files,
            ..State::default()
        }
    }

    fn all() -> State {
        state(vec![
            file("src/a.rs", (true, true, true), text(TWO)),
            file("gone.txt", (true, true, false), text("x\n")),
            file("pic.png", (true, true, true), Body::Binary),
        ])
    }

    struct Bench {
        v: View,
        rows: Vec<String>,
    }

    impl Bench {
        fn new(s: State) -> Bench {
            let mut v = View::new("/repo".into());
            v.set(Ok(s));
            let mut b = Bench {
                v,
                rows: Vec::new(),
            };
            b.draw(100, 40);
            b
        }

        fn draw(&mut self, w: usize, h: usize) {
            let (rows, _) = self.v.draw(w, h);
            assert_eq!(rows.len(), h);
            self.rows = rows.iter().map(|r| plain(r)).collect();
        }

        fn typed(&mut self, keys: &str) -> Vec<Cmd> {
            for c in keys.chars() {
                let key = match c {
                    '\n' => K::Enter,
                    '\x1b' => K::Esc,
                    c => K::Char(c),
                };
                self.v.key(&Key {
                    key,
                    mods: 0,
                    text: Some(c.to_string()),
                });
                let (w, h) = self.v.size;
                self.draw(w, h);
            }
            std::mem::take(&mut self.v.cmds)
        }

        fn has(&self, text: &str) -> bool {
            self.rows.iter().any(|r| r.contains(text))
        }

        fn foot(&self) -> &str {
            self.rows.last().unwrap()
        }

        /// The row of the cursor's first line.
        fn cursor(&self) -> &str {
            self.rows.iter().find(|r| r.starts_with('▌')).unwrap()
        }
    }

    #[test]
    fn shows_every_file_with_its_conflicts() {
        let b = Bench::new(all());
        let head = &b.rows[0];
        assert!(
            head.contains("Conflicts  merging feat/x into main"),
            "{head}"
        );
        assert!(head.contains("3 files left") && head.contains("Give to an agent  a"));
        for text in [
            "● src/a.rs  both changed it",
            "2 conflicts",
            "  1  fn a() {",
            " main",
            "  3  ours 1",
            "  5  theirs 1",
            " main  nothing here",
            "● gone.txt  main changed it, feat/x deleted it",
            " main  keep the file",
            " feat/x  delete the file",
            "● pic.png  both changed it",
            " feat/x  its version",
        ] {
            assert!(b.has(text), "{text}: {:#?}", b.rows);
        }
        // Markers themselves aren't shown, and it starts at the first one.
        assert!(!b.has("<<<<") && !b.has("===="));
        assert!(b.cursor().contains("  1  fn a() {"), "{}", b.cursor());
        assert!(
            b.foot().contains("1 main") && b.foot().contains("3 both"),
            "{}",
            b.foot()
        );
    }

    #[test]
    fn takes_a_side_and_stays_at_the_next_conflict() {
        let mut b = Bench::new(all());
        let Body::Text(t) = &all().files[0].body else {
            unreachable!()
        };
        let took = |at, side| vec![Cmd::Take("src/a.rs".into(), t.clone(), at, side)];
        assert_eq!(b.typed("1"), took(0..1, Side::Ours));
        assert_eq!(b.typed("n2"), took(1..2, Side::Theirs));
        // On the file's name: in all of it.
        assert_eq!(b.typed("kk3"), took(0..2, Side::Both));
        assert_eq!(b.typed("j"), []);
        // One is settled: the other one is the first now.
        let mut now = all();
        let rest = TWO.replacen(
            "<<<<<<< HEAD\nours 1\n=======\ntheirs 1\n>>>>>>> feat/x\n",
            "",
            1,
        );
        now.files[0].body = text(&rest);
        b.v.set(Ok(now.clone()));
        b.draw(100, 40);
        let marked = |b: &Bench, text: &str| {
            let mut rows = b.rows.iter().filter(|r| r.starts_with('▌'));
            rows.any(|r| r.contains(text))
        };
        assert!(marked(&b, "fn b() {"), "{:#?}", b.rows);
        now.files[0].body = text("done\n");
        b.v.set(Ok(now.clone()));
        b.draw(100, 40);
        assert!(
            b.cursor().contains("nothing is left in it"),
            "{}",
            b.cursor()
        );
        assert_eq!(b.typed("1"), []);
        assert!(b.foot().contains("s marks it as resolved"));
        assert_eq!(b.typed("s"), [Cmd::Resolve(vec!["src/a.rs".into()])]);
        now.files.remove(0);
        b.v.set(Ok(now));
        b.draw(100, 40);
        assert!(b.has("✓ src/a.rs"));
        assert!(b.cursor().contains("● gone.txt"), "{}", b.cursor());
    }

    #[test]
    fn whole_files_are_one_sides() {
        let mut b = Bench::new(all());
        let f = all().files;
        assert_eq!(b.typed("N2"), [Cmd::Whole(f[1].clone(), Side::Theirs)]);
        assert_eq!(b.typed("3s"), []);
        assert!(b.foot().contains("1 or 2 says whether the file stays"));
        assert_eq!(b.typed("n1"), [Cmd::Whole(f[2].clone(), Side::Ours)]);
        // Put together elsewhere, it is resolved as it is.
        assert_eq!(b.typed("s"), [Cmd::Resolve(vec!["pic.png".into()])]);
        assert_eq!(b.typed("n"), []);
        assert!(b.foot().contains("That was the last"));
        assert_eq!(b.typed("y"), [Cmd::Copy("pic.png".into())]);
    }

    #[test]
    fn half_settled_files_are_asked_about() {
        let mut b = Bench::new(all());
        assert_eq!(b.typed("s"), []);
        assert!(
            b.foot()
                .contains("2 conflicts still in it. Resolved anyway?")
        );
        assert_eq!(b.typed("n"), []);
        assert_eq!(b.typed("sy"), [Cmd::Resolve(vec!["src/a.rs".into()])]);
        let stray = file("a", (true, true, true), text("a\n>>>>>>> x\n"));
        let mut b = Bench::new(state(vec![stray]));
        assert!(b.has("a marker is left in line 2"));
        assert_eq!(b.typed("cs"), []);
        assert!(b.foot().contains("A conflict marker is left in line 2."));
    }

    #[test]
    fn goes_on_when_everything_is_settled() {
        let mut b = Bench::new(all());
        assert_eq!(b.typed("c"), []);
        assert!(b.foot().contains("3 files aren't settled yet"));
        let done = |p: &str| file(p, (true, true, true), text("done\n"));
        let mut b = Bench::new(state(vec![done("a"), done("b")]));
        assert!(b.rows[0].contains("Continue  c"));
        assert_eq!(b.typed("c"), []);
        let q = "Resolve 2 files and continue?";
        assert!(b.foot().contains(q), "{}", b.foot());
        let go = |how, files: &[&str]| {
            let files = files.iter().map(|f| f.to_string()).collect();
            vec![Cmd::Go(how, "one".into(), files)]
        };
        assert_eq!(b.typed("\n"), go(Go::Continue, &["a", "b"]));
        let mut b = Bench::new(state(vec![]));
        assert!(b.has("Everything is settled. c continues the merge."));
        assert_eq!(b.typed("c"), go(Go::Continue, &[]));
        assert_eq!(b.typed("x"), []);
        assert!(b.foot().contains("Abort the merge?"));
        assert_eq!(b.typed("y"), go(Go::Abort, &[]));
        // A merge has one commit: nothing to skip.
        assert_eq!(b.typed("S"), []);
        assert!(b.foot().contains("nothing to skip"));
        let mut s = state(vec![done("a")]);
        (s.op, s.commit) = (Some(GitOp::Rebase), "ab12 fix".into());
        let mut b = Bench::new(s.clone());
        assert_eq!(b.typed("S"), []);
        assert!(b.foot().contains("Leave out ab12 fix?"));
        assert_eq!(b.typed("y"), go(Go::Skip, &[]));
        // While it runs nothing else is done.
        b.v.busy = Some("Continuing…".into());
        assert_eq!(b.typed("1sxz"), []);
        b.v.busy = None;
        // Nothing is stopped after a stash.
        s.op = None;
        let mut b = Bench::new(s);
        assert_eq!(b.typed("cxa"), []);
        assert!(!b.rows[0].contains("Continue"));
    }

    #[test]
    fn an_agent_gets_the_files_and_what_happened() {
        let mut b = Bench::new(all());
        assert_eq!(b.typed("a"), [Cmd::Agents]);
        b.v.agents(vec![Choice {
            label: "Claude".into(),
            detail: String::new(),
            to: To::Terminal("t1".into()),
        }]);
        let cmds = b.typed("1");
        let [Cmd::Send(To::Terminal(t), task)] = &cmds[..] else {
            panic!("{cmds:?}");
        };
        assert_eq!(t, "t1");
        for text in [
            "\"/repo\"",
            "\"src/a.rs\" (both modified)",
            "\"gone.txt\" (deleted by them)",
        ] {
            assert!(task.contains(text), "{task}");
        }
    }

    #[test]
    fn the_mouse_picks_takes_and_asks() {
        let mut b = Bench::new(all());
        let find = |b: &Bench, text: &str| {
            let row = b.rows.iter().position(|r| r.contains(text)).unwrap();
            let at = b.rows[row].find(text).unwrap();
            (b.rows[row][..at].chars().count(), row)
        };
        let (x, y) = find(&b, "Take  2");
        b.v.mouse(MouseKind::Press, x + 1, y);
        assert!(matches!(&b.v.cmds[..], [Cmd::Take(_, _, at, Side::Theirs)] if *at == (0..1)));
        b.v.cmds.clear();
        // Next to the button a click only goes there.
        let (x, y) = find(&b, "theirs 2");
        b.v.mouse(MouseKind::Press, x, y);
        assert!(b.v.cmds.is_empty());
        b.draw(100, 40);
        assert!(matches!(&b.typed("e")[..], [Cmd::Open(p, 12)] if p == "src/a.rs"));
        let (x, y) = find(&b, "Give to an agent");
        b.v.mouse(MouseKind::Press, x, y);
        assert_eq!(b.v.cmds, [Cmd::Agents]);
    }

    #[test]
    fn a_long_conflict_is_read_before_the_next_one() {
        let many: String = (0..60).map(|i| format!("line {i}\n")).collect();
        let s = format!(
            "<<<<<<< a\n{many}=======\nx\n>>>>>>> b\nz\n<<<<<<< a\n1\n=======\n2\n>>>>>>> b\n"
        );
        let mut b = Bench::new(state(vec![file("a", (true, true, true), text(&s))]));
        b.draw(60, 20);
        assert!(b.has("line 3") && !b.has("line 40"));
        for _ in 0..20 {
            b.typed("j");
        }
        assert_eq!(b.v.at.place, Some(1));
        let mut b = Bench::new(state(vec![file("a", (true, true, true), text(&s))]));
        b.draw(60, 20);
        let mut seen = String::new();
        while b.v.at.place == Some(0) {
            seen.push_str(&b.rows.join("\n"));
            b.typed("j");
        }
        assert!((0..60).all(|i| seen.contains(&format!("line {i}"))));
    }

    #[test]
    fn a_new_stop_starts_over_and_a_file_can_be_asked_for() {
        let mut b = Bench::new(all());
        b.v.show_file("pic.png");
        b.draw(100, 40);
        assert!(b.cursor().contains("● pic.png"));
        b.v.show_file("other");
        b.draw(100, 40);
        assert!(b.foot().contains("Nothing to settle in other"));
        let mut next = all();
        next.files.remove(0);
        b.v.set(Ok(next.clone()));
        b.draw(100, 40);
        assert!(b.has("✓ src/a.rs"));
        next.run = "two".into();
        next.files[0] = all().files.remove(0);
        b.v.set(Ok(next));
        b.draw(100, 40);
        assert!(!b.has("✓"));
        assert!(b.cursor().contains("fn a() {"), "{}", b.cursor());
        b.v.set(Err("not a repository".into()));
        b.draw(100, 40);
        assert!(b.has("not a repository"));
        // Where there is little room the names stay.
        let mut b = Bench::new(state(vec![file("a.rs", (true, true, true), text("x\n"))]));
        b.draw(36, 9);
        assert!(b.cursor().contains("● a.rs") && b.cursor().contains("s: resolved"));
        // Any size, any key.
        let mut b = Bench::new(all());
        for (w, h) in [(1, 1), (8, 5), (24, 9), (300, 80)] {
            let (rows, _) = b.v.draw(w, h);
            assert_eq!(rows.len(), h.max(4));
            b.typed("jknpNPgG?\x1ba\x1b");
        }
    }
}
