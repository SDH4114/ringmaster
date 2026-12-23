//! `ring chat <agent>`: runs the agent in its structured mode and keeps
//! the chat: the turn, the queue, the settings. In Ringmaster the window
//! draws it; in another terminal it is plain text with a typed line.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::files::{self, Done, Files, Job};
use super::model::{
    Ask, Changes, Chat, Given, Input, Item, Kind, Limit, Op, Origin, Patch, Question, Queued,
    State, Status, ToolKind,
};
use super::said::{self, Piece};
use super::wire::{self, Decoder, Typed};
use super::{Adapter, Answer, Out, Start, drafts, history, tools};
use crate::profiles::{self, Profile};
use crate::spending::{self, store::Used};

const HELP: &str = "ring chat: talk to a coding agent in a chat Ringmaster draws

Usage: ring chat <agent> [options] [first message]
       ring chat --list [--json]      saved sessions of this folder

Agents: claude, codex, opencode, agy, gemini, qwen, goose, kimi, copilot,
cursor-agent, auggie, cline, droid, hermes, kiro-cli (each must be installed
and signed in), or the name of a table in agents.toml

Options:
  --resume <id>       continue a saved session
  --fork <id>         a copy of a saved session; it stays as it is
      --at <point>    ... up to the end of one of its turns
  --model <name>      model, --effort <level>, --mode <permissions>
  --read-only         it edits no files (claude, codex)
  --image <file>      a picture for the first message
  --                  the rest is the message

In the chat: Enter sends (or queues while the agent works), ⌘Enter sends
into the running turn, Esc stops it. /side <question> asks beside the chat,
/fork copies it into another tab, /rewind goes back to a message. /clear,
/compact, /model, /rename, /exit; other commands go to the agent.

