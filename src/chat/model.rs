//! What a chat with an agent is made of: messages, tool calls, questions,
//! the queue, the options. The host (`ring chat`) builds it from the
//! agent's protocol and sends changes (`Op`); every terminal that shows
//! the chat (the core's and the window's) keeps the same copy.

use super::said::Piece;
use crate::snapshots::Step;
use serde::{Deserialize, Serialize};

/// Longest tool output kept, in bytes: the start and the end of a longer
/// one, so one noisy command can't make the whole chat slow.
pub const MAX_OUTPUT: usize = 24 * 1024;

/// The id of the notice above a long session's messages: the older ones
/// aren't shown.
pub const EARLIER: &str = "earlier";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// The agent is starting (or a session is being loaded).
    #[default]
    Starting,
    Idle,
    Working,
    /// The agent program ended; the chat can only be read.
    Ended,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Running,
    Done,
    Failed,
    /// Refused by the user, or cut short by Stop.
    Stopped,
}

/// What a tool does, for its icon and the words of a summary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Search,
    List,
    Edit,
    Run,
    Web,
    Agent,
    Plan,
    Mcp,
    #[default]
    Other,
}

/// One changed file: its path and the hunks of a unified diff
/// (`@@ -1,3 +1,4 @@` lines and lines starting with ' ', '+', '-').
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Diff {
    pub path: String,
    #[serde(default)]
    pub lines: Vec<String>,
    #[serde(default)]
    pub added: usize,
    #[serde(default)]
    pub removed: usize,
    /// What the lines don't tell: "new", "deleted", "binary"…
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl Diff {
    /// Counts `+`/`-` lines of `lines`.
    pub fn new(path: impl Into<String>, lines: Vec<String>) -> Diff {
        let count = |c: char| lines.iter().filter(|l| l.starts_with(c)).count();
        Diff {
            path: path.into(),
            added: count('+'),
            removed: count('-'),
            lines,
            note: String::new(),
        }
    }
}

/// What happened to the files, by snapshots from before and after it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Changes {
    pub step: Step,
    /// With their lines, while these are few.
    pub files: Vec<Diff>,
    /// So many files more.
    #[serde(default)]
    pub more: usize,
    /// Files the agent changed too, but of which there is no snapshot:
    /// ignored ones, and some outside of the project.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub beside: Vec<String>,
    /// It was undone, by this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undone: Option<Step>,
    /// What the agent knows: that it was undone.
    #[serde(default)]
    pub told: bool,
    /// Files the last undo (or redo) left as they are, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    /// The agent's own name for it ("Bash", "Edit").
    pub name: String,
    pub kind: ToolKind,
    /// What it works on: a path, a command, a query.
    #[serde(default)]
    pub target: String,
    /// The agent's words for it ("Run the tests"), when it gave some.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
    pub status: Status,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diffs: Vec<Diff>,
    /// Milliseconds it took (0 = unknown).
    #[serde(default)]
    pub ms: u64,
    /// The tool call (a subagent) this one belongs to.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub parent: String,
}

/// A choice of a permission or a question.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// Refuses (its button is quiet, and a note may say why).
    #[serde(default)]
    pub no: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    #[serde(default)]
    pub header: String,
    pub text: String,
    pub choices: Vec<Choice>,
    #[serde(default)]
    pub many: bool,
}

