//! The chat as the window shows it: the transcript (this file) and the
//! dock with the composer (`dock.rs`). One `View` per pane keeps what is
//! only on this screen: the scroll place, what is unfolded, the selection,
//! the text being written.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use super::dock::{Dock, Press};
use super::larger::Larger;
use super::model::{Ask, Changes, Chat, Diff, Input, Item, Kind, State, Status, Tool, ToolKind};
use super::page::{self, Act, Area, Block, Builder, Drawn, Line, Shape, Shown, Style};
use super::pulls::{self, Pull};
use super::said;
use super::text::{self, Look, Run};
use super::tools;
use crate::chrome::{Colors, Painter, corner_masks};
use crate::config::Theme;
use crate::diagram::{self, Picture};
use crate::engine::layout::Rect;
use crate::engine::render::mix;
use crate::engine::scene::Mask;
use crate::pr::brief::Found;

/// What the window has to do for the chat.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// For the agent's host.
    Send(Input),
    Copy(String),
    Link(String),
    /// "path" or "path:line", in the chat's folder.
    File(String),
    /// The changes of this file's repository, from the file on.
    Review {
        file: String,
        turn: Option<String>,
    },
    /// The pull request at this address; "" = a form that opens one.
    Pull(String),
    /// What keeps the one at this address from being merged goes beside
    /// the next message.
    Fix(String),
    /// Another chat, `ring chat <args>`: beside this one or in a tab.
    Open {
        args: Vec<String>,
        beside: bool,
    },
    /// Who could go on instead, at the usage limit: a menu.
    GoOnWith,
    /// Why something wasn't done.
    Tell(&'static str),
    /// Choose a picture to attach.
    PickImage,
    Paste,
    /// Start or stop dictating.
    Dictate,
    /// The languages of dictation.
    DictationMenu,
}

/// Where in the text: the block, its line, a char of the line.
#[derive(Clone, Debug, PartialEq)]
struct Pos {
    key: Rc<str>,
    line: usize,
    ch: usize,
}

#[derive(Clone, Debug)]
struct Selection {
    from: Pos,
    to: Pos,
    /// 1 = chars, 2 = words, 3 = lines.
    by: u8,
}

struct Kept {
    stamp: u64,
    block: Rc<Block>,
}

/// A row of the transcript.
struct RowSpec<'a> {
    key: Rc<str>,
    /// Room above it, in points.
    gap: f32,
    stamp: u64,
    what: What<'a>,
}