At the plan's usage limit the chat waits and goes on by itself when it
resets (continue_after_limit in config.toml; Esc: don't).
An agent with nothing to do for half an hour ends; the next message starts it
again with the same conversation (chat_idle_stop, in minutes; 0 = never).
";

/// Streaming text is sent at most this often.
const FLUSH: Duration = Duration::from_millis(24);
/// A turn waits so long for the snapshot of the files before it.
const HOLD: Duration = Duration::from_millis(1500);
/// How long a terminal has to say it draws chats.
const HELLO: Duration = Duration::from_millis(1500);
const MAX_IMAGE: u64 = 10 * 1024 * 1024;

/// Sent when the usage limit has reset. It names the models: an agent that
/// reads about the old limit would switch to another one, or stop.
const GO_ON: &str = "The usage limit has reset. Continue where you left off, \
    with the same models as before (for subagents too).";
const MINUTE: u64 = 60_000;
/// The provider's clock and this one differ a little.
const RESET_SLACK: u64 = MINUTE / 2;
/// Longer than this nobody waits.
const LONGEST_WAIT: u64 = 31 * 24 * 60 * MINUTE;

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// A picture file as (mime type, base64).
pub fn read_image(path: &str) -> Result<(&'static str, String), String> {
    let mime = match Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        _ => return Err("not a PNG, JPEG, GIF or WebP picture".into()),
    };
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_IMAGE {
        return Err("larger than 10 MB".into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    Ok((mime, crate::engine::grid::base64_encode(&bytes)))
}

/// A chat's title from its first message.
pub fn title_of(text: &str) -> String {
    let line = super::said::title(text);
    let mut title: String = line.chars().take(60).collect();
    if title.len() < line.len() {
        title.push('…');
    }
    title
}

enum Event {
    /// A line of the agent (`run` tells a restarted agent's from the old
    /// one's).
    Line(u32, Value),
    Ended(u32, String),
    Typed(Vec<u8>),
    /// From the thread that keeps the files.
    Files(Done),
    /// The terminal is gone.
    Closed,
}

struct Agent {
    run: u32,
    child: Child,
    stdin: Option<ChildStdin>,
}

impl Agent {
    fn send(&mut self, lines: &[Value]) {
        let Some(pipe) = &mut self.stdin else { return };
        let mut text = String::new();
        for l in lines {
            text.push_str(&l.to_string());
            text.push('\n');
        }
        if pipe
            .write_all(text.as_bytes())
            .and_then(|()| pipe.flush())
            .is_err()
        {
            self.stdin = None;
        }
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        // Its input closes first: agents save and leave by themselves.
        self.stdin = None;
        for _ in 0..40 {
            if matches!(self.child.try_wait(), Ok(Some(_)) | Err(_)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// PATH for the agent: its commands find `ring`, too.
fn search_path(path: String) -> String {
    match std::env::var("RING_BIN_DIR") {
        Ok(dir) if !dir.is_empty() && !path.split(':').any(|p| p == dir) => {
            format!("{path}:{dir}")
        }
        _ => path,
    }
}

/// Starts the agent's program and the threads that read it.
fn launch(
    of: &Profile,
    argv: Vec<String>,
    cwd: &str,
    run: u32,
    tx: &Sender<Event>,
) -> Result<Agent, String> {
    let argv = of.argv(argv);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(cwd)
        // The host reports the state itself (`ring status` from the
        // agent's hooks does nothing with this set).
        .env("RING_CHAT", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // An agent started from inside another one must not think it is it.
    for v in [
        "CLAUDECODE",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDE_CODE_SSE_PORT",
    ] {
        cmd.env_remove(v);
    }
    cmd.envs(super::acp::env(&of.agent)).envs(of.env());
    cmd.env(
        "PATH",
        search_path(std::env::var("PATH").unwrap_or_default()),
    );
    let mut started = cmd.spawn();
    if matches!(&started, Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
        // An app started from the Dock has a short PATH: the shell's has
        // the agent.
        let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into());
        if let Some(p) = crate::agenttask::login_path(Path::new(&shell)) {
            started = cmd.env("PATH", search_path(p)).spawn();
        }
    }
    let mut child = started.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!("{} is not installed (not in PATH)", argv[0])
        } else {
            format!("{}: {e}", argv[0])
        }
    })?;
    let stdin = child.stdin.take();
    let (out, err) = (child.stdout.take(), child.stderr.take());
    // The last things it printed say why it ended.
    let errors = std::thread::spawn(move || {
        let mut last = Vec::new();
        if let Some(mut e) = err {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = e.read(&mut buf) {
                last.extend_from_slice(&buf[..n]);
                let extra = last.len().saturating_sub(4096);
                last.drain(..extra);
            }
        }
        String::from_utf8_lossy(&last).trim().to_string()
    });
    let tx = tx.clone();
    std::thread::spawn(move || {
        if let Some(out) = out {
            for line in BufReader::new(out).split(b'\n') {
                let Ok(line) = line else { break };
                if let Ok(v) = serde_json::from_slice(&line)
                    && tx.send(Event::Line(run, v)).is_err()
                {
                    return;
                }
            }
        }
        let why = errors.join().unwrap_or_default();
        let _ = tx.send(Event::Ended(run, why));
    });
    Ok(Agent { run, child, stdin })
}

/// How the agent starts again in the same chat.
#[derive(Clone, Debug, PartialEq)]
enum Again {
    /// With a new session.
    New,
    /// With this one, where it was.
    Same(String),
    /// With a copy: the person went back.
    Copy(Origin),
}

/// Everything about the chat that doesn't need a process or a terminal.
struct Session {
    agent: String,
    chat: Chat,
    adapter: Box<dyn Adapter>,
    ready: bool,
    /// Stop was pressed: queued messages wait for the person.
    hold: bool,
    /// What is sent now answers a question: the others stay open.
    answering: bool,
    counter: u64,
    /// Changes not sent to the terminal yet.
    out: Vec<Op>,
    /// Lines for the agent.
    lines: Vec<Value>,
    restart: Option<Again>,
    /// A copy of another chat nobody wrote in yet: the first message
    /// gives it its name.
    copied: bool,
    /// The agent is told that name when it has something to name.
    names_it: bool,
    exit: bool,
    fatal: Option<String>,
    /// Its program was ended because nobody needed it (`rest`): the next
    /// message starts it again.
    resting: bool,
    /// Since when there is nothing to do.
    idle: Option<Instant>,
    /// What it is told as soon as it runs again.
    waiting: Vec<Input>,
    /// Something was done here: a session that was only loaded has news
    /// for nobody.
    worked: bool,
    /// Settings from the command line, until the agent said which it has.
    wanted: Vec<(String, String)>,
    /// Plan limits that came with an answer, for the usage bar.
    usage: Option<crate::usage::Usage>,
    /// The turn just ended at the usage limit, which resets then.
    limited: Option<u64>,
    /// What turns used that isn't written down yet.
    spent: Vec<Vec<Used>>,
    files: Files,
}

impl Session {
    /// A chat with a profile's agent.
    fn of(p: &Profile, start: Start) -> Option<Session> {
        let mut s = Session::new(&p.agent, start)?;
        if p.id != p.agent {
            s.chat.profile = p.id.clone();
        }
        s.chat.name = p.name.clone();
        Some(s)
    }

    fn new(agent: &str, start: Start) -> Option<Session> {
        let wanted = start.settings.clone();
        let session = start.resume.clone().unwrap_or_default();
        let copied = start.copy.is_some() && !start.shown;
        let mut chat = Chat {
            agent: agent.to_string(),
            name: crate::agents::display_name(agent),
            cwd: start.cwd.clone(),
            ..Chat::default()
        };
        match start.copy.clone() {
            Some(at) => chat.origin = Some(Origin { session, at }),
            None => chat.session = session,
        }
        Some(Session {
            agent: agent.to_string(),
            adapter: super::adapter(agent, start)?,
            chat,
            ready: false,
            hold: false,
            answering: false,
            counter: 0,
            out: Vec::new(),
            lines: Vec::new(),
            restart: None,
            copied,
            names_it: false,
            exit: false,
            fatal: None,
            resting: false,
            idle: None,
            waiting: Vec::new(),
            worked: false,
            wanted,
            usage: None,
            limited: None,
            spent: Vec::new(),
            files: Files::default(),
        })
    }

    fn op(&mut self, op: Op) {
        self.chat.apply(op.clone());
        self.out.push(op);
    }

    fn set(&mut self, p: Patch) {
        self.op(Op::Set(Box::new(p)));
    }

    fn notice(&mut self, text: impl Into<String>, error: bool) {
        let id = self.fresh("h");
        self.op(Op::Put {
            item: Item::new(
                id,
                Kind::Notice {
                    text: text.into(),
                    error,
                },
            ),
        });
    }

    fn fresh(&mut self, prefix: &str) -> String {
        self.counter += 1;
        format!("{prefix}-{}-{}", now_ms(), self.counter)
    }

    /// Runs `f` on the adapter and takes over what it wants done.
    fn with(&mut self, f: impl FnOnce(&mut dyn Adapter, &mut Out)) {
        let mut out = Out::default();
        f(self.adapter.as_mut(), &mut out);
        for op in out.ops {
            self.op(op);
        }
        self.lines.extend(out.lines);
        if let Some(e) = out.fatal {
            self.fatal = Some(e);
        }
        if out.usage.is_some() {
            self.usage = out.usage;
        }
        if out.limit.is_some() {
            self.limited = out.limit;
        }
        self.spent.extend(out.used);
        if out.ready {
            self.ready = true;
            self.mark_copy();
            self.check_wanted();
            self.recall();
        }
        let works = self.ready && self.chat.state == State::Working;
        self.worked |= works;
        if works && self.files.turn.is_none() {
            // It goes on by itself (something it waited for is there).
            self.keep_files();
        }
        if let Some(text) = out.later {
            self.enqueue(text, Vec::new(), true);
        }
        if out.turn_over {
            self.settle();
            self.turn_over();
            if std::mem::take(&mut self.names_it) {
                let mut named = Out::default();
                self.adapter.rename(&self.chat.title, &mut named);
                self.lines.extend(named.lines);
            }
        }
        if out.turn_over || out.ready {
            self.go_on();
        }
        if out.ready {
            for i in std::mem::take(&mut self.waiting) {
                self.input(i);
            }
        }
    }

    /// Whether nobody would miss the agent's program: nothing runs, waits
    /// or is planned, and the conversation is saved.
    fn could_rest(&self) -> bool {
        let c = &self.chat;
        let calm = self.ready && c.state == State::Idle && !c.limit.hit;
        let nothing = c.queue.is_empty() && c.tasks.is_empty() && c.asking().is_none();
        let files = self.files.turn.is_none() && !self.files.busy && !self.files.going_back;
        let planned = |i: &Item| matches!(&i.kind, Kind::Tool(t) if tools::plans_ahead(&t.name));
        let saved = c.origin.is_none() && self.adapter.comes_back();
        calm && nothing && files && saved && !c.items.iter().any(planned)
    }

    /// How long until the agent's program should end because nothing
    /// happened for `after`; none left = now.
    fn rests_in(&mut self, after: Option<Duration>) -> Option<Duration> {
        if !self.could_rest() {
            self.idle = None;
            return None;
        }
        let since = *self.idle.get_or_insert_with(Instant::now);
        Some(after?.saturating_sub(since.elapsed()))
    }

    /// Its program ends; the chat looks as before.
    fn rest(&mut self) {
        self.ready = false;
        self.resting = true;
        self.idle = None;
    }

    /// Everything of the copied chat is there: says that it is one.
    fn mark_copy(&mut self) {
        if !self.copied {
            return;
        }
        let first = self.chat.items.iter().find_map(|i| match &i.kind {
            Kind::User { text, .. } => Some(title_of(text)),
            _ => None,
        });
        let of = match self.chat.title.is_empty() {
            true => first.unwrap_or_else(|| "a conversation".into()),
            false => self.chat.title.clone(),
        };
        self.set(Patch {
            title: Some(format!("Copy of {of}")),
            ..Patch::default()
        });
        self.notice("A copy from here on", false);
    }

    /// Says which of the settings it was started with don't exist.
    fn check_wanted(&mut self) {
        for (id, value) in std::mem::take(&mut self.wanted) {
            let Some(s) = self.chat.setting(&id) else {
                continue;
            };
            if s.choices.is_empty() || s.choices.iter().any(|c| c.id == value) {
                continue;
            }
            let there: Vec<&str> = s.choices.iter().map(|c| c.id.as_str()).collect();
            let text = format!("No {id} called {value}: {}", there.join(", "));
            self.notice(text, true);
        }
    }

    /// Nothing is still being written when a turn is over, also where the
    /// agent's protocol doesn't say so.
    fn settle(&mut self) {
        let open: Vec<(String, u64)> = self
            .chat
            .items
            .iter()
            .filter_map(|i| match i.kind {
                Kind::Text { live: true, .. } => Some((i.id.clone(), 0)),
                Kind::Thought { live: true, ms, .. } => Some((i.id.clone(), ms)),
                _ => None,
            })
            .collect();
        for (id, ms) in open {
            self.op(Op::Done { id, ms });
        }
    }

    /// The turn is over (or the agent is ready): the next queued message.
    fn go_on(&mut self) {
        let limited = self.limited.is_some() || self.chat.limit.hit;
        let waits = self.hold || limited || self.files.going_back;
        if waits || !self.ready || self.chat.queue.is_empty() {
            return;
        }
        let mut queue = self.chat.queue.clone();
        let next = queue.remove(0);
        self.set(Patch {
            queue: Some(queue),
            ..Patch::default()
        });
        self.begin(&next.text, &next.images);
    }

    /// The turn ended at the usage limit: queued messages wait, and with
    /// `auto` the chat goes on when it resets.
    fn wait_for_reset(&mut self, resets: u64, auto: bool, now: u64) {
        let resets = match resets {
            // It should be over: the clocks differ. Try again, for an hour.
            r if r <= now && r + 60 * MINUTE > now => now + 5 * MINUTE,
            r if r > now && r - now <= LONGEST_WAIT => r,
            _ => 0,
        };
        self.set(Patch {
            limit: Some(Limit {
                hit: true,
                resets,
                auto: auto && resets > 0,
                with: String::new(),
            }),
            ..Patch::default()
        });
    }

    /// Goes on when the limit has reset. Returns how long until something
    /// is to be done; never long, because time asleep isn't waited for.
    fn tick(&mut self, now: u64) -> Duration {
        let l = &self.chat.limit;
        if !l.hit || !l.auto {
            return Duration::from_secs(3600);
        }
        let left = (l.resets + RESET_SLACK).saturating_sub(now);
        if left == 0 {
            self.go_on_after_limit();
        }
        Duration::from_millis(left.min(MINUTE))
    }

    fn go_on_after_limit(&mut self) {
        if !self.chat.limit.hit {
            return;
        }
        if self.chat.state == State::Idle && self.ready {
            self.begin(GO_ON, &[]);
            return;
        }
        // Its program ended meanwhile.
        self.set(Patch {
            limit: Some(Limit::default()),
            ..Patch::default()
        });
        self.enqueue(GO_ON.into(), Vec::new(), true);
        if self.chat.state == State::Ended {
            self.start_again();
        }
    }

    /// Takes back the questions the agent asked while working on: they
    /// have an answer, or the person went on without one.
    fn let_go(&mut self) {
        let items = self.chat.items.iter();
        let open = items.filter(|i| matches!(&i.kind, Kind::Ask { ask, .. } if ask.meanwhile()));
        let ids: Vec<String> = open.map(|i| i.id.clone()).collect();
        for id in ids {
            self.op(Op::Remove { id });
        }
    }

    /// The answer to a question the agent didn't wait for: a message that
    /// quotes it, as Codex's own clients do. Without one it is just gone.
    fn answer_meanwhile(&mut self, questions: &[Question], a: &Answer) {
        self.op(Op::Remove { id: a.id.clone() });
        let said = questions.iter().filter_map(|q| {
            let (_, picked) = a.answers.iter().find(|(id, _)| *id == q.id)?;
            let picked = picked.join(", ");
            let line = q.text.split_whitespace().collect::<Vec<_>>().join(" ");
            (!picked.trim().is_empty()).then(|| format!("> {line}\n\n{picked}"))
        });
        let text = said.collect::<Vec<_>>().join("\n\n");
        self.answering = true;
        self.send(&text, Vec::new(), true);
        self.answering = false;
    }

    fn put_user(&mut self, text: &str, images: &[String], steer: bool) {
        if !self.answering {
            self.let_go();
        }
        let id = self.fresh("u");
        self.op(Op::Put {
            item: Item::new(
                id,
                Kind::User {
                    text: text.to_string(),
                    images: images.to_vec(),
                    at: now_ms(),
                    steer,
                },
            ),
        });
    }

    /// Starts a turn.
    fn begin(&mut self, text: &str, images: &[String]) {
        self.hold = false;
        self.keep_files();
        self.files.held = self.files.turn.is_some();
        let text = &self.with_undone(text);
        self.put_user(text, images, false);
        if (self.chat.title.is_empty() || self.copied) && !text.starts_with('/') {
            self.set(Patch {
                title: Some(title_of(text)),
                ..Patch::default()
            });
            self.names_it = std::mem::take(&mut self.copied);
        }
        self.set(Patch {
            state: Some(State::Working),
            since: Some(now_ms()),
            activity: Some(String::new()),
            limit: self.chat.limit.hit.then(Limit::default),
            ..Patch::default()
        });
        self.with(|a, out| a.send(text, images, false, out));
    }

    fn enqueue(&mut self, text: String, images: Vec<String>, first: bool) {
        let id = self.fresh("q");
        let mut queue = self.chat.queue.clone();
        let at = if first { 0 } else { queue.len() };
        queue.insert(at, Queued { id, text, images });
        self.set(Patch {
            queue: Some(queue),
            ..Patch::default()
        });
    }

    fn send(&mut self, text: &str, images: Vec<String>, steer: bool) {
        let text = text.trim().to_string();
        if text.is_empty() && images.is_empty() {
            return;
        }
        if images.is_empty() && self.own_command(&text) {
            return;
        }
        match self.chat.state {
            State::Ended => {
                self.start_again();
                self.enqueue(text, images, false);
            }
            State::Idle if self.ready && !self.files.going_back => self.begin(&text, &images),
            State::Idle if self.resting => {
                self.start_again();
                self.enqueue(text, images, false);
            }
            State::Working if steer => self.steer_turn(&text, images),
            _ => self.enqueue(text, images, false),
        }
    }

    /// Its program ended: starts it where it was.
    fn start_again(&mut self) {
        let id = self.chat.session.clone();
        self.resting = false;
        // A session nobody wrote in was never saved.
        let said = |i: &Item| matches!(i.kind, Kind::User { .. });
        let new = id.is_empty() || !self.chat.items.iter().any(said);
        self.restart = Some(match (&self.chat.origin, new) {
            (Some(o), _) => Again::Copy(o.clone()),
            (None, true) => Again::New,
            (None, false) => Again::Same(id),
        });
    }

    /// `text` instead of the earlier message `id`: the conversation goes
    /// on from before that one. In a copy, so nothing is lost: the agent
    /// keeps the old one. `files`: what was done to them since goes, too.
    fn rewrite(&mut self, id: &str, text: &str, images: Vec<String>, files: bool) {
        let text = text.trim();
        if text.is_empty() && images.is_empty() {
            return;
        }
        let (keep, point) = match self.chat.back_to(id) {
            Ok(x) => x,
            Err(e) => return self.notice(e, true),
        };
        self.restart = Some(match point {
            Some(at) => Again::Copy(Origin {
                session: self.chat.source().to_string(),
                at,
            }),
            None => Again::New,
        });
        let steps = self.chat.done_since(keep);
        let steps: Vec<_> = steps.iter().map(|(s, _)| (*s).clone()).collect();
        if files && !steps.is_empty() && !self.files.gone {
            self.files.going_back = true;
            self.files.jobs.push(Job::Back(steps));
        }
        self.chat.items.truncate(keep);
        self.chat.limit = Limit::default();
        self.enqueue(text.to_string(), images, true);
    }

    /// A message for the running turn: into it where the agent can, else
    /// the turn stops and the message is next.
    fn steer_turn(&mut self, text: &str, images: Vec<String>) {
        self.hold = false;
        if self.chat.steers {
            self.put_user(text, &images, true);
            self.with(|a, out| a.send(text, &images, true, out));
        } else {
            self.enqueue(text.to_string(), images, true);
            self.with(|a, out| a.stop(out));
        }
    }

    /// Commands the chat does itself.
    fn own_command(&mut self, text: &str) -> bool {
        let (name, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let rest = rest.trim();
        match name {
            "/clear" | "/new" => self.clear(),
            "/exit" | "/quit" => self.exit = true,
            // The window does them; here they were typed by something else.
            "/fork" | "/branch" | "/side" | "/btw" | "/rewind" => {
                self.notice(format!("{name} works from the chat's own composer"), true);
            }
            "/compact" if rest.is_empty() => self.compact(),
            "/rename" if !rest.is_empty() => self.rename(rest),
            "/plan" if rest.is_empty() && self.has_choice("mode", "plan") => {
                self.change("mode", "plan");
            }
            "/model" | "/effort" if !rest.is_empty() => {
                let id = &name[1..];
                let want = rest.to_lowercase();
                let found = self.chat.setting(id).and_then(|s| {
                    s.choices
                        .iter()
                        .find(|c| c.id == rest || c.label.to_lowercase() == want)
                        .or_else(|| {
                            s.choices
                                .iter()
                                .find(|c| c.label.to_lowercase().contains(&want))
                        })
                        .map(|c| c.id.clone())
                });
                match found {
                    Some(v) => self.change(id, &v),
                    None => self.notice(format!("No {id} called {rest}"), true),
                }
            }
            _ => return false,
        }
        true
    }

    fn has_choice(&self, id: &str, value: &str) -> bool {
        self.chat
            .setting(id)
            .is_some_and(|s| s.choices.iter().any(|c| c.id == value))
    }

    fn change(&mut self, id: &str, value: &str) {
        self.with(|a, out| a.set(id, value, out));
    }

    fn clear(&mut self) {
        self.restart = Some(Again::New);
    }

    fn compact(&mut self) {
        if self.chat.state != State::Idle {
            self.notice("Compact when the turn is over", true);
            return;
        }
        if self.resting {
            self.start_again();
            self.waiting.push(Input::Compact);
            return;
        }
        self.set(Patch {
            state: Some(State::Working),
            since: Some(now_ms()),
            activity: Some("Compacting".into()),
            ..Patch::default()
        });
        self.with(|a, out| a.compact(out));
    }

    fn rename(&mut self, title: &str) {
        self.set(Patch {
            title: Some(title.to_string()),
            ..Patch::default()
        });
        if self.resting {
            let title = title.to_string();
            self.waiting.push(Input::Rename { title });
            return;
        }
        self.with(|a, out| a.rename(title, out));
    }

    fn stop(&mut self) {
        if self.chat.state == State::Working {
            self.hold = true;
            self.let_go();
            self.with(|a, out| a.stop(out));
        } else {
            self.after_limit(false);
        }
    }

    /// Whether to go on by itself when the usage limit resets.
    fn after_limit(&mut self, auto: bool) {
        let l = self.chat.limit.clone();
        let may = l.with.is_empty() || !auto;
        if l.hit && l.resets > 0 && l.auto != auto && may {
            self.set(Patch {
                limit: Some(Limit { auto, ..l }),
                ..Patch::default()
            });
        }
    }

    /// Another chat goes on with the work: this one stays as it is and does
    /// nothing by itself, and what went over isn't sent here as well.
    fn went_on(&mut self, with: String, gone: &[String]) {
        if !self.chat.limit.hit {
            return;
        }
        let mut queue = self.chat.queue.clone();
        queue.retain(|q| !gone.contains(&q.id));
        self.set(Patch {
            queue: Some(queue),
            limit: Some(Limit {
                auto: false,
                with,
                ..self.chat.limit.clone()
            }),
            ..Patch::default()
        });
    }

    fn input(&mut self, i: Input) {
        match i {
            Input::Hello => {}
            Input::Send {
                text,
                images,
                steer,
            } => self.send(&text, images, steer),
            Input::Rewrite {
                id,
                text,
                images,
                files,
            } => self.rewrite(&id, &text, images, files),
            Input::Undo { id, undo } => self.undo(&id, undo),
            Input::Stop => self.stop(),
            Input::Answer {
                id,
                choice,
                note,
                answers,
            } => {
                let a = Answer {
                    id,
                    choice,
                    note,
                    answers,
                };
                let item = self.chat.items.iter().find(|i| i.id == a.id);
                match item.map(|i| &i.kind) {
                    Some(Kind::Ask {
                        ask:
                            Ask::Questions {
                                questions,
                                meanwhile: true,
                            },
                        ..
                    }) => self.answer_meanwhile(&questions.clone(), &a),
                    _ => self.with(|x, out| x.answer(&a, out)),
                }
            }
            Input::Set { id, value } => self.change(&id, &value),
            Input::Unqueue { id } => {
                let mut queue = self.chat.queue.clone();
                queue.retain(|q| q.id != id);
                self.set(Patch {
                    queue: Some(queue),
                    ..Patch::default()
                });
            }
            Input::SteerQueued { id } => {
                let mut queue = self.chat.queue.clone();
                let Some(at) = queue.iter().position(|q| q.id == id) else {
                    return;
                };
                let q = queue.remove(at);
                self.set(Patch {
                    queue: Some(queue),
                    ..Patch::default()
                });
                self.send(&q.text, q.images, true);
            }
            Input::MoveQueued { id, to } => {
                let mut queue = self.chat.queue.clone();
                let Some(at) = queue.iter().position(|q| q.id == id) else {
                    return;
                };
                let q = queue.remove(at);
                queue.insert(to.min(queue.len()), q);
                self.set(Patch {
                    queue: Some(queue),
                    ..Patch::default()
                });
            }
            Input::GoOn => self.go_on_after_limit(),
            Input::AfterLimit { auto } => self.after_limit(auto),
            Input::WentOn { with, queue } => self.went_on(with, &queue),
            Input::StopTask { id } => self.with(|a, out| a.stop_task(&id, out)),
            Input::Clear => self.clear(),
            Input::Compact => self.compact(),
            Input::Rename { title } => self.rename(&title),
            Input::Draft { draft } => {
                let mut given = self.chat.given.clone();
                given.retain(|g| g.n > draft.seen);
                self.set(Patch {
                    draft: Some(draft),
                    given: Some(given),
                    ..Patch::default()
                });
            }
            Input::Give { text } => {
                let mut given = self.chat.given.clone();
                let n = given.last().map_or(self.chat.draft.seen, |g| g.n) + 1;
                given.push(Given { n, text });
                self.set(Patch {
                    given: Some(given),
                    ..Patch::default()
                });
            }
        }
    }

    // ---- the files of the turns (`files.rs`) ----

    /// A turn starts: the files are kept as they are.
    fn keep_files(&mut self) {
        if self.files.gone {
            return;
        }
        let id = self.fresh("t");
        self.files.jobs.push(Job::Before(id.clone()));
        self.files.turn = Some(files::Turn {
            id,
            from: self.chat.items.len(),
            kept: false,
        });
    }

    fn turn_over(&mut self) {
        self.files.held = false;
        let Some(t) = self.files.turn.take().filter(|t| t.kept) else {
            return;
        };
        let items = self.chat.items.get(t.from..).unwrap_or_default();
        let end = items.iter().rev().find_map(|i| match &i.kind {
            Kind::End { point, .. } => Some((i.id.clone(), point.clone())),
            _ => None,
        });
        let Some((end, point)) = end else { return };
        let own = tools::merged(items).into_iter().map(|d| d.path).collect();
        self.files.jobs.push(Job::After {
            turn: t.id,
            end,
            point,
            own,
        });
    }

    /// What earlier turns of a loaded session did, if it was written down.
    fn recall(&mut self) {
        let points = self.chat.items.iter().filter_map(|i| match &i.kind {
            Kind::End {
                point,
                changes: None,
                ..
            } if !point.is_empty() => Some(point.clone()),
            _ => None,
        });
        let points: Vec<String> = points.collect();
        if !points.is_empty() && !self.files.gone {
            self.files.jobs.push(Job::Recall(points));
        }
    }

    fn put_changes(&mut self, id: &str, new: Box<Changes>) {
        let found = self.chat.items.iter().find(|i| i.id == id);
        let Some(mut item) = found.cloned() else {
            return;
        };
        match &mut item.kind {
            Kind::End { changes, .. } => *changes = Some(new),
            Kind::Back(c) => *c = new,
            _ => return,
        }
        self.op(Op::Put { item });
    }

    fn undo(&mut self, id: &str, undo: bool) {
        if self.files.busy {
            return;
        }
        if !matches!(self.chat.state, State::Idle | State::Ended) || self.files.going_back {
            return self.notice("Stop the turn first", true);
        }
        let item = self.chat.items.iter().find(|i| i.id == id);
        let Some((item, c)) = item.and_then(|i| Some((i, i.changes()?))) else {
            return;
        };
        // A second click on the same button.
        if c.undone.is_some() == undo || self.files.gone {
            return;
        }
        let point = match &item.kind {
            Kind::End { point, .. } => point.clone(),
            _ => String::new(),
        };
        let changes = Box::new(c.clone());
        self.files.jobs.push(Job::Undo {
            id: id.to_string(),
            point,
            changes,
        });
        self.files.busy = true;
    }

    /// `text`, with what was undone since the agent did it: else it would
    /// go on as if its changes were there.
    fn with_undone(&mut self, text: &str) -> String {
        // A command has to stay one; the next message says it.
        if text.starts_with('/') {
            return text.to_string();
        }
        let (mut undone, mut redone) = (Vec::new(), Vec::new());
        let mut news = Vec::new();
        for i in &self.chat.items {
            let Kind::End {
                changes: Some(c),
                point,
                ..
            } = &i.kind
            else {
                continue;
            };
            if c.undone.is_some() == c.told {
                continue;
            }
            let list = if c.told { &mut redone } else { &mut undone };
            let stays = |p: &str| c.left.iter().any(|(l, _)| l == p);
            let files = c.files.iter().map(|d| &d.path).filter(|p| !stays(p));
            for f in files {
                if !list.contains(f) {
                    list.push(f.clone());
                }
            }
            if c.more > 0 {
                list.push(format!("and {} more", c.more));
            }
            let mut c = c.clone();
            c.told = !c.told;
            news.push((i.id.clone(), point.clone(), c));
        }
        for (id, point, c) in news {
            self.files.jobs.push(Job::Write(point, c.clone()));
            self.put_changes(&id, c);
        }
        let list = |name: &str, what: &str, files: &[String]| Piece {
            name: name.to_string(),
            text: format!("{what}\n{}", files.join("\n")),
        };
        let mut pieces = Vec::new();
        if !undone.is_empty() {
            let what = "I undid what you had changed in these files:";
            pieces.push(list("Undone changes", what, &undone));
        }
        if !redone.is_empty() {
            let what = "Your changes to these files are there again:";
            pieces.push(list("Changes again", what, &redone));
        }
        match pieces.is_empty() {
            true => text.to_string(),
            false => said::joined(&pieces, text),
        }
    }

    /// Something the thread did.
    fn kept(&mut self, done: Done) {
        match done {
            Done::Before(id, kept) => {
                let Some(t) = &mut self.files.turn else {
                    return;
                };
                if t.id != id {
                    return;
                }
                // Too late if something may have changed files by now.
                let items = self.chat.items.get(t.from..).unwrap_or_default();
                let harmless = |k: ToolKind| {
                    use ToolKind::{List, Plan, Read, Search, Web};
                    matches!(k, Read | Search | List | Web | Plan)
                };
                let late = |i: &Item| matches!(&i.kind, Kind::Tool(t) if !harmless(t.kind));
                t.kept = kept && !items.iter().any(late);
                self.files.held = false;
            }
            Done::After(end, changes) => self.put_changes(&end, changes),
            Done::Undo(id, result) => {
                self.files.busy = false;
                match result {
                    Ok(c) => self.put_changes(&id, c),
                    Err(e) => self.notice(format!("Nothing was changed: {e}"), true),
                }
            }
            Done::Back(result) => {
                self.files.going_back = false;
                match result {
                    Ok(c) if c.is_empty() && c.left.is_empty() => {}
                    Ok(c) => {
                        let id = self.fresh("b");
                        self.op(Op::Put {
                            item: Item::new(id, Kind::Back(c)),
                        });
                    }
                    Err(e) => {
                        // Better the person decides than an agent that
                        // finds other files than it should.
                        self.hold = true;
                        let text = format!("The files didn't go back: {e}. Your message waits.");
                        self.notice(text, true);
                    }
                }
                self.go_on();
            }
            Done::Recall(all) => {
                for (at, changes) in all {
                    let ends = |i: &&Item| matches!(&i.kind, Kind::End { point, changes: None, .. } if *point == at);
                    let id = self.chat.items.iter().find(ends).map(|i| i.id.clone());
                    if let Some(id) = id {
                        self.put_changes(&id, Box::new(changes));
                    }
                }
            }
            Done::Gone => {
                self.files = Files {
                    gone: true,
                    ..Files::default()
                };
                self.go_on();
            }
        }
    }

    /// Plain typing: `ring send`, another agent, a terminal without chats.
    fn typed(&mut self, t: Typed) {
        let asking = self
            .chat
            .asking()
            .map(|(id, a)| (id.to_string(), a.clone()));
        match (t, asking) {
            (Typed::Input(i), _) => self.input(i),
            (Typed::Enter, Some((id, _))) => self.input(Input::Answer {
                id,
                choice: "allow".into(),
                note: String::new(),
                answers: Vec::new(),
            }),
            (Typed::Esc | Typed::Interrupt, Some((id, _))) => self.input(Input::Answer {
                id,
                choice: String::new(),
                note: String::new(),
                answers: Vec::new(),
            }),
            (Typed::Line(l), Some((id, Ask::Questions { questions, .. }))) => {
                // One line answers the first question.
                let answers = questions
                    .first()
                    .map(|q| {
                        let n = l.trim().parse::<usize>().ok();
                        let pick = n.and_then(|n| q.choices.get(n.wrapping_sub(1)));
                        let v = pick.map_or(l.trim().to_string(), |c| c.id.clone());
                        (q.id.clone(), vec![v])
                    })
                    .into_iter()
                    .collect();
                self.input(Input::Answer {
                    id,
                    choice: String::new(),
                    note: String::new(),
                    answers,
                });
            }
            (Typed::Line(l), _) => self.send(&l, Vec::new(), false),
            (Typed::Esc | Typed::Interrupt, None) => self.stop(),
            (Typed::Eof, _) => self.exit = true,
            (Typed::Enter | Typed::Echo(_), _) => {}
        }
    }

    fn ended(&mut self, why: &str) {
        self.ready = false;
        let text = match (self.fatal.take(), why.is_empty()) {
            (Some(f), true) => f,
            (Some(f), false) => format!("{f}\n{why}"),
            (None, true) => format!("{} ended", self.chat.name),
            (None, false) => format!("{} ended\n{why}", self.chat.name),
        };
        self.notice(text, true);
        self.let_go();
        // Nothing runs or waits any more.
        let open: Vec<Item> = self
            .chat
            .items
            .iter()
            .filter(|i| {
                matches!(&i.kind, Kind::Tool(t) if t.status == Status::Running)
                    || matches!(&i.kind, Kind::Ask { answer: None, .. })
            })
            .cloned()
            .collect();
        for mut i in open {
            match &mut i.kind {
                Kind::Tool(t) => t.status = Status::Stopped,
                Kind::Ask {
                    answer, refused, ..
                } => {
                    *answer = Some("Stopped".into());
                    *refused = true;
                }
                _ => {}
            }
            self.op(Op::Put { item: i });
        }
        self.set(Patch {
            state: Some(State::Ended),
            activity: Some(String::new()),
            tasks: Some(Vec::new()),
            ..Patch::default()
        });
    }

    /// What `ring status` would say: (state, kind, message).
    fn status(&self) -> (&'static str, &'static str, String) {
        let working = self.chat.state == State::Working;
        // One it didn't wait for doesn't hide that the turn is over.
        let asking = self.chat.asking().filter(|a| working || !a.1.meanwhile());
        if let Some((_, ask)) = asking {
            return match ask {
                Ask::Permission {
                    title,
                    target,
                    kind,
                    ..
                } => {
                    // "Bash: npm test" is what the safe list reads.
                    let msg = match kind {
                        super::model::ToolKind::Run => format!("Bash: {target}"),
                        _ => format!("{title} {target}"),
                    };
                    ("blocked", "permission", msg)
                }
                Ask::Questions { questions, .. } => (
                    "blocked",
                    "question",
                    questions
                        .first()
                        .map(|q| q.text.clone())
                        .unwrap_or_default(),
                ),
                Ask::Plan { .. } => ("blocked", "question", "Has a plan to approve".into()),
            };
        }
        match self.chat.state {
            State::Working => ("working", "", String::new()),
            State::Ended => ("error", "", format!("{} ended", self.chat.name)),
            State::Starting => ("idle", "", String::new()),
            State::Idle if self.chat.limit.hit => {
                // It needs nobody when it goes on by itself.
                let l = &self.chat.limit;
                let state = match l.with.is_empty() {
                    true => ["error", "working"][usize::from(l.auto)],
                    false => "idle",
                };
                (state, "limit", l.words(now_ms()))
            }
            State::Idle if !self.worked => ("idle", "", String::new()),
            State::Idle => {
                let last = self.chat.items.iter().rev().find_map(|i| match &i.kind {
                    Kind::End { status, .. } => Some(*status),
                    _ => None,
                });
                match last {
                    Some(Status::Done) => {
                        let text = self.chat.last_text().unwrap_or("");
                        let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                        let line: String = line.replace(['*', '`', '#'], "");
                        ("done", "", line.trim().chars().take(160).collect())
                    }
                    Some(Status::Failed) => ("error", "", "The turn failed".into()),
                    _ => ("idle", "", String::new()),
                }
            }
        }
    }
}

/// The chat as plain text: what `ring read` sees, and all of it in a
/// terminal that doesn't draw chats.
#[derive(Default)]
struct Plain {
    printed: HashSet<String>,
    limit: Limit,
}

impl Plain {
    /// Text of the items that are complete and not printed yet.
    fn news(&mut self, chat: &Chat) -> String {
        let mut out = String::new();
        for i in &chat.items {
            let ready = match &i.kind {
                Kind::Text { live, .. } => !live,
                Kind::Tool(t) => t.status != Status::Running,
                Kind::Thought { .. } => false,
                _ => true,
            };
            // A question is printed when asked and when answered.
            let key = match &i.kind {
                Kind::Ask {
                    answer: Some(_), ..
                } => format!("{}+", i.id),
                _ => i.id.clone(),
            };
            if !ready || !self.printed.insert(key) {
                continue;
            }
            let text = match &i.kind {
                Kind::User { text, .. } => format!("\n> {text}\n"),
                Kind::Text { text, .. } => format!("\n{}\n", text.trim_end()),
                Kind::Tool(t) => {
                    let failed = match t.status {
                        Status::Failed => " (failed)",
                        Status::Stopped => " (stopped)",
                        _ => "",
                    };
                    let verb = tools::verb(t);
                    let verb = if verb.is_empty() { &t.name } else { verb };
                    format!("  - {verb} {}{failed}\n", first_line(&t.target))
                }
                Kind::Ask {
                    answer: Some(a), ..
                } => format!("  {a}\n"),
                Kind::Ask { ask, .. } => match ask {
                    Ask::Permission { title, target, .. } => {
                        format!("\n? {title} {target}\n  Enter: allow · Esc: refuse\n")
                    }
                    Ask::Plan { text, .. } => {
                        format!("\n{text}\n\n? Start?\n  Enter: start · Esc: keep planning\n")
                    }
                    Ask::Questions { questions, .. } => questions
                        .iter()
                        .map(|q| {
                            let list = q.choices.iter().enumerate();
                            let list: String = list
                                .map(|(n, c)| format!("  {}. {}\n", n + 1, c.label))
                                .collect();
                            format!("\n? {}\n{list}", q.text)
                        })
                        .collect(),
                },
                Kind::Notice { text, .. } => format!("  {text}\n"),
                Kind::Back(c) => format!("  {}\n", c.words()),
                Kind::Thought { .. } | Kind::End { .. } => continue,
            };
            out.push_str(&clean(&text));
        }
        if self.limit != chat.limit {
            self.limit = chat.limit.clone();
            if self.limit.hit {
                out.push_str(&format!("  {}\n", self.limit.words(now_ms())));
            }
        }
        out.replace('\n', "\r\n")
    }
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or("")
}

/// Without control characters: an agent's text must not steer the
/// terminal.
fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .collect()
}

/// OSC 7501 and the title, when they changed.
#[derive(Default)]
struct Report {
    status: Option<(&'static str, &'static str, String)>,
    title: String,
}

impl Report {
    fn news(&mut self, s: &Session) -> String {
        let mut out = String::new();
        let now = s.status();
        if self.status.as_ref() != Some(&now) {
            let b64 = |t: &str| crate::engine::grid::base64_encode(t.as_bytes());
            out.push_str(&format!("\x1b]7501;state={}:app={}", now.0, s.agent));
            let id = &s.chat.session;
            let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
            if !id.is_empty() && id.chars().all(plain) {
                out.push_str(&format!(":session={id}"));
            }
            if !now.1.is_empty() {
                out.push_str(&format!(":kind={}", now.1));
            }
            if !now.2.is_empty() {
                let msg: String = now.2.chars().take(400).collect();
                out.push_str(&format!(":msg={}", b64(&msg)));
            }
            out.push_str("\x1b\\");
            self.status = Some(now);
        }
        let title = if s.chat.title.is_empty() {
            &s.chat.name
        } else {
            &s.chat.title
        };
        if *title != self.title {
            out.push_str(&format!("\x1b]2;{}\x1b\\", clean(title).replace('\n', " ")));
            self.title = title.clone();
        }
        out
    }
}

struct Args {
    profile: Profile,
    start: Start,
    prompt: String,
    images: Vec<String>,
}

fn parse(
    args: &[String],
    resolve: impl Fn(&str) -> Result<Profile, String>,
) -> Result<Args, String> {
    let mut agent = None;
    let mut start = Start {
        cwd: std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .to_string_lossy()
            .into_owned(),
        ..Start::default()
    };
    let (mut prompt, mut images) = (Vec::new(), Vec::new());
    let mut at = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{a} needs a value"))
        };
        match a.as_str() {
            "--resume" => start.resume = Some(value()?).filter(|v| !v.is_empty()),
            "--fork" => {
                start.resume = Some(value()?);
                start.copy = Some(String::new());
            }
            "--at" => at = Some(value()?),
            "--image" => images.push(value()?),
            "--read-only" => start.read_only = true,
            "--" => prompt.extend(it.by_ref().cloned()),
            "--model" | "--effort" | "--mode" => {
                let v = value()?;
                start.settings.push((a[2..].to_string(), v));
            }
            _ if a.starts_with("--") => return Err(format!("unknown option {a}")),
            _ if agent.is_none() => agent = Some(a.clone()),
            _ => prompt.push(a.clone()),
        }
    }
    let agent = agent.ok_or("which agent? ring chat claude")?;
    if start.copy.is_some() && start.resume.as_deref() == Some("") {
        return Err("--fork needs the id of a session (ring chat --list)".into());
    }
    match (at, &mut start.copy) {
        (Some(at), Some(copy)) => *copy = at,
        (Some(_), None) => return Err("--at goes with --fork".into()),
        _ => {}
    }
    let profile = resolve(&agent)?;
    if !super::supports(&profile.agent) {
        return Err(format!("{agent} has no chat (ring chat --help lists them)"));
    }
    if start.read_only {
        if !super::only_reads(&profile.agent) {
            return Err(format!("{agent} can't be held to only reading"));
        }
        if start.settings.iter().any(|(k, _)| k == "mode") {
            return Err("--read-only is a mode of its own: leave --mode out".into());
        }
        // They would come after ours.
        let allows = |a: &&String| a.contains("permission") || a.starts_with("--allow");
        if let Some(a) = profile.args.iter().find(allows) {
            return Err(format!("{agent} can't be held to only reading: it has {a}"));
        }
        let mode = match &*profile.agent {
            "codex" => "read",
            _ => "default",
        };
        start.settings.push(("mode".into(), mode.into()));
    }
    // What was said here comes before what the file says.
    for (id, value) in profile.settings() {
        if !start.settings.iter().any(|(k, _)| *k == id) {
            start.settings.push((id, value));
        }
    }
    Ok(Args {
        profile,
        start,
        prompt: prompt.join(" "),
        images,
    })
}

/// Asks the terminal whether it draws chats; what else was typed
/// meanwhile is returned too.
fn says_hello(rx: &Receiver<Event>, decoder: &mut Decoder) -> (bool, Vec<Typed>) {
    let mut out = std::io::stdout();
    // Every terminal answers the second question, so one that ignores the
    // first doesn't cost the whole wait.
    let _ = out.write_all(format!("{}\x1b[c", wire::QUERY).as_bytes());
    let _ = out.flush();
    let until = Instant::now() + HELLO;
    let mut rest = Vec::new();
    let mut raw = Vec::new();
    loop {
        let left = until.saturating_duration_since(Instant::now());
        let Ok(Event::Typed(b)) = rx.recv_timeout(left) else {
            return (false, rest);
        };
        raw.extend_from_slice(&b);
        for t in decoder.feed(&b, false) {
            match t {
                Typed::Input(Input::Hello) => return (true, rest),
                Typed::Echo(_) => {}
                t => rest.push(t),
            }
        }
        if raw.windows(3).any(|w| w == b"\x1b[?") && raw.ends_with(b"c") {
            return (false, rest);
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return i32::from(args.is_empty()) * 2;
    }
    if args.iter().any(|a| a == "--list") {
        return history::list_command(args);
    }
    let args = match parse(args, profiles::resolve) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("ring chat: {e}");
            return 2;
        }
    };
    let restore = match crate::editor::raw_mode() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("ring chat: {e}");
            return 1;
        }
    };
    let termios = restore.termios;
    // Its own end is written below: the editor's reset would clear more.
    std::mem::forget(restore);
    let code = talk(args);
    let mut out = std::io::stdout();
    let _ = out.write_all(&wire::encode(&Op::Close));
    let _ = out.write_all(b"\x1b[?2004l\x1b]7501;state=clear\x1b\\\r\n");
    let _ = out.flush();
    // SAFETY: restoring the attributes read at the start.
    unsafe {
        libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &termios);
    }
    code
}

