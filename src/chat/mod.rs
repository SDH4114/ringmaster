//! Chats with coding agents drawn by Ringmaster instead of the agent's own
//! terminal interface. `ring chat <agent>` (`host.rs`) runs in a pane like
//! any program: it starts the agent in its structured mode, translates
//! its protocol (`claude.rs`, `codex.rs`, `acp.rs`) into one model
//! (`model.rs`) and sends that to the terminal (`wire.rs`); the window
//! draws it (`view.rs`). So splits, tabs, the core and relaunch work the
//! same as for a shell.

pub mod acp;
pub mod claude;
pub mod codex;
pub mod dock;
pub mod drafts;
pub mod field;
pub mod files;
pub mod history;
pub mod host;
pub mod larger;
pub mod md;
pub mod model;
pub mod page;
pub mod pulls;
pub mod said;
pub mod speech;
#[cfg(test)]
mod talk;
pub mod text;
pub mod tools;
pub mod view;
pub mod wire;

use serde_json::Value;

use crate::spending::store::Used;
use model::{Item, Op, Patch, Task};

/// What an adapter wants done after a protocol line or an input.
#[derive(Default)]
pub struct Out {
    /// Changes of the chat.
    pub ops: Vec<Op>,
    /// JSON lines for the agent.
    pub lines: Vec<Value>,
    /// The turn is over (the queue may go on).
    pub turn_over: bool,
    /// The agent is ready for the first message.
    pub ready: bool,
    /// A message for after this turn (or right away, if it is over).
    pub later: Option<String>,
    /// The agent can't go on: why.
    pub fatal: Option<String>,
    /// The plan limits it was told with an answer.
    pub usage: Option<crate::usage::Usage>,
    /// The turn ended at the plan's usage limit, which resets then (Unix
    /// milliseconds, 0 = it didn't say).
    pub limit: Option<u64>,
    /// What the turn that is over used, a model each; empty: the agent
    /// reported nothing. None: no turn, or one that asked no model.
    pub used: Option<Vec<Used>>,
}

impl Out {
    pub fn put(&mut self, item: Item) {
        self.ops.push(Op::Put { item });
    }

    pub fn append(&mut self, id: &str, text: &str) {
        if !text.is_empty() {
            self.ops.push(Op::Append {
                id: id.to_string(),
                text: text.to_string(),
            });
        }
    }

    pub fn set(&mut self, p: Patch) {
        self.ops.push(Op::Set(Box::new(p)));
    }

    /// Adds, replaces or (when it is over) drops a background task.
    pub fn tasks(&mut self, tasks: &[Task]) {
        self.set(Patch {
            tasks: Some(tasks.to_vec()),
            ..Patch::default()
        });
    }
}

/// What a session starts with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Start {
    pub cwd: String,
    /// Continue this session.
    pub resume: Option<String>,
    /// Not the session itself but a copy of it, up to this point ("" =
    /// all of it).
    pub copy: Option<String>,
    /// The chat shows what was said in it already.
    pub shown: bool,
    /// Which start of the agent this is, from 1: the ids of its items say
    /// so, a chat keeps those of the earlier starts (0: read from a file).
    pub run: u32,
    /// Settings by id ("model", "effort", "mode").
    pub settings: Vec<(String, String)>,
    /// What the agent goes on counting from in a resumed session (its
    /// totals grow with the session); None: nobody knows.
    pub counted: Option<Vec<Used>>,
    /// It may look and run things, but edit nothing (`only_reads`).
    pub read_only: bool,
}

/// One agent's protocol. Pure: lines in, changes and lines out; the host
/// owns the process and the clock.
pub trait Adapter {
    /// The program and its arguments.
    fn argv(&self) -> Vec<String>;
    /// The first lines.
    fn start(&mut self, out: &mut Out);
    /// A line from the agent. `now`: Unix milliseconds.
    fn line(&mut self, v: &Value, now: u64, out: &mut Out);
    /// A message that starts a turn, or goes into the running one.
    fn send(&mut self, text: &str, images: &[String], steer: bool, out: &mut Out);
    fn stop(&mut self, out: &mut Out);
    fn answer(&mut self, a: &Answer, out: &mut Out);
    fn set(&mut self, id: &str, value: &str, out: &mut Out);
    fn compact(&mut self, out: &mut Out);
    /// It ended before it was ready, saying `why`: true = start it again,
    /// something is left out now.
    fn try_again(&mut self, _why: &str) -> bool {
        false
    }
    /// Whether it can end now and be started again later with the same
    /// conversation.
    fn comes_back(&self) -> bool {
        true
    }
    fn stop_task(&mut self, _id: &str, _out: &mut Out) {}
    fn rename(&mut self, _title: &str, _out: &mut Out) {}
}

/// The person's answer to an `Ask`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    pub id: String,
    pub choice: String,
    pub note: String,
    pub answers: Vec<(String, Vec<String>)>,
}

/// Agents that can be chatted with: (command, how they speak).
pub fn adapter(agent: &str, start: Start) -> Option<Box<dyn Adapter>> {
    Some(match agent {
        "claude" => Box::new(claude::Claude::new(start)),
        "codex" => Box::new(codex::Codex::new(start)),
        _ => Box::new(acp::Acp::new(acp::command(agent)?, start)),
    })
}

/// Whether `agent` (a command) has a chat.
pub fn supports(agent: &str) -> bool {
    matches!(agent, "claude" | "codex") || acp::command(agent).is_some()
}

/// Whether this agent can be started so that it edits no files: Claude Code
/// without its editing tools, Codex in its read-only sandbox. Both still ask
/// before a command that isn't a harmless one.
pub fn only_reads(agent: &str) -> bool {
    matches!(agent, "claude" | "codex")
}

/// The string at `key`, or "".
pub(crate) fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