enum What<'a> {
    User {
        text: &'a str,
        images: &'a [String],
        /// It can be changed: the chat goes on from there then.
        edit: bool,
    },
    Text(&'a str),
    Thought {
        text: &'a str,
        live: bool,
        ms: u64,
        open: bool,
    },
    Tool {
        id: &'a str,
        tool: &'a Tool,
        depth: usize,
        open: bool,
        all: bool,
    },
    /// "Read 3 files and ran 2 commands ›"
    Group {
        words: String,
        open: bool,
        live: bool,
    },
    /// "Worked for 12s ›"
    Fold {
        ms: u64,
        open: bool,
    },
    /// Files the items changed.
    Files(&'a [Item]),
    /// What happened to the files, by snapshots.
    Changed {
        id: &'a str,
        changes: &'a Changes,
        /// The turn: some of its files may have no snapshot.
        work: &'a [Item],
        undo: bool,
    },
    /// Pull requests the turn opened or pushed to.
    Pulls(Vec<Shown>),
    Plan(&'a str, Option<&'a str>, bool),
    /// Questions with the answer, or a refusal.
    Said(String, &'a str, bool),
    Notice(&'a str, bool),
    /// Under the answer: copy, a new chat from here (the turn's end), how
    /// long it took.
    Foot {
        copy: &'a str,
        branch: Option<&'a str>,
        note: String,
    },
}

/// Where one block is on the screen, in frame pixels.
struct Placed {
    key: Rc<str>,
    y: f32,
    block: Rc<Block>,
}

/// A match in the transcript: the row, its line, the characters.
#[derive(Clone, Debug, PartialEq)]
struct Match {
    key: Rc<str>,
    line: usize,
    from: usize,
    to: usize,
}

/// The find bar's text and where it is in the chat.
#[derive(Default)]
struct Find {
    query: String,
    hits: Vec<Match>,
    current: usize,
    /// What the matches were looked for in.
    stamp: u64,
    /// Go to the current match with the next picture.
    go: bool,
    /// Closed: the part the current match is in stays open.
    leave: Option<Rc<str>>,
}

pub struct View {
    cache: HashMap<Rc<str>, Kept>,
    /// Parts the person opened (true) or folded (false).
    open: HashMap<String, bool>,
    /// Follows the end of the chat.
    stick: bool,
    /// Else: this block's top is so far below the view's top.
    anchor: (Rc<str>, f32),
    /// The transcript on the screen, and what of it.
    body: Rect,
    left: f32,
    placed: Vec<Placed>,
    order: Vec<Rc<str>>,
    selection: Option<Selection>,
    dragging: bool,
    /// A press on something clickable: runs on release if not dragged.
    pressed: Option<(Act, (f64, f64))>,
    /// "Jump to the latest" button.
    latest: Option<Rect>,
    copied: Option<(Rc<str>, u64)>,
    /// The button under the mouse, since when: its words show in a moment,
    /// unless it was clicked (`CLICKED`).
    hint: Option<(Rect, u64)>,
    /// The mouse selected something: what can be done with it, and where
    /// the buttons for that are.
    offer: bool,
    offers: Vec<(Rect, bool)>,
    /// The message that is being changed, as of the last picture.
    editing: String,
    find: Find,
    pub dock: Dock,
    /// Something moves (a spinner, seconds that count).
    pub alive: bool,
    /// How the pull requests of the turns stand, as far as the window
    /// knows, and which ones the last picture has.
    pub pulls: HashMap<Pull, Found>,
    pub asks: Vec<Pull>,
    /// The address of the one whose logs are being read (`Effect::Fix`).
    pub reading: String,
    /// Diagrams are drawn, not shown as code.
    pub diagrams: bool,
    /// Its text against the interface's (`view_text_size`).
    pub zoom: f64,
    /// As wide as the pane, not a column in its middle (`chat_width`).
    pub wide: bool,
    /// The diagram that is open over the chat.
    larger: Option<Larger>,
    /// The wide diagram the mouse moves: how far it was, where the mouse
    /// was.
    panning: Option<(Wide, f32, f64)>,
}

impl Default for View {
    fn default() -> View {
        View {
            cache: HashMap::new(),
            open: HashMap::new(),
            stick: true,
            anchor: ("".into(), 0.0),
            body: Rect::default(),
            left: 0.0,
            placed: Vec::new(),
            order: Vec::new(),
            selection: None,
            dragging: false,
            pressed: None,
            latest: None,
            copied: None,
            hint: None,
            offer: false,
            offers: Vec::new(),
            editing: String::new(),
            find: Find::default(),
            dock: Dock::default(),
            alive: false,
            pulls: HashMap::new(),
            asks: Vec::new(),
            reading: String::new(),
            diagrams: true,
            zoom: 1.0,
            wide: false,
            larger: None,
            panning: None,
        }
    }
}

/// A button says what it does after the mouse rested on it so long, ms.
const HINT_AFTER: u64 = 500;
const CLICKED: u64 = u64::MAX;

fn files(n: usize) -> String {
    match n {
        1 => "1 file".into(),
        n => format!("{n} files"),
    }
}
/// A block in a person's message of up to so many lines is open.
const SMALL_BLOCK: usize = 8;

fn stamp(parts: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

impl View {
    fn is_open(&self, key: &str, normally: bool) -> bool {
        self.open.get(key).copied().unwrap_or(normally)
    }

    /// Which parts of the message `id` are open, as a number that changes
    /// with them.
    fn parts_open(&self, id: &str) -> u64 {
        let of = |k: &str| k.strip_prefix(id).is_some_and(|k| k.starts_with('/'));
        let parts = self.open.iter().filter(|(k, _)| of(k));
        let sum = parts.map(stamp).fold(0, u64::wrapping_add);
        stamp((sum, self.finding()))
    }

    /// The same for its diagrams that are shown as code.
    fn as_code(&self, id: &str) -> u64 {
        let of = |k: &str| k.strip_prefix(id).is_some_and(|k| k.starts_with("/d"));
        let parts = self.open.iter().filter(|(k, v)| **v && of(k));
        let sum = parts.map(|(k, _)| stamp(k)).fold(0, u64::wrapping_add);
        stamp((sum, self.diagrams))
    }

    fn toggle(&mut self, key: &str) {
        // What the screen shows now is what the click turns around.
        let live = key.starts_with("live:");
        let key = key.strip_prefix("live:").unwrap_or(key);
        let now = self.is_open(key, live);
        self.open.insert(key.to_string(), !now);
    }

    /// The chat as rows, each with a stamp of all it depends on.
    fn rows<'a>(&self, chat: &'a Chat) -> Vec<RowSpec<'a>> {
        let mut out = Vec::new();
        let items = &chat.items;
        let mut i = 0;
        while i < items.len() {
            let from = i;
            if let Kind::User { text, images, .. } = &items[i].kind {
                let edit = chat.back_at(i).is_ok();
                let parts = self.parts_open(&items[i].id);
                out.push(RowSpec {
                    key: items[i].id.as_str().into(),
                    gap: 26.0,
                    stamp: stamp((items[i].rev, edit, parts)),
                    what: What::User { text, images, edit },
                });
                i += 1;
            }
            let start = i;
            let mut end = None;
            while i < items.len() {
                match &items[i].kind {
                    Kind::User { steer: false, .. } => break,
                    Kind::End { ms, status, .. } => {
                        end = Some((*ms, *status, i));
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            let work = &items[start..i - usize::from(end.is_some())];
            let last_turn = i >= items.len();
            let turn = items[from].id.as_str();
            self.turn(chat, turn, work, end, last_turn, &mut out);
        }
        // A pull request that several turns pushed to is under the last
        // of them, and there it can be fixed.
        let mut seen = HashSet::new();
        for r in out.iter_mut().rev() {
            let What::Pulls(all) = &mut r.what else {
                continue;
            };
            all.retain_mut(|s| {
                let name = match (s.url(), &s.pull) {
                    ("", Pull::Pushed { branch, .. }) => branch,
                    (url, _) => url,
                };
                s.fix = seen.insert(name.to_string());
                s.fix || matches!(s.pull, Pull::Opened(_))
            });
            r.gap = match all.iter().any(Shown::is_seen) {
                true => 14.0,
                false => 0.0,
            };
            r.stamp = stamp(&*all);
        }
        out
    }

    fn turn<'a>(
        &self,
        chat: &'a Chat,
        turn: &'a str,
        work: &'a [Item],
        end: Option<(u64, Status, usize)>,
        last_turn: bool,
        out: &mut Vec<RowSpec<'a>>,
    ) {
        let Some((ms, status, at)) = end else {
            let live = last_turn && chat.state == State::Working;
            self.work(chat, work, live, out);
            return;
        };
        let (end, there) = (&chat.items[at], chat.branch_at(at).is_ok());
        // The answer stays, the way to it folds.
        let answer = work
            .iter()
            .rposition(|i| matches!(&i.kind, Kind::Text { text, .. } if !text.trim().is_empty()));
        let fold =
            |i: &Item| !matches!(i.kind, Kind::Notice { error: true, .. } | Kind::User { .. });
        let hidden = work
            .iter()
            .enumerate()
            .filter(|(n, i)| Some(*n) != answer && fold(i))
            .count();
        let mut copy = "";
        match answer {
            Some(at) if status == Status::Done && hidden > 0 => {
                let key = format!("fold:{turn}");
                // The search looks into it, too.
                let open = self.finding() || self.is_open(&key, false);
                out.push(RowSpec {
                    key: key.as_str().into(),
                    gap: 14.0,
                    stamp: stamp((ms, open)),
                    what: What::Fold { ms, open },
                });
                if open {
                    self.work(chat, &work[..at], false, out);
                } else {
                    // Messages sent into the turn, and errors, still show.
                    for i in work[..at].iter().filter(|i| !fold(i)) {
                        self.work(chat, std::slice::from_ref(i), false, out);
                    }
                }
                self.work(chat, &work[at..], false, out);
            }
            _ => self.work(chat, work, false, out),
        }
        if let Some(at) = answer
            && let Kind::Text { text, .. } = &work[at].kind
        {
            copy = text;
        }
        let edits = work
            .iter()
            .filter(|i| matches!(&i.kind, Kind::Tool(t) if tools::changed(t)))
            .map(|i| i.rev)
            .collect::<Vec<_>>();
        let key = format!("files:{turn}");
        if end.changes().is_some() {
            self.changed(chat, &key, end, work, out);
        } else if !edits.is_empty() {
            let open = self.parts_open(&key);
            out.push(RowSpec {
                key: key.as_str().into(),
                gap: 14.0,
                stamp: stamp((edits, open)),
                what: What::Files(work),
            });
        }
        let pulls = pulls::of(work);
        if !pulls.is_empty() {
            let shown = |pull: Pull| Shown {
                found: self.pulls.get(&pull).cloned().unwrap_or_default(),
                fix: false,
                reading: false,
                pull,
            };
            let mut shown: Vec<Shown> = pulls.into_iter().map(shown).collect();
            for s in &mut shown {
                s.reading = !self.reading.is_empty() && self.reading == s.url();
            }
            out.push(RowSpec {
                key: format!("pulls:{turn}").into(),
                gap: 14.0,
                stamp: 0,
                what: What::Pulls(shown),
            });
        }
        let note = match status {
            Status::Stopped => format!("Stopped after {}", page::duration(ms)),
            Status::Failed => format!("Failed after {}", page::duration(ms)),
            _ if hidden == 0 && ms >= 100 => page::duration(ms),
            _ => String::new(),
        };
        if !copy.is_empty() || !note.is_empty() {
            let key: Rc<str> = format!("foot:{}", end.id).into();
            let just = self.copied.as_ref().is_some_and(|(k, _)| *k == key);
            let branch = there.then_some(end.id.as_str());
            out.push(RowSpec {
                key,
                gap: 4.0,
                stamp: stamp((end.rev, just, branch)),
                what: What::Foot { copy, branch, note },
            });
        }
    }

    /// The card of what an item says happened to the files.
    fn changed<'a>(
        &self,
        chat: &Chat,
        key: &str,
        item: &'a Item,
        work: &'a [Item],
        out: &mut Vec<RowSpec<'a>>,
    ) {
        let Some(changes) = item.changes().filter(|c| !c.is_empty()) else {
            return;
        };
        let undo = matches!(chat.state, State::Idle | State::Ended);
        out.push(RowSpec {
            key: key.into(),
            gap: 14.0,
            stamp: stamp((item.rev, undo, self.parts_open(key))),
            what: What::Changed {
                id: &item.id,
                changes,
                work,
                undo,
            },
        });
    }

    /// Rows of a part of a turn: what the agent did and said, in order.
    fn work<'a>(&self, chat: &Chat, items: &'a [Item], live: bool, out: &mut Vec<RowSpec<'a>>) {
        let mut i = 0;
        while i < items.len() {
            let item = &items[i];
            // Calls and thoughts in a row are one group.
            let quiet = |k: &Item| match &k.kind {
                Kind::Tool(_) | Kind::Thought { .. } => true,
                // An answered permission says nothing the call doesn't.
                Kind::Ask {
                    ask: Ask::Permission { .. },
                    ..
                } => true,
                Kind::Ask { answer: None, .. } => true,
                _ => false,
            };
            if quiet(item)
                && !matches!(
                    &item.kind,
                    Kind::Ask {
                        ask: Ask::Plan { .. },
                        ..
                    }
                )
            {
                let from = i;
                while i < items.len()
                    && quiet(&items[i])
                    && !matches!(
                        &items[i].kind,
                        Kind::Ask {
                            ask: Ask::Plan { .. },
                            ..
                        }
                    )
                {
                    i += 1;
                }
                self.group(items, from, i, live && i == items.len(), out);
                continue;
            }
            i += 1;
            let key: Rc<str> = item.id.as_str().into();
            let (gap, what) = match &item.kind {
                Kind::Back(_) => {
                    self.changed(chat, &format!("files:{key}"), item, &[], out);
                    continue;
                }
                Kind::Text { text, .. } if text.trim().is_empty() => continue,
                Kind::Text { text, .. } => (14.0, What::Text(text)),
                Kind::User { text, images, .. } => {
                    let edit = false;
                    (14.0, What::User { text, images, edit })
                }
                Kind::Notice { text, error } => (12.0, What::Notice(text, *error)),
                Kind::Ask {
                    ask: Ask::Plan { text, .. },
                    answer,
                    refused,
                } => (14.0, What::Plan(text, answer.as_deref(), *refused)),
                Kind::Ask {
                    ask: Ask::Questions { questions, .. },
                    answer: Some(a),
                    refused,
                } => {
                    let q: Vec<&str> = questions.iter().map(|q| q.text.as_str()).collect();
                    (12.0, What::Said(q.join("\n"), a, *refused))
                }
                _ => continue,
            };
            let rev = match &what {
                What::Text(_) | What::Plan(..) => stamp((item.rev, self.as_code(&item.id))),
                _ => item.rev,
            };
            out.push(RowSpec {
                key,
                gap,
                stamp: rev,
                what,
            });
        }
    }

    fn group<'a>(
        &self,
        items: &'a [Item],
        from: usize,
        to: usize,
        live: bool,
        out: &mut Vec<RowSpec<'a>>,
    ) {
        let part = &items[from..to];
        let calls: Vec<&Tool> = part
            .iter()
            .filter_map(|i| match &i.kind {
                Kind::Tool(t) if t.parent.is_empty() && !tools::quiet(t) => Some(t),
                _ => None,
            })
            .collect();
        let mut shown: Vec<&Item> = part
            .iter()
            .filter(|i| match &i.kind {
                Kind::Tool(t) => t.parent.is_empty() && !tools::quiet(t),
                Kind::Thought { text, live, ms } => *live || *ms >= 1000 || !text.is_empty(),
                _ => false,
            })
            .collect();
        let mut gap = 12.0;
        if calls.len() >= 2 {
            let key = format!("group:{}", items[from].id);
            let said = match self.finding() {
                true => Some(true),
                false => self.open.get(&key).copied(),
            };
            let open = said.unwrap_or(live);
            let words = tools::sentence(&calls, false);
            out.push(RowSpec {
                key: key.as_str().into(),
                gap,
                stamp: stamp((&words, open, live)),
                what: What::Group { words, open, live },
            });
            gap = 2.0;
            if !open {
                return;
            }
            // While it works, the latest few tell enough.
            if said.is_none() {
                let skip = shown.len().saturating_sub(5);
                shown.drain(..skip);
            }
        }
        for i in shown {
            match &i.kind {
                Kind::Tool(t) => {
                    self.tool(items, &i.id, i.rev, t, 0, gap, out);
                }
                Kind::Thought { text, live, ms } => {
                    let open = self.is_open(&i.id, false);
                    out.push(RowSpec {
                        key: i.id.as_str().into(),
                        gap,
                        stamp: stamp((i.rev, open)),
                        what: What::Thought {
                            text,
                            live: *live,
                            ms: *ms,
                            open,
                        },
                    });
                }
                _ => {}
            }
            gap = 1.0;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn tool<'a>(
        &self,
        items: &'a [Item],
        id: &'a str,
        rev: u64,
        tool: &'a Tool,
        depth: usize,
        gap: f32,
        out: &mut Vec<RowSpec<'a>>,
    ) {
        let open = self.is_open(id, false);
        let all = self.is_open(&format!("{id}/all"), false);
        out.push(RowSpec {
            key: id.into(),
            gap,
            stamp: stamp((rev, open, all, depth)),
            what: What::Tool {
                id,
                tool,
                depth,
                open,
                all,
            },
        });
        // What a helper agent did is under it: all when it is open, the
        // latest steps while it runs.
        if tool.kind != ToolKind::Agent || depth > 2 {
            return;
        }
        let steps: Vec<&Item> = items
            .iter()
            .filter(|i| matches!(&i.kind, Kind::Tool(t) if t.parent == id))
            .collect();
        let skip = match (open, tool.status) {
            (true, _) => 0,
            (_, Status::Running) => steps.len().saturating_sub(3),
            _ => steps.len(),
        };
        for i in &steps[skip..] {
            if let Kind::Tool(t) = &i.kind {
                self.tool(items, &i.id, i.rev, t, depth + 1, 0.0, out);
            }
        }
    }

    /// The laid out block of a row, from the cache when nothing changed.
    fn block(&mut self, r: &RowSpec, s: Style, w: f32, chat: &Chat, local: bool) -> Rc<Block> {
        let now = stamp((r.stamp, w.to_bits()));
        if let Some(k) = self.cache.get(&r.key)
            && k.stamp == now
        {
            return k.block.clone();
        }
        let block = Rc::new(self.build(r, s, w, chat, local));
        self.cache.insert(
            r.key.clone(),
            Kept {
                stamp: now,
                block: block.clone(),
            },
        );
        block
    }

    fn build(&self, r: &RowSpec, s: Style, w: f32, chat: &Chat, local: bool) -> Block {
        let mut b = Builder::new(s, w, &chat.cwd, local);
        let as_code = |part: &str| self.is_open(part, false);
        if self.diagrams && matches!(r.what, What::Text(_) | What::Plan(..)) {
            b.drawn = Some(Drawn {
                key: &r.key,
                code: &as_code,
                count: 0,
            });
        }
        let c = s.c;
        let pt = |v: f32| s.pt(v);
        // "Worked for 12s ›": a quiet line that opens something.
        let folding = |b: &mut Builder, key: String, words: &str, open: bool, x: f32| {
            let h = pt(24.0);
            let lw = b.label(x, b.y, h, w - pt(30.0), words, s.look(12.5, c.dim), false);
            b.out.symbols.push(page::Symbol {
                name: if open {
                    "chevron.down"
                } else {
                    "chevron.right"
                },
                mark: if open { "⌄" } else { "›" },
                x: x + lw + pt(7.0),
                y: b.y + (h - pt(9.0)) / 2.0,
                size: pt(9.0),
                color: c.dim,
                hover: false,
            });
            b.out.spots.push(page::Spot {
                at: Area::new(x - pt(6.0), b.y, lw + pt(28.0), h),
                act: Act::Toggle(key),
                glow: true,
                words: "",
            });
            b.y += h;
        };
        match &r.what {
            What::User { text, images, edit } => {
                let (pad, max) = (pt(14.0), w * 0.82);
                b.y = pt(9.0);
                let letters = letters(text);
                let mut wide = 0.0f32;
                let inner = max - 2.0 * pad;
                let parts = letters.iter().flat_map(|(from, text)| {
                    let parts = said::parts(text).into_iter().enumerate();
                    parts.map(|(n, part)| (from.filter(|_| n == 0), part))
                });
                for (n, (from, part)) in parts.enumerate() {
                    if n > 0 {
                        b.y += pt(if from.is_some() { 12.0 } else { 5.0 });
                    }
                    // From another agent, or Ringmaster: say so.
                    if let Some(from) = from {
                        let (y, h) = (b.y, pt(18.0));
                        b.symbol("arrow.turn.down.right", "↳", 0.0, y + pt(2.5), c.dim);
                        let look = s.look(11.5, c.dim);
                        let lw = b.label(pt(19.0), y, h, max - pt(60.0), from, look, false);
                        wide = wide.max(pt(19.0) + lw);
                        b.y += h;
                    }
                    let key = format!("{}/{n}", r.key);
                    let finding = self.finding();
                    let (t, x, h, look) = match &part {
                        said::Part::Block { name, lang, text } => {
                            let small = text.lines().count() <= SMALL_BLOCK;
                            let open = self.is_open(&key, small) || finding;
                            b.block(&key, name, lang, text, open, inner);
                            wide = inner;
                            continue;
                        }
                        said::Part::Words(t) => (t, 0.0, pt(20.0), s.look(13.0, c.fg)),
                        said::Part::Quote(t) => {
                            let soft = mix(c.bg, c.fg, 0.62);
                            (t, pt(11.0), pt(19.0), s.look(12.5, soft))
                        }
                    };
                    let open = self.is_open(&format!("{key}/all"), false) || finding;
                    let (start, total) = said::head(t);
                    let shown = if open { t.as_str() } else { start };
                    let y = b.y;
                    let runs = [Run::new(shown, look)];
                    wide = wide.max(x + b.lines(&runs, x, inner - x, h, true));
                    if start.len() < t.trim_end().len() {
                        wide = wide.max(b.more(&key, open, total, x));
                    }
                    if x > 0.0 {
                        b.out.shapes.push(Shape::Bar {
                            at: Area::new(0.0, y + pt(2.0), pt(2.0), b.y - y - pt(4.0)),
                            color: mix(c.bg, c.tint, 0.55),
                        });
                    }
                }
                for i in images.iter() {
                    let name = i.rsplit('/').next().unwrap_or(i);
                    let look = s.look(12.0, c.dim);
                    let (y, h) = (b.y, pt(22.0));
                    b.symbol("photo", "▣", 0.0, y + pt(4.0), c.dim);
                    let lw = b.label(pt(19.0), y, h, max - pt(60.0), name, look, true);
                    wide = wide.max(lw + pt(19.0));
                    b.y += h;
                }
                b.y += pt(9.0);
                // Right-aligned, as wide as its text.
                let bw = wide + 2.0 * pad;
                let dx = w - bw + pad;
                for l in &mut b.out.lines {
                    l.x += dx;
                }
                for y in &mut b.out.symbols {
                    y.x += dx;
                }
                for shape in &mut b.out.shapes {
                    let (Shape::Bar { at, .. } | Shape::Box { at, .. } | Shape::Drawing { at, .. }) =
                        shape;
                    at.x += dx;
                }
                for spot in &mut b.out.spots {
                    spot.at.x += dx;
                }
                let face = |name, mark, words| page::Face {
                    name,
                    mark,
                    words,
                    color: c.dim,
                    hover: true,
                };
                let (h, bx) = (pt(24.0), w - bw - pt(6.0));
                let (y, step) = (pt(7.0), pt(page::ICON));
                let copy = face("doc.on.doc", "⧉", "Copy");
                let said: Vec<&str> = letters.iter().map(|(_, t)| t.trim_end()).collect();
                b.icon(bx - step, y, h, copy, Act::Copy(said.join("\n\n").into()));
                if *edit {
                    let pencil = face("pencil", "✎", "Change it and go on from here");
                    b.icon(bx - 2.0 * step, y, h, pencil, Act::Edit(r.key.clone()));
                }
                let bubble = Shape::Box {
                    at: Area::new(w - bw, 0.0, bw, b.y),
                    radius: pt(14.0),
                    fill: mix(c.bg, c.tint, 0.13),
                    edge: Some(mix(c.bg, c.tint, 0.3)),
                };
                b.out.shapes.insert(0, bubble);
            }
            What::Text(t) => b.markdown(t, 0.0, w, mix(c.bg, c.fg, 0.94)),
            What::Thought {
                text,
                live,
                ms,
                open,
            } => {
                let words = match (live, ms) {
                    (true, _) => "Thinking".to_string(),
                    (_, 0..1000) => "Thought".to_string(),
                    _ => format!("Thought for {}", page::duration(*ms)),
                };
                if *live || text.trim().is_empty() {
                    let h = pt(24.0);
                    b.symbol("brain", "✻", pt(4.0), b.y + pt(5.5), c.dim);
                    b.label(pt(25.0), b.y, h, w, &words, s.look(12.5, c.dim), false);
                    b.y += h;
                } else {
                    b.symbol("brain", "✻", pt(4.0), b.y + pt(5.5), c.dim);
                    folding(&mut b, r.key.to_string(), &words, *open, pt(25.0));
                }
                let dim = mix(c.bg, c.fg, 0.6);
                if *open {
                    b.y += pt(2.0);
                    b.markdown(text.trim(), pt(25.0), w - pt(25.0), dim);
                    b.y += pt(6.0);
                } else if *live && !text.trim().is_empty() {
                    // The end of the thought, as it is written.
                    let look = s.look(12.5, dim);
                    let plain = text.replace("**", "");
                    let rows = text::wrap(&[Run::new(plain.trim(), look)], w - pt(25.0));
                    for row in rows.iter().rev().take(3).rev() {
                        b.lines(
                            &[Run::new(row.text(), s.look(12.5, dim))],
                            pt(25.0),
                            f32::MAX,
                            pt(18.0),
                            true,
                        );
                    }
                }
            }
            What::Tool {
                id,
                tool,
                depth,
                open,
                all,
            } => b.tool(id, tool, *depth as f32 * pt(25.0), *open, *all),
            What::Group { words, open, live } => {
                let key = if *live {
                    format!("live:{}", r.key)
                } else {
                    r.key.to_string()
                };
                folding(&mut b, key, words, *open, 0.0);
            }
            What::Fold { ms, open } => {
                // A loaded session doesn't always say how long.
                let words = match ms {
                    0..100 => "Worked on it".to_string(),
                    _ => format!("Worked for {}", page::duration(*ms)),
                };
                folding(&mut b, r.key.to_string(), &words, *open, 0.0);
                b.y += pt(4.0);
                b.out.shapes.push(Shape::Bar {
                    at: Area::new(0.0, b.y, w, pt(1.0).max(1.0)),
                    color: mix(c.bg, c.fg, 0.1),
                });
                b.y += 1.0;
            }
            What::Files(items) => {
                let diffs = tools::merged(items);
                let card = page::Card {
                    title: format!("{} changed", files(diffs.len())),
                    diffs: &diffs,
                    more: 0,
                    undone: false,
                    undo: None,
                    turn: None,
                    left: &[],
                };
                b.files(&r.key, &card, &|k| self.is_open(k, false));
            }
            What::Changed {
                id,
                changes,
                work,
                undo,
            } => {
                let mut diffs = changes.files.clone();
                // There is no snapshot of these: what the tools said.
                let beside = |d: &Diff| changes.beside.contains(&d.path);
                diffs.extend(tools::merged(work).into_iter().filter(beside));
                let n = files(diffs.len() + changes.more);
                let title = match work.is_empty() {
                    true => format!("{n} went back"),
                    false => format!("{n} changed"),
                };
                let undoes = *undo && !changes.files.is_empty();
                let card = page::Card {
                    title,
                    diffs: &diffs,
                    more: changes.more,
                    undone: changes.undone.is_some(),
                    undo: undoes.then_some(*id),
                    turn: Some(changes.step.name()),
                    left: &changes.left,
                };
                b.files(&r.key, &card, &|k| self.is_open(k, false));
            }
            What::Pulls(all) => {
                let seen: Vec<&Shown> = all.iter().filter(|s| s.is_seen()).collect();
                b.pulls(&seen);
            }
            What::Plan(text, answer, refused) => {
                let pad = pt(16.0);
                b.y = pt(12.0);
                b.symbol("checklist", "☰", pad, b.y + pt(3.5), c.tint);
                let look = s.look(13.0, c.fg).bold();
                b.label(pad + pt(21.0), b.y, pt(20.0), w, "Plan", look, false);
                b.y += pt(28.0);
                b.markdown(text, pad, w - 2.0 * pad, mix(c.bg, c.fg, 0.94));
                if let Some(a) = answer {
                    b.y += pt(10.0);
                    let col = if *refused { c.dim } else { s.added() };
                    let look = s.look(12.0, col);
                    b.lines(&[Run::new(*a, look)], pad, w - 2.0 * pad, pt(18.0), false);
                }
                b.y += pt(12.0);
                let card = Shape::Box {
                    at: Area::new(0.0, 0.0, w, b.y),
                    radius: pt(12.0),
                    fill: s.card(),
                    edge: Some(mix(c.bg, c.tint, 0.35)),
                };
                b.out.shapes.insert(0, card);
            }
            What::Said(q, a, refused) => {
                let x = pt(25.0);
                b.symbol("questionmark.bubble", "?", pt(4.0), pt(3.5), c.dim);
                b.lines(
                    &[Run::new(q, s.look(12.5, c.dim))],
                    x,
                    w - x,
                    pt(20.0),
                    true,
                );
                let col = if *refused { c.dim } else { c.fg };
                b.lines(&[Run::new(*a, s.look(13.0, col))], x, w - x, pt(20.0), true);
            }
            What::Notice(t, error) => {
                if *error {
                    let pad = pt(12.0);
                    b.y = pt(9.0);
                    b.symbol(
                        "exclamationmark.triangle",
                        "!",
                        pad,
                        b.y + pt(3.0),
                        s.removed(),
                    );
                    let look = s.look(12.5, mix(c.bg, c.fg, 0.9));
                    let x = pad + pt(21.0);
                    b.lines(&[Run::new(*t, look)], x, w - x - pad, pt(19.0), true);
                    b.y += pt(9.0);
                    let card = Shape::Box {
                        at: Area::new(0.0, 0.0, w, b.y),
                        radius: pt(10.0),
                        fill: mix(c.bg, s.removed(), 0.1),
                        edge: Some(mix(c.bg, s.removed(), 0.35)),
                    };
                    b.out.shapes.insert(0, card);
                } else {
                    let look = s.look(11.5, c.dim);
                    let h = pt(20.0);
                    let tw = text::width(t, &look).min(w * 0.8);
                    let x = (w - tw) / 2.0;
                    b.label(x, 0.0, h, w * 0.8, t, look, false);
                    for (from, to) in [(0.0, x - pt(12.0)), (x + tw + pt(12.0), w)] {
                        b.out.shapes.push(Shape::Bar {
                            at: Area::new(from, h / 2.0, (to - from).max(0.0), pt(1.0).max(1.0)),
                            color: mix(c.bg, c.fg, 0.1),
                        });
                    }
                    b.y = h;
                }
            }
            What::Foot { copy, branch, note } => {
                let h = pt(24.0);
                let mut x = -pt(4.0);
                let mut face = page::Face {
                    name: "doc.on.doc",
                    mark: "⧉",
                    words: "Copy",
                    color: c.dim,
                    hover: false,
                };
                if self.copied.as_ref().is_some_and(|(k, _)| *k == r.key) {
                    (face.name, face.mark, face.color) = ("checkmark", "✓", s.added());
                }
                if !copy.is_empty() {
                    b.icon(x, 0.0, h, face, Act::Copy((*copy).into()));
                    x += pt(page::ICON) + pt(2.0);
                }
                if let Some(end) = branch {
                    (face.name, face.mark) = ("arrow.triangle.branch", "⑂");
                    (face.words, face.color) = ("New chat from here", c.dim);
                    b.icon(x, 0.0, h, face, Act::Branch((*end).into()));
                    x += pt(page::ICON) + pt(2.0);
                }
                if !note.is_empty() {
                    let x = if x > 0.0 { x + pt(4.0) } else { 0.0 };
                    b.label(x, 0.0, h, w, note, s.look(11.5, c.dim), false);
                }
                b.y = h;
            }
        }
        b.finish()
    }

    /// Lays out what the view shows. Returns the rows' order for the
    /// scrollbar: (height above, whole height).
    fn arrange(
        &mut self,
        rows: &[RowSpec],
        s: Style,
        w: f32,
        chat: &Chat,
        local: bool,
        tail: f32,
    ) -> (f32, f32) {
        let view_h = self.body.h as f32;
        let (top_pad, end_pad) = (s.pt(18.0), s.pt(16.0) + tail);
        let gap = |i: usize| if i == 0 { 0.0 } else { s.pt(rows[i].gap) };
        let n = rows.len();
        self.placed.clear();
        let mut at: Vec<(usize, f32, Rc<Block>)> = Vec::new();
        if !self.stick {
            let found = rows.iter().position(|r| r.key == self.anchor.0);
            match found {
                None => self.stick = true,
                Some(mut i) => {
                    let mut y = self.anchor.1;
                    let mut first = self.block(&rows[i], s, w, chat, local);
                    // Scrolled up: what is above comes in.
                    while i > 0 && y > 0.0 {
                        y -= gap(i);
                        i -= 1;
                        first = self.block(&rows[i], s, w, chat, local);
                        y -= first.h;
                    }
                    if i == 0 && y > top_pad {
                        y = top_pad;
                    }
                    let mut b = first;
                    loop {
                        let h = b.h;
                        at.push((i, y, b));
                        y += h;
                        i += 1;
                        if i >= n {
                            // The end came into view: follow it again.
                            self.stick = y + end_pad <= view_h;
                            break;
                        }
                        y += gap(i);
                        if y >= view_h {
                            break;
                        }
                        b = self.block(&rows[i], s, w, chat, local);
                    }
                }
            }
        }
        if self.stick {
            at.clear();
            let mut y = view_h - end_pad;
            for i in (0..n).rev() {
                let b = self.block(&rows[i], s, w, chat, local);
                y -= b.h;
                at.push((i, y, b));
                if y <= 0.0 {
                    break;
                }
                y -= gap(i);
            }
            at.reverse();
            // A short chat starts at the top.
            if let Some((0, y, _)) = at.first()
                && *y > top_pad
            {
                let up = *y - top_pad;
                for a in &mut at {
                    a.1 -= up;
                }
            }
        }
        if let Some((i, y, _)) = at.iter().find(|(_, y, b)| *y + b.h > 0.0).or(at.first()) {
            self.anchor = (rows[*i].key.clone(), *y);
        }
        let first = at.first().map_or(0, |a| a.0);
        let top = at.first().map_or(0.0, |a| a.1);
        for (i, y, block) in at {
            if y < view_h && y + block.h > 0.0 {
                self.placed.push(Placed {
                    key: rows[i].key.clone(),
                    y: self.body.y as f32 + y,
                    block,
                });
            }
        }
        // Heights of the rest for the scrollbar: real where known.
        let mean = s.pt(60.0);
        let height =
            |v: &View, i: usize| gap(i) + v.cache.get(&rows[i].key).map_or(mean, |k| k.block.h);
        let above: f32 = (0..first).map(|i| height(self, i)).sum();
        let all: f32 = (0..n).map(|i| height(self, i)).sum();
        (above - top, all + top_pad + end_pad)
    }

    /// Draws the whole chat in `area`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw<H: Clone>(
        &mut self,
        p: &mut Painter<H>,
        area: Rect,
        chat: &Chat,
        theme: &Theme,
        focused: bool,
        local: bool,
        now: u64,
    ) {
        let s = Style {
            c: Colors::of(theme),
            theme,
            u: (p.ui_px() * self.zoom / 13.0) as f32,
        };
        let was = p.clip.replace(area);
        if let Some(l) = &mut self.larger {
            self.alive = false;
            let there = l.draw(p, area, s);
            if there {
                p.clip = was;
                return;
            }
            self.larger = None;
        }
        p.fill(area, s.c.bg);
        let side = s.pt(18.0).min(area.w as f32 / 16.0);
        let most = if self.wide { f32::MAX } else { s.pt(780.0) };
        let w = (area.w as f32 - 2.0 * side).min(most).max(1.0).floor();
        self.left = (area.x as f32 + (area.w as f32 - w) / 2.0).floor();
        self.alive = false;
        if self.copied.as_ref().is_some_and(|(_, t)| now > t + 1500) {
            self.copied = None;
        }
        self.alive |= self.copied.is_some();
        // The colors and the font are part of every layout.
        let look = stamp((
            crate::uifont::epoch(),
            s.u.to_bits(),
            theme.background,
            theme.foreground,
            s.c.tint,
            theme.palette,
        ));
        if self.dock.look != look {
            self.cache.clear();
            self.dock.look = look;
        }
        // The dock takes what it needs, the transcript the rest.
        let dock_h = self
            .dock
            .measure(area, self.left, w, chat, s, local)
            .min(area.h as f32);
        self.body = Rect {
            h: area.h - dock_h as usize,
            ..area
        };
        p.clip = Some(self.body);
        let mut rows = self.rows(chat);
        if let Some(key) = self.find.leave.take()
            && !rows.iter().any(|r| r.key == key)
        {
            self.unfold(&key, chat);
            rows = self.rows(chat);
        }
        for r in &mut rows {
            r.stamp = stamp((r.stamp, look));
        }
        self.look_for(&rows, s, w, chat, local);
        let editing = self.dock.editing().unwrap_or_default();
        if self.editing != editing {
            // Picked from the list: shows which one it is.
            let seen = self.placed.iter().any(|b| *b.key == *editing);
            if !editing.is_empty() && !seen {
                self.anchor = (editing.into(), s.pt(18.0));
                self.stick = false;
            }
            self.editing = editing.to_string();
        }
        self.order = rows.iter().map(|r| r.key.clone()).collect();
        let working = chat.at_work();
        let tail = if working { s.pt(34.0) } else { 0.0 };
        let (above, all) = self.arrange(&rows, s, w, chat, local, tail);
        // What is selected can be copied, seen or not.
        if let Some((a, z)) = self.selection.as_ref().and_then(|x| self.span(x)) {
            let at = |k: &Rc<str>| rows.iter().position(|r| r.key == *k);
            for r in &rows[at(&a.key).unwrap_or(0)..=at(&z.key).unwrap_or(0)] {
                self.block(r, s, w, chat, local);
            }
        }
        self.asks.clear();
        for r in &rows {
            if let What::Pulls(all) = &r.what
                && self.placed.iter().any(|b| b.key == r.key)
            {
                self.asks.extend(all.iter().map(|s| s.pull.clone()));
            }
        }
        if rows.is_empty() {
            self.empty(p, chat, s);
        }
        let selected = self.selection.as_ref().and_then(|x| self.span(x));
        let placed = std::mem::take(&mut self.placed);
        for b in &placed {
            let sel = selected.as_ref().and_then(|(a, z)| {
                let at = |k: &str| self.order.iter().position(|o| **o == *k);
                let (i, ai, zi) = (at(&b.key)?, at(&a.key)?, at(&z.key)?);
                (ai <= i && i <= zi).then_some({
                    (
                        if i == ai { (a.line, a.ch) } else { (0, 0) },
                        if i == zi {
                            (z.line, z.ch)
                        } else {
                            (usize::MAX, usize::MAX)
                        },
                    )
                })
            });
            let marks: Vec<Mark> = self
                .find
                .hits
                .iter()
                .enumerate()
                .filter(|(_, h)| h.key == b.key)
                .map(|(i, h)| (h.line, h.from, h.to, i == self.find.current))
                .collect();
            paint(p, &b.block, self.left, b.y, sel, &marks, s);
        }
        self.placed = placed;
        self.veil(p, s);
        if working && self.stick {
            let end = self
                .placed
                .last()
                .map_or(self.body.y as f32 + s.pt(8.0), |b| b.y + b.block.h);
            self.activity(p, chat, end + s.pt(10.0), s, now);
            self.alive = true;
        }
        self.scrollbar(p, above, all, s);
        self.jump(p, s);
        self.offer_quote(p, chat, s);
        p.clip = Some(area);
        self.dock.paint(p, chat, s, focused, now);
        self.alive |= self.dock.alive;
        self.show_hint(p, area, now);
        p.clip = was;
        // Forgotten items keep nothing.
        if self.cache.len() > 2 * rows.len() + 50 {
            let keys: HashSet<&Rc<str>> = self.order.iter().collect();
            self.cache.retain(|k, _| keys.contains(k));
        }
    }

    /// While a message is being changed, it and what comes after it are
    /// pale: they will be gone.
    fn veil<H: Clone>(&self, p: &mut Painter<H>, s: Style) {
        if self.editing.is_empty() {
            return;
        }
        let at = |k: &str| self.order.iter().position(|o| **o == *k);
        let Some(from) = at(&self.editing) else {
            return;
        };
        let first = self.placed.iter().find(|b| at(&b.key) >= Some(from));
        let Some(b) = first else { return };
        let (body, clip) = (self.body, p.whole());
        let top = (b.y - s.pt(6.0)).max(body.y as f32) as usize;
        let h = (body.y + body.h).saturating_sub(top);
        p.frame.shade(clip, body.x, top, body.w, h, s.c.bg, 150);
    }

    /// Beside what the mouse selected: into the message, or a question
    /// about it beside the chat.
    fn offer_quote<H: Clone>(&mut self, p: &mut Painter<H>, chat: &Chat, s: Style) {
        self.offers.clear();
        if !self.offer || self.dragging {
            return;
        }
        let Some((_, z)) = self.selection.as_ref().and_then(|x| self.span(x)) else {
            return;
        };
        let end = self.placed.iter().find(|b| b.key == z.key);
        let Some((b, l)) = end.and_then(|b| Some((b, b.block.lines.get(z.line)?))) else {
            return;
        };
        let mut words = vec![("Quote", false)];
        if chat.copies {
            words.push(("Ask Aside", true));
        }
        let look = s.look(12.0, s.c.fg);
        let (h, pad) = (s.pt(28.0), s.pt(12.0));
        let widths: Vec<f32> = words
            .iter()
            .map(|(t, _)| text::width(t, &look) + 2.0 * pad)
            .collect();
        let w: f32 = widths.iter().sum();
        let (body, gap) = (self.body, s.pt(6.0));
        let x = self.left + l.x + text::x_of(&l.row, z.ch) - w / 2.0;
        let most = (body.x + body.w) as f32 - w - gap;
        let x = x.min(most).max(body.x as f32 + gap);
        let line = b.y + l.y;
        let mut y = line + l.h + gap;
        if y + h > (body.y + body.h) as f32 {
            y = line - h - gap;
        }
        if y < body.y as f32 {
            return;
        }
        let a = Area::new(x, y, w, h);
        let shade = Area::new(x - s.pt(3.0), y, w + s.pt(6.0), h + s.pt(5.0));
        round(p, shade, h / 2.0, 0, 50);
        let fill = mix(s.c.bg, s.c.fg, 0.14);
        card(p, a, h / 2.0, fill, Some(mix(s.c.bg, s.c.fg, 0.28)));
        let mut x = x;
        for ((t, aside), tw) in words.into_iter().zip(widths) {
            let at = Area::new(x, y, tw, h);
            let r = cut(at);
            if p.hovered(r) {
                round(p, at, h / 2.0, s.c.fg, 26);
            }
            put(p, x + pad, y, h, t, &look, tw);
            self.offers.push((r, aside));
            x += tw;
        }
    }

    fn offered(&self, x: f64, y: f64) -> Option<(Rect, bool)> {
        self.offers.iter().find(|(r, _)| r.contains(x, y)).copied()
    }

    /// Says what the button under the mouse does, once it rests there.
    fn show_hint<H: Clone>(&mut self, p: &mut Painter<H>, area: Rect, now: u64) {
        let found = p.hover.and_then(|(x, y)| self.words(x, y));
        let Some((r, words)) = found else {
            self.hint = None;
            return;
        };
        let since = self.hint.filter(|h| h.0 == r).map_or(now, |h| h.1);
        self.hint = Some((r, since));
        if since == CLICKED {
            return;
        }
        if now < since + HINT_AFTER {
            self.alive = true;
            return;
        }
        crate::chrome::tooltip(p, area, r, &words, "");
    }

    /// What the button at a point does, for one without words of its own.
    fn words(&self, x: f64, y: f64) -> Option<(Rect, Cow<'static, str>)> {
        if self.offered(x, y).is_some() {
            return None;
        }
        if self.dock.over(x, y) || !self.body.contains(x, y) {
            return self.dock.words(x, y);
        }
        let (s, r) = self.spot_at(x, y)?;
        (!s.words.is_empty()).then_some((r, s.words.into()))
    }

    /// What the agent does now, with the seconds: the line under the last
    /// row.
    fn activity<H: Clone>(&self, p: &mut Painter<H>, chat: &Chat, y: f32, s: Style, now: u64) {
        let h = s.pt(24.0);
        spinner(
            p,
            self.left + s.pt(4.0),
            y + (h - s.pt(13.0)) / 2.0,
            s.pt(13.0),
            s.c.tint,
            now,
        );
        let words = if chat.activity.is_empty() {
            match chat.items.last().map(|i| &i.kind) {
                Some(Kind::Thought { live: true, .. }) => "Thinking".to_string(),
                Some(Kind::Tool(t)) if t.status == Status::Running => {
                    let v = tools::verb(t);
                    if v.is_empty() {
                        "Working".into()
                    } else {
                        v.into()
                    }
                }
                Some(Kind::Text { live: true, .. }) => "Writing".to_string(),
                _ => "Working".to_string(),
            }
        } else {
            chat.activity.clone()
        };
        let mut x = self.left + s.pt(25.0);
        x += put(p, x, y, h, &words, &s.look(12.5, s.soft()), f32::MAX) + s.pt(8.0);
        let took = now.saturating_sub(chat.since);
        if chat.since > 0 && took >= 1000 {
            put(
                p,
                x,
                y,
                h,
                &page::duration(took),
                &s.look(12.0, s.c.dim),
                f32::MAX,
            );
        }
    }

    fn empty<H: Clone>(&mut self, p: &mut Painter<H>, chat: &Chat, s: Style) {
        let b = self.body;
        let (cx, size) = (b.x as f32 + b.w as f32 / 2.0, s.pt(44.0));
        let y = b.y as f32 + (b.h as f32 * 0.42 - size).max(s.pt(10.0));
        if let Some(icon) = crate::icons::find(&chat.agent) {
            p.icon(
                (cx - size / 2.0) as usize,
                y as usize,
                size as usize,
                icon,
                s.c.fg,
            );
        }
        let starting = chat.state == State::Starting;
        let title = match starting {
            true => format!("Starting {}…", chat.name),
            false => format!("Ask {}", chat.name),
        };
        self.alive |= starting;
        let mut line = |t: &str, y: f32, look: Look| {
            let w = text::width(t, &look).min(b.w as f32 - s.pt(20.0));
            put(
                p,
                cx - w / 2.0,
                y,
                s.pt(24.0),
                t,
                &look,
                b.w as f32 - s.pt(20.0),
            );
        };
        line(&title, y + size + s.pt(14.0), s.look(17.0, s.c.fg).bold());
        let home = dirs::home_dir().unwrap_or_default();
        let place = match std::path::Path::new(&chat.cwd).strip_prefix(&home) {
            Ok(p) if p.as_os_str().is_empty() => "~".to_string(),
            Ok(p) => format!("~/{}", p.display()),
            Err(_) => chat.cwd.clone(),
        };
        line(&place, y + size + s.pt(40.0), s.look(12.5, s.c.dim));
    }

    fn scrollbar<H: Clone>(&self, p: &mut Painter<H>, above: f32, all: f32, s: Style) {
        let view = self.body.h as f32;
        // Only while the end isn't followed.
        if self.stick || all <= view {
            return;
        }
        let track = view - s.pt(8.0);
        let h = (track * view / all).max(s.pt(28.0));
        let at = (above / (all - view)).clamp(0.0, 1.0) * (track - h);
        let w = s.pt(5.0);
        let x = (self.body.x + self.body.w) as f32 - w - s.pt(3.0);
        let y = self.body.y as f32 + s.pt(4.0) + at;
        round(
            p,
            Area::new(x, y, w, h),
            w / 2.0,
            mix(s.c.bg, s.c.fg, 0.32),
            255,
        );
    }

    fn jump<H: Clone>(&mut self, p: &mut Painter<H>, s: Style) {
        self.latest = None;
        if self.stick {
            return;
        }
        let d = s.pt(32.0);
        let b = self.body;
        let r = Rect {
            x: b.x + (b.w - d as usize) / 2,
            y: (b.y + b.h).saturating_sub(d as usize + s.pt(10.0) as usize),
            w: d as usize,
            h: d as usize,
        };
        let over = p.hovered(r);
        let fill = mix(s.c.bg, s.c.fg, if over { 0.2 } else { 0.12 });
        p.ring(r, r.h / 2, p.px(), s.edge(), fill);
        let i = s.pt(13.0);
        let (x, y) = (r.x as f32 + (d - i) / 2.0, r.y as f32 + (d - i) / 2.0);
        symbol(p, "arrow.down", "↓", x, y, i, s.c.fg);
        self.latest = Some(r);
    }

    // ---- the mouse ----

    /// The text position nearest to a point of the transcript.
    fn pos_at(&self, x: f64, y: f64) -> Option<Pos> {
        let (x, y) = (x as f32 - self.left, y as f32);
        let mut best: Option<(f32, &Placed, usize)> = None;
        for b in &self.placed {
            for (i, l) in b.block.lines.iter().enumerate().filter(|(_, l)| l.real) {
                let top = b.y + l.y;
                let dy = (top - y).max(y - top - l.h).max(0.0);
                // Cells beside each other: the nearer one.
                let dx = (l.x - x).max(x - l.x - l.row.w).max(0.0);
                let far = dy * 1000.0 + dx;
                if best.as_ref().is_none_or(|(d, ..)| far < *d) {
                    best = Some((far, b, i));
                }
            }
        }
        let (_, b, i) = best?;
        let l = &b.block.lines[i];
        Some(Pos {
            key: b.key.clone(),
            line: i,
            // A picture is taken as a whole or not.
            ch: match l.cover {
                true if y < b.y + l.y + l.h / 2.0 => 0,
                true => l.row.text().chars().count(),
                false => text::at_x(&l.row, x - l.x),
            },
        })
    }

    fn line_of(&self, p: &Pos) -> Option<&Line> {
        self.cache.get(&p.key)?.block.lines.get(p.line)
    }

    /// The selection's ends in order, grown to words or lines.
    fn span(&self, sel: &Selection) -> Option<(Pos, Pos)> {
        let at = |k: &Rc<str>| self.order.iter().position(|o| o == k);
        let rank = |p: &Pos| Some((at(&p.key)?, p.line, p.ch));
        let (mut a, mut z) = (sel.from.clone(), sel.to.clone());
        if rank(&a)? > rank(&z)? {
            std::mem::swap(&mut a, &mut z);
        }
        match sel.by {
            2 => {
                let word = |c: char| c.is_alphanumeric() || "_-./".contains(c);
                let t: Vec<char> = self.line_of(&a)?.row.text().chars().collect();
                while a.ch > 0 && t.get(a.ch - 1).is_some_and(|c| word(*c)) {
                    a.ch -= 1;
                }
                let t: Vec<char> = self.line_of(&z)?.row.text().chars().collect();
                while t.get(z.ch).is_some_and(|c| word(*c)) {
                    z.ch += 1;
                }
            }
            3.. => {
                a.ch = 0;
                z.ch = usize::MAX;
            }
            _ => {}
        }
        (rank(&a)? < rank(&z)?).then_some((a, z))
    }

    /// The selected text of the transcript.
    pub fn selected(&self) -> Option<String> {
        let (a, z) = self.span(self.selection.as_ref()?)?;
        let at = |k: &Rc<str>| self.order.iter().position(|o| o == k);
        let (first, last) = (at(&a.key)?, at(&z.key)?);
        let blocks: Vec<(usize, Rc<Block>)> = (first..=last)
            .filter_map(|i| Some((i, self.cache.get(&self.order[i])?.block.clone())))
            .collect();
        let mut lines: Vec<(&Line, usize, usize)> = Vec::new();
        for (i, b) in &blocks {
            for (n, l) in b.lines.iter().enumerate().filter(|(_, l)| l.real) {
                if (*i == first && n < a.line) || (*i == last && n > z.line) {
                    continue;
                }
                let from = if *i == first && n == a.line { a.ch } else { 0 };
                let to = if *i == last && n == z.line {
                    z.ch
                } else {
                    usize::MAX
                };
                lines.push((l, from, to));
            }
        }
        let t = page::copied(&lines);
        (!t.is_empty()).then_some(t)
    }

    /// The button of the transcript at a point, and where it is.
    fn spot_at(&self, x: f64, y: f64) -> Option<(&page::Spot, Rect)> {
        if !self.body.contains(x, y) {
            return None;
        }
        let (x, y) = (x as f32 - self.left, y as f32);
        self.placed.iter().find_map(|b| {
            let spots = &b.block.spots;
            let s = spots.iter().rev().find(|s| s.at.has(x, y - b.y))?;
            let at = Area::new(self.left + s.at.x, b.y + s.at.y, s.at.w, s.at.h);
            Some((s, cut(at)))
        })
    }

    fn spot(&self, x: f64, y: f64) -> Option<Act> {
        Some(self.spot_at(x, y)?.0.act.clone())
    }

    /// Whether a click there does something (a hand for the mouse), or
    /// None over text.
    pub fn clickable(&self, x: f64, y: f64) -> Option<bool> {
        if let Some(l) = &self.larger {
            return Some(l.hot(x, y).is_some());
        }
        if self.dock.over(x, y) {
            return self.dock.clickable(x, y);
        }
        if self.latest.is_some_and(|r| r.contains(x, y))
            || self.offered(x, y).is_some()
            || self.spot(x, y).is_some()
        {
            return Some(true);
        }
        if self.wide_at(x, y).is_some() {
            return Some(false);
        }
        if self.body.contains(x, y) {
            return None;
        }
        self.dock.clickable(x, y)
    }

    /// A press of the left button; `clicks` 1–3.
    pub fn press(&mut self, x: f64, y: f64, clicks: u8, shift: bool, chat: &Chat) -> Vec<Effect> {
        if let Some(l) = &mut self.larger {
            l.press(x, y);
            return Vec::new();
        }
        self.pressed = None;
        self.hint = self.hint.map(|(r, _)| (r, CLICKED));
        let menu = self.dock.over(x, y);
        if !menu && let Some((_, aside)) = self.offered(x, y) {
            if let Some(t) = self.selected() {
                self.dock.quote(&t, aside);
            }
            self.unselect();
            return Vec::new();
        }
        self.offer = false;
        self.offers.clear();
        if !menu && self.latest.is_some_and(|r| r.contains(x, y)) {
            self.stick = true;
            return Vec::new();
        }
        if menu || !self.body.contains(x, y) {
            self.selection = None;
            return self.dock.press(x, y, clicks, shift, chat);
        }
        self.dock.close_menu();
        if let Some(act) = self.spot(x, y) {
            self.pressed = Some((act, (x, y)));
        } else if let Some(wide) = self.wide_at(x, y) {
            let from = wide.pan.get();
            self.panning = Some((wide, from, x));
            self.selection = None;
            return Vec::new();
        }
        let Some(at) = self.pos_at(x, y) else {
            return Vec::new();
        };
        match &mut self.selection {
            Some(s) if shift => s.to = at,
            _ => {
                self.selection = Some(Selection {
                    from: at.clone(),
                    to: at,
                    by: clicks,
                })
            }
        }
        self.dragging = true;
        Vec::new()
    }

    /// The mouse moved with the button down. True = redraw.
    pub fn drag(&mut self, x: f64, y: f64) -> bool {
        if let Some(l) = &mut self.larger {
            return l.drag(x, y);
        }
        if let Some((wide, was, from)) = &self.panning {
            wide.move_to(was + (x - from) as f32);
            return true;
        }
        if self.dock.drag(x, y) {
            return true;
        }
        if !self.dragging {
            return false;
        }
        if let Some((_, (px, py))) = self.pressed
            && (x - px).hypot(y - py) > 4.0
        {
            self.pressed = None;
        }
        // Past the edge the text moves by.
        let (top, end) = (self.body.y as f64, (self.body.y + self.body.h) as f64);
        if y < top {
            self.wheel((top - y).min(40.0) as f32);
        } else if y > end {
            self.wheel(-(y - end).min(40.0) as f32);
        }
        if let Some(at) = self.pos_at(x, y)
            && let Some(s) = &mut self.selection
        {
            s.to = at;
        }
        true
    }

    pub fn release(&mut self, now: u64, chat: &Chat) -> Vec<Effect> {
        if let Some(l) = &mut self.larger {
            if !l.release() {
                self.larger = None;
            }
            return Vec::new();
        }
        if self.panning.take().is_some() {
            return Vec::new();
        }
        self.offer |= self.dragging && self.pressed.is_none();
        self.dragging = false;
        self.dock.release();
        let act = self.pressed.take();
        if act.is_some() {
            self.selection = None;
        }
        match act.map(|a| a.0) {
            Some(Act::Toggle(k)) => {
                self.toggle(&k);
                // What was clicked stays where it is.
                self.stick = false;
                Vec::new()
            }
            Some(Act::Copy(t)) => {
                let foot = self
                    .placed
                    .iter()
                    .find(|b| {
                        b.key.starts_with("foot:")
                            && b.block.spots.iter().any(|s| s.act == Act::Copy(t.clone()))
                    })
                    .map(|b| b.key.clone());
                self.copied = foot.map(|k| (k, now));
                vec![Effect::Copy(t.to_string())]
            }
            Some(Act::Edit(id)) => {
                self.dock.edit(chat, &id);
                Vec::new()
            }
            Some(Act::Branch(end)) => match chat.branch(Some(&end)) {
                Ok(args) => vec![Effect::Open {
                    args,
                    beside: false,
                }],
                Err(e) => vec![Effect::Tell(e)],
            },
            Some(Act::Undo(id, undo)) => {
                let id = id.to_string();
                vec![Effect::Send(Input::Undo { id, undo })]
            }
            Some(Act::Larger(lang, text)) => {
                self.larger = Some(Larger::new(lang, text));
                Vec::new()
            }
            Some(Act::Link(l)) => vec![Effect::Link(l.to_string())],
            Some(Act::Pull(which)) => vec![Effect::Pull(which.to_string())],
            Some(Act::Fix(url)) => {
                self.reading = url.to_string();
                vec![Effect::Fix(url.to_string())]
            }
            Some(Act::Review(file, turn)) => vec![Effect::Review {
                file: file.to_string(),
                turn: turn.map(|t| t.to_string()),
            }],
            Some(Act::File(f)) => {
                let f = f.strip_prefix("file:").unwrap_or(&f);
                vec![Effect::File(f.to_string())]
            }
            None => Vec::new(),
        }
    }

    /// The diagram at a point that is wider than its place: how far it is
    /// moved, and how far it can be.
    fn wide_at(&self, x: f64, y: f64) -> Option<Wide> {
        if !self.body.contains(x, y) {
            return None;
        }
        let (x, y) = (x as f32 - self.left, y as f32);
        self.placed.iter().find_map(|b| {
            b.block.shapes.iter().find_map(|s| match s {
                Shape::Drawing { at, picture, pan } if at.has(x, y - b.y) => {
                    let ends = pans(at, picture)?;
                    let pan = pan.clone();
                    Some(Wide { pan, ends })
                }
                _ => None,
            })
        })
    }

    /// Moves the wide diagram under the mouse. False: there is none.
    pub fn wheel_aside(&mut self, x: f64, y: f64, dx: f32) -> bool {
        let Some(wide) = self.wide_at(x, y) else {
            return false;
        };
        wide.move_to(wide.pan.get() + dx);
        true
    }

    pub fn larger(&mut self) -> Option<&mut Larger> {
        self.larger.as_mut()
    }

    /// Closes the diagram that is open over the chat, if one is.
    pub fn close_larger(&mut self) -> bool {
        self.larger.take().is_some()
    }

    /// A key while a diagram is open over the chat: it takes them all.
    pub fn larger_key(&mut self, k: &Press) -> bool {
        let Some(l) = &mut self.larger else {
            return false;
        };
        if !l.key(k) {
            self.larger = None;
        }
        true
    }

    /// Scrolls by `dy` pixels (up is positive).
    pub fn wheel(&mut self, dy: f32) {
        if dy == 0.0 || (self.stick && dy < 0.0) {
            return;
        }
        self.stick = false;
        self.anchor.1 += dy;
    }

    /// A page (or to the start, the end).
    pub fn page(&mut self, up: bool) {
        let h = self.body.h as f32 * 0.85;
        self.wheel(if up { h } else { -h });
    }

    /// Pages down (up when negative).
    pub fn pages(&mut self, n: f32) {
        self.wheel(-n * self.body.h as f32);
    }

    /// To the `n`th next message of the person (previous when negative).
    pub fn jump_message(&mut self, n: i32, chat: &Chat) {
        let mine: Vec<usize> = chat
            .items
            .iter()
            .filter(|i| matches!(i.kind, Kind::User { .. }))
            .filter_map(|i| self.order.iter().position(|k| **k == *i.id))
            .collect();
        // The first row that begins on the screen is where we are.
        let top = self.body.y as f32;
        let here = self
            .placed
            .iter()
            .find(|b| b.y >= top)
            .and_then(|b| self.order.iter().position(|k| *k == b.key))
            .unwrap_or(self.order.len());
        let to = if n < 0 {
            let before: Vec<usize> = mine.into_iter().filter(|i| *i < here).collect();
            let back = (n.unsigned_abs() as usize).min(before.len());
            before.get(before.len() - back).copied()
        } else {
            mine.into_iter()
                .filter(|i| *i > here)
                .nth((n as usize).saturating_sub(1))
        };
        match to {
            Some(i) => {
                self.anchor = (self.order[i].clone(), 12.0);
                self.stick = false;
            }
            None if n > 0 => self.stick = true,
            None => self.go_to_start(),
        }
    }

    /// The clickable thing under the mouse: the window draws again when it
    /// changes.
    pub fn hot(&self, x: f64, y: f64) -> Option<Rect> {
        if let Some(l) = &self.larger {
            return l.hot(x, y);
        }
        if self.dock.over(x, y) || !self.body.contains(x, y) {
            return self.dock.hot(x, y);
        }
        if let Some(r) = self.latest.filter(|r| r.contains(x, y)) {
            return Some(r);
        }
        if let Some((r, _)) = self.offered(x, y) {
            return Some(r);
        }
        // The block under the mouse shows its hidden buttons.
        let block = || {
            let (left, y) = (self.left, y as f32);
            let mut found = self.placed.iter();
            let b = found.find(|b| y >= b.y && y < b.y + b.block.h)?;
            let hides = b.block.symbols.iter().any(|m| m.hover);
            (hides && x as f32 >= left).then(|| cut(Area::new(left, b.y, 0.0, b.block.h)))
        };
        self.spot_at(x, y).map(|(_, r)| r).or_else(block)
    }

    pub fn go_to_end(&mut self) {
        self.stick = true;
    }

    pub fn go_to_start(&mut self) {
        if let Some(k) = self.order.first() {
            self.anchor = (k.clone(), 0.0);
            self.stick = false;
        }
    }

    // ---- find ----

    fn finding(&self) -> bool {
        !self.find.query.is_empty()
    }

    /// The text of the find bar ("" = closed). Matches are looked up with
    /// the next picture.
    pub fn find(&mut self, query: &str) {
        if query == self.find.query {
            return;
        }
        if query.is_empty() {
            let last = self.find.hits.get(self.find.current);
            self.find.leave = last.map(|h| h.key.clone());
        }
        self.find.query = query.to_string();
        self.find.stamp = 0;
        self.find.hits.clear();
    }

    /// (which match, from the top; how many).
    pub fn found(&self) -> (usize, usize) {
        let n = self.find.hits.len();
        ((self.find.current + 1).min(n), n)
    }

    /// To the match before (older) or after. False: there is none.
    pub fn next_match(&mut self, older: bool) -> bool {
        let n = self.find.hits.len();
        if n == 0 {
            return false;
        }
        let step = if older { n - 1 } else { 1 };
        self.find.current = (self.find.current + step) % n;
        self.find.go = true;
        true
    }

    /// Finds the matches in all rows (each is laid out once for it).
    fn look_for(&mut self, rows: &[RowSpec], s: Style, w: f32, chat: &Chat, local: bool) {
        if self.find.query.is_empty() {
            return;
        }
        let stamps: Vec<u64> = rows.iter().map(|r| r.stamp).collect();
        let now = stamp((stamps, w.to_bits(), &self.find.query));
        if now != self.find.stamp {
            let fresh = self.find.stamp == 0;
            let was = self.find.hits.get(self.find.current).cloned();
            let mut hits = Vec::new();
            for r in rows {
                let b = self.block(r, s, w, chat, local);
                // Of a call its command counts, though it's only a label.
                let call = matches!(r.what, What::Tool { .. });
                let lines = b.lines.iter().enumerate();
                for (line, l) in lines.filter(|(_, l)| l.real || call) {
                    for (from, to) in matches(&l.row.text(), &self.find.query) {
                        hits.push(Match {
                            key: r.key.clone(),
                            line,
                            from,
                            to,
                        });
                    }
                }
            }
            let same = was.and_then(|m| hits.iter().position(|h| *h == m));
            self.find.current = same.unwrap_or(hits.len().saturating_sub(1));
            self.find.go |= fresh && !hits.is_empty();
            self.find.hits = hits;
            self.find.stamp = now;
        }
        if std::mem::take(&mut self.find.go)
            && let Some(m) = self.find.hits.get(self.find.current).cloned()
        {
            let line = self.cache.get(&m.key).map(|k| &k.block.lines);
            let y = line.and_then(|l| l.get(m.line)).map_or(0.0, |l| l.y);
            self.anchor = (m.key, self.body.h as f32 / 3.0 - y);
            self.stick = false;
        }
    }

    /// Opens the folded part that has the row `key`.
    fn unfold(&mut self, key: &str, chat: &Chat) {
        // With a search on, everything folded is there.
        self.find.query = " ".into();
        let (mut fold, mut group) = (None, None);
        for r in self.rows(chat) {
            match r.what {
                What::User { .. } | What::Foot { .. } => (fold, group) = (None, None),
                What::Fold { .. } => fold = Some(r.key.to_string()),
                What::Group { .. } => group = Some(r.key.to_string()),
                What::Tool { .. } | What::Thought { .. } => {}
                _ => group = None,
            }
            if *r.key == *key {
                break;
            }
        }
        self.find.query.clear();
        for part in [fold, group].into_iter().flatten() {
            self.open.insert(part, true);
        }
    }

    /// Selects the whole transcript.
    pub fn select_all(&mut self) {
        let ends = self.order.first().zip(self.order.last());
        let at = |key: &Rc<str>, n: usize| Pos {
            key: key.clone(),
            line: n,
            ch: n,
        };
        self.selection = ends.map(|(a, z)| Selection {
            from: at(a, 0),
            to: at(z, usize::MAX),
            by: 1,
        });
    }

    pub fn unselect(&mut self) {
        self.offer = false;
        self.offers.clear();
        self.selection = None;
    }
}

/// `<ring from="t5 name">text</ring>`, or several → who, and the text.
fn letters(text: &str) -> Vec<(Option<&str>, &str)> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    while let Some(next) = rest.strip_prefix("<ring from=\"") {
        let one = next.split_once("\">").and_then(|(from, after)| {
            let (said, rest) = after.split_once("</ring>")?;
            Some((from, said, rest))
        });
        let Some((from, said, after)) = one else {
            break;
        };
        out.push((Some(from), said));
        rest = after.trim_start();
    }
    if out.is_empty() || !rest.is_empty() {
        return vec![(None, text)];
    }
    out
}