/// The agent waits for the person.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub enum Ask {
    /// May it use a tool?
    Permission {
        title: String,
        /// The command or path.
        target: String,
        kind: ToolKind,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        why: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        diffs: Vec<Diff>,
        choices: Vec<Choice>,
    },
    /// Questions with choices (free text is always allowed).
    Questions {
        questions: Vec<Question>,
        /// The agent works on while they are open, and the answer reaches
        /// it as a message.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        meanwhile: bool,
    },
    /// A plan to approve.
    Plan { text: String, choices: Vec<Choice> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum Kind {
    User {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<String>,
        /// Unix milliseconds.
        #[serde(default)]
        at: u64,
        /// Sent into a turn that was already running.
        #[serde(default)]
        steer: bool,
    },
    Text {
        text: String,
        /// Still being written.
        #[serde(default)]
        live: bool,
    },
    Thought {
        text: String,
        #[serde(default)]
        live: bool,
        #[serde(default)]
        ms: u64,
    },
    Tool(Tool),
    Ask {
        #[serde(flatten)]
        ask: Ask,
        /// What was answered ("Allowed", "Denied: too risky"); None = the
        /// agent still waits.
        #[serde(default)]
        answer: Option<String>,
        #[serde(default)]
        refused: bool,
    },
    /// A line about the session (compacted, model changed, an error).
    Notice {
        text: String,
        #[serde(default)]
        error: bool,
    },
    /// The turn is over.
    End {
        ms: u64,
        status: Status,
        #[serde(default)]
        cost: f64,
        /// Unix milliseconds.
        #[serde(default)]
        at: u64,
        /// The conversation through here, by the agent's name for it: a
        /// copy can end there.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        point: String,
        /// What it did to the files, when there are snapshots.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        changes: Option<Box<Changes>>,
    },
    /// Files that went back together with the conversation.
    Back(Box<Changes>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    #[serde(flatten)]
    pub kind: Kind,
    /// Changes with every change of the item (for layout caches); each
    /// copy of the chat counts its own.
    #[serde(skip)]
    pub rev: u64,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.beside.is_empty()
    }

    /// "3 files went back".
    pub fn words(&self) -> String {
        match self.files.len() + self.more {
            1 => "1 file went back".into(),
            n => format!("{n} files went back"),
        }
    }

    /// The step whose taking back undoes it, or does it again.
    pub fn other_way(&self) -> &Step {
        self.undone.as_ref().unwrap_or(&self.step)
    }
}

impl Item {
    /// What it did to the files.
    pub fn changes(&self) -> Option<&Changes> {
        match &self.kind {
            Kind::End { changes, .. } => changes.as_deref(),
            Kind::Back(c) => Some(c),
            _ => None,
        }
    }

    pub fn new(id: impl Into<String>, kind: Kind) -> Item {
        Item {
            id: id.into(),
            kind,
            rev: 0,
        }
    }
}

/// A message waiting for the turn to end.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Queued {
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}

/// A setting of the session with a list of values: the model, the
/// reasoning effort, what the agent may do without asking.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Setting {
    /// "model", "effort", "mode", or the agent's own id.
    pub id: String,
    pub name: String,
    pub value: String,
    pub choices: Vec<Choice>,
}

impl Setting {
    /// The label of the chosen value.
    pub fn label(&self) -> &str {
        self.choices
            .iter()
            .find(|c| c.id == self.value)
            .map_or(self.value.as_str(), |c| c.label.as_str())
    }
}

/// A slash command the agent knows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Command {
    pub name: String,
    #[serde(default)]
    pub about: String,
    /// What to type after it ("<path>").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hint: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Todo {
    pub text: String,
    /// Running = in progress, Done, Stopped = not started.
    pub status: Status,
}

/// Work that goes on beside the turn: a subagent, a background command.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub about: String,
    pub status: Status,
}

/// The last turn ended at the plan's usage limit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    pub hit: bool,
    /// When it resets, Unix milliseconds (0 = the agent didn't say).
    #[serde(default)]
    pub resets: u64,
    /// The chat goes on by itself then.
    #[serde(default)]
    pub auto: bool,
    /// Who the person went on with in another chat ("" = nobody).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub with: String,
}

impl Limit {
    /// When it resets, for people: "07:00", on another day "Sun 12:00".
    pub fn clock(&self, now: u64) -> String {
        let text = |f: &str, ms: u64| crate::tabstatus::strftime(f, (ms / 1000) as i64);
        let format = if text("%F", self.resets) == text("%F", now) {
            "%H:%M"
        } else if self.resets < now + 6 * 24 * 3_600_000 {
            "%a %H:%M"
        } else {
            "%b %-d, %H:%M"
        };
        text(format, self.resets)
    }

    /// The chat goes on by itself in the next hours: worth keeping the
    /// computer awake for.
    pub fn soon(&self, now: u64) -> bool {
        self.auto && self.resets < now + 6 * 3_600_000
    }

    /// One line about it.
    pub fn words(&self, now: u64) -> String {
        if !self.with.is_empty() {
            return format!("Went on with {} in another chat", self.with);
        }
        match (self.resets, self.auto) {
            (0, _) => "Usage limit reached".into(),
            (_, true) => format!("Usage limit reached, goes on at {}", self.clock(now)),
            (_, false) => format!("Usage limit reached until {}", self.clock(now)),
        }
    }
}

