//! The Agent Client Protocol (JSON-RPC lines): OpenCode, Antigravity,
//! Gemini CLI and others that speak it. Checked live with OpenCode 2.2.6;
//! Antigravity 1.5 up to its session (its quota was used up).

use std::collections::HashMap;

use serde_json::{Value, json};

use super::model::{
    Ask, Choice, Command, Item, Kind, Op, Patch, Setting, State, Status, Todo, Tool, ToolKind,
    shorten,
};
use super::{Adapter, Answer, Out, Start, claude, s, tools};
use crate::spending::store::Used;

/// How to start an agent as an ACP server.
const COMMANDS: &[(&str, &[&str])] = &[
    ("opencode", &["opencode", "acp"]),
    ("agy", &["agy", "acp"]),
    ("gemini", &["gemini", "--acp", "--approval-mode", "default"]),
    ("qwen", &["qwen", "--acp"]),
    ("goose", &["goose", "acp"]),
    ("kimi", &["kimi", "acp"]),
    ("copilot", &["copilot", "--acp"]),
    (
        "cursor-agent",
        &["cursor-agent", "--disable-auto-update", "acp"],
    ),
    ("auggie", &["auggie", "--acp"]),
    ("cline", &["cline", "--acp"]),
    ("droid", &["droid", "exec", "--output-format", "acp"]),
    ("hermes", &["hermes", "acp"]),
    (
        "kiro-cli",
        &[
            "kiro-cli",
            "acp",
            "--agent-engine",
            "v3",
            "--auth-method",
            "cli",
        ],
    ),
];

/// What some of them need set: no browser opened for a sign-in, no update
/// that replaces the program under a running chat.
const ENV: &[(&str, &str, &str)] = &[
    ("agy", "AGY_CLI_DISABLE_AUTO_UPDATE", "true"),
    ("gemini", "NO_BROWSER", "true"),
    ("kimi", "KIMI_CODE_NO_AUTO_UPDATE", "1"),
    ("cline", "CLINE_SESSION_BACKEND_MODE", "local"),
    ("droid", "DROID_DISABLE_AUTO_UPDATE", "true"),
    ("droid", "FACTORY_DROID_AUTO_UPDATE_ENABLED", "false"),
];

pub fn env(agent: &str) -> impl Iterator<Item = (&'static str, &'static str)> {
    ENV.iter()
        .filter(move |(a, ..)| *a == agent)
        .map(|(_, k, v)| (*k, *v))
}

/// The cost a session starts with here: none a new one, for others what
/// the chat knows.
fn counted(start: &Start) -> Option<f64> {
    match (&start.counted, &start.resume) {
        (Some(all), _) => Some(all.iter().filter_map(|u| u.cost).sum()),
        (None, None) => Some(0.0),
        (None, Some(_)) => None,
    }
}

pub fn command(agent: &str) -> Option<Vec<String>> {
    COMMANDS
        .iter()
        .find(|(a, _)| *a == agent)
        .map(|(_, c)| c.iter().map(|w| w.to_string()).collect())
}

#[derive(Clone, Copy, PartialEq)]
enum Sent {
    Init,
    /// A copy of a session, which is loaded then.
    Copy,
    Session,
    Prompt,
    Other,
}

struct Pending {
    request: Value,
    ask: Ask,
}

pub struct Acp {
    argv: Vec<String>,
    start: Start,
    next: u64,
    sent: HashMap<u64, Sent>,
    /// A setting as it was before a change that isn't confirmed yet.
    before: HashMap<u64, (String, String)>,
    session: String,
    settings: Vec<Setting>,
    /// Settings that go through session/set_mode and session/set_model
    /// instead of set_config_option.
    old_style: Vec<String>,
    tools: HashMap<String, Tool>,
    began: HashMap<String, u64>,
    /// The text, thought or replayed user message being written.
    open: Option<(String, &'static str)>,
    open_at: u64,
    pending: HashMap<String, Pending>,
    can_load: bool,
    /// The saved session is being replayed.
    loading: bool,
    counter: u64,
    turn_at: u64,
    stopping: bool,
    /// What the session cost, US dollars: as counted with the last turn
    /// (None: not known) and as told since.
    cost: (Option<f64>, Option<f64>),
}

impl Acp {
    pub fn new(argv: Vec<String>, start: Start) -> Acp {
        Acp {
            argv,
            cost: (counted(&start), None),
            start,
            next: 0,
            sent: HashMap::new(),
            before: HashMap::new(),
            session: String::new(),
            settings: Vec::new(),
            old_style: Vec::new(),
            tools: HashMap::new(),
            began: HashMap::new(),
            open: None,
            open_at: 0,
            pending: HashMap::new(),
            can_load: false,
            loading: false,
            counter: 0,
            turn_at: 0,
            stopping: false,
        }
    }