/// A diagram wider than its place.
struct Wide {
    /// How far it is moved, and how far it can be.
    pan: Rc<Cell<f32>>,
    ends: (f32, f32),
}

impl Wide {
    fn move_to(&self, x: f32) {
        self.pan.set(x.clamp(self.ends.0, self.ends.1));
    }
}

/// How far a diagram can be moved in its place; None when it fits.
fn pans(at: &Area, p: &Picture) -> Option<(f32, f32)> {
    // The room beside it that it begins with, at its end, too.
    let pad = ((at.h - p.h) / 2.0).max(0.0) + 14.0;
    (p.w > at.w).then_some((at.w - p.w - pad, pad))
}

// ---- drawing with signed places (a block may start above the frame) ----

fn cut(a: Area) -> Rect {
    let (x0, y0) = (a.x.round().max(0.0), a.y.round().max(0.0));
    let (x1, y1) = ((a.x + a.w).round().max(0.0), (a.y + a.h).round().max(0.0));
    Rect {
        x: x0 as usize,
        y: y0 as usize,
        w: (x1 - x0).max(0.0) as usize,
        h: (y1 - y0).max(0.0) as usize,
    }
}

fn both(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    Rect {
        x,
        y,
        w: (a.x + a.w).min(b.x + b.w).saturating_sub(x),
        h: (a.y + a.h).min(b.y + b.h).saturating_sub(y),
    }
}