/// `chat_idle_stop`: after how long without anything to do an agent's
/// program ends.
fn rest_setting() -> Option<Duration> {
    let minutes = crate::config::UserLayer::load().config.chat_idle_stop;
    (minutes > 0).then(|| Duration::from_secs(u64::from(minutes) * 60))
}

fn read_typing(tx: Sender<Event>) {
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 64 * 1024];
        let mut input = std::io::stdin().lock();
        loop {
            match input.read(&mut buf) {
                Ok(0) | Err(_) => {
                    let _ = tx.send(Event::Closed);
                    return;
                }
                Ok(n) => {
                    if tx.send(Event::Typed(buf[..n].to_vec())).is_err() {
                        return;
                    }
                }
            }
        }
    });
}

/// Where the agent's totals of a session stand before it goes on: Claude
/// Code left them in its file, of the others this chat knows the `cost`.
fn counted(args: &Args, resume: Option<&str>, cost: Option<f64>) -> Option<Vec<Used>> {
    let (of, id) = (&args.profile, resume?);
    if of.agent == "claude" {
        return history::counted(of, &args.start.cwd, id);
    }
    let cost = Some(cost?);
    Some(vec![Used {
        cost,
        ..Used::default()
    }])
}

/// Adds what the turns used to the history on this computer.
fn write_down(s: &mut Session, book: &mut Option<spending::Book>, args: &Args) {
    let turns = std::mem::take(&mut s.spent);
    if turns.is_empty() || !crate::config::UserLayer::load().config.spending_history {
        return;
    }
    let open = || spending::Book::open(crate::session::state_dir(), &args.profile, &s.chat.cwd);
    let book = book.get_or_insert_with(open);
    let at = (now_ms() / 1000) as i64;
    let mut wrote = Ok(());
    for used in turns {
        wrote = wrote.and(book.record(used, at));
    }
    if let Err(e) = wrote {
        s.notice(format!("Not in the spending history: {e}"), true);
    }
}