    fn call(&mut self, what: Sent, method: &str, params: Value, out: &mut Out) {
        self.next += 1;
        self.sent.insert(self.next, what);
        out.lines
            .push(json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params}));
    }

    fn fresh(&mut self, prefix: &str) -> String {
        self.counter += 1;
        format!("{prefix}{}.{}", self.start.run, self.counter)
    }

    fn notice(&mut self, text: impl Into<String>, error: bool, out: &mut Out) {
        let id = self.fresh("n");
        out.put(Item::new(
            id,
            Kind::Notice {
                text: text.into(),
                error,
            },
        ));
    }

    /// The settings a session offers: `configOptions`, else the older
    /// `models` and `modes`.
    fn learn(&mut self, r: &Value) {
        let choice = |id: &str, label: &str, detail: &str| Choice {
            id: id.into(),
            label: label.into(),
            detail: detail.into(),
            no: false,
        };
        let mut list = Vec::new();
        for o in r["configOptions"].as_array().into_iter().flatten() {
            if s(o, "type") != "select" {
                continue;
            }
            // Options may come in groups.
            let choices = o["options"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|c| match c["options"].as_array() {
                    Some(group) => group.clone(),
                    None => vec![c.clone()],
                })
                .map(|c| choice(s(&c, "value"), s(&c, "name"), s(&c, "description")))
                .collect();
            list.push(Setting {
                id: s(o, "id").to_string(),
                name: s(o, "name").to_string(),
                value: s(o, "currentValue").to_string(),
                choices,
            });
        }
        let has = |list: &[Setting], id: &str| list.iter().any(|x| x.id == id);
        if !has(&list, "model") && r["models"].is_object() {
            let m = &r["models"];
            let all = m["availableModels"].as_array().into_iter().flatten();
            list.insert(
                0,
                Setting {
                    id: "model".into(),
                    name: "Model".into(),
                    value: s(m, "currentModelId").to_string(),
                    choices: all
                        .map(|c| choice(s(c, "modelId"), s(c, "name"), s(c, "description")))
                        .collect(),
                },
            );
            self.old_style.push("model".into());
        }
        if !has(&list, "mode") && r["modes"].is_object() {
            let m = &r["modes"];
            let all = m["availableModes"].as_array().into_iter().flatten();
            list.push(Setting {
                id: "mode".into(),
                name: "Permissions".into(),
                value: s(m, "currentModeId").to_string(),
                choices: all
                    .map(|c| choice(s(c, "id"), s(c, "name"), s(c, "description")))
                    .collect(),
            });
            self.old_style.push("mode".into());
        }
        if !list.is_empty() {
            self.settings = list;
        }
    }

    fn replied(&mut self, what: Sent, v: &Value, now: u64, out: &mut Out) {
        let r = &v["result"];
        let error = v["error"]["message"].as_str().map(|e| {
            // The details say more than "Internal error".
            match v["error"]["data"]["details"].as_str() {
                Some(d) => format!("{e}: {d}"),
                None => e.to_string(),
            }
        });
        match (what, error) {
            (Sent::Init, None) => {
                let c = &r["agentCapabilities"];
                self.can_load = c["loadSession"].as_bool() == Some(true);
                let copies = self.can_load && c["sessionCapabilities"]["fork"].is_object();
                out.set(Patch {
                    images: Some(c["promptCapabilities"]["image"].as_bool() == Some(true)),
                    copies: Some(copies),
                    ..Patch::default()
                });
                match self.start.resume.clone() {
                    Some(id) if copies && self.start.copy.is_some() => {
                        let p = self.place(Some(&id));
                        self.call(Sent::Copy, "session/fork", p, out);
                    }
                    Some(_) if self.start.copy.is_some() => {
                        out.fatal = Some(format!("{} can't copy a conversation", self.argv[0]));
                    }
                    Some(id) if self.can_load => self.load(id, out),
                    _ => {
                        let p = self.place(None);
                        self.call(Sent::Session, "session/new", p, out);
                    }
                }
            }
            (Sent::Copy, None) => self.load(s(r, "sessionId").to_string(), out),
            (Sent::Copy, Some(e)) => {
                out.fatal = Some(format!("{} didn't copy it: {e}", self.argv[0]));
            }
            (Sent::Session, None) => {
                if self.loading {
                    self.close_open(now, out);
                    self.loading = false;
                    if !self.start.shown {
                        self.turn_end(Status::Done, 0, 0, out);
                    }
                } else {
                    self.session = s(r, "sessionId").to_string();
                }
                self.learn(r);
                out.set(Patch {
                    session: Some(self.session.clone()),
                    state: Some(State::Idle),
                    settings: Some(self.settings.clone()),
                    ..Patch::default()
                });
                for (id, value) in self.start.settings.clone() {
                    let differs = self.settings.iter().any(|x| x.id == id && x.value != value)
                        && !value.is_empty();
                    if differs {
                        self.set(&id, &value, out);
                    }
                }
                out.ready = true;
            }
            (Sent::Init | Sent::Session, Some(e)) => {
                out.fatal = Some(format!("{} didn't start: {e}", self.argv[0]));
            }
            (Sent::Prompt, error) => {
                self.close_open(now, out);
                let status = match (&error, s(r, "stopReason")) {
                    (Some(_), _) if !self.stopping => Status::Failed,
                    (_, "cancelled") => Status::Stopped,
                    _ if self.stopping => Status::Stopped,
                    (_, "refusal") => {
                        self.notice("The agent refused to go on", true, out);
                        Status::Failed
                    }
                    (_, "max_tokens" | "max_turn_requests") => {
                        self.notice("The turn reached its limit", true, out);
                        Status::Done
                    }
                    _ => Status::Done,
                };
                if let (Some(e), false) = (error, self.stopping) {
                    self.notice(e, true, out);
                }
                let ms = now.saturating_sub(self.turn_at);
                self.end(status, ms, now, out);
                out.used = Some(self.used(&r["usage"]));
            }
            (Sent::Other, Some(e)) => self.notice(e, true, out),
            (Sent::Other, None) => {
                // set_config_option answers with every option again.
                if r["configOptions"].is_array() {
                    self.learn(r);
                    out.set(Patch {
                        settings: Some(self.settings.clone()),
                        ..Patch::default()
                    });
                }
            }
        }
    }

    /// What the turn used. The protocol has the session's cost so far
    /// (`usage_update`); tokens it leaves to the agent, and `usage` in the
    /// answer to a prompt is the turn's, the session's or one call's,
    /// whatever the agent means. Only OpenCode's is known: the turn's,
    /// without the cache in the input and the reasoning in the output.
    fn used(&mut self, usage: &Value) -> Vec<Used> {
        let n = |k: &str| usage[k].as_u64().unwrap_or(0);
        let mut turn = Used {
            turns: 1,
            ..Used::default()
        };
        if self.argv[0] == "opencode" {
            turn.input = n("inputTokens");
            turn.output = n("outputTokens") + n("thoughtTokens");
            turn.read = n("cachedReadTokens");
            turn.write = n("cachedWriteTokens");
        }
        if let Some(now) = self.cost.1.take() {
            let before = self.cost.0.replace(now);
            // Less than before: counted anew.
            turn.cost = before.map(|b| if now < b { now } else { now - b });
        }
        let model = self.settings.iter().find(|x| x.id == "model");
        turn.model = model.map(|x| x.value.clone()).unwrap_or_default();
        match turn.tokens() > 0 || turn.cost.is_some() {
            true => vec![turn],
            false => Vec::new(),
        }
    }

    /// Where a session is, for the calls that open one.
    fn place(&self, session: Option<&str>) -> Value {
        let mut p = json!({"cwd": self.start.cwd, "mcpServers": []});
        if let Some(id) = session {
            p["sessionId"] = json!(id);
        }
        p
    }

    fn load(&mut self, id: String, out: &mut Out) {
        let p = self.place(Some(&id));
        self.session = id;
        self.loading = true;
        self.call(Sent::Session, "session/load", p, out);
    }

    fn end(&mut self, status: Status, ms: u64, now: u64, out: &mut Out) {
        self.turn_end(status, ms, now, out);
        out.set(Patch {
            state: Some(State::Idle),
            activity: Some(String::new()),
            ..Patch::default()
        });
        out.turn_over = true;
    }

    fn turn_end(&mut self, status: Status, ms: u64, now: u64, out: &mut Out) {
        for (id, mut t) in std::mem::take(&mut self.tools) {
            if t.status == Status::Running {
                t.status = Status::Stopped;
                out.put(Item::new(id, Kind::Tool(t)));
            }
        }
        self.began.clear();
        self.stopping = false;
        let id = self.fresh("end");
        out.put(Item::new(
            id,
            Kind::End {
                ms,
                status,
                cost: 0.0,
                at: now,
                // The protocol copies whole conversations only.
                point: String::new(),
                changes: None,
            },
        ));
    }

    /// The streamed text is complete: something else came.
    fn close_open(&mut self, now: u64, out: &mut Out) {
        if let Some((id, _)) = self.open.take() {
            let ms = now.saturating_sub(self.open_at);
            out.ops.push(Op::Done { id, ms });
        }
    }

    fn chunk(&mut self, u: &Value, what: &'static str, now: u64, out: &mut Out) {
        let text = match s(&u["content"], "type") {
            "text" => s(&u["content"], "text"),
            "image" => "[image]",
            "resource_link" => s(&u["content"], "uri"),
            _ => return,
        };
        // A new message id is a new message (agents that send none write
        // one until something else happens).
        let named = u["messageId"].as_str();
        let same = self.open.as_ref().is_some_and(|(id, w)| {
            *w == what && named.is_none_or(|n| id.starts_with(&format!("{n}#")))
        });
        if same {
            if let Some((id, _)) = &self.open {
                out.append(id, text);
            }
            return;
        }
        self.close_open(now, out);
        // A loaded session doesn't say where its turns end.
        if what == "user" && self.counter > 0 {
            self.turn_end(Status::Done, 0, 0, out);
        }
        self.counter += 1;
        let (run, n) = (self.start.run, self.counter);
        let id = format!("{}#{run}.{n}{what}", named.unwrap_or("m"));
        self.open_at = now;
        let text = text.trim_start_matches('\n').to_string();
        let kind = match what {
            "user" => Kind::User {
                text,
                images: Vec::new(),
                at: 0,
                steer: false,
            },
            "thought" => Kind::Thought {
                text,
                live: true,
                ms: 0,
            },
            _ => Kind::Text { text, live: true },
        };
        out.put(Item::new(id.clone(), kind));
        self.open = Some((id, what));
    }

    fn tool(&mut self, u: &Value, now: u64, out: &mut Out) {
        let id = s(u, "toolCallId").to_string();
        let fresh = !self.tools.contains_key(&id);
        if fresh {
            self.began.insert(id.clone(), now);
        }
        let mut t = self.tools.remove(&id).unwrap_or_default();
        if let Some(n) = u["name"].as_str().or(u["title"].as_str())
            && t.name.is_empty()
        {
            t.name = n.to_string();
        }
        if let Some(k) = u["kind"].as_str() {
            t.kind = match k {
                "read" => ToolKind::Read,
                "edit" | "delete" | "move" => ToolKind::Edit,
                "search" => ToolKind::Search,
                "execute" => ToolKind::Run,
                "fetch" => ToolKind::Web,
                // "think", "other": the name may say more.
                _ => tools::kind(&t.name),
            };
        }
        let cwd = self.start.cwd.clone();
        if u["rawInput"].as_object().is_some_and(|o| !o.is_empty()) {
            let mut fresh = Tool {
                name: t.name.clone(),
                kind: t.kind,
                ..Tool::default()
            };
            tools::describe(&mut fresh, &u["rawInput"], &cwd);
            if !fresh.target.is_empty() {
                t.target = fresh.target;
            }
            t.about = fresh.about;
            if t.diffs.is_empty() {
                t.diffs = fresh.diffs;
            }
        }
        if t.target.is_empty() {
            let place = s(&u["locations"][0], "path");
            let title = s(u, "title");
            t.target = if !place.is_empty() {
                tools::short_path(place, &cwd)
            } else if title != t.name {
                title.trim_matches('`').to_string()
            } else {
                String::new()
            };
        }
        let mut texts = Vec::new();
        let mut diffs = Vec::new();
        for c in u["content"].as_array().into_iter().flatten() {
            match s(c, "type") {
                "content" => texts.push(s(&c["content"], "text").to_string()),
                "diff" => diffs.push(tools::line_diff(
                    &tools::short_path(s(c, "path"), &cwd),
                    s(c, "oldText"),
                    s(c, "newText"),
                )),
                _ => {}
            }
        }
        if !diffs.is_empty() {
            t.diffs = diffs;
        }
        if !texts.is_empty() {
            t.output = shorten(texts.join("\n").trim_end());
        }
        t.status = match s(u, "status") {
            "completed" => Status::Done,
            "failed" => Status::Failed,
            _ => t.status,
        };
        if t.status != Status::Running {
            if t.kind == ToolKind::Edit && t.status == Status::Done {
                t.output.clear();
            }
            if let Some(b) = self.began.remove(&id) {
                t.ms = now.saturating_sub(b);
            }
        }
        self.tools.insert(id.clone(), t.clone());
        out.put(Item::new(id, Kind::Tool(t)));
    }

    fn update(&mut self, u: &Value, now: u64, out: &mut Out) {
        let what = s(u, "sessionUpdate");
        let said = what.ends_with("_chunk") || what.starts_with("tool_call") || what == "plan";
        if said && self.loading && self.start.shown {
            return;
        }
        match what {
            "agent_message_chunk" => self.chunk(u, "text", now, out),
            "agent_thought_chunk" => self.chunk(u, "thought", now, out),
            // Only when a session is loaded: what is sent from here is
            // already shown.
            "user_message_chunk" if self.loading => self.chunk(u, "user", now, out),
            "tool_call" | "tool_call_update" => {
                self.close_open(now, out);
                self.tool(u, now, out);
            }
            "plan" => {
                let todos = u["entries"].as_array().into_iter().flatten().map(|e| Todo {
                    text: s(e, "content").to_string(),
                    status: match s(e, "status") {
                        "completed" => Status::Done,
                        "in_progress" => Status::Running,
                        _ => Status::Stopped,
                    },
                });
                out.set(Patch {
                    todos: Some(todos.collect()),
                    ..Patch::default()
                });
            }
            "available_commands_update" => {
                let list = u["availableCommands"].as_array().into_iter().flatten();
                out.set(Patch {
                    commands: Some(
                        list.map(|c| Command {
                            name: s(c, "name").to_string(),
                            about: s(c, "description").to_string(),
                            hint: s(&c["input"], "hint").to_string(),
                        })
                        .collect(),
                    ),
                    ..Patch::default()
                });
            }
            "usage_update" => {
                let cost = u["cost"]["amount"].as_f64();
                out.set(Patch {
                    used: u["used"].as_u64(),
                    max: u["size"].as_u64(),
                    cost: cost.filter(|c| *c > 0.0),
                    ..Patch::default()
                });
                // Other units (credits) would need a price.
                let cost = cost.filter(|_| u["cost"]["currency"] == "USD");
                match self.loading {
                    // What the session cost before.
                    true => self.cost.0 = cost.or(self.cost.0),
                    false => self.cost.1 = cost.or(self.cost.1),
                }
            }
            "session_info_update" => out.set(Patch {
                title: u["title"].as_str().map(String::from),
                ..Patch::default()
            }),
            "current_mode_update" => {
                if let Some(m) = self.settings.iter_mut().find(|x| x.id == "mode") {
                    m.value = s(u, "currentModeId").to_string();
                    out.set(Patch {
                        settings: Some(self.settings.clone()),
                        ..Patch::default()
                    });
                }
            }
            "config_option_update" => {
                self.learn(u);
                out.set(Patch {
                    settings: Some(self.settings.clone()),
                    ..Patch::default()
                });
            }
            _ => {}
        }
    }

    fn asked(&mut self, request: &Value, method: &str, p: &Value, now: u64, out: &mut Out) {
        if method != "session/request_permission" {
            // Files and terminals of the client: not offered at the start.
            out.lines.push(json!({
                "jsonrpc": "2.0", "id": request,
                "error": {"code": -32601, "message": format!("{method} is not supported")},
            }));
            return;
        }
        let call = &p["toolCall"];
        self.close_open(now, out);
        let mut u = call.clone();
        if u["status"].is_null() {
            u["status"] = json!("pending");
        }
        self.tool(&u, now, out);
        let t = self
            .tools
            .get(s(call, "toolCallId"))
            .cloned()
            .unwrap_or_default();
        let raw = &call["rawInput"];
        let exact = raw["command"].is_string() || raw["cmd"].is_string();
        // The plain "allow once" first: Enter and the Allow button of a
        // notification take the first one.
        let mut options: Vec<&Value> = p["options"].as_array().into_iter().flatten().collect();
        options.sort_by_key(|o| match s(o, "kind") {
            "allow_once" => 0,
            "allow_always" => 1,
            k if !k.starts_with("reject") => 2,
            "reject_once" => 3,
            _ => 4,
        });
        let ask = Ask::Permission {
            title: claude::ask_title(&t),
            target: t.target.clone(),
            // A title may be a short form of the command: only the command
            // itself is one that `ring approve` can judge.
            kind: match t.kind {
                ToolKind::Run if !exact => ToolKind::Other,
                k => k,
            },
            why: t.about.clone(),
            diffs: t.diffs.clone(),
            choices: options
                .into_iter()
                .map(|o| Choice {
                    id: s(o, "optionId").to_string(),
                    label: s(o, "name").to_string(),
                    detail: String::new(),
                    no: s(o, "kind").starts_with("reject"),
                })
                .collect(),
        };
        let id = format!("ask-{request}");
        self.pending.insert(
            id.clone(),
            Pending {
                request: request.clone(),
                ask: ask.clone(),
            },
        );
        out.put(Item::new(
            id,
            Kind::Ask {
                ask,
                answer: None,
                refused: false,
            },
        ));
    }

    fn cancel_asks(&mut self, out: &mut Out) {
        for (id, q) in std::mem::take(&mut self.pending) {
            out.lines.push(json!({
                "jsonrpc": "2.0", "id": q.request,
                "result": {"outcome": {"outcome": "cancelled"}},
            }));
            out.put(Item::new(
                id,
                Kind::Ask {
                    ask: q.ask,
                    answer: Some("Stopped".into()),
                    refused: true,
                },
            ));
        }
    }
}