/// A rounded box anywhere, also partly above the frame.
pub fn round<H: Clone>(p: &mut Painter<H>, a: Area, radius: f32, color: u32, alpha: u8) {
    let (x, y) = (a.x.round(), a.y.round());
    let (w, h) = ((a.x + a.w).round() - x, (a.y + a.h).round() - y);
    if w < 1.0 || h < 1.0 {
        return;
    }
    let r = radius.round().min((w / 2.0).floor()).min((h / 2.0).floor());
    let clip = p.whole();
    for b in [
        Area::new(x + r, y, w - 2.0 * r, r),
        Area::new(x, y + r, w, h - 2.0 * r),
        Area::new(x + r, y + h - r, w - 2.0 * r, r),
    ] {
        let b = cut(b);
        if b.w > 0 && b.h > 0 {
            if alpha == 255 {
                p.frame.fill(clip, b.x, b.y, b.w, b.h, color);
            } else {
                p.frame.shade(clip, b.x, b.y, b.w, b.h, color, alpha);
            }
        }
    }
    if r < 1.0 {
        return;
    }
    let corners = corner_masks(r as usize, alpha);
    let (x0, y0, x1, y1) = (x, y, x + w - r, y + h - r);
    for (m, (cx, cy)) in corners.iter().zip([(x0, y0), (x1, y0), (x0, y1), (x1, y1)]) {
        p.frame.mask(clip, m, cx as isize, cy as isize, color);
    }
}

/// A box with an edge.
pub fn card<H: Clone>(p: &mut Painter<H>, a: Area, radius: f32, fill: u32, edge: Option<u32>) {
    let Some(edge) = edge else {
        round(p, a, radius, fill, 255);
        return;
    };
    let t = p.px() as f32;
    round(p, a, radius, edge, 255);
    let inner = Area::new(a.x + t, a.y + t, a.w - 2.0 * t, a.h - 2.0 * t);
    round(p, inner, radius - t, fill, 255);
}