fn talk(args: Args) -> i32 {
    let (tx, rx) = channel();
    read_typing(tx.clone());
    let mut decoder = Decoder::default();
    let (drawn, early) = says_hello(&rx, &mut decoder);
    let mut stdout = std::io::stdout();
    if !drawn {
        let _ = stdout.write_all(
            b"This terminal can't draw chats (Ringmaster can): plain text.\r\n\
              Enter sends, Esc stops, /exit leaves.\r\n\x1b[?2004h",
        );
    }
    let mut run = 0;
    let cwd = args.start.cwd.clone();
    let mut wanted = args.start.settings.clone();
    let first = Start {
        run: 1,
        counted: counted(&args, args.start.resume.as_deref(), None),
        ..args.start.clone()
    };
    let Some(mut s) = Session::of(&args.profile, first) else {
        return 2;
    };
    if let Some(id) = &args.start.resume {
        let until = args.start.copy.as_deref().filter(|at| !at.is_empty());
        history::fill(&args.profile, &cwd, id, until, &mut s.chat);
        if args.start.copy.is_none() {
            s.chat.draft = drafts::load(&crate::session::state_dir(), id);
        }
    }
    s.send(&args.prompt, args.images.clone(), false);
    for t in early {
        s.typed(t);
    }
    let mut plain = Plain::default();
    let mut report = Report::default();
    let begin = |s: &mut Session, run: &mut u32| -> Option<Agent> {
        *run += 1;
        match launch(&args.profile, s.adapter.argv(), &cwd, *run, &tx) {
            Ok(a) => {
                s.with(|a, out| a.start(out));
                Some(a)
            }
            Err(e) => {
                s.ended(&e);
                None
            }
        }
    };
    let say = tx.clone();
    let keeper = files::start(
        crate::session::state_dir(),
        &cwd,
        files::Around::real(),
        move |done| drop(say.send(Event::Files(done))),
    );
    s.files.jobs.insert(0, Job::Warm);
    let mut book = None;
    let mut held: Option<Instant> = None;
    let mut rest_after = rest_setting();
    let mut agent = begin(&mut s, &mut run);
    // The first picture of the chat is whole.
    s.out = vec![Op::Reset {
        chat: Box::new(s.chat.clone()),
    }];
    let mut flushed = Instant::now() - FLUSH;
    let mut echo = String::new();
    loop {
        for job in std::mem::take(&mut s.files.jobs) {
            if keeper.send(job).is_err() {
                s.kept(Done::Gone);
            }
        }
        let since = *held.get_or_insert_with(Instant::now);
        if since.elapsed() >= HOLD {
            s.files.held = false;
        }
        if !s.files.held {
            held = None;
            let lines = std::mem::take(&mut s.lines);
            if let Some(a) = agent.as_mut().filter(|_| !lines.is_empty()) {
                a.send(&lines);
            }
        }
        // The bar shows the usual account.
        if let Some(u) = s.usage.take().filter(|_| args.profile.env.is_empty()) {
            // The bar just stays older when this fails.
            let _ = crate::usage::save_claude(&crate::usage::cache_dir(), &u);
        }
        write_down(&mut s, &mut book, &args);
        if let Some(resets) = s.limited.take() {
            let auto = crate::config::UserLayer::load().config.continue_after_limit;
            s.wait_for_reset(resets, auto, now_ms());
        }
        let mut idle = s.tick(now_ms());
        if !s.files.jobs.is_empty() || (!s.lines.is_empty() && !s.files.held) {
            continue; // it goes on
        }
        if s.files.held {
            idle = idle.min(HOLD.saturating_sub(since.elapsed()));
        }
        if s.exit {
            break;
        }
        match s.rests_in(rest_after) {
            Some(Duration::ZERO) => {
                // The setting may be another one by now.
                rest_after = rest_setting();
                if s.rests_in(rest_after) == Some(Duration::ZERO) {
                    drop(agent.take());
                    s.rest();
                }
                continue;
            }
            Some(left) => idle = idle.min(left),
            None => {}
        }
        if let Some(again) = s.restart.take() {
            // The same settings go on in the new session.
            wanted = s
                .chat
                .settings
                .iter()
                .map(|x| (x.id.clone(), x.value.clone()))
                .chain(std::mem::take(&mut wanted))
                .collect::<Vec<_>>();
            let mut seen = HashSet::new();
            wanted.retain(|(k, _)| seen.insert(k.clone()));
            drop(agent.take());
            let (resume, copy) = match again {
                Again::New => (None, None),
                Again::Same(id) => (Some(id), None),
                Again::Copy(o) => (Some(o.session), Some(o.at)),
            };
            let goes_on = resume.is_some();
            let same = resume.is_some() && copy.is_none();
            let cost = Some(s.chat.cost).filter(|c| same && *c > 0.0);
            let counted = counted(&args, resume.as_deref(), cost);
            let start = Start {
                cwd: cwd.clone(),
                resume,
                copy,
                shown: goes_on,
                run: run + 1,
                counted,
                settings: wanted.clone(),
                read_only: args.start.read_only,
            };
            let Some(mut next) = Session::of(&args.profile, start) else {
                break;
            };
            next.spent = std::mem::take(&mut s.spent);
            next.chat.queue = std::mem::take(&mut s.chat.queue);
            next.waiting = std::mem::take(&mut s.waiting);
            next.files = Files {
                turn: None,
                held: false,
                ..std::mem::take(&mut s.files)
            };
            if goes_on {
                next.chat.items = std::mem::take(&mut s.chat.items);
                next.chat.title = std::mem::take(&mut s.chat.title);
                next.chat.limit = s.chat.limit.clone();
                // Until the agent says so itself.
                next.chat.settings = std::mem::take(&mut s.chat.settings);
                next.chat.commands = std::mem::take(&mut s.chat.commands);
                (next.chat.used, next.chat.max) = (s.chat.used, s.chat.max);
            }
            next.chat.draft = std::mem::take(&mut s.chat.draft);
            next.chat.given = std::mem::take(&mut s.chat.given);
            s = next;
            agent = begin(&mut s, &mut run);
            s.out = vec![Op::Reset {
                chat: Box::new(s.chat.clone()),
            }];
            continue;
        }
        let waits = !s.out.is_empty();
        if waits && flushed.elapsed() >= FLUSH {
            let mut bytes = Vec::new();
            let ops = std::mem::take(&mut s.out);
            if drawn {
                for op in wire::merge(ops) {
                    bytes.extend(wire::encode(&op));
                }
            }
            let news = plain.news(&s.chat);
            if !drawn && !news.is_empty() {
                bytes.extend(b"\r\x1b[2K");
            }
            bytes.extend(news.as_bytes());
            if !drawn && !news.is_empty() {
                bytes.extend(format!("› {}", clean(&echo)).as_bytes());
            }
            bytes.extend(report.news(&s).as_bytes());
            if stdout
                .write_all(&bytes)
                .and_then(|()| stdout.flush())
                .is_err()
            {
                break;
            }
            flushed = Instant::now();
        }
        let wait = if s.out.is_empty() {
            idle
        } else {
            FLUSH.saturating_sub(flushed.elapsed())
        };
        let first = match rx.recv_timeout(wait) {
            Ok(e) => e,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        // What else already came is part of the same frame.
        let more: Vec<Event> = rx.try_iter().take(500).collect();
        for e in std::iter::once(first).chain(more) {
            match e {
                Event::Line(r, v) if agent.as_ref().is_some_and(|a| a.run == r) => {
                    let now = now_ms();
                    s.with(|a, out| a.line(&v, now, out));
                    if s.fatal.is_some() {
                        // It answered, but can't go on.
                        drop(agent.take());
                        s.ended("");
                    }
                }
                Event::Ended(r, why) if agent.as_ref().is_some_and(|a| a.run == r) => {
                    agent = None;
                    if !s.ready && s.adapter.try_again(&why) {
                        agent = begin(&mut s, &mut run);
                    } else {
                        s.ended(&why);
                    }
                }
                Event::Line(..) | Event::Ended(..) => {}
                Event::Typed(b) => {
                    for t in decoder.feed(&b, true) {
                        if !drawn {
                            echo = match &t {
                                Typed::Echo(e) => e.clone(),
                                _ => String::new(),
                            };
                            let line = clean(&echo).replace('\n', " ");
                            let _ = stdout.write_all(format!("\r\x1b[2K› {line}").as_bytes());
                            let _ = stdout.flush();
                        }
                        s.typed(t);
                    }
                }
                Event::Files(done) => s.kept(done),
                Event::Closed => return 0,
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::super::model::Choice;
    use super::super::model::Draft;
    use super::*;
    use serde_json::json;

    #[test]
    fn a_long_first_message_makes_a_short_title() {
        assert_eq!(title_of("> a quote\n\nWhy?"), "Why?");
        let long = title_of(&"я".repeat(80));
        assert_eq!((long.chars().count(), long.ends_with('…')), (61, true));
    }

    /// An agent that records what it is told.
    #[derive(Default)]
    struct Fake;

    impl Adapter for Fake {
        fn argv(&self) -> Vec<String> {
            vec!["true".into()]
        }
        fn start(&mut self, out: &mut Out) {
            out.ready = true;
        }
        fn line(&mut self, v: &Value, _now: u64, out: &mut Out) {
            out.used = v["used"].as_u64().map(|output| {
                vec![Used {
                    output,
                    ..Used::default()
                }]
            });
            if v == "over" || v["resets"].is_u64() {
                out.set(Patch {
                    state: Some(State::Idle),
                    ..Patch::default()
                });
                out.turn_over = true;
                out.limit = v["resets"].as_u64();
            }
        }
        fn send(&mut self, text: &str, _images: &[String], steer: bool, out: &mut Out) {
            out.lines.push(json!({"send": text, "steer": steer}));
        }
        fn stop(&mut self, out: &mut Out) {
            out.lines.push(json!("stop"));
        }
        fn answer(&mut self, a: &Answer, out: &mut Out) {
            out.lines.push(json!({"answer": a.id, "choice": a.choice}));
        }
        fn set(&mut self, id: &str, value: &str, out: &mut Out) {
            out.lines.push(json!({"set": id, "value": value}));
        }
        fn compact(&mut self, _out: &mut Out) {}
        fn rename(&mut self, title: &str, out: &mut Out) {
            out.lines.push(json!({"rename": title}));
        }
    }

    fn session() -> Session {
        let start = Start {
            cwd: "/w".into(),
            ..Start::default()
        };
        let mut s = Session::new("claude", start).unwrap();
        s.adapter = Box::new(Fake);
        s.set(Patch {
            state: Some(State::Idle),
            steers: Some(true),
            ..Patch::default()
        });
        s.with(|a, out| a.start(out));
        s
    }

    fn lines(s: &mut Session) -> Vec<Value> {
        std::mem::take(&mut s.lines)
    }

    #[test]
    fn messages_queue_while_the_agent_works() {
        let mut s = session();
        s.typed(Typed::Line("one".into()));
        assert_eq!(lines(&mut s), [json!({"send": "one", "steer": false})]);
        assert_eq!(s.chat.state, State::Working);
        assert_eq!(s.chat.title, "one");
        s.send("two", vec![], false);
        s.send("three", vec![], false);
        assert!(lines(&mut s).is_empty(), "queued");
        assert_eq!(s.chat.queue.len(), 2);
        s.with(|a, out| a.line(&json!("over"), 1, out));
        assert_eq!(lines(&mut s), [json!({"send": "two", "steer": false})]);
        // Into the running turn.
        s.send("now", vec![], true);
        assert_eq!(lines(&mut s), [json!({"send": "now", "steer": true})]);
        assert_eq!(s.chat.queue.len(), 1);
    }

    #[test]
    fn what_turns_used_waits_to_be_written_down() {
        let mut s = session();
        s.with(|a, out| a.line(&json!({"used": 5}), 1, out));
        s.with(|a, out| a.line(&json!("over"), 1, out));
        s.with(|a, out| a.line(&json!({"used": 7}), 1, out));
        let tokens: Vec<u64> = s.spent.iter().map(|u| u[0].output).collect();
        assert_eq!(tokens, [5, 7], "each turn once, none lost");
    }

    /// What the loop does when a turn ended at a limit.
    fn at_limit(resets: u64, auto: bool, now: u64) -> Session {
        let mut s = session();
        s.send("one", vec![], false);
        s.send("two", vec![], false);
        s.with(|a, out| a.line(&json!({"resets": resets}), 1, out));
        let resets = s.limited.take().expect("at the limit");
        s.wait_for_reset(resets, auto, now);
        assert_eq!(lines(&mut s), [json!({"send": "one", "steer": false})]);
        assert_eq!(s.chat.queue.len(), 1, "what waits isn't burned");
        s
    }

    const NOW: u64 = 1_798_000_000_000;

    #[test]
    fn goes_on_when_the_usage_limit_resets() {
        let resets = NOW + 90 * MINUTE;
        let mut s = at_limit(resets, true, NOW);
        let (state, kind, words) = s.status();
        assert_eq!((state, kind), ("working", "limit"));
        assert!(words.contains("goes on at"), "{words}");
        // The clock is looked at again every minute.
        assert_eq!(s.tick(NOW), Duration::from_secs(60));
        assert_eq!(s.tick(resets), Duration::from_millis(RESET_SLACK));
        assert!(lines(&mut s).is_empty());
        s.tick(resets + RESET_SLACK);
        assert_eq!(lines(&mut s), [json!({"send": GO_ON, "steer": false})]);
        assert_eq!((s.chat.state, s.chat.limit.hit), (State::Working, false));
        // Then the queue.
        s.with(|a, out| a.line(&json!("over"), 1, out));
        assert_eq!(lines(&mut s), [json!({"send": "two", "steer": false})]);
        assert_eq!(s.tick(resets + RESET_SLACK), Duration::from_secs(3600));
    }

    #[test]
    fn at_the_usage_limit_the_person_decides() {
        let resets = NOW + 90 * MINUTE;
        // Esc: not by itself. The button turns it on again.
        let mut s = at_limit(resets, true, NOW);
        s.typed(Typed::Esc);
        assert!(!s.chat.limit.auto);
        assert_eq!(s.status().0, "error", "it needs the person");
        s.tick(resets + MINUTE);
        assert!(lines(&mut s).is_empty());
        s.input(Input::AfterLimit { auto: true });
        s.tick(resets + MINUTE);
        assert_eq!(lines(&mut s).len(), 1);
        // Now, without waiting.
        let mut s = at_limit(resets, false, NOW);
        s.input(Input::GoOn);
        assert_eq!(lines(&mut s), [json!({"send": GO_ON, "steer": false})]);
        s.input(Input::GoOn);
        assert!(lines(&mut s).is_empty(), "once");
        // A message of one's own goes out at once, too.
        let mut s = at_limit(resets, true, NOW);
        s.send("with another model", vec![], false);
        assert_eq!(lines(&mut s)[0]["send"], "with another model");
        assert!(!s.chat.limit.hit);
        // The agent's program ended while it waited.
        let mut s = at_limit(resets, true, NOW);
        s.ended("");
        s.tick(resets + MINUTE);
        assert!(s.restart.is_some());
        let queue: Vec<&str> = s.chat.queue.iter().map(|q| q.text.as_str()).collect();
        assert_eq!(queue, [GO_ON, "two"]);
    }

    #[test]
    fn a_chat_somebody_else_goes_on_with_rests() {
        let resets = NOW + 90 * MINUTE;
        let mut s = at_limit(resets, true, NOW);
        let went = |id: &str| Input::WentOn {
            with: "Claude Work".into(),
            queue: vec![id.into()],
        };
        let id = s.chat.queue[0].id.clone();
        let mut queue = s.chat.queue.clone();
        queue.push(Queued {
            id: "q3".into(),
            text: "three".into(),
            images: vec!["/x.png".into()],
        });
        s.set(Patch {
            queue: Some(queue),
            ..Patch::default()
        });
        s.input(went(&id));
        // It says why it doesn't go on, and needs nobody.
        let (state, _, words) = s.status();
        assert_eq!(state, "idle");
        assert_eq!(words, "Went on with Claude Work in another chat");
        // Neither the reset nor an old button starts it.
        s.input(Input::AfterLimit { auto: true });
        s.tick(resets + 60 * MINUTE);
        assert!(lines(&mut s).is_empty());
        // What went over is gone here, the rest waits.
        let queue: Vec<&str> = s.chat.queue.iter().map(|q| q.text.as_str()).collect();
        assert_eq!(queue, ["three"]);
        // The person may still go on here.
        s.input(Input::GoOn);
        assert_eq!(lines(&mut s), [json!({"send": GO_ON, "steer": false})]);
        assert_eq!(s.chat.limit, Limit::default());
        // Too late: it went on by itself meanwhile.
        s.input(went(&id));
        assert_eq!(s.chat.limit, Limit::default());
    }

    #[test]
    fn waits_only_for_a_reset_that_makes_sense() {
        // Not told, or in a year: the person goes on.
        for resets in [0, NOW + 400 * 24 * 60 * MINUTE, NOW - 61 * MINUTE] {
            let mut s = at_limit(resets, true, NOW);
            assert_eq!((s.chat.limit.resets, s.chat.limit.auto), (0, false));
            s.input(Input::AfterLimit { auto: true });
            assert!(!s.chat.limit.auto, "nothing to wait for");
        }
        // Just over by this clock, but refused: again in a while.
        let s = at_limit(NOW - MINUTE, true, NOW);
        assert_eq!(s.chat.limit.resets, NOW + 5 * MINUTE);
    }

    /// A question with two choices and one without, not waited for.
    fn ask_meanwhile(s: &mut Session, id: &str) {
        let question = |id: &str, text: &str, choices: &[&str]| Question {
            id: id.into(),
            header: String::new(),
            text: text.into(),
            choices: choices
                .iter()
                .map(|c| Choice {
                    id: c.to_string(),
                    label: c.to_string(),
                    detail: String::new(),
                    no: false,
                })
                .collect(),
            many: false,
        };
        let questions = vec![
            question("0", "Which\none?", &["Red", "Blue"]),
            question("1", "Why?", &[]),
        ];
        s.op(Op::Put {
            item: Item::new(
                id,
                Kind::Ask {
                    ask: Ask::Questions {
                        questions,
                        meanwhile: true,
                    },
                    answer: None,
                    refused: false,
                },
            ),
        });
    }

    fn reply(id: &str, answers: &[(&str, &str)]) -> Input {
        Input::Answer {
            id: id.into(),
            choice: String::new(),
            note: String::new(),
            answers: answers
                .iter()
                .map(|(q, a)| (q.to_string(), vec![a.to_string()]))
                .collect(),
        }
    }

    #[test]
    fn an_answer_it_did_not_wait_for_is_a_message() {
        let mut s = session();
        s.send("go", vec![], false);
        lines(&mut s);
        ask_meanwhile(&mut s, "a");
        ask_meanwhile(&mut s, "b");
        assert_eq!(s.status(), ("blocked", "question", "Which\none?".into()));
        s.input(reply("a", &[("0", "Blue"), ("1", "It's calm")]));
        let text = "> Which one?\n\nBlue\n\n> Why?\n\nIt's calm";
        assert_eq!(lines(&mut s), [json!({"send": text, "steer": true})]);
        assert_eq!(s.chat.asking().unwrap().0, "b", "the other one stays");
        // Dismissed: the agent isn't told anything.
        s.input(reply("b", &[]));
        assert!(lines(&mut s).is_empty());
        assert!(s.chat.asking().is_none());
        assert_eq!(s.status().0, "working");
    }

    #[test]
    fn a_question_it_did_not_wait_for_ends_with_the_next_message() {
        let mut s = session();
        s.send("go", vec![], false);
        ask_meanwhile(&mut s, "a");
        // It waits in the queue, so the question does, too.
        s.send("later", vec![], false);
        assert!(s.chat.asking().is_some());
        s.with(|a, out| a.line(&json!("over"), 1, out));
        assert!(s.chat.asking().is_none(), "sent");
        // The turn is over: that is the news, not the question.
        ask_meanwhile(&mut s, "b");
        s.with(|a, out| a.line(&json!("over"), 1, out));
        assert!(s.chat.asking().is_some());
        assert_eq!(s.status().0, "idle");
        lines(&mut s);
        // An answer then starts a turn.
        s.input(reply("b", &[("0", "Red")]));
        let text = "> Which one?\n\nRed";
        assert_eq!(lines(&mut s), [json!({"send": text, "steer": false})]);
        ask_meanwhile(&mut s, "c");
        s.input(Input::Stop);
        assert!(s.chat.asking().is_none(), "stopped");
        ask_meanwhile(&mut s, "d");
        s.ended("");
        assert!(s.chat.asking().is_none(), "nobody is there any more");
    }

    #[test]
    fn an_idle_agent_ends_and_comes_back_with_the_next_message() {
        let mut s = session();
        let hour = Some(Duration::from_secs(3600));
        assert!(s.rests_in(hour).is_some(), "nobody wrote yet");
        s.send("one", vec![], false);
        s.chat.session = "abc".into();
        assert_eq!(s.rests_in(hour), None, "it works");
        s.with(|a, out| a.line(&json!("over"), 1, out));
        s.files.turn = None;
        assert!(s.rests_in(hour) > Some(Duration::from_secs(3590)));
        assert_eq!(s.rests_in(Some(Duration::ZERO)), Some(Duration::ZERO));
        assert_eq!(s.rests_in(None), None, "never");
        lines(&mut s);
        s.rest();
        assert_eq!(s.chat.state, State::Idle, "the chat looks as before");
        assert_eq!(s.rests_in(hour), None, "it rests already");
        s.rename("A name");
        assert!(lines(&mut s).is_empty());
        assert_eq!(s.restart, None, "a name doesn't need it");
        s.send("two", vec![], false);
        assert_eq!(s.restart, Some(Again::Same("abc".into())));
        assert_eq!(s.chat.queue[0].text, "two");
        assert!(matches!(&s.waiting[..], [Input::Rename { title }] if title == "A name"));
    }

    #[test]
    fn an_agent_with_plans_does_not_rest() {
        let mut s = session();
        assert!(s.could_rest());
        ask_meanwhile(&mut s, "a");
        assert!(!s.could_rest(), "it asked something");
        s.let_go();
        s.set(Patch {
            tasks: Some(vec![Default::default()]),
            ..Patch::default()
        });
        assert!(!s.could_rest(), "something runs in the background");
        s.set(Patch {
            tasks: Some(vec![]),
            ..Patch::default()
        });
        assert!(s.could_rest());
        let tool = super::super::model::Tool {
            name: "ScheduleWakeup".into(),
            ..Default::default()
        };
        s.op(Op::Put {
            item: Item::new("t", Kind::Tool(tool)),
        });
        assert!(!s.could_rest(), "it wants to go on later");
    }

    #[test]
    fn stop_holds_the_queue_until_the_next_message() {
        let mut s = session();
        s.send("one", vec![], false);
        s.send("two", vec![], false);
        s.stop();
        s.with(|a, out| a.line(&json!("over"), 1, out));
        lines(&mut s);
        assert_eq!((s.chat.state, s.chat.queue.len()), (State::Idle, 1));
        s.send("other", vec![], false);
        s.with(|a, out| a.line(&json!("over"), 1, out));
        let sent = lines(&mut s);
        assert_eq!(sent.len(), 2, "the queue goes on after it: {sent:?}");
        assert_eq!(sent[1]["send"], "two");
    }

    #[test]
    fn plan_limits_that_come_with_an_answer_are_kept() {
        let mut s = Session::new("claude", Start::default()).unwrap();
        let v = json!({
            "type": "rate_limit_event",
            "rate_limit_info": {
                "status": "allowed",
                "unifiedWindows": {"five_hour": {"utilization": 0.5, "resetsAt": 7}},
            },
        });
        s.with(|a, out| a.line(&v, 1, out));
        assert_eq!(s.usage.take().unwrap().five_hour.unwrap().used, 50.0);
        s.with(|a, out| a.line(&json!({"type": "other"}), 1, out));
        assert_eq!(s.usage, None);
        assert!(s.chat.items.is_empty(), "nothing to read about it");
    }

    #[test]
    fn an_agent_without_steering_stops_and_takes_the_message_next() {
        let mut s = session();
        s.set(Patch {
            steers: Some(false),
            ..Patch::default()
        });
        s.send("one", vec![], false);
        s.send("later", vec![], false);
        lines(&mut s);
        s.send("urgent", vec![], true);
        assert_eq!(lines(&mut s), [json!("stop")]);
        s.with(|a, out| a.line(&json!("over"), 1, out));
        assert_eq!(lines(&mut s)[0]["send"], "urgent");
    }

    #[test]
    fn own_commands_stay_here() {
        let mut s = session();
        s.send("/clear", vec![], false);
        assert_eq!(s.restart, Some(Again::New));
        s.send("/exit", vec![], false);
        assert!(s.exit);
        assert!(lines(&mut s).is_empty());
        s.send("/review", vec![], false);
        assert_eq!(lines(&mut s)[0]["send"], "/review");
    }

    #[test]
    fn keys_answer_a_permission_and_the_status_names_the_command() {
        let mut s = session();
        s.op(Op::Put {
            item: Item::new(
                "ask-1",
                Kind::Ask {
                    ask: Ask::Permission {
                        title: "Run this command?".into(),
                        target: "npm test".into(),
                        kind: super::super::model::ToolKind::Run,
                        why: String::new(),
                        diffs: vec![],
                        choices: vec![],
                    },
                    answer: None,
                    refused: false,
                },
            ),
        });
        assert_eq!(s.status().2, "Bash: npm test");
        s.typed(Typed::Enter);
        s.typed(Typed::Esc);
        let l = lines(&mut s);
        assert_eq!(l[0], json!({"answer": "ask-1", "choice": "allow"}));
        assert_eq!(l[1], json!({"answer": "ask-1", "choice": ""}));
        let text = Plain::default().news(&s.chat);
        assert!(text.contains("Run this command? npm test"), "{text}");
        assert!(
            crate::agents::find_dialog(&text.replace("\r\n", "\n")).is_none(),
            "the plain text isn't taken for the agent's own dialog"
        );
    }

    #[test]
    fn a_copy_is_named_by_its_first_message() {
        let start = Start {
            resume: Some("s".into()),
            copy: Some("p".into()),
            ..Start::default()
        };
        let mut s = Session::new("claude", start).unwrap();
        s.adapter = Box::new(Fake);
        assert_eq!(s.chat.session, "", "not the session it is a copy of");
        assert_eq!(s.chat.again(), "claude --fork s --at p");
        s.put_user("Fix the parser", &[], false);
        // Waits for the copied messages.
        s.send("Try it with a table", vec![], false);
        assert!(lines(&mut s).is_empty());
        s.set(Patch {
            state: Some(State::Idle),
            ..Patch::default()
        });
        s.with(|a, out| a.start(out));
        let kinds: Vec<String> = s
            .chat
            .items
            .iter()
            .map(|i| format!("{:?}", i.kind))
            .collect();
        assert!(kinds[1].contains("A copy from here on"), "{kinds:?}");
        assert!(kinds[2].contains("Try it"), "{kinds:?}");
        assert_eq!(s.chat.title, "Try it with a table");
        assert_eq!(lines(&mut s)[0]["send"], "Try it with a table");
        s.with(|a, out| a.line(&json!("over"), 1, out));
        assert_eq!(lines(&mut s), [json!({"rename": "Try it with a table"})]);
        s.send("More", vec![], false);
        s.with(|a, out| a.line(&json!("over"), 1, out));
        assert_eq!(lines(&mut s).len(), 1, "once");
        // Until then it says what it is a copy of.
        let mut s = Session::new(
            "claude",
            Start {
                resume: Some("s".into()),
                copy: Some(String::new()),
                ..Start::default()
            },
        )
        .unwrap();
        s.adapter = Box::new(Fake);
        s.put_user("Fix the parser", &[], false);
        s.with(|a, out| a.start(out));
        assert_eq!(s.chat.title, "Copy of Fix the parser");
    }

    fn tool(kind: ToolKind, path: &str) -> Kind {
        Kind::Tool(super::super::model::Tool {
            kind,
            status: Status::Done,
            diffs: vec![super::super::model::Diff::new(path, vec!["+x".into()])],
            ..Default::default()
        })
    }

    fn put(s: &mut Session, id: &str, kind: Kind) {
        s.op(Op::Put {
            item: Item::new(id, kind),
        });
    }

    fn end(point: &str) -> Kind {
        Kind::End {
            ms: 1,
            status: Status::Done,
            cost: 0.0,
            at: 1,
            point: point.into(),
            changes: None,
        }
    }

    fn jobs(s: &mut Session) -> Vec<Job> {
        std::mem::take(&mut s.files.jobs)
    }

    /// The turn that runs, from its first snapshot to its end `id`.
    fn run_turn(s: &mut Session, id: &str) -> Vec<Job> {
        let [Job::Before(turn)] = &jobs(s)[..] else {
            panic!("a turn starts with a snapshot")
        };
        s.kept(Done::Before(turn.clone(), true));
        put(s, &format!("tool of {id}"), tool(ToolKind::Edit, "a.rs"));
        put(s, id, end(&format!("p{id}")));
        s.with(|a, out| a.line(&json!("over"), 1, out));
        jobs(s)
    }

    #[test]
    fn a_turn_starts_with_a_snapshot_and_ends_with_one() {
        let mut s = session();
        assert!(jobs(&mut s).is_empty());
        s.send("one", vec![], false);
        assert!(s.files.held, "the message waits for the files");
        let after = run_turn(&mut s, "e1");
        assert!(!s.files.held);
        let [
            Job::After {
                end: at,
                point,
                own,
                ..
            },
        ] = &after[..]
        else {
            panic!("{after:?}")
        };
        assert_eq!((at.as_str(), point.as_str(), own.len()), ("e1", "pe1", 1));
        // What it was told: not a file it only wanted to change.
        s.send("two", vec![], false);
        let [Job::Before(turn)] = &jobs(&mut s)[..] else {
            panic!()
        };
        put(&mut s, "r", tool(ToolKind::Read, "b.rs"));
        s.kept(Done::Before(turn.clone(), true));
        assert!(
            s.files.turn.as_ref().unwrap().kept,
            "reading changes nothing"
        );
        s.with(|a, out| a.line(&json!("over"), 1, out));
        assert!(jobs(&mut s).is_empty(), "no end to say it at");
        // A snapshot that came after a command is one of something else.
        s.send("three", vec![], false);
        let [Job::Before(turn)] = &jobs(&mut s)[..] else {
            panic!()
        };
        put(&mut s, "x", tool(ToolKind::Run, "c.rs"));
        s.kept(Done::Before("another turn's".into(), true));
        assert!(s.files.held);
        s.kept(Done::Before(turn.clone(), true));
        assert!(!s.files.turn.as_ref().unwrap().kept);
        put(&mut s, "e3", end("p3"));
        s.with(|a, out| a.line(&json!("over"), 1, out));
        assert!(jobs(&mut s).is_empty());
        // It goes on by itself: nothing to hold back.
        s.set(Patch {
            state: Some(State::Working),
            ..Patch::default()
        });
        s.with(|_, _| {});
        assert!(matches!(jobs(&mut s)[..], [Job::Before(_)]));
        assert!(!s.files.held);
    }

    #[test]
    fn the_agent_hears_what_was_undone() {
        let mut s = session();
        s.send("one", vec![], false);
        run_turn(&mut s, "e1");
        lines(&mut s);
        let made = files::tests::changes(&["a.rs", "b.rs"]);
        s.kept(Done::After("e1".into(), Box::new(made.clone())));
        s.input(Input::Undo {
            id: "e1".into(),
            undo: false,
        });
        assert!(jobs(&mut s).is_empty(), "it isn't undone");
        for _ in 0..2 {
            s.input(Input::Undo {
                id: "e1".into(),
                undo: true,
            });
        }
        let asked = jobs(&mut s);
        let [Job::Undo { id, point, changes }] = &asked[..] else {
            panic!("once: {asked:?}")
        };
        assert_eq!((id.as_str(), point.as_str()), ("e1", "pe1"));
        assert_eq!(**changes, made);
        let undone = Changes {
            undone: Some(made.step.clone()),
            left: vec![("b.rs".into(), "why".into())],
            ..made.clone()
        };
        s.kept(Done::Undo("e1".into(), Ok(Box::new(undone.clone()))));
        // A command stays one.
        s.send("/cost", vec![], false);
        assert_eq!(lines(&mut s), [json!({"send": "/cost", "steer": false})]);
        run_turn(&mut s, "e2");
        s.send("go on", vec![], false);
        let said = lines(&mut s)[0]["send"].as_str().unwrap().to_string();
        let parts = said::parts(&said);
        let [said::Part::Block { name, text, .. }, said::Part::Words(w)] = &parts[..] else {
            panic!("{parts:?}")
        };
        assert_eq!((name.as_str(), w.as_str()), ("Undone changes", "go on"));
        assert!(text.ends_with(":\na.rs"), "b.rs stayed: {text}");
        assert!(
            matches!(&jobs(&mut s)[..], [Job::Before(_), Job::Write(p, c)] if p == "pe1" && c.told)
        );
        s.with(|a, out| a.line(&json!("over"), 1, out));
        s.send("and on", vec![], false);
        assert_eq!(lines(&mut s)[0]["send"], "and on", "it knows");
        s.with(|a, out| a.line(&json!("over"), 1, out));
        // Done again.
        let again = Changes {
            told: true,
            ..made.clone()
        };
        s.kept(Done::Undo("e1".into(), Ok(Box::new(again))));
        s.send("well", vec![], false);
        let said = lines(&mut s)[0]["send"].as_str().unwrap().to_string();
        assert!(said.starts_with("Changes again:\n"), "{said}");
        // Not while it works.
        jobs(&mut s);
        s.input(Input::Undo {
            id: "e1".into(),
            undo: true,
        });
        assert!(jobs(&mut s).is_empty());
        let last = &s.chat.items.last().unwrap().kind;
        assert!(matches!(last, Kind::Notice { error: true, .. }));
    }

    #[test]
    fn files_go_back_before_the_conversation_goes_on() {
        let start = |files: bool| {
            let mut s = session();
            s.chat.copies = true;
            s.chat.session = "s".into();
            for n in ["1", "2", "3"] {
                s.send(n, vec![], false);
                run_turn(&mut s, &format!("e{n}"));
                let c = files::tests::changes(&[&format!("{n}.rs")]);
                s.kept(Done::After(format!("e{n}"), Box::new(c)));
            }
            let undone = Changes {
                undone: Some(files::tests::changes(&[]).step),
                ..files::tests::changes(&["2.rs"])
            };
            s.kept(Done::Undo("e2".into(), Ok(Box::new(undone))));
            lines(&mut s);
            let second = s.chat.items.iter().position(|i| i.id == "e1").unwrap() + 1;
            let id = s.chat.items[second].id.clone();
            s.input(Input::Rewrite {
                id,
                text: "else".into(),
                images: vec![],
                files,
            });
            let asked = jobs(&mut s);
            // As `talk` does it with a new agent.
            assert!(s.restart.take().is_some());
            s.set(Patch {
                state: Some(State::Idle),
                ..Patch::default()
            });
            s.with(|a, out| a.start(out));
            (s, asked)
        };
        let (mut s, asked) = start(false);
        assert!(!asked.iter().any(|j| matches!(j, Job::Back(_))));
        assert_eq!(lines(&mut s)[0]["send"], "else");

        let (mut s, asked) = start(true);
        let [Job::Back(steps)] = &asked[..] else {
            panic!("{asked:?}")
        };
        assert_eq!(steps.len(), 1, "the undone turn isn't there any more");
        assert!(lines(&mut s).is_empty(), "first the files");
        s.send("later", vec![], false);
        assert_eq!((s.chat.queue.len(), lines(&mut s).len()), (2, 0));
        let c = files::tests::changes(&["3.rs"]);
        s.kept(Done::Back(Ok(Box::new(c))));
        assert_eq!(lines(&mut s)[0]["send"], "else");
        let n = s.chat.items.len();
        assert!(matches!(s.chat.items[n - 2].kind, Kind::Back(_)));
        assert!(matches!(s.chat.items[n - 1].kind, Kind::User { .. }));

        // They can't: the person decides.
        let (mut s, _) = start(true);
        s.kept(Done::Back(Err("no".into())));
        assert!(lines(&mut s).is_empty());
        assert_eq!(s.chat.queue.len(), 1);
        // Without the thread the chat works as before.
        let (mut s, _) = start(true);
        s.kept(Done::Gone);
        assert_eq!(lines(&mut s)[0]["send"], "else");
        assert!(jobs(&mut s).is_empty() && !s.files.held);
    }

    #[test]
    fn another_message_takes_the_place_of_an_earlier_one() {
        let mut s = session();
        s.chat.copies = true;
        s.chat.session = "s".into();
        for n in ["1", "2"] {
            s.put_user(n, &[], false);
            let end = Kind::End {
                ms: 1,
                status: Status::Done,
                cost: 0.0,
                at: 1,
                point: format!("p{n}"),
                changes: None,
            };
            s.op(Op::Put {
                item: Item::new(format!("e{n}"), end),
            });
        }
        let second = s.chat.items[2].id.clone();
        s.enqueue("later".into(), vec![], false);
        s.rewrite(&second, " Other 2 ", vec!["/a.png".into()], true);
        let at_first = Origin {
            session: "s".into(),
            at: "p1".into(),
        };
        assert_eq!(s.restart, Some(Again::Copy(at_first)));
        assert_eq!(s.chat.items.len(), 2);
        let q: Vec<&str> = s.chat.queue.iter().map(|q| q.text.as_str()).collect();
        assert_eq!(q, ["Other 2", "later"]);
        // The first message: nothing to copy.
        s.restart = None;
        let first = s.chat.items[0].id.clone();
        s.rewrite(&first, "Other 1", vec![], true);
        assert_eq!(s.restart, Some(Again::New));
        assert!(s.chat.items.is_empty());
        // Not while it works.
        let mut s = session();
        s.send("one", vec![], false);
        let id = s.chat.items[0].id.clone();
        s.rewrite(&id, "two", vec![], true);
        assert_eq!((s.restart.clone(), s.chat.queue.len()), (None, 0));
        assert!(matches!(
            s.chat.items.last().unwrap().kind,
            Kind::Notice { error: true, .. }
        ));
    }

    #[test]
    fn plain_text_prints_each_item_once_and_clean() {
        let mut s = session();
        let text = |t: &str, live| Kind::Text {
            text: t.into(),
            live,
        };
        s.op(Op::Put {
            item: Item::new("a", text("hal", true)),
        });
        let mut p = Plain::default();
        assert_eq!(p.news(&s.chat), "", "still written");
        s.op(Op::Put {
            item: Item::new("a", text("hello \x1b[31mred", false)),
        });
        assert_eq!(p.news(&s.chat), "\r\nhello [31mred\r\n");
        assert_eq!(p.news(&s.chat), "");
    }

    #[test]
    fn arguments() {
        let a = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        let parse = |args: &[String]| super::parse(args, |id| Ok(Profile::plain(id)));
        let p = parse(&a("claude --resume abc --model opus fix it")).unwrap();
        assert_eq!(p.profile.agent, "claude");
        assert_eq!(p.start.resume.as_deref(), Some("abc"));
        assert_eq!(p.start.settings, [("model".into(), "opus".into())]);
        assert_eq!(p.prompt, "fix it");
        let p = parse(&a(
            "claude --fork abc --at p --image a.png -- --not an option",
        ))
        .unwrap();
        assert_eq!(p.start.resume.as_deref(), Some("abc"));
        assert_eq!(p.start.copy.as_deref(), Some("p"));
        assert_eq!((p.prompt.as_str(), p.images.len()), ("--not an option", 1));
        let p = parse(&a("claude --fork abc")).unwrap();
        assert_eq!(p.start.copy.as_deref(), Some(""));
        assert!(parse(&a("claude --at p")).is_err());
        assert!(parse(&a("claude --resume abc --at p")).is_err());
        assert!(parse(&a("nano")).is_err());
        assert!(parse(&a("claude --what")).is_err());
    }

    #[test]
    fn a_chat_that_only_reads() {
        let mut work = Profile {
            id: "work".into(),
            mode: "bypassPermissions".into(),
            ..Profile::plain("claude")
        };
        let read = |words: &str, p: &Profile| {
            let words: Vec<String> = words.split(' ').map(String::from).collect();
            parse(&words, |_| Ok(p.clone())).map(|a| a.start)
        };
        let start = read("--read-only work look", &work).unwrap();
        // Before the profile's own mode.
        assert_eq!(start.settings, [("mode".into(), "default".into())]);
        assert!(start.read_only);
        let codex = read("codex --read-only", &Profile::plain("codex")).unwrap();
        assert_eq!(codex.settings, [("mode".into(), "read".into())]);
        assert!(read("opencode --read-only", &Profile::plain("opencode")).is_err());
        assert!(read("work --read-only --mode plan", &work).is_err());
        work.args = vec!["--dangerously-skip-permissions".into()];
        let e = read("work --read-only", &work).unwrap_err();
        assert!(e.contains("--dangerously-skip-permissions"), "{e}");
        assert!(!read("work", &work).unwrap().read_only);
    }

    #[test]
    fn a_chat_with_a_profile() {
        let work = Profile {
            id: "work".into(),
            name: "Claude (work)".into(),
            model: "opus".into(),
            effort: "high".into(),
            ..Profile::plain("claude")
        };
        let words = ["work", "--model", "haiku", "hi"].map(String::from);
        let args = parse(&words, |_| Ok(work.clone())).unwrap();
        let set = |k: &str, v: &str| (k.to_string(), v.to_string());
        let wanted = [set("model", "haiku"), set("effort", "high")];
        assert_eq!(args.start.settings, wanted, "said here comes first");
        let mut s = Session::of(&work, args.start).unwrap();
        assert_eq!((s.chat.agent.as_str(), s.chat.id()), ("claude", "work"));
        assert_eq!(s.chat.name, "Claude (work)");
        s.chat.session = "abc".into();
        assert_eq!(s.chat.again(), "work --resume abc");
        let plain = Session::of(&Profile::plain("claude"), Start::default()).unwrap();
        assert_eq!(
            (plain.chat.id(), plain.chat.profile.as_str()),
            ("claude", "")
        );
        assert!(parse(&words, |_| Err("broken".into())).is_err());
    }

    #[test]
    fn the_host_keeps_what_stands_in_the_composer() {
        let mut s = Session::of(&Profile::plain("claude"), Start::default()).unwrap();
        let text = |t: &str| Input::Give { text: t.into() };
        s.input(text("one"));
        s.input(text("two"));
        let numbers = |s: &Session| s.chat.given.iter().map(|g| g.n).collect::<Vec<_>>();
        assert_eq!(numbers(&s), [1, 2]);
        // A window took the first into its composer.
        let draft = Draft {
            text: "mine one".into(),
            seen: 1,
            ..Draft::default()
        };
        s.input(Input::Draft {
            draft: draft.clone(),
        });
        assert_eq!((numbers(&s), &s.chat.draft), (vec![2], &draft));
        s.input(Input::Draft {
            draft: Draft { seen: 2, ..draft },
        });
        s.input(text("three"));
        assert_eq!(numbers(&s), [3], "a number is never used again");
    }
}