/// What a chat is a copy of.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    pub session: String,
    /// The copy ends at this point ("" = all of it).
    #[serde(default)]
    pub at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Chat {
    /// The agent's command ("claude"), for its logo.
    pub agent: String,
    /// The table of agents.toml it was started with, when that isn't named
    /// like the agent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub profile: String,
    /// Its name for people.
    pub name: String,
    pub cwd: String,
    /// What `--resume` takes.
    #[serde(default)]
    pub session: String,
    /// Set until the agent has made this copy of another session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub state: State,
    /// When the turn started, Unix milliseconds.
    #[serde(default)]
    pub since: u64,
    /// What it does right now, when it says ("Compacting").
    #[serde(default)]
    pub activity: String,
    #[serde(default)]
    pub items: Vec<Item>,
    #[serde(default)]
    pub queue: Vec<Queued>,
    #[serde(default)]
    pub limit: Limit,
    #[serde(default)]
    pub settings: Vec<Setting>,
    #[serde(default)]
    pub commands: Vec<Command>,
    #[serde(default)]
    pub todos: Vec<Todo>,
    #[serde(default)]
    pub tasks: Vec<Task>,
    /// Tokens in the context, and how many fit (0 = unknown).
    #[serde(default)]
    pub used: u64,
    #[serde(default)]
    pub max: u64,
    /// Dollars so far, when the agent tells.
    #[serde(default)]
    pub cost: f64,
    /// A message can be sent into a running turn.
    #[serde(default)]
    pub steers: bool,
    /// Pictures can be sent.
    #[serde(default)]
    pub images: bool,
    /// The agent can copy a conversation: branches, going back.
    #[serde(default)]
    pub copies: bool,
    /// What stands in the composer: it outlives the window.
    #[serde(default, skip_serializing_if = "Draft::is_empty")]
    pub draft: Draft,
    /// Text for the composer that no window has taken yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub given: Vec<Given>,
    /// Counts changes (every copy its own).
    #[serde(skip)]
    pub rev: u64,
}

/// A message that is being written.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    pub text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pieces: Vec<Piece>,
    /// The last `Given` that is in it.
    pub seen: u64,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        *self == Draft::default()
    }

    pub fn len(&self) -> usize {
        self.text.len() + self.pieces.iter().map(|p| p.text.len()).sum::<usize>()
    }
}

/// Text somebody else put into the composer (`ring send --no-enter`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Given {
    pub n: u64,
    pub text: String,
}

/// A change of the chat, host → terminals.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// The whole chat (the start, a new session, a terminal that attaches).
    Reset {
        chat: Box<Chat>,
    },
    /// Adds an item, or replaces the one with its id.
    Put {
        item: Item,
    },
    /// More text for a User, Text, Thought or Tool (its output).
    Append {
        id: String,
        text: String,
    },
    /// A Text or Thought is complete (it took `ms`).
    Done {
        id: String,
        ms: u64,
    },
    Remove {
        id: String,
    },
    /// Other parts, only those present.
    Set(Box<Patch>),
    /// The chat is over: the terminal's text shows again.
    Close,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Patch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<State>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<Vec<Queued>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<Limit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<Vec<Setting>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commands: Option<Vec<Command>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub todos: Option<Vec<Todo>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tasks: Option<Vec<Task>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steers: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copies: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<Draft>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub given: Option<Vec<Given>>,
}

/// What the person does, window → host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Input {
    /// The window can draw the chat (the answer to the host's question).
    Hello,
    Send {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<String>,
        /// Into the running turn, not after it.
        #[serde(default)]
        steer: bool,
    },
    /// This instead of an earlier message: the conversation goes on from
    /// before that one, in a copy (the old one stays saved).
    Rewrite {
        id: String,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<String>,
        /// What the turns after it did to the files goes, too.
        #[serde(default)]
        files: bool,
    },
    /// Undoes what a turn did to the files (its `End`; or a `Back`), or
    /// does it again.
    Undo {
        id: String,
        undo: bool,
    },
    /// Ends the running turn.
    Stop,
    Answer {
        id: String,
        /// The picked choice of a permission or plan.
        #[serde(default)]
        choice: String,
        /// Why not / what to change.
        #[serde(default)]
        note: String,
        /// Per question: its id and the picked or typed answers.
        #[serde(default)]
        answers: Vec<(String, Vec<String>)>,
    },
    Set {
        id: String,
        value: String,
    },
    /// A queued message: take it out (an edit puts its text back into the
    /// composer), send it into the turn, or move it.
    Unqueue {
        id: String,
    },
    SteerQueued {
        id: String,
    },
    MoveQueued {
        id: String,
        to: usize,
    },
    /// At a usage limit: go on now, or whether to by itself when it resets.
    GoOn,
    AfterLimit {
        auto: bool,
    },
    /// Another chat goes on with the work: who, and which queued messages
    /// went there.
    WentOn {
        with: String,
        #[serde(default)]
        queue: Vec<String>,
    },
    /// Stops a background task or subagent.
    StopTask {
        id: String,
    },
    /// A new session in the same folder.
    Clear,
    Compact,
    Rename {
        title: String,
    },
    /// What stands in the composer now.
    Draft {
        draft: Draft,
    },
    /// Text for the composer.
    Give {
        text: String,
    },
}