/// An SF Symbol, or its text mark.
pub fn symbol<H: Clone>(
    p: &mut Painter<H>,
    name: &'static str,
    mark: &str,
    x: f32,
    y: f32,
    size: f32,
    color: u32,
) {
    let px = size.round().max(1.0) as usize;
    match crate::symbols::mask(name, px, crate::symbols::Weight::Medium) {
        Some(m) => {
            let clip = p.whole();
            p.frame
                .mask(clip, &m, x.round() as isize, y.round() as isize, color);
        }
        None => {
            let look = Look::new(f64::from(size), color);
            let w = text::width(mark, &look);
            put(p, x + (size - w) / 2.0, y, size, mark, &look, f32::MAX);
        }
    }
}

/// One line of text, cut to `max`. Returns its width.
pub fn put<H: Clone>(
    p: &mut Painter<H>,
    x: f32,
    y: f32,
    h: f32,
    t: &str,
    look: &Look,
    max: f32,
) -> f32 {
    let t = text::fit(t, look, max, false);
    let rows = text::wrap(&[Run::new(t, look.clone())], f32::MAX);
    let clip = p.whole();
    text::draw(p.frame, clip, &rows[0], x, y, h);
    rows[0].w
}

/// Steps of a full circle in `arc`.
pub const ARC: usize = 24;

type Arcs = HashMap<(usize, usize, usize), std::sync::Arc<Mask>>;

thread_local! {
    static ARCS: std::cell::RefCell<Arcs> = std::cell::RefCell::new(HashMap::new());
}

/// Part of a ring in a `size` square: `len` steps of `ARC` clockwise from
/// `from` (0 = the top), smooth edges.
pub fn arc<H: Clone>(
    p: &mut Painter<H>,
    x: f32,
    y: f32,
    size: f32,
    (from, len): (usize, usize),
    color: u32,
) {
    let d = size.round().max(4.0) as usize;
    let mask = ARCS.with(|c| {
        c.borrow_mut()
            .entry((d, from % ARC, len.min(ARC)))
            .or_insert_with(|| arc_mask(d, from % ARC, len.min(ARC)))
            .clone()
    });
    let clip = p.whole();
    p.frame
        .mask(clip, &mask, x.round() as isize, y.round() as isize, color);
}

fn arc_mask(d: usize, from: usize, len: usize) -> std::sync::Arc<Mask> {
    let r = d as f32 / 2.0;
    let thick = (d as f32 * 0.14).max(1.5);
    let mut data = vec![0u8; d * d];
    for (i, v) in data.iter_mut().enumerate() {
        let mut n = 0;
        for s in 0..16 {
            let px = (i % d) as f32 + (s % 4) as f32 / 4.0 + 0.125 - r;
            let py = (i / d) as f32 + (s / 4) as f32 / 4.0 + 0.125 - r;
            let far = px.hypot(py);
            if far > r - 0.5 || far < r - 0.5 - thick {
                continue;
            }
            let turn = px.atan2(-py).rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU;
            let at = (turn * ARC as f32 - from as f32).rem_euclid(ARC as f32);
            n += u32::from(len == ARC || at < len as f32);
        }
        *v = (n * 255 / 16) as u8;
    }
    Mask::new(d, d, data)
}

/// A quarter of a ring going round on a faint one.
pub fn spinner<H: Clone>(p: &mut Painter<H>, x: f32, y: f32, size: f32, color: u32, now: u64) {
    let faint = mix(p.c.bg, color, 0.25);
    arc(p, x, y, size, (0, ARC), faint);
    let turn = (now / 50 % ARC as u64) as usize;
    arc(p, x, y, size, (turn, ARC / 4), color);
}

/// Where `query` is in `text`, in characters. Capitals count only when
/// the query has some.
fn matches(text: &str, query: &str) -> Vec<(usize, usize)> {
    let exact = query.chars().any(char::is_uppercase);
    let fold = |c: char| match exact {
        true => c,
        false => c.to_lowercase().next().unwrap_or(c),
    };
    let t: Vec<char> = text.chars().map(fold).collect();
    let q: Vec<char> = query.chars().map(fold).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while !q.is_empty() && i + q.len() <= t.len() {
        if t[i..i + q.len()] == q[..] {
            out.push((i, i + q.len()));
            i += q.len();
        } else {
            i += 1;
        }
    }
    out
}

/// A match on a block: line, from, to, whether it is the current one.
pub type Mark = (usize, usize, usize, bool);

pub type Marked = Option<((usize, usize), (usize, usize))>;