impl Adapter for Acp {
    fn argv(&self) -> Vec<String> {
        self.argv.clone()
    }

    fn start(&mut self, out: &mut Out) {
        let p = json!({
            "protocolVersion": 1,
            "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false},
                "terminal": false},
            "clientInfo": {"name": "ringmaster", "title": "Ringmaster",
                "version": env!("CARGO_PKG_VERSION")},
        });
        self.call(Sent::Init, "initialize", p, out);
    }

    fn line(&mut self, v: &Value, now: u64, out: &mut Out) {
        let id = &v["id"];
        match v["method"].as_str() {
            Some("session/update") => self.update(&v["params"]["update"], now, out),
            Some(_) if id.is_null() => {}
            Some(m) => self.asked(id, m, &v["params"], now, out),
            None => {
                let Some(n) = id.as_u64() else { return };
                if let Some((id, value)) = self.before.remove(&n)
                    && v["error"].is_object()
                    && let Some(x) = self.settings.iter_mut().find(|x| x.id == id)
                {
                    // Refused: shows what is really set.
                    x.value = value;
                    out.set(Patch {
                        settings: Some(self.settings.clone()),
                        ..Patch::default()
                    });
                }
                if let Some(what) = self.sent.remove(&n) {
                    self.replied(what, v, now, out);
                }
            }
        }
        if self.turn_at == 0 {
            self.turn_at = now;
        }
    }

    fn send(&mut self, text: &str, images: &[String], _steer: bool, out: &mut Out) {
        self.turn_at = 0;
        let mut prompt = Vec::new();
        for path in images {
            match super::host::read_image(path) {
                Ok((mime, data)) => {
                    prompt.push(json!({"type": "image", "mimeType": mime, "data": data}));
                }
                Err(e) => self.notice(format!("{path}: {e}"), true, out),
            }
        }
        if !text.is_empty() {
            prompt.push(json!({"type": "text", "text": text}));
        }
        let p = json!({"sessionId": self.session, "prompt": prompt});
        self.call(Sent::Prompt, "session/prompt", p, out);
    }

    fn stop(&mut self, out: &mut Out) {
        self.stopping = true;
        self.cancel_asks(out);
        out.lines.push(json!({
            "jsonrpc": "2.0", "method": "session/cancel",
            "params": {"sessionId": self.session},
        }));
    }

    fn answer(&mut self, a: &Answer, out: &mut Out) {
        let Some(q) = self.pending.remove(&a.id) else {
            return;
        };
        let choices = match &q.ask {
            Ask::Permission { choices, .. } => choices.clone(),
            _ => Vec::new(),
        };
        let picked = choices
            .iter()
            .find(|c| c.id == a.choice)
            .or_else(|| choices.iter().find(|c| c.no == (a.choice != "allow")));
        let (outcome, words, refused) = match picked {
            Some(c) => (
                json!({"outcome": "selected", "optionId": c.id}),
                c.label.clone(),
                c.no,
            ),
            None => (json!({"outcome": "cancelled"}), "Denied".to_string(), true),
        };
        if refused && !a.note.is_empty() {
            out.later = Some(a.note.clone());
        }
        out.lines.push(json!({
            "jsonrpc": "2.0", "id": q.request, "result": {"outcome": outcome},
        }));
        out.put(Item::new(
            a.id.clone(),
            Kind::Ask {
                ask: q.ask,
                answer: Some(words),
                refused,
            },
        ));
    }

    fn set(&mut self, id: &str, value: &str, out: &mut Out) {
        let Some(x) = self.settings.iter_mut().find(|x| x.id == id) else {
            return;
        };
        let old = std::mem::replace(&mut x.value, value.to_string());
        let (method, p) = match (id, self.old_style.iter().any(|o| o == id)) {
            ("model", true) => (
                "session/set_model",
                json!({"sessionId": self.session, "modelId": value}),
            ),
            ("mode", true) => (
                "session/set_mode",
                json!({"sessionId": self.session, "modeId": value}),
            ),
            _ => (
                "session/set_config_option",
                json!({"sessionId": self.session, "configId": id, "value": value}),
            ),
        };
        self.call(Sent::Other, method, p, out);
        self.before.insert(self.next, (id.to_string(), old));
        out.set(Patch {
            settings: Some(self.settings.clone()),
            ..Patch::default()
        });
    }

    fn comes_back(&self) -> bool {
        self.can_load
    }

    fn compact(&mut self, out: &mut Out) {
        self.send("/compact", &[], false, out);
    }
}