impl Ask {
    pub fn meanwhile(&self) -> bool {
        matches!(self, Ask::Questions { meanwhile, .. } if *meanwhile)
    }
}

impl Chat {
    fn item_mut(&mut self, id: &str) -> Option<&mut Item> {
        // Changes are nearly always at the end.
        self.items.iter_mut().rev().find(|i| i.id == id)
    }

    /// What the agent wants to know: the oldest question without an answer,
    /// one that holds it up before one it asked while working on.
    pub fn asking(&self) -> Option<(&str, &Ask)> {
        let open = |i: &'_ Item| matches!(i.kind, Kind::Ask { answer: None, .. });
        let mut first = None;
        for i in self.items.iter().filter(|i| open(i)) {
            let Kind::Ask { ask, .. } = &i.kind else {
                continue;
            };
            if !ask.meanwhile() {
                return Some((&i.id, ask));
            }
            first = first.or(Some((i.id.as_str(), ask)));
        }
        first
    }

    /// A turn runs and isn't held up by a question.
    pub fn at_work(&self) -> bool {
        self.state == State::Working && !self.held_up()
    }

    /// Whether the agent can't go on without an answer.
    pub fn held_up(&self) -> bool {
        self.asking().is_some_and(|(_, ask)| !ask.meanwhile())
    }

    /// A yes or no from outside the chat (a notification, `ring approve`)
    /// to what the agent waits for. None: nothing a yes or no answers.
    pub fn yes_no(&self, allow: bool, note: &str) -> Option<Input> {
        let (id, ask) = self.asking()?;
        let choice = match ask {
            Ask::Permission { choices, .. } | Ask::Plan { choices, .. } => {
                match choices.iter().find(|c| c.no != allow) {
                    Some(c) => c.id.clone(),
                    None if allow => return None,
                    None => String::new(),
                }
            }
            Ask::Questions { .. } => return None,
        };
        Some(Input::Answer {
            id: id.to_string(),
            choice,
            note: note.to_string(),
            answers: Vec::new(),
        })
    }

    /// What was done since the person's last message (one sent into a turn
    /// is part of it).
    pub fn last_turn(&self) -> &[Item] {
        let mine = |i: &Item| matches!(i.kind, Kind::User { steer: false, .. });
        let from = self.items.iter().rposition(mine).map_or(0, |n| n + 1);
        &self.items[from..]
    }

    /// The words that continue this chat: `ring chat <these>`.
    pub fn again(&self) -> String {
        match &self.origin {
            Some(o) => self.copy_of(&o.session, &o.at).join(" "),
            None if self.session.is_empty() => self.id().to_string(),
            None => format!("{} --resume {}", self.id(), self.session),
        }
    }

    /// What starts it: its profile, else its agent.
    pub fn id(&self) -> &str {
        match self.profile.is_empty() {
            true => &self.agent,
            false => &self.profile,
        }
    }

    /// The words that start a new chat like this one.
    pub fn alike(&self) -> Vec<String> {
        let mut words = vec![self.id().to_string()];
        for id in ["model", "effort", "mode"] {
            if let Some(s) = self.setting(id).filter(|s| !s.value.is_empty()) {
                words.extend([format!("--{id}"), s.value.clone()]);
            }
        }
        words
    }

    fn copy_of(&self, session: &str, at: &str) -> Vec<String> {
        let mut words = self.alike();
        words.extend(["--fork".into(), session.to_string()]);
        if !at.is_empty() {
            words.extend(["--at".into(), at.to_string()]);
        }
        words
    }

    /// The last point of the first `n` items.
    pub fn point(&self, n: usize) -> Option<&str> {
        self.items[..n].iter().rev().find_map(|i| match &i.kind {
            Kind::End { point, .. } if !point.is_empty() => Some(point.as_str()),
            _ => None,
        })
    }