/// Draws a block with its top-left at (x0, y0).
pub fn paint<H: Clone>(
    p: &mut Painter<H>,
    b: &Block,
    x0: f32,
    y0: f32,
    sel: Marked,
    marks: &[Mark],
    s: Style,
) {
    let clip = p.whole();
    let mouse = p
        .hover
        .filter(|(x, y)| clip.contains(*x, *y))
        .map(|(x, y)| (x as f32 - x0, y as f32 - y0));
    let seen = |y: f32, h: f32| {
        let top = y0 + y;
        top + h > clip.y as f32 && top < (clip.y + clip.h) as f32
    };
    for shape in &b.shapes {
        match shape {
            Shape::Box {
                at,
                radius,
                fill,
                edge,
            } if seen(at.y, at.h) => {
                let a = Area::new(x0 + at.x, y0 + at.y, at.w, at.h);
                card(p, a, *radius, *fill, *edge);
            }
            Shape::Bar { at, color } if seen(at.y, at.h) => {
                let r = cut(Area::new(x0 + at.x, y0 + at.y, at.w, at.h.max(1.0)));
                p.frame.fill(clip, r.x, r.y, r.w, r.h.max(1), *color);
            }
            Shape::Drawing { at, picture, pan } if seen(at.y, at.h) => {
                let a = Area::new(x0 + at.x, y0 + at.y, at.w, at.h);
                let inside = both(clip, cut(a));
                diagram::paint(p, picture, a.x + pan.get(), a.y, inside);
                if let Some((least, most)) = pans(at, picture) {
                    // A bar shows that there is more, and where one is.
                    let track = at.w - s.pt(16.0);
                    let w = (track * at.w / picture.w).max(s.pt(24.0));
                    let gone = (most - pan.get()) / (most - least);
                    let x = a.x + s.pt(8.0) + (track - w) * gone.clamp(0.0, 1.0);
                    let bar = Area::new(x, a.y + at.h + s.pt(7.0), w, s.pt(4.0));
                    round(p, bar, s.pt(2.0), mix(s.c.bg, s.c.fg, 0.32), 255);
                }
            }
            _ => {}
        }
    }
    let over = mouse.and_then(|(x, y)| b.spots.iter().rev().find(|k| k.at.has(x, y)));
    if let Some(k) = over.filter(|k| k.glow) {
        let a = Area::new(x0 + k.at.x, y0 + k.at.y, k.at.w, k.at.h);
        round(p, a, s.pt(6.0), s.c.fg, 18);
    }
    for (i, l) in b.lines.iter().enumerate() {
        if !seen(l.y, l.h) {
            continue;
        }
        let (x, y) = (x0 + l.x, y0 + l.y);
        for seg in &l.row.segs {
            if let Some(back) = seg.look.back {
                let pad = s.pt(3.0);
                let a = Area::new(
                    x + seg.x - pad,
                    y + s.pt(2.0),
                    seg.w + 2.0 * pad,
                    l.h - s.pt(4.0),
                );
                round(p, a, s.pt(4.0), back, 255);
            }
        }
        if l.cover {
            let a = Area::new(x, y, l.row.w, l.h);
            let taken = sel.is_some_and(|(from, to)| {
                let (first, last) = (i == from.0, i == to.0);
                i >= from.0
                    && i <= to.0
                    && !(first && from.1 > 0 && !last)
                    && !(last && to.1 == 0 && !first)
            });
            if taken {
                round(p, a, s.pt(8.0), s.c.tint, 60);
            }
            if let Some(m) = marks.iter().filter(|m| m.0 == i).max_by_key(|m| m.3) {
                round(p, a, s.pt(8.0), s.c.tint, if m.3 { 70 } else { 34 });
            }
            continue;
        }
        if let Some((from, to)) = sel
            && l.real
            && i >= from.0
            && i <= to.0
        {
            let a = if i == from.0 {
                text::x_of(&l.row, from.1)
            } else {
                0.0
            };
            let z = if i == to.0 {
                text::x_of(&l.row, to.1)
            } else {
                l.row.w
            };
            // An empty line shows that it is in it, too.
            let z = if i < to.0 { z.max(a + s.pt(5.0)) } else { z };
            if z > a {
                let r = cut(Area::new(x + a, y, z - a, l.h));
                p.frame.shade(clip, r.x, r.y, r.w, r.h, s.c.tint, 80);
            }
        }
        for (_, from, to, now) in marks.iter().filter(|m| m.0 == i) {
            let (a, z) = (text::x_of(&l.row, *from), text::x_of(&l.row, *to));
            let at = Area::new(x + a, y + s.pt(1.0), z - a, l.h - s.pt(2.0));
            round(p, at, s.pt(3.0), s.c.tint, if *now { 130 } else { 60 });
        }
        text::draw(p.frame, clip, &l.row, x, y, l.h);
    }
    let inside = mouse.is_some_and(|(x, y)| y >= 0.0 && y < b.h && x >= 0.0);
    for m in b.symbols.iter().filter(|m| seen(m.y, m.size)) {
        if !m.hover || inside {
            symbol(p, m.name, m.mark, x0 + m.x, y0 + m.y, m.size, m.color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::dock::{Mods, Press};
    use super::super::model::{Choice, Command, Limit, Op, Queued, Setting, Task, Todo};
    use super::*;
    use crate::engine::render::Renderer;
    use crate::engine::scene::Frame;

    fn put_item(c: &mut Chat, id: &str, kind: Kind) {
        c.apply(Op::Put {
            item: Item::new(id, kind),
        });
    }

    fn user(t: &str) -> Kind {
        Kind::User {
            text: t.into(),
            images: vec![],
            at: 0,
            steer: false,
        }
    }

    fn said(t: &str) -> Kind {
        Kind::Text {
            text: t.into(),
            live: false,
        }
    }

    fn tool(name: &str, target: &str, status: Status, output: &str) -> Tool {
        Tool {
            name: name.into(),
            kind: tools::kind(name),
            target: target.into(),
            status,
            output: output.into(),
            ms: 1400,
            ..Tool::default()
        }
    }

    fn edit(path: &str) -> Kind {
        let lines = [
            "@@ -10,5 +10,6 @@",
            " fn total(items: &[Item]) -> u32 {",
            "-    items.iter().map(|i| i.price).sum()",
            "+    // Quantity counts too.",
            "+    items.iter().map(|i| i.price * i.count).sum()",
            " }",
        ];
        Kind::Tool(Tool {
            diffs: vec![Diff::new(path, lines.map(String::from).to_vec())],
            ..tool("Edit", path, Status::Done, "")
        })
    }

    fn choice(id: &str, label: &str, detail: &str, no: bool) -> Choice {
        Choice {
            id: id.into(),
            label: label.into(),
            detail: detail.into(),
            no,
        }
    }

    fn chat() -> Chat {
        let set = |id: &str, name: &str, value: &str, list: &[(&str, &str, &str)]| Setting {
            id: id.into(),
            name: name.into(),
            value: value.into(),
            choices: list.iter().map(|c| choice(c.0, c.1, c.2, false)).collect(),
        };
        Chat {
            agent: "claude".into(),
            name: "Claude Code".into(),
            cwd: "/w/shop".into(),
            state: State::Idle,
            steers: true,
            images: true,
            used: 82_000,
            max: 200_000,
            settings: vec![
                set(
                    "model",
                    "Model",
                    "opus",
                    &[
                        ("opus", "Opus 5.6", "Most capable for hard work"),
                        ("sonnet", "Sonnet 5.6", "Fast, for everyday tasks"),
                        ("haiku", "Haiku 5.5", "Fastest"),
                    ],
                ),
                set("effort", "Effort", "high", &[("high", "High", "")]),
                set(
                    "mode",
                    "Permissions",
                    "default",
                    &[("default", "Ask first", "")],
                ),
            ],
            commands: vec![
                Command {
                    name: "review".into(),
                    about: "Review the current changes".into(),
                    hint: "[path]".into(),
                },
                Command {
                    name: "release-notes".into(),
                    about: "What is new".into(),
                    hint: String::new(),
                },
            ],
            ..Chat::default()
        }
    }

    const ANSWER: &str = "The total ignored **quantity**. I fixed it in `src/cart.rs` and added a test.\n\n\
        - `total()` multiplies the price by the count\n- *Empty* carts still give `0`\n  1. checked by a new test\n\n\
        ```rust\nfn total(items: &[Item]) -> u32 {\n    // Quantity counts too.\n    items.iter().map(|i| i.price * i.count).sum()\n}\n```\n\n\
        | Case | Before | After |\n|---|--:|--:|\n| 2 × 5 | 5 | 10 |\n| empty | 0 | 0 |\n\n\
        > Prices are still in cents.\n\nMore in [the docs](https://example.com/cart). Готово ✅";

    fn finished() -> Chat {
        let mut c = chat();
        put_item(
            &mut c,
            "u1",
            user(
                "The cart shows a wrong total when I buy two of the same thing. Fix it and add a test.",
            ),
        );
        put_item(
            &mut c,
            "th",
            Kind::Thought {
                text: "Look at the cart.".into(),
                live: false,
                ms: 3200,
            },
        );
        put_item(
            &mut c,
            "t1",
            Kind::Tool(tool("Read", "src/cart.rs", Status::Done, "1 fn total")),
        );
        put_item(
            &mut c,
            "t2",
            Kind::Tool(tool(
                "Grep",
                "total( in src",
                Status::Done,
                "src/cart.rs:10",
            )),
        );
        put_item(&mut c, "t3", edit("src/cart.rs"));
        put_item(&mut c, "a1", said(ANSWER));
        put_item(
            &mut c,
            "e1",
            Kind::End {
                ms: 64_000,
                status: Status::Done,
                cost: 0.1,
                at: 0,
                point: "p".into(),
                changes: None,
            },
        );
        c
    }

    fn working() -> Chat {
        let mut c = finished();
        c.state = State::Working;
        c.since = 1_000_000;
        put_item(&mut c, "u2", user("Now run the tests"));
        put_item(
            &mut c,
            "a2",
            said("Running them, and a helper checks the docs meanwhile."),
        );
        put_item(
            &mut c,
            "b1",
            Kind::Tool(tool("Read", "Cargo.toml", Status::Done, "x")),
        );
        let out = "running 3 tests\ntest cart::empty ... ok\ntest cart::two_of_one ... FAILED\n\nfailures: 1";
        put_item(
            &mut c,
            "b2",
            Kind::Tool(tool("Bash", "cargo test cart", Status::Failed, out)),
        );
        put_item(&mut c, "b3", edit("src/checkout/summary.rs"));
        put_item(
            &mut c,
            "b4",
            Kind::Tool(tool("Bash", "cargo test", Status::Running, "")),
        );
        c.todos = [
            ("Find the bug", Status::Done),
            ("Fix the total", Status::Done),
            ("Run all tests", Status::Running),
            ("Update the changelog", Status::Stopped),
        ]
        .map(|(t, s)| Todo {
            text: t.into(),
            status: s,
        })
        .to_vec();
        c.tasks = vec![Task {
            id: "x".into(),
            name: "docs-checker".into(),
            about: "Reading docs/cart.md".into(),
            status: Status::Running,
        }];
        c.queue = vec![Queued {
            id: "q1".into(),
            text: "Then commit it with a short message".into(),
            images: vec![],
        }];
        c
    }

    fn asking() -> Chat {
        let mut c = working();
        c.queue.clear();
        c.tasks.clear();
        put_item(
            &mut c,
            "ask",
            Kind::Ask {
                ask: Ask::Permission {
                    title: "Run this command?".into(),
                    target: "git push origin feature/cart-total && gh pr create --fill".into(),
                    kind: ToolKind::Run,
                    why: "Publishes the branch".into(),
                    diffs: vec![],
                    choices: vec![
                        choice("allow", "Allow", "", false),
                        choice("always", "Allow “git push” in this session", "", false),
                        choice("deny", "Deny", "", true),
                    ],
                },
                answer: None,
                refused: false,
            },
        );
        c
    }

    const W: usize = 1500;
    const H: usize = 1500;

    fn shot(v: &mut View, c: &Chat, name: &str, theme: &Theme, w: usize) -> Vec<u32> {
        shot_at(v, c, name, theme, w, None)
    }

    /// With the mouse somewhere, since long.
    fn shot_at(
        v: &mut View,
        c: &Chat,
        name: &str,
        theme: &Theme,
        w: usize,
        hover: Option<(f64, f64)>,
    ) -> Vec<u32> {
        shot_in(v, c, name, theme, w, hover, false)
    }

    /// With the chat's files on this computer, or not.
    fn shot_in(
        v: &mut View,
        c: &Chat,
        name: &str,
        theme: &Theme,
        w: usize,
        hover: Option<(f64, f64)>,
        local: bool,
    ) -> Vec<u32> {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let mut buf = vec![0u32; w * H];
        let mut frame = Frame::pixels(&mut buf, w, H);
        let mut p: Painter<()> = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(theme),
            hover,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let area = Rect {
            x: 0,
            y: 0,
            w,
            h: H,
        };
        if let Some((r, since)) = &mut v.hint
            && hover.is_some_and(|(x, y)| r.contains(x, y))
            && *since != CLICKED
        {
            *since = 0;
        }
        v.draw(&mut p, area, c, theme, true, local, 1_012_000);
        crate::chrome::tests::snapshot(name, &buf, w, H);
        buf
    }

    #[test]
    fn a_chat_takes_the_whole_pane_and_a_bigger_text() {
        let dark = Theme::ringmaster();
        let mut column = View::default();
        shot(&mut column, &finished(), "chat-column", &dark, 2560);
        let mut full = View {
            zoom: 1.2,
            wide: true,
            ..View::default()
        };
        shot(&mut full, &finished(), "chat-full", &dark, 2560);
        assert!(column.left > 400.0, "{}", column.left);
        assert!(full.left < 60.0, "{}", full.left);
    }

    #[test]
    fn pictures_of_a_chat() {
        let dark = Theme::ringmaster();
        let light = Theme::builtin("ringmaster-light").unwrap();
        shot(&mut View::default(), &finished(), "chat-finished", &dark, W);
        shot(
            &mut View::default(),
            &finished(),
            "chat-finished-light",
            &light,
            W,
        );
        shot(&mut View::default(), &chat(), "chat-empty", &dark, W);
        let mut v = View::default();
        v.dock
            .type_text("Look at @src/cart.rs and tell me\nwhat else is wrong");
        shot(&mut v, &working(), "chat-working", &dark, W);
        shot(&mut View::default(), &asking(), "chat-asking", &dark, W);
        shot(&mut View::default(), &asking(), "chat-narrow", &light, 620);
        let mut v = View::default();
        for k in ["fold:u1", "t3", "t1", "th"] {
            v.open.insert(k.into(), true);
        }
        shot(&mut v, &finished(), "chat-open", &dark, W);
        let mut v = View::default();
        v.dock.type_text("/re");
        shot(&mut v, &finished(), "chat-slash", &dark, W);
        let mut v = View::default();
        v.dock.open_setting(&chat(), "model");
        shot(&mut v, &finished(), "chat-model", &dark, W);
        let mut c = working();
        put_item(
            &mut c,
            "ask",
            Kind::Ask {
                ask: Ask::Questions {
                    questions: vec![super::super::model::Question {
                        id: "q".into(),
                        header: "Database".into(),
                        text: "Which database should the cart use?".into(),
                        choices: vec![
                            choice("SQLite", "SQLite", "One file, nothing to install", false),
                            choice("Postgres", "Postgres", "For several servers", false),
                        ],
                        many: false,
                    }],
                    meanwhile: false,
                },
                answer: None,
                refused: false,
            },
        );
        shot(&mut View::default(), &c, "chat-question", &dark, W);
        let Kind::Ask { ask, .. } = &mut c.items.last_mut().unwrap().kind else {
            panic!("the question");
        };
        if let Ask::Questions { meanwhile, .. } = ask {
            *meanwhile = true;
        }
        shot(
            &mut View::default(),
            &c,
            "chat-question-meanwhile",
            &dark,
            W,
        );
        shot(&mut View::default(), &c, "chat-question-narrow", &dark, 620);
    }

    #[test]
    fn a_finished_turn_folds_its_work() {
        let v = View::default();
        let c = finished();
        let keys = |v: &View, c: &Chat| -> Vec<String> {
            v.rows(c).iter().map(|r| r.key.to_string()).collect()
        };
        assert_eq!(keys(&v, &c), ["u1", "fold:u1", "a1", "files:u1", "foot:e1"]);
        let mut open = View::default();
        open.toggle("fold:u1");
        assert_eq!(
            keys(&open, &c),
            ["u1", "fold:u1", "group:th", "a1", "files:u1", "foot:e1"],
            "its calls are one group"
        );
        // While it works all is shown, the calls after the text as a group.
        let c = working();
        assert_eq!(
            keys(&v, &c)[5..],
            ["u2", "a2", "group:b1", "b1", "b2", "b3", "b4"]
        );
    }

    #[test]
    fn scrolling_stays_put_while_text_streams() {
        let theme = Theme::ringmaster();
        let mut c = finished();
        for i in 0..20 {
            put_item(&mut c, &format!("x{i}"), user(&format!("message {i}")));
        }
        let mut v = View::default();
        shot(&mut v, &c, "", &theme, W);
        assert!(v.stick);
        v.wheel(700.0);
        shot(&mut v, &c, "", &theme, W);
        let before: Vec<(Rc<str>, f32)> = v.placed.iter().map(|b| (b.key.clone(), b.y)).collect();
        put_item(&mut c, "new", said("more\n\nand more"));
        shot(&mut v, &c, "", &theme, W);
        let after: Vec<(Rc<str>, f32)> = v.placed.iter().map(|b| (b.key.clone(), b.y)).collect();
        assert_eq!(before, after);
        v.wheel(-5000.0);
        shot(&mut v, &c, "", &theme, W);
        assert!(v.stick, "the end is followed again");
        // And the start is the start.
        v.wheel(1e6);
        shot(&mut v, &c, "", &theme, W);
        assert_eq!(&*v.placed[0].key, "u1");
        assert!(v.placed[0].y > 0.0 && v.placed[0].y < 60.0);
    }

    #[test]
    fn clicks_open_copy_and_select() {
        let theme = Theme::ringmaster();
        let c = finished();
        let mut v = View::default();
        shot(&mut v, &c, "", &theme, W);
        let place = |v: &View, key: &str, act: &dyn Fn(&Act) -> bool| {
            let b = v.placed.iter().find(|b| &*b.key == key).unwrap();
            let s = b.block.spots.iter().find(|s| act(&s.act)).unwrap();
            let (x, y) = (v.left + s.at.x + 4.0, b.y + s.at.y + 4.0);
            (f64::from(x), f64::from(y))
        };
        let (x, y) = place(&v, "fold:u1", &|a| matches!(a, Act::Toggle(_)));
        assert_eq!(v.clickable(x, y), Some(true));
        v.press(x, y, 1, false, &c);
        assert!(v.release(0, &c).is_empty());
        assert!(v.is_open("fold:u1", false));
        shot(&mut v, &c, "", &theme, W);
        let (x, y) = place(&v, "foot:e1", &|a| matches!(a, Act::Copy(_)));
        v.press(x, y, 1, false, &c);
        assert_eq!(v.release(0, &c), [Effect::Copy(ANSWER.into())]);
        // A drag over the message.
        shot(&mut v, &c, "", &theme, W);
        let b = v.placed.iter().find(|b| &*b.key == "u1").unwrap();
        let l = &b.block.lines[0];
        let (x, y) = (f64::from(v.left + l.x), f64::from(b.y + l.y + 5.0));
        v.press(x, y, 1, false, &c);
        v.drag(x + 5000.0, y);
        v.release(0, &c);
        assert!(v.selected().unwrap().starts_with("The cart shows"));
        v.press(x + 2.0, y, 2, false, &c);
        v.release(0, &c);
        assert_eq!(v.selected().as_deref(), Some("The"));
        v.select_all();
        let all = v.selected().unwrap();
        assert!(
            all.starts_with("The cart") && all.contains("Готово"),
            "{all}"
        );
    }

    /// Two finished turns of an agent that can copy conversations.
    fn two_turns() -> Chat {
        let mut c = finished();
        (c.copies, c.session) = (true, "s".into());
        put_item(
            &mut c,
            "u2",
            user("> A total is a sum of prices.\n> Quantities count.\n\nAnd what about discounts?"),
        );
        put_item(&mut c, "a2", said("A discount goes on the sum."));
        let end = Kind::End {
            ms: 9_000,
            status: Status::Done,
            cost: 0.1,
            at: 0,
            point: "p2".into(),
            changes: None,
        };
        put_item(&mut c, "e2", end);
        c
    }

    /// The middle of a button of block `key`.
    fn button(v: &View, key: &str, act: &dyn Fn(&Act) -> bool) -> Option<(f64, f64)> {
        let b = v.placed.iter().find(|b| &*b.key == key).unwrap();
        let s = b.block.spots.iter().find(|s| act(&s.act))?;
        let (x, y) = (v.left + s.at.x + s.at.w / 2.0, b.y + s.at.y + s.at.h / 2.0);
        Some((f64::from(x), f64::from(y)))
    }

    #[test]
    fn pull_requests_are_under_the_answer() {
        use crate::pr::brief::{Brief, Tone};
        let theme = Theme::ringmaster();
        let shot = |v: &mut View, c: &Chat, name: &str, w: usize| {
            shot_in(v, c, name, &theme, w, None, true);
        };
        let mut c = two_turns();
        let ran = |c: &mut Chat, end: &str, command: &str, output: &str| {
            let at = c.items.iter().position(|i| i.id == end).unwrap();
            let t = tool("Bash", command, Status::Done, output);
            let id = format!("run-{end}");
            c.items.insert(at, Item::new(&id, Kind::Tool(t)));
        };
        let url = "https://github.com/ana/shop/pull/12";
        let push = "To github.com:ana/shop.git\n   1a2b3c4..5d6e7f8  fold -> fold\n";
        ran(&mut c, "e1", "gh pr create --fill", url);
        ran(&mut c, "e2", "git push", push);
        let opened = Pull::Opened(url.into());
        let pushed = Pull::Pushed {
            to: "github.com:ana/shop.git".into(),
            branch: "fold".into(),
        };
        let mut v = View::default();
        let pick = |v: &View, turn: &str, act: &dyn Fn(&Act) -> bool| {
            let key = format!("pulls:{turn}");
            let row = v.placed.iter().find(|b| *b.key == *key).unwrap();
            let spot = row.block.spots.iter().find(|s| act(&s.act))?;
            // The row itself: at its start, no button is there.
            let (x, y) = (v.left + spot.at.x + 6.0, row.y + spot.at.y + 6.0);
            Some((f64::from(x), f64::from(y)))
        };
        let click = |v: &mut View, at: (f64, f64)| {
            v.press(at.0, at.1, 1, false, &c);
            v.release(0, &c)
        };
        let words = |v: &View, turn: &str| {
            let key = format!("pulls:{turn}");
            let row = v.placed.iter().find(|b| *b.key == *key).unwrap();
            let lines = row.block.lines.iter().map(|l| l.row.text());
            lines.collect::<Vec<_>>().join("|")
        };
        // Nothing is known yet: an opened one is there, a branch isn't.
        shot(&mut v, &c, "", W);
        assert_eq!(v.asks, [opened.clone(), pushed.clone()]);
        assert!(words(&v, "u1").contains("#12") && words(&v, "u2").is_empty());
        let at = pick(&v, "u1", &|a| matches!(a, Act::Pull(_))).unwrap();
        assert_eq!(click(&mut v, at), [Effect::Pull(url.into())]);
        let at = pick(&v, "u1", &|a| matches!(a, Act::Link(_))).unwrap();
        assert_eq!(click(&mut v, at), [Effect::Link(url.into())]);
        // The branch has none.
        v.pulls.insert(pushed.clone(), Found::CanOpen);
        shot(&mut v, &c, "chat-pull-none", W);
        assert!(words(&v, "u2").contains("fold|no pull request yet"));
        let at = pick(&v, "u2", &|a| matches!(a, Act::Pull(_))).unwrap();
        assert_eq!(click(&mut v, at), [Effect::Pull(String::new())]);
        // Both turns are about one, and a check failed.
        let failed = Found::Pr(Brief {
            number: 12,
            title: "Fold the summary of a long cart into one line".into(),
            url: url.into(),
            added: 120,
            removed: 8,
            word: "1 failed".into(),
            tone: Tone::Bad,
            failed: 1,
            over: 3,
            running: 0,
            broken: true,
        });
        v.pulls.insert(opened, failed.clone());
        v.pulls.insert(pushed, failed);
        shot(&mut v, &c, "chat-pull-failed", W);
        assert!(words(&v, "u1").contains("1 failed") && words(&v, "u2").contains("1 failed"));
        // The newest card gives it to the agent.
        let fix = |a: &Act| matches!(a, Act::Fix(_));
        assert_eq!(pick(&v, "u1", &fix), None);
        let at = pick(&v, "u2", &fix).unwrap();
        assert_eq!(click(&mut v, at), [Effect::Fix(url.into())]);
        shot(&mut v, &c, "chat-pull-reading", W);
        assert_eq!(pick(&v, "u2", &fix), None);
        assert!(words(&v, "u2").contains("Reading why"));
        v.reading.clear();
        shot(&mut v, &c, "chat-pull-narrow", 560);
        assert!(pick(&v, "u2", &fix).is_some());
        // Somewhere else only the browser can help.
        shot_in(&mut v, &c, "", &theme, W, None, false);
        assert_eq!(pick(&v, "u2", &|a| !matches!(a, Act::Link(_))), None);
        assert!(pick(&v, "u2", &|a| matches!(a, Act::Link(_))).is_some());
    }

    #[test]
    fn merge_requests_are_called_so() {
        use crate::pr::brief::{Brief, Tone};
        let mut c = two_turns();
        let url = "https://gitlab.com/tools/web/shop/-/merge_requests/12";
        let push = "To gitlab.com:tools/web/shop.git\n   1a2b3c4..5d6e7f8  fold -> fold\n";
        let runs = [
            ("e1", "glab mr create --fill", url),
            ("e2", "git push", push),
        ];
        for (end, command, output) in runs {
            let at = c.items.iter().position(|i| i.id == end).unwrap();
            let t = tool("Bash", command, Status::Done, output);
            c.items
                .insert(at, Item::new(format!("run-{end}"), Kind::Tool(t)));
        }
        let mut v = View::default();
        let theme = Theme::ringmaster();
        shot_in(&mut v, &c, "", &theme, W, None, true);
        let [opened, pushed] = &v.asks.clone()[..] else {
            panic!("{:?}", v.asks);
        };
        v.pulls.insert(pushed.clone(), Found::CanOpenMerge);
        let brief = Brief {
            number: 12,
            title: "Fold the summary of a long cart into one line".into(),
            url: url.into(),
            word: "1 failed".into(),
            tone: Tone::Bad,
            failed: 1,
            over: 3,
            broken: true,
            ..Brief::default()
        };
        v.pulls.insert(opened.clone(), Found::Pr(brief));
        shot_in(&mut v, &c, "chat-merge-request", &theme, W, None, true);
        let words = |turn: &str| {
            let key = format!("pulls:{turn}");
            let row = v.placed.iter().find(|b| *b.key == *key).unwrap();
            let lines = row.block.lines.iter().map(|l| l.row.text());
            lines.collect::<Vec<_>>().join("|")
        };
        assert!(words("u1").contains("!12|"), "{}", words("u1"));
        assert!(words("u2").contains("fold|no merge request yet"));
    }

    /// What the turn that ended with `id` did to the files.
    fn did(c: &mut Chat, id: &str, new: Changes) {
        let mut item = c.items.iter().find(|i| i.id == id).unwrap().clone();
        let Kind::End { changes, .. } = &mut item.kind else {
            panic!("{id} is no end")
        };
        *changes = Some(Box::new(new));
        c.apply(Op::Put { item });
    }

    #[test]
    fn what_a_turn_did_to_the_files_is_undone_with_a_click() {
        use crate::chat::files::tests::changes;
        let theme = Theme::ringmaster();
        let mut c = two_turns();
        let mut v = View::default();
        let made = Changes {
            beside: vec!["src/cart.rs".into()],
            ..changes(&["Cargo.lock", "made/by/a/command.txt"])
        };
        did(&mut c, "e1", made.clone());
        // It wrote something and took it back: nothing to tell.
        did(&mut c, "e2", changes(&[]));
        shot(&mut v, &c, "chat-undo", &theme, W);
        let cards = |v: &View| {
            let keys = v.placed.iter().map(|p| p.key.to_string());
            keys.filter(|k| k.starts_with("files:")).collect::<Vec<_>>()
        };
        assert_eq!(cards(&v), ["files:u1"]);
        let words = |v: &View, key: &str| {
            let b = v.placed.iter().find(|p| &*p.key == key).unwrap();
            let lines = b.block.lines.iter().map(|l| l.row.text());
            lines.collect::<Vec<_>>().join("|")
        };
        // A file without a snapshot is there by what the tool said.
        let said = words(&v, "files:u1");
        assert!(
            said.contains("3 files changed") && said.contains("src/cart.rs"),
            "{said}"
        );
        let undo = |v: &View, key: &str| button(v, key, &|a| matches!(a, Act::Undo(..)));
        let click = |v: &mut View, c: &Chat, key: &str| {
            let at = undo(v, key).unwrap();
            v.press(at.0, at.1, 1, false, c);
            v.release(0, c)
        };
        let ask = |id: &str, undo| {
            vec![Effect::Send(Input::Undo {
                id: id.into(),
                undo,
            })]
        };
        assert_eq!(click(&mut v, &c, "files:u1"), ask("e1", true));
        let why = "it was changed again since".to_string();
        let undone = Changes {
            undone: Some(made.step.clone()),
            left: vec![("Cargo.lock".into(), why)],
            ..made
        };
        did(&mut c, "e1", undone);
        shot(&mut v, &c, "chat-undone", &theme, W);
        let said = words(&v, "files:u1");
        assert!(
            said.contains("undone") && said.contains("Cargo.lock stays"),
            "{said}"
        );
        assert_eq!(click(&mut v, &c, "files:u1"), ask("e1", false));
        // Not while the agent works.
        c.state = State::Working;
        shot(&mut v, &c, "", &theme, W);
        assert_eq!(undo(&v, "files:u1"), None);
        // Files that went back with the conversation.
        c.state = State::Idle;
        let at = c.items.iter().position(|i| i.id == "u2").unwrap();
        let back = Kind::Back(Box::new(changes(&["src/cart.rs"])));
        c.items.insert(at, Item::new("b1", back));
        shot(&mut v, &c, "chat-went-back", &theme, W);
        assert!(words(&v, "files:b1").contains("1 file went back"));
        assert_eq!(click(&mut v, &c, "files:b1"), ask("b1", true));
    }

    #[test]
    fn the_files_go_back_with_the_message_unless_told_not_to() {
        use crate::chat::files::tests::changes;
        let theme = Theme::ringmaster();
        let mut c = two_turns();
        did(&mut c, "e1", changes(&["a.rs", "b.rs"]));
        did(&mut c, "e2", changes(&["b.rs", "c.rs"]));
        let mut v = View::default();
        let mut send = |c: &Chat, id: &str, off: bool, shown: &str| {
            v.dock.edit(c, id);
            shot(&mut v, c, shown, &theme, W);
            if off {
                assert!(v.dock.click_files(), "a row to switch it off");
            }
            let m = Mods::default();
            let sent = v.dock.key(Press::Enter, m, c).unwrap();
            match &sent[..] {
                [Effect::Send(Input::Rewrite { files, .. })] => *files,
                e => panic!("{e:?}"),
            }
        };
        assert!(send(&c, "u1", false, "chat-files-too"));
        assert!(!send(&c, "u1", true, "chat-files-too-1"));
        assert!(send(&c, "u2", false, ""));
        let since = |c: &Chat, id: &str| {
            let mut v = View::default();
            v.dock.edit(c, id);
            v.dock.files_since(c)
        };
        assert_eq!(since(&c, "u1"), Some((3, "b.rs, c.rs, a.rs".into())));
        assert_eq!(since(&c, "u2"), Some((2, "b.rs, c.rs".into())));
        // Undone already, or nothing changed: no word about files.
        let undone = Changes {
            undone: Some(changes(&[]).step),
            ..changes(&["b.rs"])
        };
        did(&mut c, "e2", undone);
        assert_eq!(since(&c, "u2"), None);
    }

    #[test]
    fn an_earlier_message_is_changed_in_the_composer() {
        let theme = Theme::ringmaster();
        let m = Mods::default();
        let mut c = two_turns();
        let mut v = View::default();
        v.dock.type_text("a draft");
        shot(&mut v, &c, "", &theme, W);
        let pencil = |v: &View, key: &str| button(v, key, &|a| matches!(a, Act::Edit(_)));
        let at = pencil(&v, "u2").unwrap();
        shot_at(&mut v, &c, "", &theme, W, Some(at));
        assert!(v.alive, "its words come in a moment");
        shot_at(&mut v, &c, "chat-pencil", &theme, W, Some(at));
        v.press(at.0, at.1, 1, false, &c);
        assert!(v.release(0, &c).is_empty());
        assert_eq!(v.dock.editing(), Some("u2"));
        assert!(v.dock.field.text().ends_with("discounts?"));
        shot(&mut v, &c, "chat-changing", &theme, W);
        // Not after all: the draft is back.
        assert_eq!(v.dock.key(Press::Esc, m, &c), Some(vec![]));
        assert_eq!((v.dock.editing(), v.dock.field.text()), (None, "a draft"));
        // Esc twice with nothing written: the list, the newest first.
        v.dock.field.take();
        v.dock.key(Press::Esc, m, &c);
        v.dock.key(Press::Esc, m, &c);
        shot(&mut v, &c, "chat-rewind", &theme, W);
        v.dock.key(Press::Down, m, &c);
        v.dock.key(Press::Enter, m, &c);
        assert_eq!(v.dock.editing(), Some("u1"));
        v.dock.key(Press::Text("!".into()), m, &c);
        let sent = v.dock.key(Press::Enter, m, &c).unwrap();
        let [Effect::Send(Input::Rewrite { id, text, .. })] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!((id.as_str(), text.ends_with("test.!")), ("u1", true));
        assert_eq!((v.dock.editing(), v.dock.field.text()), (None, ""));
        // It began to work meanwhile: what was written stays.
        v.dock.edit(&c, "u2");
        c.state = State::Working;
        let told = v.dock.key(Press::Enter, m, &c).unwrap();
        assert!(matches!(told[..], [Effect::Tell(_)]), "{told:?}");
        assert!(!v.dock.field.is_empty());
        shot(&mut v, &c, "", &theme, W);
        assert_eq!(pencil(&v, "u2"), None);
    }

    #[test]
    fn a_chat_branches_into_a_tab_or_beside() {
        let theme = Theme::ringmaster();
        let m = Mods::default();
        let mut c = two_turns();
        c.settings.clear();
        let mut v = View::default();
        shot(&mut v, &c, "", &theme, W);
        let open = |words: &str, beside| Effect::Open {
            args: words.split(' ').map(String::from).collect(),
            beside,
        };
        let at = button(&v, "foot:e1", &|a| matches!(a, Act::Branch(_))).unwrap();
        v.press(at.0, at.1, 1, false, &c);
        assert_eq!(v.release(0, &c), [open("claude --fork s --at p", false)]);
        let mut say = |t: &str, c: &Chat| {
            v.dock.field.set(t);
            v.dock.key(Press::Enter, m, c).unwrap()
        };
        assert_eq!(
            say("/side why?", &c),
            [open("claude --fork s --at p2 -- why?", true)]
        );
        assert_eq!(say("/fork", &c), [open("claude --fork s --at p2", false)]);
        assert_eq!(say("/btw", &c), [open("claude --fork s --at p2", true)]);
        // The first turn still runs: a question can't wait, a copy can.
        c.items.truncate(3);
        c.state = State::Working;
        let asked = say("/side why?", &c);
        assert!(matches!(asked[0], Effect::Tell(_)));
        assert_eq!(asked[1], open("claude -- why?", true));
        assert!(matches!(say("/fork", &c)[..], [Effect::Tell(_)]));
        // An agent that can't copy doesn't offer it.
        c.copies = false;
        v.dock.field.set("/");
        shot(&mut v, &c, "chat-no-copies", &theme, W);
    }

    #[test]
    fn selected_text_goes_into_the_message() {
        let theme = Theme::ringmaster();
        let c = two_turns();
        let mut v = View::default();
        shot(&mut v, &c, "", &theme, W);
        let select = |v: &mut View| {
            let b = v.placed.iter().find(|b| &*b.key == "a2").unwrap();
            let l = &b.block.lines[0];
            let (x, y) = (f64::from(v.left + l.x), f64::from(b.y + l.y + 5.0));
            v.press(x, y, 1, false, &c);
            v.drag(x + 90.0, y);
            assert!(v.offers.is_empty(), "not while it is being selected");
            v.release(0, &c);
        };
        let click = |v: &mut View, aside: bool| {
            shot(v, &c, "chat-quote", &theme, W);
            let r = v.offers.iter().find(|o| o.1 == aside).unwrap().0;
            let (x, y) = ((r.x + r.w / 2) as f64, (r.y + r.h / 2) as f64);
            assert_eq!(v.clickable(x, y), Some(true));
            v.press(x, y, 1, false, &c);
            v.release(0, &c);
        };
        select(&mut v);
        let words = {
            shot(&mut v, &c, "", &theme, W);
            v.selected().unwrap()
        };
        click(&mut v, false);
        assert_eq!(v.dock.field.text(), format!("> {words}\n\n"));
        assert_eq!(v.selected(), None);
        v.dock.type_text("Why?");
        select(&mut v);
        click(&mut v, true);
        let both = format!("/side > {words}\n\nWhy?\n\n> {words}\n\n");
        assert_eq!(v.dock.field.text(), both);
        shot(&mut v, &c, "", &theme, W);
        assert!(v.offers.is_empty());
    }

    #[test]
    fn long_text_goes_beside_the_message() {
        let theme = Theme::ringmaster();
        let m = Mods::default();
        let mut c = two_turns();
        let mut v = View::default();
        let log: String = (1..=40).map(|i| format!("test {i} ... ok\n")).collect();
        v.dock.paste("short");
        v.dock.paste(&log);
        v.dock
            .add_piece("Output of npm test", "1 failed\n  greets by name");
        assert_eq!(v.dock.field.text(), "short");
        shot(&mut v, &c, "chat-pieces", &theme, W);
        let shown = |v: &View| v.dock.pieces_shown();
        assert_eq!(shown(&v), 2);
        let mut thin = View::default();
        for p in &v.dock.pieces {
            thin.dock.add_piece(&p.name, &p.text);
        }
        thin.dock.add_piece("One more", "x");
        shot(&mut thin, &c, "chat-pieces-thin", &theme, 720);
        assert_eq!(shown(&thin), 1, "and +2 beside it");
        let sent = v.dock.key(Press::Enter, m, &c).unwrap();
        let [Effect::Send(Input::Send { text, .. })] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert!(text.starts_with("Pasted text:\n```text\ntest 1 ... ok\n"));
        assert!(text.ends_with("greets by name\n```\n\nshort"), "{text}");
        assert!(v.dock.pieces.is_empty() && v.dock.field.is_empty());
        // In the chat: names and sizes, the long one closed.
        put_item(&mut c, "u3", user(text));
        shot(&mut v, &c, "chat-said-pieces", &theme, W);
        let at = |v: &View, key: &str| button(v, "u3", &|a| *a == Act::Toggle(key.into()));
        let lines = |v: &View| {
            let b = v.placed.iter().find(|b| &*b.key == "u3").unwrap();
            b.block.lines.iter().filter(|l| l.real).count()
        };
        assert_eq!(lines(&v), 3, "the small block and the words");
        let (x, y) = at(&v, "u3/0").unwrap();
        v.press(x, y, 1, false, &c);
        v.release(0, &c);
        shot(&mut v, &c, "", &theme, W);
        assert_eq!(lines(&v), 43);
        // One's own long text is cut, not hidden.
        put_item(&mut c, "u4", user(&log));
        v.go_to_end();
        shot(&mut v, &c, "chat-long-message", &theme, W);
        let b = v.placed.iter().find(|b| &*b.key == "u4").unwrap();
        assert_eq!(b.block.lines.iter().filter(|l| l.real).count(), 12);
        assert!(at(&v, "u3/0/all").is_none());
        // The words that open it fit into the narrow bubble.
        let all = Act::Toggle("u4/0/all".into());
        let more = b.block.spots.iter().find(|s| s.act == all).unwrap();
        let bubble = b.block.shapes.iter().map(|s| match s {
            Shape::Box { at, .. } | Shape::Bar { at, .. } | Shape::Drawing { at, .. } => {
                at.x + at.w
            }
        });
        let bubble = bubble.fold(0.0, f32::max);
        assert!(more.at.x + more.at.w <= bubble, "{:?} {bubble}", more.at);
    }

    #[test]
    fn a_message_with_text_beside_it_is_changed_whole() {
        let m = Mods::default();
        let mut c = two_turns();
        let mut v = View::default();
        let log = said::Piece {
            name: "Output of make".into(),
            text: "ok\nno".into(),
        };
        let sent = said::joined(std::slice::from_ref(&log), "Why?");
        put_item(&mut c, "u3", user(&sent));
        // ↑ brings it back in its parts, ↓ what was being written.
        v.dock.add_piece("Draft", "d");
        v.dock.key(Press::Up, m, &c);
        assert_eq!(v.dock.field.text(), "Why?");
        assert_eq!(v.dock.pieces, std::slice::from_ref(&log));
        v.dock.key(Press::Down, m, &c);
        assert_eq!(
            (v.dock.field.text(), &*v.dock.pieces[0].name),
            ("", "Draft")
        );
        // So does the pencil.
        v.dock.edit(&c, "u3");
        assert_eq!((v.dock.field.text(), &v.dock.pieces), ("Why?", &vec![log]));
        v.dock.type_text(" Now?");
        let again = v.dock.key(Press::Enter, m, &c).unwrap();
        let [Effect::Send(Input::Rewrite { text, .. })] = &again[..] else {
            panic!("{again:?}")
        };
        assert_eq!(*text, sent.replace("Why?", "Why? Now?"));
        assert_eq!(v.dock.pieces[0].name, "Draft", "the draft is back");
    }

    #[test]
    fn a_piece_can_go_into_the_field_or_away() {
        let theme = Theme::ringmaster();
        let m = Mods::default();
        let c = two_turns();
        let mut v = View::default();
        let long = "word ".repeat(600);
        v.dock.paste(&long);
        v.dock.paste(&long);
        assert_eq!(v.dock.pieces.len(), 1, "the same text once");
        v.dock.add_piece("Terminal", "a\r\nb");
        assert_eq!(v.dock.pieces[1].text, "a\nb");
        v.dock.key(Press::Back, m, &c);
        assert_eq!(v.dock.pieces.len(), 1);
        // A click on it writes it out.
        shot(&mut v, &c, "", &theme, W);
        let (x, y) = (f64::from(v.left) + 40.0, (H - 198) as f64);
        let (r, words) = v.dock.words(x, y).expect("the chip");
        assert_eq!(words, "Put it into the message");
        v.press((r.x + 8) as f64, (r.y + 8) as f64, 1, false, &c);
        assert!(v.dock.pieces.is_empty());
        assert_eq!(v.dock.field.text(), long);
        // Alone it is the message, as it was.
        v.dock.field.take();
        v.dock.paste(&long);
        let sent = v.dock.key(Press::Enter, m, &c).unwrap();
        assert!(
            matches!(&sent[..], [Effect::Send(Input::Send { text, .. })] if text == long.trim())
        );
        // A side question takes them along.
        v.dock.add_piece("Terminal", "x");
        v.dock.field.set("/side why?");
        let asked = v.dock.key(Press::Enter, m, &c).unwrap();
        let [Effect::Open { args, .. }] = &asked[..] else {
            panic!("{asked:?}")
        };
        assert_eq!(args.last().unwrap(), "Terminal:\n```text\nx\n```\n\nwhy?");
        assert!(v.dock.pieces.is_empty());
    }

    #[test]
    fn keys_write_send_and_answer() {
        let theme = Theme::ringmaster();
        let m = Mods::default();
        let cmd = Mods { cmd: true, ..m };
        let c = finished();
        let mut v = View::default();
        shot(&mut v, &c, "", &theme, W);
        let ty = |v: &mut View, t: &str, c: &Chat| v.dock.key(Press::Text(t.into()), m, c);
        ty(&mut v, "hi", &c);
        v.dock.key(Press::Enter, Mods { shift: true, ..m }, &c);
        ty(&mut v, "there", &c);
        let send = |text: &str, steer| {
            Some(vec![Effect::Send(Input::Send {
                text: text.into(),
                images: vec![],
                steer,
            })])
        };
        assert_eq!(v.dock.key(Press::Enter, cmd, &c), send("hi\nthere", true));
        assert_eq!(
            v.dock.key(Press::Enter, m, &c),
            Some(vec![]),
            "nothing to send"
        );
        // Earlier messages with ↑.
        v.dock.key(Press::Up, m, &c);
        assert!(v.dock.field.text().starts_with("The cart"));
        v.dock.key(Press::Down, m, &c);
        shot(&mut v, &c, "", &theme, W);
        assert!(v.dock.field.is_empty());
        // The menu: "/re" + Enter completes, a second one sends.
        ty(&mut v, "/rev", &c);
        assert_eq!(v.dock.key(Press::Enter, m, &c), Some(vec![]));
        assert_eq!(v.dock.field.text(), "/review ");
        assert_eq!(v.dock.key(Press::Enter, m, &c), send("/review", false));
        // An own command that takes nothing goes at once.
        ty(&mut v, "/cle", &c);
        assert_eq!(v.dock.key(Press::Enter, m, &c), send("/clear", false));
        ty(&mut v, "/model", &c);
        assert_eq!(v.dock.key(Press::Enter, m, &c), Some(vec![]));
        v.dock.key(Press::Down, m, &c);
        let set = Input::Set {
            id: "model".into(),
            value: "sonnet".into(),
        };
        assert_eq!(
            v.dock.key(Press::Enter, m, &c),
            Some(vec![Effect::Send(set)])
        );
    }

    #[test]
    fn at_the_usage_limit_it_says_when_it_goes_on() {
        let theme = Theme::ringmaster();
        let m = Mods::default();
        let mut c = finished();
        c.limit = Limit {
            hit: true,
            // `shot` draws at 1012 s.
            resets: 4_000_000,
            auto: true,
            with: String::new(),
        };
        c.queue.push(Queued {
            id: "q".into(),
            text: "And update the docs".into(),
            images: vec![],
        });
        let mut v = View::default();
        // What the first row over the composer offers, from the right.
        let buttons = |v: &mut View, c: &Chat| {
            let y = (v.body.y + v.body.h) as f64 + 38.0;
            let mut all: Vec<Effect> = Vec::new();
            for x in (0..W).rev().step_by(6) {
                all.extend(v.press(x as f64, y, 1, false, c));
            }
            all.dedup();
            all
        };
        let now = Effect::Send(Input::GoOn);
        let later = |auto| Effect::Send(Input::AfterLimit { auto });
        shot(&mut v, &c, "chat-limit", &theme, W);
        assert_eq!(buttons(&mut v, &c), [now.clone(), later(false)]);
        let stop = Some(vec![Effect::Send(Input::Stop)]);
        assert_eq!(v.dock.key(Press::Esc, m, &c), stop);
        c.limit.auto = false;
        shot(&mut v, &c, "chat-limit-off", &theme, W);
        assert_eq!(buttons(&mut v, &c), [now.clone(), later(true)]);
        assert_eq!(v.dock.key(Press::Esc, m, &c), Some(vec![]));
        // Not known when, or already over: only now.
        for resets in [0, 1_000_000] {
            c.limit.resets = resets;
            shot(&mut v, &c, "chat-limit-over", &theme, W);
            assert_eq!(buttons(&mut v, &c), std::slice::from_ref(&now));
        }
        // Little room: the buttons stay.
        c.limit.resets = 4_000_000;
        shot(&mut v, &c, "chat-limit-narrow", &theme, 700);
        assert_eq!(buttons(&mut v, &c), [now.clone(), later(true)]);
        // Somebody else could go on: a button that says what it does.
        v.dock.others = vec!["Claude Work".into(), "Codex".into()];
        c.limit.auto = true;
        shot(&mut v, &c, "chat-limit-others", &theme, W);
        let with = Effect::GoOnWith;
        assert_eq!(buttons(&mut v, &c), [now.clone(), later(false), with]);
        let y = (v.body.y + v.body.h) as f64 + 38.0;
        let hints: Vec<_> = (0..W).filter_map(|x| v.dock.words(x as f64, y)).collect();
        let (r, words) = hints.first().expect("a hint").clone();
        assert!(words.contains("Claude Work or Codex"), "{words}");
        let at = Some(((r.x + 4) as f64, (r.y + 4) as f64));
        shot_at(&mut v, &c, "chat-limit-others-hint", &theme, W, at);
        shot_at(&mut v, &c, "chat-limit-others-hint", &theme, W, at);
        shot(&mut v, &c, "chat-limit-others-narrow", &theme, 700);
        assert_eq!(buttons(&mut v, &c).len(), 3);
        // They do: it says so, and only the person goes on here.
        c.limit.auto = false;
        c.limit.with = "Claude Work".into();
        shot(&mut v, &c, "chat-limit-went-on", &theme, W);
        assert_eq!(buttons(&mut v, &c), [now]);
    }

    #[test]
    fn a_message_of_an_agent_says_whose_it_is() {
        let t = "<ring from=\"t5 tests\">All pass</ring>";
        assert_eq!(letters(t), [(Some("t5 tests"), "All pass")]);
        let two = format!("{t}\n<ring from=\"t6\">is blocked</ring>");
        let both = [(Some("t5 tests"), "All pass"), (Some("t6"), "is blocked")];
        assert_eq!(letters(&two), both);
        for plain in [
            "<ring> is a tag",
            "<ring from=\"x\">",
            &format!("{t} and more"),
        ] {
            assert_eq!(letters(plain), [(None, plain)]);
        }
        // Several answers in one bubble, each under its name.
        let mut c = finished();
        let answer = "finished:\nAll green, `cargo test` has 12 more tests.\n\n\
                      ```rust\nassert!(ok);\n```\n(branch ring/tests, in ~/worktrees/app/ring-tests)";
        let text = [
            ("t5 tests", answer),
            ("t6 docs", "is blocked: Bash: rm -r build"),
        ]
        .map(|(who, said)| format!("<ring from=\"{who}\">{said}</ring>"))
        .join("\n");
        c.items.push(Item::new(
            "news",
            Kind::User {
                text,
                images: Vec::new(),
                at: 0,
                steer: false,
            },
        ));
        let mut v = View::default();
        shot(&mut v, &c, "chat-letters", &Theme::ringmaster(), 1100);
    }

    #[test]
    fn finds_text_in_folded_work_and_leaves_it_open() {
        assert_eq!(matches("Total total", "total"), [(0, 5), (6, 11)]);
        assert_eq!(matches("Total total", "Total"), [(0, 5)]);
        assert_eq!(matches("Привет", "прив"), [(0, 4)]);
        let c = finished();
        let mut v = View::default();
        let theme = Theme::ringmaster();
        shot(&mut v, &c, "find-before", &theme, 900);
        let before = v.order.clone();
        v.find("total");
        shot(&mut v, &c, "find", &theme, 900);
        let (pos, all) = v.found();
        assert!(all > 1);
        assert_eq!(pos, all, "starts at the newest");
        assert!(v.order.len() > before.len(), "folded work is searched");
        assert!(v.next_match(true));
        assert_eq!(v.found().0, all - 1);
        // Up to a match that only the folded part has.
        while before.contains(&v.find.hits[v.find.current].key) {
            assert!(v.found().0 > 1, "one is in the folded part");
            v.next_match(true);
        }
        assert_eq!(*v.find.hits[v.find.current].key, *"t2", "the search it ran");
        shot(&mut v, &c, "find-old", &theme, 900);
        let key = v.find.hits[v.find.current].key.clone();
        v.find("");
        shot(&mut v, &c, "find-after", &theme, 900);
        assert!(v.order.contains(&key));
        assert_eq!(v.found(), (0, 0));
    }

    #[test]
    fn a_question_takes_keys_only_after_a_moment() {
        let m = Mods::default();
        let c = asking();
        let mut v = View::default();
        let answer = |choice: &str, note: &str| {
            Some(vec![Effect::Send(Input::Answer {
                id: "ask".into(),
                choice: choice.into(),
                note: note.into(),
                answers: vec![],
            })])
        };
        assert_eq!(
            v.dock.key(Press::Enter, m, &c),
            Some(vec![]),
            "just appeared"
        );
        assert_eq!(v.dock.key(Press::Text("1".into()), m, &c), Some(vec![]));
        std::thread::sleep(std::time::Duration::from_millis(520));
        assert_eq!(
            v.dock.key(Press::Text("2".into()), m, &c),
            answer("always", "")
        );
        assert_eq!(v.dock.key(Press::Enter, m, &c), answer("allow", ""));
        assert_eq!(v.dock.key(Press::Esc, m, &c), answer("", ""));
        // Text goes to the queue, or with Deny picked is the reason.
        v.dock.key(Press::Up, m, &c);
        v.dock.key(Press::Text("no pushes".into()), m, &c);
        assert_eq!(v.dock.key(Press::Enter, m, &c), answer("deny", "no pushes"));
    }

    #[test]
    fn a_question_that_comes_while_one_writes() {
        let m = Mods::default();
        let mut c = working();
        let mut v = View::default();
        v.dock.key(Press::Text("next: tests".into()), m, &c);
        let question = super::super::model::Question {
            id: "0".into(),
            header: String::new(),
            text: "Which one?".into(),
            choices: vec![choice("Red", "Red", "", false)],
            many: false,
        };
        let ask = Ask::Questions {
            questions: vec![question],
            meanwhile: true,
        };
        put_item(
            &mut c,
            "ask",
            Kind::Ask {
                ask,
                answer: None,
                refused: false,
            },
        );
        // What was being written is no answer to it.
        let sent = v.dock.key(Press::Enter, m, &c).unwrap();
        assert!(
            matches!(&sent[..], [Effect::Send(Input::Send { text, .. })] if text == "next: tests"),
            "{sent:?}"
        );
        // What is written from here on is.
        v.dock.key(Press::Text("Green".into()), m, &c);
        let sent = v.dock.key(Press::Enter, m, &c).unwrap();
        let [Effect::Send(Input::Answer { id, answers, .. })] = &sent[..] else {
            panic!("{sent:?}");
        };
        assert_eq!(id, "ask");
        assert_eq!(answers[..], [("0".to_string(), vec!["Green".to_string()])]);
    }

    #[test]
    fn a_draft_outlives_the_window() {
        use super::super::model::{Draft, Given};
        let mut c = chat();
        c.items = vec![Item::new("u1", user("an earlier message"))];
        let mut d = Dock::default();
        assert_eq!(d.keep(&c, 0, false), Default::default(), "nothing to keep");
        d.type_text("half a th");
        let wait = d.keep(&c, 100, false);
        assert_eq!((wait.tell, wait.again), (None, Some(1_100)));
        d.type_text("ought");
        d.add_piece("a.rs", "fn a() {}");
        let told = d.keep(&c, 1_100, false).tell.unwrap();
        assert_eq!(told.text, "half a thought");
        assert_eq!(told.pieces[0].text, "fn a() {}");
        assert_eq!(d.keep(&c, 1_200, false), Default::default(), "told already");

        // Another window opens the chat.
        c.draft = told.clone();
        let mut d = Dock::default();
        d.type_text("!");
        assert!(d.keep(&c, 0, false).changed);
        assert_eq!(d.field.text(), "half a thought!");
        assert_eq!(d.pieces, told.pieces);
        assert!(d.unsent());

        // Somebody puts text in: once, and the host hears of it at once.
        c.given = vec![Given {
            n: 1,
            text: " more".into(),
        }];
        let kept = d.keep(&c, 0, false);
        let draft = kept.tell.unwrap();
        assert_eq!(
            (draft.text.as_str(), draft.seen),
            ("half a thought! more", 1)
        );
        assert_eq!(d.keep(&c, 0, false), Default::default());

        // Looking at an earlier message isn't writing one.
        d.field.set("");
        d.pieces.clear();
        let empty = d.keep(&c, 0, true).tell.unwrap();
        assert_eq!(
            empty,
            Draft {
                seen: 1,
                ..Draft::default()
            }
        );
        d.key(Press::Up, Mods::default(), &c);
        assert!(!d.field.is_empty(), "an earlier message");
        assert!(!d.unsent());
        assert_eq!(d.keep(&c, 0, true).tell, None);
    }

    #[test]
    fn all_of_a_long_chat_is_copied() {
        let mut c = chat();
        for n in 0..60 {
            put_item(&mut c, &format!("u{n}"), user(&format!("question {n}")));
            put_item(&mut c, &format!("a{n}"), said(&format!("answer {n}")));
        }
        let mut v = View::default();
        shot(&mut v, &c, "", &Theme::ringmaster(), 700);
        v.select_all();
        shot(&mut v, &c, "", &Theme::ringmaster(), 700);
        let all = v.selected().unwrap();
        assert!(all.starts_with("question 0"), "{}", &all[..40]);
        assert!(all.ends_with("answer 59"));
    }

    const FLOW: &str = "```mermaid\nflowchart TD\n    A([Order placed]) --> B{In stock?}\n    \
        B -->|yes| C[Reserve the items]\n    B -->|no| D[Tell the customer]\n    \
        subgraph Payment\n        C --> E[Ask the bank]\n        E --> F{Paid?}\n        \
        F -->|yes| G[(Save the order)]\n    end\n    F -->|no, after 3 tries| D\n    \
        G --> H[[Pack and ship]]\n    H -.-> I[/Send an email/]\n    D --> J((End))\n    \
        I --> J\n```";
    const TALK: &str = "```mermaid\nsequenceDiagram\n    autonumber\n    actor U as User\n    \
        participant W as Web app\n    participant A as API\n    participant D as Database\n    \
        U->>W: Opens the cart\n    W->>+A: GET /cart\n    A->>+D: SELECT items\n    \
        D-->>-A: 3 rows\n    loop each item\n        A->>A: Work out the price\n    end\n    \
        A-->>-W: 200, the cart\n    alt it is empty\n        W-->>U: Shows an empty cart\n    \
        else\n        W-->>U: Shows the items\n    end\n    Note over W,A: Kept for a minute\n```";
    const BARS: &str = "```mermaid\nxychart-beta\n    title \"Startup time, ms\"\n    \
        x-axis [1.3, 1.4, 1.5, 1.6, 1.7]\n    bar \"Cold\" [420, 390, 310, 260, 240]\n    \
        bar \"Warm\" [210, 205, 180, 140, 120]\n```";
    const LINES: &str = "```chart\n{\"type\":\"line\",\"title\":\"Memory of a window, MB\",\
        \"labels\":[\"Mon\",\"Tue\",\"Wed\",\"Thu\",\"Fri\",\"Sat\",\"Sun\"],\"series\":[\
        {\"name\":\"Before\",\"values\":[610,640,720,800,870,930,960]},\
        {\"name\":\"After\",\"values\":[290,300,296,310,305,312,308]}]}\n```";
    const PIE: &str = "```mermaid\npie showData title Lines of code\n    \"Rust\" : 81200\n    \
        \"Markdown\" : 9400\n    \"Swift\" : 2100\n    \"Shell\" : 1300\n```";
    const STATES: &str = "```mermaid\nstateDiagram-v2\n    direction LR\n    [*] --> Idle\n    \
        Idle --> Working: a message\n    Working --> Blocked: asks\n    Blocked --> Working: allowed\n    \
        Working --> Idle: done\n    Working --> [*]: quits\n```";
    const RACKS: &str = "```chart\n{\"type\":\"bar\",\"title\":\"Slowest tests, s\",\
        \"labels\":[\"engine::shell real zsh prompt\",\"daemon::server attach and snapshot\",\
        \"trees::look removes with the trash\"],\"series\":[{\"values\":[4.2,2.75,1.1]}]}\n```";
    const WIDE: &str = "```mermaid\nflowchart LR\n    A[Read the settings] --> B[Find the project]\n    \
        B --> C[Start the core]\n    C --> D[Attach the window]\n    D --> E[Draw the first frame]\n    \
        E --> F[Look for updates]\n```";

    const NESTED: &str = "```mermaid\nflowchart LR\n    subgraph app [Ringmaster]\n        \
        direction TB\n        ui[Window] <--> core((Core))\n        subgraph store [State folder]\n            \
        s1[(session.toml)]\n            s2[(spaces.toml)]\n        end\n        core --> store\n    end\n    \
        app ==>|starts| agents{{Agents}}\n    agents --> agents\n    agents -->|asks| app\n    \
        agents --o git[Git] & gh[GitHub] & glab[GitLab]\n    classDef hot fill:#f96\n    \
        class agents hot\n    lone[Nothing leads here]\n```";
    const MIXED: &str = "```mermaid\nxychart-beta\n    title \"Balance by month\"\n    \
        x-axis \"Month\" [January, February, March, April, May, June, July, August, September, October, November, December]\n    \
        y-axis \"Thousands of euros\"\n    bar [12, -4, 8, 15, -9, 3, 7, 11, 14, 9, -2, 18]\n    \
        line [12, 8, 16, 31, 22, 25, 32, 43, 57, 66, 64, 82]\n```";
    const PEOPLE: &str = "```mermaid\nsequenceDiagram\n    box Blue Our side\n    \
        participant M as Manager\n    participant H as Helper\n    end\n    \
        participant R as Reviewer\n    M->>+H: Write the parser, with tests for everything that can go wrong\n    \
        par in its worktree\n        H-)H: cargo test\n    and meanwhile\n        M->>R: Get ready\n    end\n    \
        H--xM: Failed\n    Note right of R: Reads only\n    Note left of M: Waits\n    \
        rect rgb(200, 220, 255)\n    H->>R: Look at it\n    R<<-->>M: Talk\n    end\n    deactivate H\n```";

    /// A finished turn whose answer is `text`.
    fn drawn(text: &str) -> Chat {
        let mut c = chat();
        put_item(&mut c, "u1", user("Draw it"));
        put_item(&mut c, "a1", said(text));
        let end = Kind::End {
            status: Status::Done,
            ms: 12_000,
            cost: 0.0,
            at: 0,
            point: String::new(),
            changes: None,
        };
        put_item(&mut c, "e1", end);
        c
    }

    fn picture_of(v: &View) -> Option<(Area, f32)> {
        v.placed.iter().find_map(|b| {
            b.block.shapes.iter().find_map(|s| match s {
                Shape::Drawing { at, pan, .. } => {
                    Some((Area::new(v.left + at.x, b.y + at.y, at.w, at.h), pan.get()))
                }
                _ => None,
            })
        })
    }

    #[test]
    fn pictures_of_diagrams() {
        let dark = Theme::ringmaster();
        let light = Theme::builtin("ringmaster-light").unwrap();
        for (name, code) in [
            ("flow", FLOW),
            ("sequence", TALK),
            ("bars", BARS),
            ("line", LINES),
            ("pie", PIE),
            ("states", STATES),
            ("lying", RACKS),
            ("wide", WIDE),
            ("nested", NESTED),
            ("mixed", MIXED),
            ("people", PEOPLE),
        ] {
            let c = drawn(&format!("Here it is:\n\n{code}\n\nThat is all."));
            for (look, theme, w) in [
                ("dark", &dark, W),
                ("light", &light, W),
                ("narrow", &dark, 620),
            ] {
                let mut v = View::default();
                shot(&mut v, &c, &format!("diagram-{name}-{look}"), theme, w);
                assert!(picture_of(&v).is_some(), "{name} is drawn");
            }
        }
        let c = drawn(FLOW);
        let mut v = View::default();
        shot(&mut v, &c, "diagram-first", &dark, W);
        let larger = |a: &Act| matches!(a, Act::Larger(..));
        click(&mut v, &c, "a1", &larger);
        shot(&mut v, &c, "diagram-larger", &dark, W);
        shot(&mut v, &c, "diagram-larger-narrow", &light, 620);
    }

    fn click(v: &mut View, c: &Chat, key: &str, act: &dyn Fn(&Act) -> bool) -> Vec<Effect> {
        let (x, y) = button(v, key, act).expect("the button");
        v.press(x, y, 1, false, c);
        v.release(0, c)
    }

    #[test]
    fn a_diagram_is_a_picture_or_its_code() {
        let dark = Theme::ringmaster();
        let c = drawn(FLOW);
        let mut v = View::default();
        shot(&mut v, &c, "diagram-code-0", &dark, W);
        assert!(picture_of(&v).is_some());
        let source = FLOW
            .trim_start_matches("```mermaid\n")
            .trim_end_matches("\n```");
        let copy = |a: &Act| matches!(a, Act::Copy(_));
        assert_eq!(
            click(&mut v, &c, "a1", &copy),
            [Effect::Copy(source.into())]
        );
        // Selected with the rest, its code is copied.
        v.select_all();
        assert!(v.selected().is_some_and(|t| t.contains(source)));
        v.unselect();
        let toggle = |a: &Act| matches!(a, Act::Toggle(_));
        click(&mut v, &c, "a1", &toggle);
        shot(&mut v, &c, "diagram-code-1", &dark, W);
        assert!(picture_of(&v).is_none());
        click(&mut v, &c, "a1", &toggle);
        shot(&mut v, &c, "diagram-code-2", &dark, W);
        assert!(picture_of(&v).is_some());
        // The setting.
        v.diagrams = false;
        shot(&mut v, &c, "diagram-code-3", &dark, W);
        assert!(picture_of(&v).is_none());
        assert!(button(&v, "a1", &toggle).is_none());
    }

    #[test]
    fn what_is_unfinished_or_unknown_stays_code() {
        let dark = Theme::ringmaster();
        for (text, picture) in [
            (FLOW.trim_end_matches("\n```"), false),
            ("```mermaid\ngantt\ntitle A plan\n```", false),
            ("```rust\nfn main() {}\n```", false),
            (FLOW, true),
        ] {
            let mut v = View::default();
            shot(&mut v, &drawn(text), "diagram-none", &dark, W);
            assert_eq!(picture_of(&v).is_some(), picture, "{text}");
            let larger = |a: &Act| matches!(a, Act::Larger(..));
            assert_eq!(button(&v, "a1", &larger).is_some(), picture);
        }
    }

    #[test]
    fn a_wide_diagram_moves_sideways() {
        let dark = Theme::ringmaster();
        let c = drawn(WIDE);
        let mut v = View::default();
        shot(&mut v, &c, "diagram-wide-0", &dark, 620);
        let (at, was) = picture_of(&v).expect("a picture");
        let (x, y) = (f64::from(at.x + 200.0), f64::from(at.y + 20.0));
        assert_eq!(v.clickable(x, y), Some(false));
        v.press(x, y, 1, false, &c);
        assert!(v.drag(x - 120.0, y));
        v.release(0, &c);
        assert_eq!(picture_of(&v).expect("a picture").1, was - 120.0);
        assert!(v.wheel_aside(x, y, -100_000.0));
        let end = picture_of(&v).expect("a picture").1;
        shot(&mut v, &c, "diagram-wide-1", &dark, 620);
        assert!(v.wheel_aside(x, y, -10.0));
        assert_eq!(
            picture_of(&v).expect("a picture").1,
            end,
            "not past its end"
        );
        assert!(!v.wheel_aside(x, 1.0, 10.0), "not beside it");
    }

    #[test]
    fn a_larger_diagram_takes_the_keys_until_it_is_closed() {
        let dark = Theme::ringmaster();
        let c = drawn(FLOW);
        let mut v = View::default();
        shot(&mut v, &c, "diagram-keys", &dark, W);
        assert!(!v.larger_key(&Press::Esc));
        let larger = |a: &Act| matches!(a, Act::Larger(..));
        click(&mut v, &c, "a1", &larger);
        shot(&mut v, &c, "diagram-keys", &dark, W);
        assert!(v.larger_key(&Press::Text("x".into())));
        assert!(v.dock.field.is_empty(), "nothing is typed behind it");
        let l = v.larger().expect("open");
        l.zoom(3.0, (700.0, 700.0));
        l.shift(-50.0, -30.0);
        shot(&mut v, &c, "diagram-zoomed", &dark, W);
        let close = |v: &mut View| {
            let l = v.larger().expect("open");
            let found = l
                .buttons
                .iter()
                .find(|b| b.1 == super::super::larger::Button::Close);
            let r = found.expect("a button").0;
            (r.x as f64 + 3.0, r.y as f64 + 3.0)
        };
        let (x, y) = close(&mut v);
        assert_eq!(v.clickable(x, y), Some(true));
        v.press(x, y, 1, false, &c);
        v.release(0, &c);
        assert!(v.larger().is_none());
        click(&mut v, &c, "a1", &larger);
        assert!(v.larger_key(&Press::Esc) && v.larger().is_none());
    }
}