#[cfg(test)]
mod tests {
    use super::super::talk::Talk;
    use super::*;

    fn reply(n: u32, result: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": n, "result": result})
    }

    fn refusal(n: u32, error: &str) -> Value {
        json!({"jsonrpc": "2.0", "id": n, "error": {"code": -1, "message": error}})
    }

    fn update(kind: &str, mut u: Value) -> Value {
        u["sessionUpdate"] = json!(kind);
        json!({"jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": "se", "update": u}})
    }

    fn chunk(kind: &str, id: Option<&str>, text: &str) -> Value {
        let mut u = json!({"content": {"type": "text", "text": text}});
        if let Some(id) = id {
            u["messageId"] = json!(id);
        }
        update(kind, u)
    }

    /// A session in /w with what `offers` says; the next request is 3.
    fn ready(offers: Value, settings: &[(&str, &str)]) -> (Talk<Acp>, Vec<Value>) {
        let start = Start {
            cwd: "/w".into(),
            settings: settings
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..Start::default()
        };
        let (mut t, first) = Talk::new(Acp::new(vec!["opencode".into(), "acp".into()], start));
        assert_eq!(first[0]["method"], "initialize");
        let sent = t.line(reply(
            1,
            json!({"agentCapabilities": {
            "loadSession": true, "promptCapabilities": {"image": true}}}),
        ));
        assert_eq!(sent[0]["method"], "session/new");
        assert!(t.chat.images);
        let mut r = offers;
        r["sessionId"] = json!("se");
        let sent = t.line(reply(2, r));
        assert!(t.last.ready);
        (t, sent)
    }

    fn cost(amount: f64, currency: &str) -> Value {
        let cost = json!({"amount": amount, "currency": currency});
        update("usage_update", json!({"used": 5, "size": 10, "cost": cost}))
    }

    /// A turn that ends with `usage` in the answer to request `n`.
    fn turn(t: &mut Talk<Acp>, n: u32, news: &[Value], usage: Value) -> Vec<Used> {
        t.send("go", false);
        t.lines(news.iter().cloned());
        t.line(reply(n, json!({"stopReason": "end_turn", "usage": usage})));
        t.last.used.take().expect("a turn")
    }

    #[test]
    fn a_turn_counts_what_the_agent_reports() {
        let model = json!({"models": {"currentModelId": "m", "availableModels": []}});
        let (mut t, _) = ready(model.clone(), &[]);
        let usage = json!({"totalTokens": 136, "inputTokens": 10, "outputTokens": 20,
            "thoughtTokens": 5, "cachedReadTokens": 100, "cachedWriteTokens": 1});
        let one = turn(
            &mut t,
            3,
            &[cost(0.25, "USD"), cost(0.5, "USD")],
            usage.clone(),
        );
        let mut want = Used {
            model: "m".into(),
            input: 10,
            output: 25,
            read: 100,
            write: 1,
            cost: Some(0.5),
            turns: 1,
        };
        assert_eq!(one, [want.clone()]);
        // The cost is the session's so far.
        want.cost = Some(0.25);
        assert_eq!(
            turn(&mut t, 4, &[cost(0.75, "USD")], usage.clone()),
            [want.clone()]
        );
        // It said none this time.
        want.cost = None;
        assert_eq!(turn(&mut t, 5, &[], usage.clone()), [want.clone()]);
        assert_eq!(
            turn(&mut t, 6, &[cost(3.0, "credits")], usage.clone()),
            [want]
        );
        // What other agents mean by `usage` nobody knows.
        let (mut t, _) = ready(model, &[]);
        t.a.argv = vec!["gemini".into()];
        assert_eq!(turn(&mut t, 3, &[], usage), []);
    }

    #[test]
    fn a_loaded_sessions_cost_isnt_this_turns() {
        let loaded = |counted: Option<f64>, before: Option<f64>| {
            let start = Start {
                resume: Some("se".into()),
                counted: counted.map(|c| {
                    vec![Used {
                        cost: Some(c),
                        ..Used::default()
                    }]
                }),
                ..Start::default()
            };
            let (mut t, _) = Talk::new(Acp::new(vec!["x".into()], start));
            t.line(reply(
                1,
                json!({"agentCapabilities": {"loadSession": true}}),
            ));
            if let Some(c) = before {
                t.line(cost(c, "USD"));
            }
            t.line(reply(2, json!({})));
            t
        };
        let costs = |t: &mut Talk<Acp>, n, c| -> Vec<Option<f64>> {
            let all = turn(t, n, &[cost(c, "USD")], json!(null));
            all.iter().map(|u| u.cost).collect()
        };
        let mut t = loaded(None, Some(8.0));
        assert_eq!(costs(&mut t, 3, 8.5), [Some(0.5)]);
        let mut t = loaded(Some(8.0), None);
        assert_eq!(costs(&mut t, 3, 8.5), [Some(0.5)]);
        // Nobody knows what it was: not all of it on this turn.
        let mut t = loaded(None, None);
        assert_eq!(costs(&mut t, 3, 8.5), []);
        assert_eq!(costs(&mut t, 4, 9.0), [Some(0.5)]);
    }

    #[test]
    fn settings_of_newer_and_older_agents() {
        // Option lists, some in groups; what isn't a list is left out.
        let new = json!({"configOptions": [
            {"id": "model", "name": "Model", "type": "select", "currentValue": "a", "options": [
                {"name": "One", "options": [{"value": "a", "name": "A"}]},
                {"name": "Two", "options": [{"value": "b", "name": "B"}]}]},
            {"id": "fast", "name": "Fast", "type": "boolean", "currentValue": true},
        ]});
        let (mut t, sent) = ready(new, &[("model", "b"), ("mode", "x")]);
        assert_eq!(t.chat.settings.len(), 1);
        // What the command line asked for goes out at once.
        assert_eq!(sent[0]["method"], "session/set_config_option");
        assert_eq!(
            sent[0]["params"],
            json!({"sessionId": "se", "configId": "model", "value": "b"})
        );
        assert_eq!(t.setting("model"), "model=b (a, b)");
        // Refused: what is really set shows again.
        t.line(refusal(3, "no access to B"));
        assert_eq!(t.setting("model"), "model=a (a, b)");
        assert_eq!(t.show(), ["error: no access to B"]);

        let old = json!({
            "models": {"currentModelId": "m", "availableModels": [
                {"modelId": "m", "name": "M"}, {"modelId": "n", "name": "N"}]},
            "modes": {"currentModeId": "ask", "availableModes": [
                {"id": "ask", "name": "Ask"}, {"id": "yolo", "name": "Yolo"}]},
        });
        let (mut t, _) = ready(old, &[]);
        assert_eq!(t.setting("model"), "model=m (m, n)");
        let sent = t.set("model", "n");
        assert_eq!(sent[0]["method"], "session/set_model");
        assert_eq!(sent[0]["params"]["modelId"], "n");
        let sent = t.set("mode", "yolo");
        assert_eq!(sent[0]["method"], "session/set_mode");
        t.line(reply(4, json!({})));
        assert_eq!(t.setting("mode"), "mode=yolo (ask, yolo)");
        // The agent changes it by itself.
        t.line(update(
            "current_mode_update",
            json!({"currentModeId": "ask"}),
        ));
        assert_eq!(t.setting("mode"), "mode=ask (ask, yolo)");
    }

    #[test]
    fn chunks_become_messages() {
        let (mut t, _) = ready(json!({}), &[]);
        let sent = t.send("hi", false);
        assert_eq!(sent[0]["method"], "session/prompt");
        assert_eq!(
            sent[0]["params"]["prompt"],
            json!([{"type": "text", "text": "hi"}])
        );
        t.lines([
            chunk("agent_thought_chunk", None, "\nLet me "),
            chunk("agent_thought_chunk", None, "see"),
            chunk("agent_message_chunk", Some("a"), "Hel"),
            chunk("agent_message_chunk", Some("a"), "lo"),
            // Another id is another message, one that starts alike too.
            chunk("agent_message_chunk", Some("ab"), "Next"),
            // What we sent ourselves isn't shown twice.
            chunk("user_message_chunk", None, "hi"),
        ]);
        assert_eq!(
            t.show(),
            ["thinks 200: Let me see", "says: Hello", "says: Next …"]
        );
        t.line(reply(3, json!({"stopReason": "end_turn"})));
        assert_eq!(t.show()[2], "says: Next");
        assert_eq!(t.show()[3], "end done 600");
        assert!(t.last.turn_over);
        // Other ends.
        for (reason, shows) in [
            ("max_tokens", "error: The turn reached its limit; end done"),
            ("refusal", "error: The agent refused to go on; end failed"),
            ("cancelled", "end stopped"),
        ] {
            let before = t.chat.items.len();
            let n = t.send("more", false)[0]["id"].as_u64().unwrap() as u32;
            t.line(reply(n, json!({"stopReason": reason})));
            let new = t.show()[before..].join("; ");
            assert!(new.starts_with(shows), "{reason}: {new}");
        }
        let n = t.send("more", false)[0]["id"].as_u64().unwrap() as u32;
        let mut e = refusal(n, "Internal error");
        e["error"]["data"] = json!({"details": "quota used up"});
        t.line(e);
        let all = t.show();
        assert_eq!(all[all.len() - 2], "error: Internal error: quota used up");
        assert!(all[all.len() - 1].starts_with("end failed"));
    }

    #[test]
    fn tools_fill_in_as_they_go() {
        let (mut t, _) = ready(json!({}), &[]);
        t.send("go", false);
        t.line(update(
            "tool_call",
            json!({"toolCallId": "1", "title": "bash", "kind": "execute",
            "status": "pending", "rawInput": {}}),
        ));
        assert_eq!(t.show(), ["Run  [running 0]"]);
        t.lines([
            update(
                "tool_call_update",
                json!({"toolCallId": "1", "status": "in_progress",
                "title": "Run the tests",
                "rawInput": {"command": "npm test", "description": "Run the tests"}}),
            ),
            update(
                "tool_call_update",
                json!({"toolCallId": "1", "status": "completed",
                "content": [{"type": "content", "content": {"type": "text", "text": "ok\n"}}]}),
            ),
            update(
                "tool_call",
                json!({"toolCallId": "2", "title": "edit", "kind": "edit",
                "status": "completed", "locations": [{"path": "/w/a.rs"}],
                "content": [{"type": "diff", "path": "/w/a.rs", "oldText": "a", "newText": "b\nc"},
                    {"type": "content", "content": {"type": "text", "text": "Edited"}}]}),
            ),
            update(
                "tool_call",
                json!({"toolCallId": "3", "title": "`ls -la`", "kind": "execute"}),
            ),
            update(
                "plan",
                json!({"entries": [{"content": "One", "status": "completed"}]}),
            ),
            update(
                "usage_update",
                json!({"used": 5, "size": 10, "cost": {"amount": 0.0}}),
            ),
            update(
                "available_commands_update",
                json!({"availableCommands": [
                {"name": "init", "description": "Set up", "input": {"hint": "<dir>"}}]}),
            ),
            update("session_info_update", json!({"title": "Tests"})),
        ]);
        t.line(reply(3, json!({"stopReason": "end_turn"})));
        assert_eq!(
            t.show()[..3],
            [
                "Run npm test [done 200] > ok",
                "Edit a.rs [done 0] a.rs +2 -1",
                // Still open when the turn ended.
                "Run  [stopped 0]",
            ]
        );
        assert_eq!((t.chat.used, t.chat.max, &*t.chat.title), (5, 10, "Tests"));
        assert_eq!(t.chat.commands[0].hint, "<dir>");
        assert_eq!(t.chat.todos[0].status, Status::Done);
    }

    fn permission(id: Value, call: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": {
            "sessionId": "se", "toolCall": call, "options": [
                {"optionId": "no", "name": "Reject", "kind": "reject_once"},
                {"optionId": "always", "name": "Always allow", "kind": "allow_always"},
                {"optionId": "once", "name": "Allow once", "kind": "allow_once"}]}})
    }

    #[test]
    fn permissions_put_the_plain_yes_first() {
        let (mut t, _) = ready(json!({}), &[]);
        t.send("go", false);
        let call = json!({"toolCallId": "1", "title": "bash", "kind": "execute",
            "rawInput": {"command": "npm test"}});
        t.line(permission(json!(7), call.clone()));
        let q = "asks: Run this command? npm test () Allow once | Always allow | !Reject";
        assert_eq!(t.show(), ["Run npm test [running 0]", q]);
        let sent = t.pick("Allow once", "");
        assert_eq!(
            sent,
            [json!({"jsonrpc": "2.0", "id": 7,
                "result": {"outcome": {"outcome": "selected", "optionId": "once"}}})]
        );
        // Words with a refusal are the next message.
        t.line(permission(json!("8"), call.clone()));
        let sent = t.pick("Reject", "use make");
        assert_eq!(sent[0]["result"]["outcome"]["optionId"], "no");
        assert_eq!(t.last.later.as_deref(), Some("use make"));
        // Only a title: not a command somebody could approve by rule.
        t.line(permission(
            json!(9),
            json!({"toolCallId": "2", "title": "Run it",
            "kind": "execute"}),
        ));
        let Some((_, Ask::Permission { kind, .. })) = t.chat.asking() else {
            panic!()
        };
        assert_eq!(*kind, ToolKind::Other);
        // Stop answers what is open and cancels.
        let sent = t.stop();
        assert_eq!(sent[0]["result"]["outcome"]["outcome"], "cancelled");
        assert_eq!(sent[1]["method"], "session/cancel");
        assert!(t.chat.asking().is_none());
        t.line(refusal(3, "aborted"));
        let all = t.show();
        assert!(all[all.len() - 1].starts_with("end stopped"), "{all:?}");
        assert!(!all.iter().any(|l| l.starts_with("error")), "{all:?}");
        // Files of the client were never offered.
        let sent = t.line(
            json!({"jsonrpc": "2.0", "id": 10, "method": "fs/read_text_file",
            "params": {}}),
        );
        assert_eq!(sent[0]["error"]["code"], -32601);
    }

    #[test]
    fn a_copy_is_made_and_then_loaded() {
        let start = Start {
            cwd: "/w".into(),
            resume: Some("se".into()),
            copy: Some(String::new()),
            ..Start::default()
        };
        let (mut t, _) = Talk::new(Acp::new(vec!["opencode".into()], start.clone()));
        let sent = t.line(reply(
            1,
            json!({"agentCapabilities": {"loadSession": true,
                "sessionCapabilities": {"fork": {}}}}),
        ));
        assert_eq!(sent[0]["method"], "session/fork");
        assert_eq!(sent[0]["params"]["sessionId"], "se");
        let sent = t.line(reply(2, json!({"sessionId": "new"})));
        assert_eq!(sent[0]["method"], "session/load");
        assert_eq!(sent[0]["params"]["sessionId"], "new");
        t.line(chunk("user_message_chunk", Some("1"), "Hello"));
        t.line(reply(3, json!({})));
        assert_eq!(t.show(), ["you: Hello", "end done 0"]);
        assert_eq!(t.chat.session, "new");
        assert!(t.chat.copies && t.last.ready);
        // An agent that can't doesn't go on in the original instead.
        let (mut t, _) = Talk::new(Acp::new(vec!["x".into()], start));
        let sent = t.line(reply(
            1,
            json!({"agentCapabilities": {"loadSession": true}}),
        ));
        assert!(sent.is_empty());
        assert_eq!(t.last.fatal.as_deref(), Some("x can't copy a conversation"));
    }

    #[test]
    fn a_loaded_session_is_replayed() {
        let start = Start {
            cwd: "/w".into(),
            resume: Some("se".into()),
            ..Start::default()
        };
        let (mut t, _) = Talk::new(Acp::new(vec!["opencode".into()], start));
        let sent = t.line(reply(
            1,
            json!({"agentCapabilities": {"loadSession": true}}),
        ));
        assert_eq!(sent[0]["method"], "session/load");
        assert_eq!(sent[0]["params"]["sessionId"], "se");
        t.lines([
            chunk("user_message_chunk", Some("1"), "Hel"),
            chunk("user_message_chunk", Some("1"), "lo"),
            chunk("agent_message_chunk", Some("2"), "Hi"),
        ]);
        t.lines([
            chunk("user_message_chunk", Some("3"), "More"),
            chunk("agent_message_chunk", Some("4"), "Yes"),
        ]);
        t.line(reply(2, json!({})));
        assert_eq!(
            t.show(),
            [
                "you: Hello",
                "says: Hi",
                "end done 0",
                "you: More",
                "says: Yes",
                "end done 0"
            ]
        );
        assert!(t.last.ready && !t.last.turn_over);
        assert_eq!(t.chat.session, "se");
        assert!(!t.chat.copies);
        // The chat shows it already: its program had ended.
        let start = Start {
            resume: Some("se".into()),
            shown: true,
            ..Start::default()
        };
        let (mut t, _) = Talk::new(Acp::new(vec!["opencode".into()], start));
        t.line(reply(
            1,
            json!({"agentCapabilities": {"loadSession": true}}),
        ));
        t.line(chunk("user_message_chunk", Some("1"), "Hello"));
        t.line(update(
            "tool_call",
            json!({"toolCallId": "x", "title": "ls"}),
        ));
        t.line(reply(2, json!({})));
        assert!(t.show().is_empty() && t.last.ready, "{:?}", t.show());
        // Not possible with every agent: then it's a new one.
        let start = Start {
            resume: Some("se".into()),
            ..Start::default()
        };
        let (mut t, _) = Talk::new(Acp::new(vec!["x".into()], start));
        let sent = t.line(reply(1, json!({"agentCapabilities": {}})));
        assert_eq!(sent[0]["method"], "session/new");
        t.line(refusal(2, "sign in first"));
        assert_eq!(
            t.last.fatal.as_deref(),
            Some("x didn't start: sign in first")
        );
    }
}