    /// Where a copy of it comes from.
    pub fn source(&self) -> &str {
        match &self.origin {
            Some(o) => &o.session,
            None => &self.session,
        }
    }

    /// The words that start a copy of this conversation: through the turn
    /// that ended with item `end`, or all that is finished. The error is
    /// for the person.
    pub fn branch(&self, end: Option<&str>) -> Result<Vec<String>, &'static str> {
        let n = match end {
            Some(id) => self.items.iter().position(|i| i.id == id),
            None => self.items.len().checked_sub(1),
        };
        self.branch_at(n.unwrap_or(usize::MAX))
    }

    /// The same for the item at a place, without looking for it.
    pub fn branch_at(&self, n: usize) -> Result<Vec<String>, &'static str> {
        if !self.copies {
            return Err("This agent can't copy a conversation");
        }
        if n >= self.items.len() || self.source().is_empty() {
            return Err("Nothing was said yet");
        }
        if let Some(at) = self.point(n + 1) {
            return Ok(self.copy_of(self.source(), at));
        }
        // Without points only the whole conversation can be copied.
        let last = |i: &Item| matches!(i.kind, Kind::End { .. });
        if self.state == State::Working {
            return Err("Nothing to copy until the turn is over");
        }
        if self.items.iter().rposition(last).is_some_and(|e| n < e) {
            return Err("This agent copies only the whole conversation");
        }
        Ok(self.copy_of(self.source(), ""))
    }

    /// Going back to before the person's message `id`: how many items
    /// stay, and the point the conversation is copied up to (None: a new
    /// one). The error is for the person.
    pub fn back_to(&self, id: &str) -> Result<(usize, Option<String>), &'static str> {
        let n = self.items.iter().position(|i| i.id == id);
        self.back_at(n.unwrap_or(usize::MAX))
    }

    /// The same for the item at a place, without looking for it.
    pub fn back_at(&self, n: usize) -> Result<(usize, Option<String>), &'static str> {
        let mine = |i: &Item| matches!(i.kind, Kind::User { steer: false, .. });
        if !self.items.get(n).is_some_and(mine) {
            return Err("That message is not here any more");
        }
        match self.state {
            State::Idle | State::Ended => {}
            _ => return Err("Stop the turn first"),
        }
        if !self.items[..n].iter().any(|i| mine(i) || i.id == EARLIER) {
            return Ok((0, None));
        }
        if !self.copies {
            return Err("This agent can't go back to a message");
        }
        match self.point(n) {
            Some(p) => Ok((n, Some(p.to_string()))),
            None => Err("This agent can only go back to the first message"),
        }
    }

    /// What the items from the `n`th on did to the files and nobody undid,
    /// the newest first.
    pub fn done_since(&self, n: usize) -> Vec<(&Step, &Changes)> {
        let items = self.items.get(n..).unwrap_or_default().iter().rev();
        let done = items.filter_map(|i| {
            let c = i.changes().filter(|c| !c.files.is_empty())?;
            let step = match i.kind {
                // Going back undid something: that is there only if it was
                // done again.
                Kind::Back(_) => c.undone.as_ref()?,
                _ if c.undone.is_some() => return None,
                _ => &c.step,
            };
            Some((step, c))
        });
        done.collect()
    }

    pub fn setting(&self, id: &str) -> Option<&Setting> {
        self.settings.iter().find(|s| s.id == id)
    }

    /// Applies a change. `Close` is for the terminal to handle.
    pub fn apply(&mut self, op: Op) {
        self.rev += 1;
        let rev = self.rev;
        match op {
            Op::Reset { chat } => {
                *self = *chat;
                self.rev = rev;
                for i in &mut self.items {
                    i.rev = rev;
                }
            }
            Op::Put { mut item } => {
                item.rev = rev;
                match self.item_mut(&item.id) {
                    Some(old) => *old = item,
                    None => self.items.push(item),
                }
            }
            Op::Append { id, text } => {
                let Some(i) = self.item_mut(&id) else { return };
                i.rev = rev;
                match &mut i.kind {
                    // A replayed message of the person comes in parts too.
                    Kind::Text { text: t, .. }
                    | Kind::Thought { text: t, .. }
                    | Kind::User { text: t, .. } => t.push_str(&text),
                    Kind::Tool(t) => {
                        t.output.push_str(&text);
                        if t.output.len() > 2 * MAX_OUTPUT {
                            t.output = shorten(&t.output);
                        }
                    }
                    _ => {}
                }
            }
            Op::Done { id, ms: took } => {
                let Some(i) = self.item_mut(&id) else { return };
                i.rev = rev;
                match &mut i.kind {
                    Kind::Text { live, .. } => *live = false,
                    Kind::Thought { live, ms, .. } => {
                        *live = false;
                        *ms = took;
                    }
                    _ => {}
                }
            }
            Op::Remove { id } => self.items.retain(|i| i.id != id),
            Op::Set(p) => self.patch(*p),
            Op::Close => {}
        }
    }

    fn patch(&mut self, p: Patch) {
        // It says its name when the copy is made.
        if p.session.is_some() {
            self.origin = None;
        }
        macro_rules! take {
            ($($f:ident),*) => { $(if let Some(v) = p.$f { self.$f = v; })* };
        }
        take!(
            session, title, state, since, activity, queue, limit, settings, commands, todos, tasks,
            used, max, cost, steers, images, copies, draft, given
        );
    }

    /// The last thing the agent said (for `ring read`, notifications).
    pub fn last_text(&self) -> Option<&str> {
        self.items.iter().rev().find_map(|i| match &i.kind {
            Kind::Text { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
    }
}

/// A long output's start and end, with how much is left out between.
pub fn shorten(s: &str) -> String {
    shorten_to(s, MAX_OUTPUT)
}

/// The same with `max` bytes at most, and the line between.
pub fn shorten_to(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let half = max / 2;
    let mut a = half;
    while !s.is_char_boundary(a) {
        a -= 1;
    }
    let mut b = s.len() - half;
    while !s.is_char_boundary(b) {
        b += 1;
    }
    // Whole lines where the text has them.
    let head = s[..a].rfind('\n').map_or(&s[..a], |i| &s[..i]);
    let tail = s[b..].find('\n').map_or(&s[b..], |i| &s[b + i + 1..]);
    let left_out = s.len() - head.len() - tail.len();
    format!(
        "{head}\n… {} KB left out …\n{tail}",
        left_out.div_ceil(1024)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(id: &str, t: &str) -> Item {
        Item::new(
            id,
            Kind::Text {
                text: t.into(),
                live: true,
            },
        )
    }

    #[test]
    fn ops_build_the_same_chat() {
        let mut c = Chat::default();
        c.apply(Op::Put {
            item: text("a", "Hel"),
        });
        c.apply(Op::Append {
            id: "a".into(),
            text: "lo".into(),
        });
        let rev = c.items[0].rev;
        c.apply(Op::Set(Box::new(Patch {
            state: Some(State::Working),
            used: Some(10),
            ..Patch::default()
        })));
        assert_eq!(c.last_text(), Some("Hello"));
        assert_eq!((c.state, c.used), (State::Working, 10));
        assert_eq!(c.items[0].rev, rev, "untouched items keep their layout");
        c.apply(Op::Put {
            item: text("a", "Bye"),
        });
        assert_eq!(c.items.len(), 1, "same id replaces");
        assert!(c.items[0].rev > rev);
        c.apply(Op::Remove { id: "a".into() });
        assert!(c.items.is_empty());
    }

    /// Two finished turns with the points "p1" and "p2" (or without), and a
    /// message sent into the second.
    fn two_turns(points: bool) -> Chat {
        let user = |id: &str, steer| {
            let kind = Kind::User {
                text: id.to_uppercase(),
                images: Vec::new(),
                at: 0,
                steer,
            };
            Item::new(id, kind)
        };
        let end = |id: &str, point: &str| {
            let kind = Kind::End {
                ms: 5,
                status: Status::Done,
                cost: 0.0,
                at: 0,
                point: if points { point.into() } else { String::new() },
                changes: None,
            };
            Item::new(id, kind)
        };
        Chat {
            agent: "claude".into(),
            session: "s".into(),
            state: State::Idle,
            copies: true,
            settings: vec![Setting {
                id: "model".into(),
                value: "big".into(),
                ..Setting::default()
            }],
            items: vec![
                user("u1", false),
                text("t1", "One"),
                end("e1", "p1"),
                user("u2", false),
                user("into", true),
                text("t2", "Two"),
                end("e2", "p2"),
            ],
            ..Chat::default()
        }
    }

    #[test]
    fn a_turn_begins_with_a_message_of_its_own() {
        let mut c = two_turns(true);
        let ids = |c: &Chat| {
            c.last_turn()
                .iter()
                .map(|i| i.id.clone())
                .collect::<Vec<_>>()
        };
        let whole = ids(&c);
        assert!(!whole.is_empty() && whole.len() < c.items.len());
        let steer = Kind::User {
            text: "Also the tests".into(),
            images: Vec::new(),
            at: 0,
            steer: true,
        };
        c.items.push(Item::new("s", steer));
        assert_eq!(ids(&c).len(), whole.len() + 1);
        c.items.clear();
        assert!(ids(&c).is_empty());
    }

    #[test]
    fn a_copy_ends_where_a_turn_did() {
        let mut c = two_turns(true);
        let words = |r: Result<Vec<String>, &str>| r.map(|w| w.join(" ")).unwrap_or("-".into());
        let whole = "claude --model big --fork s --at p2";
        assert_eq!(words(c.branch(None)), whole);
        assert_eq!(
            words(c.branch(Some("e1"))),
            "claude --model big --fork s --at p1"
        );
        assert_eq!(words(c.branch(Some("gone"))), "-");
        // While it works: what is finished.
        c.state = State::Working;
        c.items.push(text("t3", "Thr"));
        assert_eq!(words(c.branch(None)), whole);
        // An agent that copies only all of it, when it is done.
        let mut c = two_turns(false);
        assert_eq!(words(c.branch(None)), "claude --model big --fork s");
        assert_eq!(words(c.branch(Some("e2"))), "claude --model big --fork s");
        assert_eq!(words(c.branch(Some("e1"))), "-");
        c.state = State::Working;
        assert_eq!(words(c.branch(None)), "-");
        // Nothing to copy, or an agent that can't.
        assert_eq!(
            words(
                Chat {
                    copies: true,
                    ..Chat::default()
                }
                .branch(None)
            ),
            "-"
        );
        let mut c = two_turns(true);
        c.copies = false;
        assert_eq!(words(c.branch(None)), "-");
    }

    #[test]
    fn a_copy_nobody_wrote_in_is_made_again() {
        let mut c = two_turns(true);
        c.session = String::new();
        c.origin = Some(Origin {
            session: "s".into(),
            at: "p2".into(),
        });
        assert_eq!(c.again(), "claude --model big --fork s --at p2");
        assert_eq!(c.branch(None).unwrap().join(" "), c.again());
        // The agent has made it: from now on it is a session of its own.
        c.apply(Op::Set(Box::new(Patch {
            session: Some("new".into()),
            ..Patch::default()
        })));
        assert_eq!(c.again(), "claude --resume new");
    }

    #[test]
    fn going_back_keeps_what_was_before() {
        let mut c = two_turns(true);
        assert_eq!(c.back_to("u2"), Ok((3, Some("p1".into()))));
        assert_eq!(c.back_to("u1"), Ok((0, None)), "a new conversation");
        assert!(c.back_to("into").is_err(), "sent into a turn");
        assert!(c.back_to("t1").is_err());
        c.state = State::Working;
        assert!(c.back_to("u2").is_err());
        // Before the first message shown there are others.
        c.state = State::Ended;
        let note = Kind::Notice {
            text: "Earlier".into(),
            error: false,
        };
        c.items.insert(0, Item::new(EARLIER, note));
        assert!(c.back_to("u1").is_err());
        assert_eq!(c.back_to("u2"), Ok((4, Some("p1".into()))));
        // Without points only the first message is safe.
        let c = two_turns(false);
        assert!(c.back_to("u2").is_err());
        assert_eq!(c.back_to("u1"), Ok((0, None)));
    }

    #[test]
    fn every_kind_survives_json() {
        let kinds = vec![
            Kind::User {
                text: "hi".into(),
                images: vec!["/a.png".into()],
                at: 5,
                steer: true,
            },
            Kind::Thought {
                text: "hm".into(),
                live: false,
                ms: 1200,
            },
            Kind::Tool(Tool {
                name: "Edit".into(),
                kind: ToolKind::Edit,
                target: "a.rs".into(),
                diffs: vec![Diff::new(
                    "a.rs",
                    vec!["-a".into(), "+b".into(), "+c".into()],
                )],
                ..Tool::default()
            }),
            Kind::Ask {
                ask: Ask::Permission {
                    title: "Run a command".into(),
                    target: "ls".into(),
                    kind: ToolKind::Run,
                    why: String::new(),
                    diffs: vec![],
                    choices: vec![Choice {
                        id: "allow".into(),
                        label: "Allow".into(),
                        ..Choice::default()
                    }],
                },
                answer: None,
                refused: false,
            },
            Kind::Ask {
                ask: Ask::Questions {
                    questions: vec![Question {
                        id: "q".into(),
                        text: "Which?".into(),
                        many: true,
                        ..Question::default()
                    }],
                    meanwhile: false,
                },
                answer: Some("A".into()),
                refused: false,
            },
            Kind::End {
                ms: 4000,
                status: Status::Done,
                cost: 0.1,
                at: 1,
                point: "p".into(),
                changes: None,
            },
        ];
        for k in kinds {
            let op = Op::Put {
                item: Item::new("x", k),
            };
            let s = serde_json::to_string(&op).unwrap();
            assert_eq!(serde_json::from_str::<Op>(&s).unwrap(), op, "{s}");
        }
        let d = Diff::new("a", vec!["-a".into(), "+b".into(), "+c".into()]);
        assert_eq!((d.added, d.removed), (2, 1));
    }

    #[test]
    fn a_limit_says_when_it_resets() {
        // Noon here, wherever the test runs.
        let noon = crate::tabstatus::strftime("%H", 1_798_000_000);
        let noon = (1_798_000_000 + (12 - noon.parse::<u64>().unwrap()) * 3600) * 1000;
        let hour = 3_600_000;
        let at = |resets, auto| Limit {
            hit: true,
            resets,
            auto,
            with: String::new(),
        };
        assert_eq!(at(noon + hour, true).clock(noon).len(), 5, "today");
        let sunday = at(noon + 48 * hour, true).clock(noon);
        assert_eq!(sunday.split(' ').count(), 2, "{sunday}");
        assert!(at(noon + 480 * hour, true).clock(noon).contains(','));
        let time = at(noon + hour, true).clock(noon);
        let goes_on = format!("Usage limit reached, goes on at {time}");
        assert_eq!(at(noon + hour, true).words(noon), goes_on);
        let until = format!("Usage limit reached until {time}");
        assert_eq!(at(noon + hour, false).words(noon), until);
        assert_eq!(at(0, false).words(noon), "Usage limit reached");
        let gone = Limit {
            with: "Claude Work".into(),
            ..at(noon + hour, false)
        };
        let words = "Went on with Claude Work in another chat";
        assert_eq!(gone.words(noon), words);
        // One of an older chat says nothing about that.
        let old: Limit = serde_json::from_str(r#"{"hit":true}"#).unwrap();
        assert_eq!(old.with, "");
        assert!(at(noon + 4 * hour, true).soon(noon));
        assert!(!at(noon + 4 * hour, false).soon(noon), "it stays stopped");
        assert!(!at(noon + 48 * hour, true).soon(noon));
    }

    #[test]
    fn asking_is_the_oldest_open_question() {
        let mut c = Chat::default();
        for (id, answer) in [("1", Some("Allowed")), ("2", None), ("3", None)] {
            c.apply(Op::Put {
                item: Item::new(
                    id,
                    Kind::Ask {
                        ask: Ask::Plan {
                            text: "p".into(),
                            choices: vec![],
                        },
                        answer: answer.map(String::from),
                        refused: false,
                    },
                ),
            });
        }
        assert_eq!(c.asking().map(|a| a.0), Some("2"));
    }

    #[test]
    fn what_holds_the_agent_up_is_asked_first() {
        let mut c = Chat::default();
        let mut put = |id: &str, meanwhile| {
            let ask = Ask::Questions {
                questions: vec![],
                meanwhile,
            };
            c.apply(Op::Put {
                item: Item::new(
                    id,
                    Kind::Ask {
                        ask,
                        answer: None,
                        refused: false,
                    },
                ),
            });
            (c.asking().unwrap().0.to_string(), c.held_up())
        };
        assert_eq!(put("a", true), ("a".to_string(), false));
        assert_eq!(put("b", true), ("a".to_string(), false));
        assert_eq!(put("c", false), ("c".to_string(), true));
    }

    #[test]
    fn long_output_keeps_both_ends() {
        let s: String = (0..20_000).map(|i| format!("line {i}\n")).collect();
        let cut = shorten(&s);
        assert!(cut.len() < MAX_OUTPUT + 100, "{}", cut.len());
        assert!(cut.starts_with("line 0\n"), "start");
        assert!(cut.ends_with("line 19999\n"), "end");
        assert!(cut.contains("KB left out"));
        let wide = "ж".repeat(MAX_OUTPUT);
        assert!(shorten(&wide).contains("left out"), "cut on a character");
    }
}
