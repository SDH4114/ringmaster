//! Codex's app-server protocol (`codex app-server`, JSON-RPC lines),
//! checked against 0.179: threads, turns, items, approvals.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::model::{
    Ask, Choice, Command, Diff, Item, Kind, Op, Patch, Question, Setting, State, Status, Todo,
    Tool, ToolKind, shorten,
};
use super::{Adapter, Answer, Out, Start, claude, s, tools};
use crate::spending::store::Used;

#[derive(Clone, Copy, PartialEq)]
enum Sent {
    Init,
    Models,
    Thread,
    Skills,
    Turns,
    Turn,
    /// Only its error matters.
    Other,
}

struct Pending {
    /// The request's id as it came (a number or a string).
    request: Value,
    method: String,
    /// What each choice answers with.
    decisions: Vec<Value>,
    ask: Ask,
    params: Value,
}

pub struct Codex {
    start: Start,
    next: u64,
    sent: HashMap<u64, Sent>,
    thread: String,
    turn: Option<String>,
    models: Vec<Value>,
    settings: Vec<Setting>,
    /// Settings the person changed: sent with the next turn.
    changed: Vec<String>,
    /// Those that went with the turn that isn't confirmed yet.
    sending: Vec<String>,
    skills: Vec<(String, String)>,
    tools: HashMap<String, Tool>,
    pending: HashMap<String, Pending>,
    /// The plan's limits as last told: `primary`, `secondary`.
    limits: Value,
    /// The tokens of each thread (this one and those of its subagents):
    /// the total that is counted already, and the last one told.
    tokens: HashMap<String, (Used, Used)>,
    counter: u64,
    now: u64,
}

/// What Codex may do without asking: (id, label, detail, approval, sandbox).
const MODES: &[(&str, &str, &str, &str, &str)] = &[
    (
        "read",
        "Read only",
        "Asks before changes and commands that write",
        "on-request",
        "readOnly",
    ),
    (
        "auto",
        "Workspace",
        "Works in this folder, asks for more",
        "on-request",
        "workspaceWrite",
    ),
    (
        "full",
        "Full access",
        "Never asks, no sandbox",
        "never",
        "dangerFullAccess",
    ),
];

/// Codex counts the cache's tokens and the reasoning in (`TokenUsage` of
/// its protocol): input + output are the total.
fn tokens(u: &Value) -> Used {
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    let (read, write) = (n("cachedInputTokens"), n("cacheWriteInputTokens"));
    Used {
        input: n("inputTokens").saturating_sub(read + write),
        output: n("outputTokens"),
        read,
        write,
        turns: 1,
        ..Used::default()
    }
}

impl Codex {
    pub fn new(start: Start) -> Codex {
        Codex {
            start,
            next: 0,
            sent: HashMap::new(),
            thread: String::new(),
            turn: None,
            models: Vec::new(),
            settings: Vec::new(),
            changed: Vec::new(),
            sending: Vec::new(),
            skills: Vec::new(),
            tools: HashMap::new(),
            pending: HashMap::new(),
            limits: Value::Null,
            tokens: HashMap::new(),
            counter: 0,
            now: 0,
        }
    }

    fn call(&mut self, what: Sent, method: &str, params: Value, out: &mut Out) {
        self.next += 1;
        self.sent.insert(self.next, what);
        out.lines
            .push(json!({"id": self.next, "method": method, "params": params}));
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

    fn setting(&mut self, id: &str) -> Option<&mut Setting> {
        self.settings.iter_mut().find(|s| s.id == id)
    }

    fn value(&self, id: &str) -> String {
        self.settings
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.value.clone())
            .unwrap_or_default()
    }

    /// Reasoning levels of the chosen model.
    fn fit_to_model(&mut self) {
        let model = self.value("model");
        let Some(m) = self.models.iter().find(|m| s(m, "model") == model) else {
            return;
        };
        let choices: Vec<Choice> = m["supportedReasoningEfforts"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| Choice {
                id: s(e, "reasoningEffort").to_string(),
                label: claude::effort_label(s(e, "reasoningEffort")),
                detail: s(e, "description").to_string(),
                no: false,
            })
            .collect();
        let default = s(m, "defaultReasoningEffort").to_string();
        if let Some(e) = self.setting("effort") {
            if !choices.iter().any(|c| c.id == e.value) {
                e.value = default;
            }
            e.choices = choices;
        }
    }

    fn show_settings(&self, out: &mut Out) {
        out.set(Patch {
            settings: Some(self.settings.clone()),
            ..Patch::default()
        });
    }

    fn replied(&mut self, what: Sent, r: &Value, error: Option<&str>, out: &mut Out) {
        if let Some(e) = error {
            match what {
                Sent::Init | Sent::Thread => out.fatal = Some(format!("Codex didn't start: {e}")),
                Sent::Turn => {
                    // Not taken over: the next turn brings them again.
                    self.changed.append(&mut self.sending);
                    self.notice(e, true, out);
                    self.put_end(Status::Failed, 0, "", out);
                    self.end(out);
                }
                Sent::Other => self.notice(e, true, out),
                Sent::Turns => {
                    self.notice(format!("The messages didn't load: {e}"), true, out);
                    self.ready(out);
                }
                Sent::Models | Sent::Skills => {}
            }
            return;
        }
        match what {
            Sent::Init => {
                out.lines.push(json!({"method": "initialized"}));
                self.call(Sent::Models, "model/list", json!({}), out);
                let mut p = json!({"cwd": self.start.cwd});
                let method = match &self.start.resume {
                    Some(id) => {
                        p["threadId"] = json!(id);
                        p["excludeTurns"] = json!(true);
                        match self.start.copy.as_deref() {
                            Some("") => "thread/fork",
                            Some(at) => {
                                p["lastTurnId"] = json!(at);
                                "thread/fork"
                            }
                            None => "thread/resume",
                        }
                    }
                    None => "thread/start",
                };
                self.call(Sent::Thread, method, p, out);
                let cwds = json!({"cwds": [self.start.cwd]});
                self.call(Sent::Skills, "skills/list", cwds, out);
            }
            Sent::Models => {
                self.models = r["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|m| m["hidden"].as_bool() != Some(true))
                    .cloned()
                    .collect();
            }
            Sent::Thread => self.opened(r, out),
            Sent::Skills => {
                let mut commands = Vec::new();
                for k in r["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|d| d["skills"].as_array().into_iter().flatten())
                    .filter(|k| k["enabled"].as_bool() != Some(false))
                {
                    self.skills
                        .push((s(k, "name").to_string(), s(k, "path").to_string()));
                    commands.push(Command {
                        name: s(k, "name").to_string(),
                        about: s(k, "description").to_string(),
                        hint: String::new(),
                    });
                }
                out.set(Patch {
                    commands: Some(commands),
                    ..Patch::default()
                });
            }
            // A resumed thread's turns, the newest first.
            Sent::Turns => {
                let turns: Vec<Value> = r["data"].as_array().cloned().unwrap_or_default();
                let now = self.now;
                for t in turns.iter().rev() {
                    let time = |k: &str| t[k].as_u64().map_or(0, |s| s * 1000);
                    self.now = time("startedAt");
                    for i in t["items"].as_array().into_iter().flatten() {
                        self.item(i, true, out);
                    }
                    self.now = time("completedAt");
                    self.turn_end(t, out);
                }
                self.now = now;
                self.ready(out);
            }
            Sent::Turn => {
                self.sending.clear();
                if self.turn.is_none() {
                    self.turn = r["turn"]["id"].as_str().map(String::from);
                }
            }
            Sent::Other => {}
        }
    }

    fn opened(&mut self, r: &Value, out: &mut Out) {
        self.thread = s(&r["thread"], "id").to_string();
        let start = self.start.clone();
        let wanted = |id: &str| {
            start
                .settings
                .iter()
                .find(|(k, v)| k == id && !v.is_empty())
                .map(|(_, v)| v.clone())
        };
        for id in ["model", "effort", "mode"] {
            if wanted(id).is_some() {
                self.changed.push(id.to_string());
            }
        }
        let approval = s(r, "approvalPolicy");
        let sandbox = s(&r["sandbox"], "type");
        let mut modes: Vec<Choice> = MODES
            .iter()
            .map(|m| Choice {
                id: m.0.into(),
                label: m.1.into(),
                detail: m.2.into(),
                no: false,
            })
            .collect();
        let mode = MODES
            .iter()
            .find(|m| m.3 == approval && m.4 == sandbox)
            .map_or("config", |m| m.0);
        if mode == "config" {
            modes.insert(
                0,
                Choice {
                    id: "config".into(),
                    label: "Your config".into(),
                    detail: format!("{approval}, {sandbox}"),
                    no: false,
                },
            );
        }
        let model = wanted("model").unwrap_or_else(|| s(r, "model").to_string());
        let setting = |id: &str, name: &str, value: String, choices: Vec<Choice>| Setting {
            id: id.into(),
            name: name.into(),
            value,
            choices,
        };
        self.settings = vec![
            setting(
                "model",
                "Model",
                model,
                self.models
                    .iter()
                    .map(|m| Choice {
                        id: s(m, "model").to_string(),
                        label: s(m, "displayName").to_string(),
                        detail: s(m, "description").to_string(),
                        no: false,
                    })
                    .collect(),
            ),
            setting(
                "effort",
                "Effort",
                wanted("effort").unwrap_or_else(|| s(r, "reasoningEffort").to_string()),
                Vec::new(),
            ),
            setting(
                "mode",
                "Permissions",
                wanted("mode").unwrap_or_else(|| mode.to_string()),
                modes,
            ),
        ];
        self.fit_to_model();
        // A copy is another conversation from here on.
        let name = r["thread"]["name"].as_str();
        out.set(Patch {
            session: Some(self.thread.clone()),
            title: name.filter(|_| self.start.copy.is_none()).map(String::from),
            settings: Some(self.settings.clone()),
            steers: Some(true),
            images: Some(true),
            copies: Some(true),
            ..Patch::default()
        });
        if self.start.resume.is_some() && !self.start.shown {
            let p = json!({
                "threadId": self.thread, "itemsView": "full", "limit": 60, "sortDirection": "desc",
            });
            // The first message waits for them.
            self.call(Sent::Turns, "thread/turns/list", p, out);
        } else {
            self.ready(out);
        }
    }

    /// Everything that was said is shown: the chat can go on.
    fn ready(&self, out: &mut Out) {
        out.ready = true;
        out.set(Patch {
            state: Some(State::Idle),
            ..Patch::default()
        });
    }

    fn put_tool(&mut self, id: &str, t: Tool, out: &mut Out) {
        self.tools.insert(id.to_string(), t.clone());
        out.put(Item::new(id, Kind::Tool(t)));
    }

    /// An item began or ended.
    fn item(&mut self, i: &Value, over: bool, out: &mut Out) {
        let id = s(i, "id").to_string();
        let cwd = self.start.cwd.clone();
        let status = match s(i, "status") {
            "failed" => Status::Failed,
            "declined" => Status::Stopped,
            _ if over => Status::Done,
            _ => Status::Running,
        };
        let ms = i["durationMs"].as_u64().unwrap_or(0);
        let tool = |name: &str, kind: ToolKind| Tool {
            name: name.into(),
            kind,
            status,
            ms,
            ..Tool::default()
        };
        match s(i, "type") {
            "userMessage" => {
                let c = i["content"].as_array().into_iter().flatten();
                let text: Vec<&str> = c
                    .filter(|c| s(c, "type") == "text")
                    .map(|c| s(c, "text"))
                    .collect();
                // The host already shows what was sent from here.
                if self.turn.is_none() && over && !text.is_empty() {
                    out.put(Item::new(
                        id,
                        Kind::User {
                            text: text.join("\n"),
                            images: Vec::new(),
                            at: i["startedAtMs"].as_u64().unwrap_or(self.now),
                            steer: false,
                        },
                    ));
                }
            }
            "agentMessage" | "plan" => {
                let text = s(i, "text").to_string();
                if over && text.trim().is_empty() {
                    out.ops.push(Op::Remove { id: id.clone() });
                } else {
                    out.put(Item::new(id.as_str(), Kind::Text { text, live: !over }));
                }
                // One from an earlier run is history: nobody waits for it.
                if over && s(i, "delivery") == "async" && self.turn.is_some() {
                    self.asked_meanwhile(&id, &i["questions"], out);
                }
            }
            "reasoning" => {
                let part = |k: &str| -> Vec<&str> {
                    let list = i[k].as_array().into_iter().flatten();
                    list.filter_map(Value::as_str).collect()
                };
                let text = part("summary").join("\n\n");
                if over && text.trim().is_empty() {
                    out.ops.push(Op::Remove { id });
                } else {
                    out.put(Item::new(
                        id,
                        Kind::Thought {
                            text,
                            live: !over,
                            ms,
                        },
                    ));
                }
            }
            "commandExecution" => {
                let actions = i["commandActions"].as_array().cloned().unwrap_or_default();
                let mut t = tool("shell", ToolKind::Run);
                t.target = tools::tidy_command(s(i, "command"), &cwd);
                // Codex says when a command only reads or looks around.
                if let [a] = &actions[..] {
                    let path = tools::short_path(s(a, "path"), &cwd);
                    match s(a, "type") {
                        "read" => {
                            t.kind = ToolKind::Read;
                            t.target = path;
                        }
                        "listFiles" => {
                            t.kind = ToolKind::List;
                            t.target = if path.is_empty() { ".".into() } else { path };
                        }
                        "search" if !s(a, "query").is_empty() => {
                            t.kind = ToolKind::Search;
                            t.target = match path.as_str() {
                                "" | "." => s(a, "query").to_string(),
                                p => format!("{} in {p}", s(a, "query")),
                            };
                        }
                        _ => {}
                    }
                }
                t.output = shorten(s(i, "aggregatedOutput").trim_end());
                if over && status == Status::Failed {
                    let code = i["exitCode"].as_i64().unwrap_or(0);
                    if code > 0 {
                        t.output = format!("{}\nexit code {code}", t.output).trim().into();
                    }
                }
                self.put_tool(&id, t, out);
            }
            "fileChange" => {
                let changes = i["changes"].as_array().cloned().unwrap_or_default();
                let mut t = tool("apply_patch", ToolKind::Edit);
                t.diffs = changes.iter().map(|c| file_diff(c, &cwd)).collect();
                t.target = match &t.diffs[..] {
                    [] => String::new(),
                    [one] => one.path.clone(),
                    [first, rest @ ..] => format!("{} and {} more", first.path, rest.len()),
                };
                if let [c] = &changes[..]
                    && s(&c["kind"], "type") == "add"
                {
                    t.name = "create_file".into();
                }
                self.put_tool(&id, t, out);
            }
            "mcpToolCall" => {
                let mut t = tool(s(i, "tool"), ToolKind::Mcp);
                t.target = format!("{} · {}", s(i, "server"), s(i, "tool"));
                let content = i["result"]["content"].as_array().into_iter().flatten();
                let text: Vec<&str> = content.map(|c| s(c, "text")).collect();
                t.output = match i["error"]["message"].as_str() {
                    Some(e) => e.to_string(),
                    None => shorten(text.join("\n").trim()),
                };
                self.put_tool(&id, t, out);
            }
            "dynamicToolCall" => {
                let mut t = tool(s(i, "tool"), tools::kind(s(i, "tool")));
                tools::describe(&mut t, &i["arguments"], &cwd);
                self.put_tool(&id, t, out);
            }
            "collabAgentToolCall" => {
                let mut t = tool(s(i, "tool"), ToolKind::Agent);
                t.target = s(i, "prompt").lines().next().unwrap_or("").to_string();
                self.put_tool(&id, t, out);
            }
            "webSearch" => {
                let mut t = tool("web_search", ToolKind::Web);
                t.target = s(i, "query").to_string();
                self.put_tool(&id, t, out);
            }
            "imageView" => {
                let mut t = tool("view_image", ToolKind::Read);
                t.target = tools::short_path(s(i, "path"), &cwd);
                self.put_tool(&id, t, out);
            }
            "contextCompaction" if over => {
                out.put(Item::new(
                    id,
                    Kind::Notice {
                        text: "Context compacted".into(),
                        error: false,
                    },
                ));
            }
            _ => {}
        }
    }

    /// A message with questions the turn doesn't wait for.
    fn asked_meanwhile(&mut self, id: &str, questions: &Value, out: &mut Out) {
        let list = questions.as_array().into_iter().flatten();
        let questions: Vec<Question> = list
            .filter(|q| !s(q, "title").trim().is_empty())
            .enumerate()
            .map(|(n, q)| Question {
                id: n.to_string(),
                header: String::new(),
                text: s(q, "title").to_string(),
                choices: q["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|o| Choice {
                        id: o.to_string(),
                        label: o.to_string(),
                        detail: String::new(),
                        no: false,
                    })
                    .collect(),
                many: false,
            })
            .collect();
        if questions.is_empty() {
            return;
        }
        out.put(Item::new(
            format!("{id}:ask"),
            Kind::Ask {
                ask: Ask::Questions {
                    questions,
                    meanwhile: true,
                },
                answer: None,
                refused: false,
            },
        ));
    }

    /// The running turn is over.
    fn end(&mut self, out: &mut Out) {
        self.turn = None;
        out.set(Patch {
            state: Some(State::Idle),
            activity: Some(String::new()),
            ..Patch::default()
        });
        out.turn_over = true;
    }

    /// `point`: the turn's id.
    fn put_end(&mut self, status: Status, ms: u64, point: &str, out: &mut Out) {
        let ids: Vec<String> = self.tools.keys().cloned().collect();
        for id in ids {
            let Some(mut t) = self.tools.remove(&id) else {
                continue;
            };
            if t.status == Status::Running {
                t.status = Status::Stopped;
                out.put(Item::new(id, Kind::Tool(t)));
            }
        }
        let id = self.fresh("end");
        out.put(Item::new(
            id,
            Kind::End {
                ms,
                status,
                cost: 0.0,
                at: self.now,
                point: point.to_string(),
                changes: None,
            },
        ));
    }

    /// How a turn ended: one that ran now, or one from before.
    fn turn_end(&mut self, turn: &Value, out: &mut Out) {
        let status = match s(turn, "status") {
            "failed" => Status::Failed,
            "interrupted" => Status::Stopped,
            _ => Status::Done,
        };
        if let Some(e) = turn["error"]["message"].as_str() {
            self.notice(e, true, out);
        }
        let ms = turn["durationMs"].as_u64().unwrap_or(0);
        self.put_end(status, ms, s(turn, "id"), out);
    }

    /// When the limits that are used up reset, Unix milliseconds (0 = it
    /// didn't say).
    fn resets(&self) -> u64 {
        let windows = ["primary", "secondary"].map(|w| &self.limits[w]);
        let used = |w: &Value| w["usedPercent"].as_f64().unwrap_or(0.0);
        // The number may be from just before the refusal.
        let full = windows.iter().map(|w| used(w)).fold(0.0, f64::max);
        if full < 90.0 {
            return 0;
        }
        let spent = windows.iter().filter(|w| used(w) >= full.min(100.0));
        let resets: Vec<u64> = spent
            .map(|w| w["resetsAt"].as_u64().unwrap_or(0) * 1000)
            .collect();
        match resets.contains(&0) {
            true => 0,
            false => resets.into_iter().max().unwrap_or(0),
        }
    }

    /// A thread's tokens: its total grows, also over the times it is
    /// resumed.
    fn count(&mut self, p: &Value) {
        let thread = s(p, "threadId");
        let own = thread.is_empty() || thread == self.thread;
        let total = tokens(&p["tokenUsage"]["total"]);
        let before = total.since(&tokens(&p["tokenUsage"]["last"]));
        // Told before a turn runs, it is what the turns before used.
        let turn = p["turnId"].as_str();
        let runs = self.turn.is_some() && (turn.is_none() || turn == self.turn.as_deref());
        let thread = if own { "" } else { thread }.to_string();
        let first = || match own && !runs {
            true => (total.clone(), total.clone()),
            false => (before.clone(), total.clone()),
        };
        let known = self.tokens.entry(thread).or_insert_with(first);
        if total.fell(&known.0) {
            known.0 = before;
        }
        known.1 = total;
    }

    /// What came to the totals since the last turn ended. Codex reports no
    /// cost, and no model with the tokens: this thread's is the chosen one.
    fn used(&mut self) -> Option<Vec<Used>> {
        let mut own = Used::default();
        let mut others = Used {
            turns: 1,
            ..Used::default()
        };
        for (thread, (counted, now)) in &mut self.tokens {
            let news = now.since(counted);
            *counted = now.clone();
            match thread.is_empty() {
                true => own = news,
                false => {
                    others.add(&news);
                    others.turns = 1;
                }
            }
        }
        own.model = self.value("model");
        let all = [own, others].into_iter().filter(|u| !u.is_empty());
        let all: Vec<Used> = all.collect();
        (!all.is_empty()).then_some(all)
    }

    fn notified(&mut self, method: &str, p: &Value, out: &mut Out) {
        if method == "thread/tokenUsage/updated" {
            self.count(p);
        }
        // Another thread's news (a subagent's) stays out of this chat.
        if let Some(t) = p["threadId"].as_str()
            && !self.thread.is_empty()
            && t != self.thread
        {
            return;
        }
        match method {
            "turn/started" => self.turn = p["turn"]["id"].as_str().map(String::from),
            "turn/completed" => {
                self.turn_end(&p["turn"], out);
                out.used = self.used();
                if p["turn"]["error"]["codexErrorInfo"] == "usageLimitExceeded" {
                    out.limit = Some(self.resets());
                }
                self.end(out);
            }
            "item/started" => self.item(&p["item"], false, out),
            "item/completed" => self.item(&p["item"], true, out),
            "item/agentMessage/delta"
            | "item/plan/delta"
            | "item/reasoning/summaryTextDelta"
            | "item/commandExecution/outputDelta" => out.append(s(p, "itemId"), s(p, "delta")),
            "item/reasoning/summaryPartAdded" if p["summaryIndex"].as_u64().unwrap_or(0) > 0 => {
                out.append(s(p, "itemId"), "\n\n");
            }
            "turn/plan/updated" => {
                let todos = p["plan"].as_array().into_iter().flatten().map(|t| Todo {
                    text: s(t, "step").to_string(),
                    status: match s(t, "status") {
                        "completed" => Status::Done,
                        "inProgress" => Status::Running,
                        _ => Status::Stopped,
                    },
                });
                out.set(Patch {
                    todos: Some(todos.collect()),
                    ..Patch::default()
                });
            }
            "thread/tokenUsage/updated" => {
                let u = &p["tokenUsage"];
                out.set(Patch {
                    used: u["last"]["totalTokens"].as_u64(),
                    max: u["modelContextWindow"].as_u64(),
                    ..Patch::default()
                });
            }
            // Only what changed is told. A single model's quota has its
            // own id.
            "account/rateLimits/updated"
                if matches!(p["rateLimits"]["limitId"].as_str(), None | Some("codex")) =>
            {
                for w in ["primary", "secondary"] {
                    for (k, v) in p["rateLimits"][w].as_object().into_iter().flatten() {
                        self.limits[w][k] = v.clone();
                    }
                }
            }
            "thread/name/updated" => out.set(Patch {
                title: p["threadName"].as_str().map(String::from),
                ..Patch::default()
            }),
            "error" => {
                if p["willRetry"].as_bool() == Some(true) {
                    out.set(Patch {
                        activity: Some("Reconnecting".into()),
                        ..Patch::default()
                    });
                }
                // Else the turn's own end says it.
            }
            "serverRequest/resolved" => {
                let found = self
                    .pending
                    .iter()
                    .find(|(_, q)| q.request == p["requestId"])
                    .map(|(k, _)| k.clone());
                if let Some(id) = found {
                    self.pending.remove(&id);
                    out.ops.push(Op::Remove { id });
                }
            }
            _ => {}
        }
    }

    /// The answer to a request for leave to edit when it is there to read.
    /// Its sandbox only makes it ask.
    fn refusal(&self, method: &str, p: &Value) -> Option<Value> {
        let given = |v: &Value| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty());
        let writes = |fs: &Value| {
            let all = fs.as_object().into_iter().flatten();
            all.into_iter().any(|(k, v)| k != "read" && given(v))
        };
        match method {
            _ if !self.start.read_only => None,
            "item/fileChange/requestApproval" => Some(json!({"decision": "decline"})),
            "item/permissions/requestApproval" if writes(&p["permissions"]["fileSystem"]) => {
                Some(json!({"permissions": {}}))
            }
            _ => None,
        }
    }

    /// Codex asks the person.
    fn asked(&mut self, request: &Value, method: &str, p: &Value, out: &mut Out) {
        if let Some(no) = self.refusal(method, p) {
            out.lines.push(json!({"id": request, "result": no}));
            return;
        }
        let cwd = self.start.cwd.clone();
        let mut decisions = Vec::new();
        let mut choices = Vec::new();
        let mut offer = |label: String, no: bool, answer: Value| {
            choices.push(Choice {
                id: decisions.len().to_string(),
                label,
                detail: String::new(),
                no,
            });
            decisions.push(answer);
        };
        let ask = match method {
            "item/commandExecution/requestApproval" => {
                let fallback = vec![json!("accept"), json!("decline")];
                for d in p["availableDecisions"].as_array().unwrap_or(&fallback) {
                    let answer = json!({"decision": d});
                    match d.as_str() {
                        Some("accept") => offer("Allow".into(), false, answer),
                        Some("acceptForSession") => {
                            offer("Allow in this session".into(), false, answer);
                        }
                        Some("decline" | "cancel") => offer("Deny".into(), true, answer),
                        Some(_) => {}
                        None => {
                            let rule = &d["acceptWithExecpolicyAmendment"]["execpolicy_amendment"];
                            if let Some(words) = rule.as_array() {
                                let words: Vec<&str> =
                                    words.iter().filter_map(Value::as_str).collect();
                                let what: String =
                                    words.join(" ").trim().chars().take(40).collect();
                                offer(format!("Always allow {what}"), false, answer);
                            }
                        }
                    }
                }
                Ask::Permission {
                    title: "Run this command?".into(),
                    target: tools::tidy_command(s(p, "command"), &cwd),
                    kind: ToolKind::Run,
                    why: s(p, "reason").to_string(),
                    diffs: Vec::new(),
                    choices,
                }
            }
            "item/fileChange/requestApproval" => {
                for (label, no, d) in [
                    ("Allow", false, "accept"),
                    ("Allow in this session", false, "acceptForSession"),
                    ("Deny", true, "decline"),
                ] {
                    offer(label.into(), no, json!({"decision": d}));
                }
                let t = self.tools.get(s(p, "itemId")).cloned().unwrap_or_default();
                Ask::Permission {
                    title: "Change these files?".into(),
                    target: t.target,
                    kind: ToolKind::Edit,
                    why: s(p, "reason").to_string(),
                    diffs: t.diffs,
                    choices,
                }
            }
            "item/permissions/requestApproval" => {
                let granted = p["permissions"].clone();
                offer(
                    "Allow".into(),
                    false,
                    json!({"permissions": granted, "scope": "turn"}),
                );
                offer(
                    "Allow in this session".into(),
                    false,
                    json!({"permissions": granted, "scope": "session"}),
                );
                offer("Deny".into(), true, json!({"permissions": {}}));
                let fs = &p["permissions"]["fileSystem"];
                let paths: Vec<&str> = ["write", "read"]
                    .iter()
                    .flat_map(|k| fs[k].as_array().into_iter().flatten())
                    .filter_map(Value::as_str)
                    .collect();
                Ask::Permission {
                    title: "Allow more access?".into(),
                    target: if paths.is_empty() {
                        "Network".into()
                    } else {
                        paths.join(", ")
                    },
                    kind: ToolKind::Other,
                    why: s(p, "reason").to_string(),
                    diffs: Vec::new(),
                    choices,
                }
            }
            "item/tool/requestUserInput" => Ask::Questions {
                questions: p["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|q| Question {
                        id: s(q, "id").to_string(),
                        header: s(q, "header").to_string(),
                        text: s(q, "question").to_string(),
                        choices: q["options"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|o| Choice {
                                id: s(o, "label").to_string(),
                                label: s(o, "label").to_string(),
                                detail: s(o, "description").to_string(),
                                no: false,
                            })
                            .collect(),
                        many: false,
                    })
                    .collect(),
                meanwhile: false,
            },
            "mcpServer/elicitation/request" => {
                out.lines
                    .push(json!({"id": request, "result": {"action": "decline"}}));
                self.notice(
                    "An MCP server asked for a form: not supported here yet",
                    true,
                    out,
                );
                return;
            }
            _ => {
                out.lines.push(json!({
                    "id": request,
                    "error": {"code": -32601, "message": format!("{method} is not supported")},
                }));
                return;
            }
        };
        let id = format!("ask-{request}");
        self.pending.insert(
            id.clone(),
            Pending {
                request: request.clone(),
                method: method.to_string(),
                decisions,
                ask: ask.clone(),
                params: p.clone(),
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

    fn input(&self, text: &str, images: &[String]) -> Value {
        let mut list: Vec<Value> = images
            .iter()
            .map(|p| json!({"type": "localImage", "path": p}))
            .collect();
        // "/name rest" of a skill is "$name rest" for Codex.
        let skill = text.strip_prefix('/').and_then(|t| {
            let name = t.split_whitespace().next()?;
            self.skills.iter().find(|(n, _)| n == name)
        });
        let text = match skill {
            Some((name, path)) => {
                list.push(json!({"type": "skill", "name": name, "path": path}));
                format!("${}", &text[1..])
            }
            None => text.to_string(),
        };
        if !text.is_empty() {
            list.push(json!({"type": "text", "text": text, "text_elements": []}));
        }
        Value::Array(list)
    }
}

/// A changed file of a patch: updates come as unified diffs, new and
/// deleted files as their text.
fn file_diff(c: &Value, cwd: &str) -> Diff {
    let path = tools::short_path(s(c, "path"), cwd);
    let text = s(c, "diff");
    let unified = text.lines().any(|l| l.starts_with("@@"));
    match s(&c["kind"], "type") {
        "add" if !unified => tools::line_diff(&path, "", text),
        "delete" if !unified => tools::line_diff(&path, text, ""),
        _ => Diff::new(
            path,
            text.lines()
                .filter(|l| !l.starts_with("---") && !l.starts_with("+++"))
                .map(String::from)
                .collect(),
        ),
    }
}

impl Adapter for Codex {
    fn argv(&self) -> Vec<String> {
        vec!["codex".into(), "app-server".into()]
    }

    fn start(&mut self, out: &mut Out) {
        let info = json!({
            "clientInfo": {"name": "ringmaster", "title": "Ringmaster",
                "version": env!("CARGO_PKG_VERSION")},
            "capabilities": {"experimentalApi": true},
        });
        self.call(Sent::Init, "initialize", info, out);
    }

    fn line(&mut self, v: &Value, now: u64, out: &mut Out) {
        self.now = now;
        let id = &v["id"];
        match v["method"].as_str() {
            Some(m) if id.is_null() => self.notified(m, &v["params"], out),
            Some(m) => self.asked(id, m, &v["params"], out),
            None => {
                let Some(what) = id.as_u64().and_then(|i| self.sent.remove(&i)) else {
                    return;
                };
                let error = v["error"]["message"].as_str();
                self.replied(what, &v["result"], error, out);
            }
        }
    }

    fn send(&mut self, text: &str, images: &[String], steer: bool, out: &mut Out) {
        let input = self.input(text, images);
        if steer && let Some(turn) = self.turn.clone() {
            let p = json!({"threadId": self.thread, "expectedTurnId": turn, "input": input});
            self.call(Sent::Other, "turn/steer", p, out);
            return;
        }
        let mut p = json!({"threadId": self.thread, "input": input});
        self.sending = std::mem::take(&mut self.changed);
        for id in &self.sending {
            let v = self.value(id);
            if id == "mode" {
                if let Some(m) = MODES.iter().find(|m| m.0 == v) {
                    p["approvalPolicy"] = json!(m.3);
                    let mut sandbox = json!({"type": m.4});
                    if m.4 != "dangerFullAccess" {
                        sandbox["networkAccess"] = json!(false);
                    }
                    if m.4 == "workspaceWrite" {
                        sandbox["writableRoots"] = json!([]);
                        sandbox["excludeSlashTmp"] = json!(false);
                        sandbox["excludeTmpdirEnvVar"] = json!(false);
                    }
                    p["sandboxPolicy"] = sandbox;
                }
            } else {
                p[id] = json!(v);
            }
        }
        self.call(Sent::Turn, "turn/start", p, out);
    }

    fn stop(&mut self, out: &mut Out) {
        for (id, q) in std::mem::take(&mut self.pending) {
            out.put(Item::new(
                id,
                Kind::Ask {
                    ask: q.ask,
                    answer: Some("Stopped".into()),
                    refused: true,
                },
            ));
        }
        if let Some(turn) = self.turn.clone() {
            let p = json!({"threadId": self.thread, "turnId": turn});
            self.call(Sent::Other, "turn/interrupt", p, out);
        }
    }

    fn answer(&mut self, a: &Answer, out: &mut Out) {
        let Some(q) = self.pending.remove(&a.id) else {
            return;
        };
        let (result, words, refused) = if q.method == "item/tool/requestUserInput" {
            let mut map = serde_json::Map::new();
            let mut words = Vec::new();
            for (id, picked) in &a.answers {
                words.push(picked.join(", "));
                map.insert(id.clone(), json!({"answers": picked}));
            }
            // Every question needs an entry.
            for x in q.params["questions"].as_array().into_iter().flatten() {
                map.entry(s(x, "id")).or_insert(json!({"answers": []}));
            }
            let empty = words.is_empty();
            let words = if empty {
                "Not answered".to_string()
            } else {
                words.join(" · ")
            };
            (json!({"answers": map}), words, empty)
        } else {
            let choices = match &q.ask {
                Ask::Permission { choices, .. } => choices.clone(),
                _ => Vec::new(),
            };
            // No choice = refuse.
            let at = choices
                .iter()
                .position(|c| c.id == a.choice || (a.choice.is_empty() && c.no))
                .or_else(|| choices.iter().position(|c| c.no == (a.choice != "allow")));
            let Some(at) = at else { return };
            let c = &choices[at];
            let mut words = match (c.no, c.label.as_str()) {
                (true, _) => "Denied".to_string(),
                (false, "Allow") => "Allowed".to_string(),
                (false, l) => l
                    .replacen("allow", "allowed", 1)
                    .replacen("Allow", "Allowed", 1),
            };
            if c.no && !a.note.is_empty() {
                words = format!("Denied: {}", a.note);
            }
            (q.decisions[at].clone(), words, c.no)
        };
        let ends = result["decision"] == "cancel";
        out.lines.push(json!({"id": q.request, "result": result}));
        out.put(Item::new(
            a.id.clone(),
            Kind::Ask {
                ask: q.ask,
                answer: Some(words),
                refused,
            },
        ));
        if refused && !a.note.is_empty() {
            // A plain refusal lets the turn go on: the note goes into it.
            // The other one ends it.
            if ends || self.turn.is_none() {
                out.later = Some(a.note.clone());
            } else {
                self.send(&a.note, &[], true, out);
            }
        }
    }

    fn set(&mut self, id: &str, value: &str, out: &mut Out) {
        let Some(x) = self.setting(id) else { return };
        x.value = value.to_string();
        if !self.changed.iter().any(|c| c == id) {
            self.changed.push(id.to_string());
        }
        if id == "model" {
            self.fit_to_model();
        }
        self.show_settings(out);
    }

    fn compact(&mut self, out: &mut Out) {
        let p = json!({"threadId": self.thread});
        self.call(Sent::Other, "thread/compact/start", p, out);
    }

    fn rename(&mut self, title: &str, out: &mut Out) {
        let p = json!({"threadId": self.thread, "name": title});
        self.call(Sent::Other, "thread/name/set", p, out);
    }
}

#[cfg(test)]
mod tests {
    use super::super::talk::Talk;
    use super::*;

    fn reply(n: u32, result: Value) -> Value {
        json!({"id": n, "result": result})
    }

    fn refusal(n: u32, error: &str) -> Value {
        json!({"id": n, "error": {"code": -1, "message": error}})
    }

    fn news(method: &str, mut params: Value) -> Value {
        params["threadId"] = json!("th");
        json!({"method": method, "params": params})
    }

    fn item(over: bool, item: Value) -> Value {
        let what = if over {
            "item/completed"
        } else {
            "item/started"
        };
        news(what, json!({"item": item}))
    }

    fn methods(lines: &[Value]) -> Vec<&str> {
        lines.iter().map(|l| s(l, "method")).collect()
    }

    fn models() -> Value {
        let efforts = |all: &[&str]| -> Vec<Value> {
            all.iter()
                .map(|e| json!({"reasoningEffort": e, "description": ""}))
                .collect()
        };
        json!({"data": [
            {"model": "big", "displayName": "Big", "description": "Smart",
                "defaultReasoningEffort": "medium",
                "supportedReasoningEfforts": efforts(&["low", "medium", "xhigh"])},
            {"model": "small", "displayName": "Small", "description": "Quick",
                "defaultReasoningEffort": "low", "supportedReasoningEfforts": efforts(&["low"])},
            {"model": "old", "hidden": true},
        ]})
    }

    /// A thread in /w, ready for the first message; the next request is 5.
    fn ready(start: Start, sandbox: &str) -> Talk<Codex> {
        let (mut t, first) = Talk::new(Codex::new(Start {
            cwd: "/w".into(),
            ..start
        }));
        assert_eq!(methods(&first), ["initialize"]);
        let sent = t.line(reply(1, json!({})));
        assert_eq!(s(&sent[0], "method"), "initialized");
        assert_eq!(s(&sent[1], "method"), "model/list");
        t.line(reply(2, models()));
        t.line(reply(
            4,
            json!({"data": [{"skills": [
                {"name": "tidy", "description": "Tidies up", "path": "/s/tidy", "enabled": true},
                {"name": "off", "enabled": false},
            ]}]}),
        ));
        t.line(reply(
            3,
            json!({
                "thread": {"id": "th", "name": "A chat"}, "model": "big",
                "reasoningEffort": "xhigh", "approvalPolicy": "on-request",
                "sandbox": {"type": sandbox},
            }),
        ));
        assert!(t.last.ready);
        t
    }

    /// Input with the cache, cached, output, as Codex counts them.
    fn told(thread: &str, turn: &str, total: [u64; 3], last: [u64; 3]) -> Value {
        let of = |[input, cached, output]: [u64; 3]| {
            json!({"inputTokens": input, "cachedInputTokens": cached,
                "outputTokens": output, "totalTokens": input + output})
        };
        let mut v = news(
            "thread/tokenUsage/updated",
            json!({"turnId": turn, "tokenUsage": {"total": of(total), "last": of(last)}}),
        );
        v["params"]["threadId"] = json!(thread);
        v
    }

    /// A turn with these news: its model and tokens (input, output, cache).
    fn turn(t: &mut Talk<Codex>, id: &str, all: Vec<Value>) -> Vec<(String, [u64; 3])> {
        t.send("go", false);
        t.line(news("turn/started", json!({"turn": {"id": id}})));
        t.lines(all);
        t.line(news(
            "turn/completed",
            json!({"turn": {"id": id, "status": "completed"}}),
        ));
        let used = t.last.used.take().into_iter().flatten();
        used.map(|u| {
            assert_eq!((u.cost, u.turns), (None, 1), "Codex reports no cost");
            (u.model, [u.input, u.output, u.read])
        })
        .collect()
    }

    #[test]
    fn a_turn_counts_only_what_came_to_the_total() {
        let mut t = ready(Start::default(), "workspaceWrite");
        let first = turn(
            &mut t,
            "a",
            vec![
                told("th", "a", [100, 40, 10], [100, 40, 10]),
                told("th", "a", [300, 140, 30], [200, 100, 20]),
                // The same again (it does so with the plan's limits).
                told("th", "a", [300, 140, 30], [200, 100, 20]),
            ],
        );
        assert_eq!(first, [("big".into(), [160, 30, 140])]);
        // A subagent has a thread of its own, its model isn't told.
        let next = turn(
            &mut t,
            "b",
            vec![
                told("th", "b", [400, 140, 35], [100, 0, 5]),
                told("sub", "x", [50, 0, 5], [50, 0, 5]),
                told("sub", "x", [70, 0, 6], [20, 0, 1]),
            ],
        );
        assert_eq!(next, [("big".into(), [100, 5, 0]), ("".into(), [70, 6, 0])]);
        assert_eq!(turn(&mut t, "c", vec![]), []);
    }

    #[test]
    fn a_resumed_thread_isnt_counted_twice() {
        let resumed = || {
            let start = Start {
                resume: Some("th".into()),
                shown: true,
                ..Start::default()
            };
            let (mut t, _) = Talk::new(Codex::new(start));
            t.a.thread = "th".into();
            t
        };
        let now = || vec![told("th", "n", [1010, 0, 101], [10, 0, 1])];
        // It says at once where the total stands...
        let mut t = resumed();
        t.line(told("th", "old", [1000, 0, 100], [500, 0, 50]));
        assert_eq!(turn(&mut t, "n", now()), [("".into(), [10, 1, 0])]);
        // ...or only with the first answer.
        let mut t = resumed();
        assert_eq!(turn(&mut t, "n", now()), [("".into(), [10, 1, 0])]);
    }

    #[test]
    fn learns_models_skills_and_modes() {
        let mut t = ready(Start::default(), "workspaceWrite");
        assert_eq!((&*t.chat.session, &*t.chat.title), ("th", "A chat"));
        assert_eq!(t.setting("model"), "model=big (big, small)");
        assert_eq!(t.setting("effort"), "effort=xhigh (low, medium, xhigh)");
        assert_eq!(t.setting("mode"), "mode=auto (read, auto, full)");
        assert_eq!(t.chat.commands.len(), 1);
        // A level the other model hasn't becomes its usual one.
        assert!(
            t.set("model", "small").is_empty(),
            "goes with the next turn"
        );
        assert_eq!(t.setting("effort"), "effort=low (low)");
        // Another setup than any of these modes: named as what it is.
        let t = ready(Start::default(), "externalSandbox");
        assert_eq!(t.setting("mode"), "mode=config (config, read, auto, full)");
    }

    #[test]
    fn a_turn_takes_the_changed_settings_with_it() {
        let mut t = ready(
            Start {
                settings: vec![("mode".into(), "read".into())],
                ..Start::default()
            },
            "workspaceWrite",
        );
        let sent = t.send("go", false);
        assert_eq!(sent[0]["method"], "turn/start");
        let p = &sent[0]["params"];
        assert_eq!(
            (s(p, "threadId"), s(p, "approvalPolicy")),
            ("th", "on-request")
        );
        assert_eq!(p["sandboxPolicy"]["type"], "readOnly");
        assert_eq!(p["input"][0]["text"], "go");
        assert!(p["model"].is_null(), "only what was changed");
        // Refused: the same settings go with the next try.
        t.line(refusal(5, "no such mode"));
        assert_eq!(t.show(), ["error: no such mode", "end failed 0"]);
        assert!(t.last.turn_over);
        let sent = t.send("go", false);
        assert_eq!(sent[0]["params"]["sandboxPolicy"]["type"], "readOnly");
        t.line(reply(6, json!({"turn": {"id": "tu"}})));
        // Taken: not sent again, and this goes into the running turn.
        let sent = t.send("also this", true);
        assert_eq!(sent[0]["method"], "turn/steer");
        assert_eq!(sent[0]["params"]["expectedTurnId"], "tu");
        t.line(news(
            "turn/completed",
            json!({"turn": {"id": "tu", "status": "completed",
            "durationMs": 40}}),
        ));
        let sent = t.send("/tidy up", false);
        assert!(sent[0]["params"]["sandboxPolicy"].is_null());
        assert_eq!(
            sent[0]["params"]["input"],
            json!([{"type": "skill", "name": "tidy", "path": "/s/tidy"},
                {"type": "text", "text": "$tidy up", "text_elements": []}])
        );
    }

    #[test]
    fn a_turn_shows_what_codex_does() {
        let mut t = ready(Start::default(), "workspaceWrite");
        t.send("fix it", false);
        t.line(news("turn/started", json!({"turn": {"id": "tu"}})));
        t.lines([
            // What was sent from here is already shown.
            item(
                true,
                json!({"id": "u", "type": "userMessage",
                "content": [{"type": "text", "text": "fix it"}]}),
            ),
            item(
                false,
                json!({"id": "r", "type": "reasoning", "summary": []}),
            ),
            news(
                "item/reasoning/summaryTextDelta",
                json!({"itemId": "r", "delta": "Hm"}),
            ),
            news(
                "item/reasoning/summaryPartAdded",
                json!({"itemId": "r", "summaryIndex": 1}),
            ),
        ]);
        assert_eq!(t.show(), ["thinks 0: Hm\n\n …"]);
        t.lines([
            item(
                true,
                json!({"id": "r", "type": "reasoning", "summary": ["Hm", "So"]}),
            ),
            item(
                false,
                json!({"id": "c", "type": "commandExecution",
                "command": "/bin/zsh -lc 'npm test'", "commandActions": [{"type": "unknown"}]}),
            ),
            news(
                "item/commandExecution/outputDelta",
                json!({"itemId": "c", "delta": "1 fai"}),
            ),
        ]);
        assert_eq!(t.show()[1], "Run npm test [running 0] > 1 fai");
        t.lines([
            item(
                true,
                json!({"id": "c", "type": "commandExecution", "status": "failed",
                "command": "/bin/zsh -lc 'npm test'", "aggregatedOutput": "1 failed\n",
                "exitCode": 1, "durationMs": 50}),
            ),
            item(
                true,
                json!({"id": "l", "type": "commandExecution", "status": "completed",
                "command": "rg foo src", "commandActions": [
                    {"type": "search", "query": "foo", "path": "/w/src"}]}),
            ),
            item(
                true,
                json!({"id": "f", "type": "fileChange", "status": "completed", "changes": [
                {"path": "/w/a.rs", "kind": {"type": "update"},
                    "diff": "@@ -1 +1,2 @@\n-a\n+b\n+c\n"},
                {"path": "/w/new.rs", "kind": {"type": "add"}, "diff": "x\ny\n"}]}),
            ),
            item(
                false,
                json!({"id": "m", "type": "agentMessage", "text": ""}),
            ),
            news(
                "item/agentMessage/delta",
                json!({"itemId": "m", "delta": "Fixed"}),
            ),
            item(
                true,
                json!({"id": "m", "type": "agentMessage", "text": "Fixed."}),
            ),
            item(
                true,
                json!({"id": "e", "type": "agentMessage", "text": " "}),
            ),
            news(
                "thread/tokenUsage/updated",
                json!({"tokenUsage": {
                "last": {"totalTokens": 70}, "modelContextWindow": 200}}),
            ),
            news(
                "turn/plan/updated",
                json!({"plan": [{"step": "Test", "status": "inProgress"}]}),
            ),
        ]);
        t.line(news(
            "turn/completed",
            json!({"turn": {"id": "tu", "status": "completed",
            "durationMs": 1200}}),
        ));
        assert_eq!(
            t.show(),
            [
                "thinks 0: Hm\n\nSo",
                "Run npm test [failed 50] > 1 failed\nexit code 1",
                "Search foo in src [done 0]",
                "Edit a.rs and 1 more [done 0] a.rs +2 -1 new.rs +2 -0",
                "says: Fixed.",
                "end done 1200",
            ]
        );
        assert_eq!((t.chat.used, t.chat.max), (70, 200));
        assert_eq!(t.chat.todos[0].status, Status::Running);
        // A subagent's thread talks somewhere else.
        t.line(
            json!({"method": "item/completed", "params": {"threadId": "other",
            "item": {"id": "z", "type": "agentMessage", "text": "psst"}}}),
        );
        assert_eq!(t.show().len(), 6);
    }

    fn approval(id: Value, what: &str, params: Value) -> Value {
        let mut v = news(&format!("item/{what}/requestApproval"), params);
        v["id"] = id;
        v
    }

    #[test]
    fn approvals_answer_with_what_codex_offered() {
        let mut t = ready(Start::default(), "workspaceWrite");
        t.send("go", false);
        t.line(news("turn/started", json!({"turn": {"id": "tu"}})));
        let amend = json!({"acceptWithExecpolicyAmendment": {
            "execpolicy_amendment": ["npm", "test"]}});
        t.line(approval(
            json!(0),
            "commandExecution",
            json!({
            "command": "/bin/zsh -lc 'npm test'", "reason": "Needs the network",
            "availableDecisions": ["accept", "acceptForSession", amend, "cancel"]}),
        ));
        let q = "asks: Run this command? npm test (Needs the network) \
                 Allow | Allow in this session | Always allow npm test | !Deny";
        assert_eq!(t.show(), [q]);
        let sent = t.pick("Always allow npm test", "");
        assert_eq!(sent, [json!({"id": 0, "result": {"decision": amend}})]);
        assert_eq!(t.show(), [format!("{q} => Always allowed npm test")]);

        // A refusal with words: they go into the turn when it goes on...
        t.line(approval(
            json!("x"),
            "commandExecution",
            json!({"command": "rm a"}),
        ));
        let sent = t.pick("Deny", "not that one");
        assert_eq!(
            sent[0],
            json!({"id": "x", "result": {"decision": "decline"}})
        );
        assert_eq!(sent[1]["method"], "turn/steer");
        assert_eq!(sent[1]["params"]["input"][0]["text"], "not that one");
        // ...and after it when "cancel" ends it.
        t.line(approval(
            json!(2),
            "commandExecution",
            json!({"command": "rm a",
            "availableDecisions": ["accept", "cancel"]}),
        ));
        let sent = t.pick("Deny", "stop it");
        assert_eq!(sent.len(), 1);
        assert_eq!(t.last.later.as_deref(), Some("stop it"));

        // A change shows its diff in the question.
        t.line(item(
            false,
            json!({"id": "f", "type": "fileChange", "changes": [
            {"path": "/w/n.rs", "kind": {"type": "add"}, "diff": "x\n"}]}),
        ));
        t.line(approval(json!(3), "fileChange", json!({"itemId": "f"})));
        let Some((_, Ask::Permission { diffs, target, .. })) = t.chat.asking() else {
            panic!("no question");
        };
        assert_eq!((diffs[0].added, &**target), (1, "n.rs"));
        // Answered in another window of the same thread.
        t.line(news("serverRequest/resolved", json!({"requestId": 3})));
        assert!(t.chat.asking().is_none());

        t.line(approval(
            json!(4),
            "permissions",
            json!({
            "permissions": {"fileSystem": {"write": ["/tmp/x"]}}}),
        ));
        let sent = t.pick("Allow in this session", "");
        assert_eq!(sent[0]["result"]["scope"], "session");
        assert_eq!(
            sent[0]["result"]["permissions"]["fileSystem"]["write"][0],
            "/tmp/x"
        );
    }

    /// Nobody is asked whether a reader may edit: the answer is no.
    #[test]
    fn a_reader_gets_no_leave_to_edit() {
        let start = Start {
            settings: vec![("mode".into(), "read".into())],
            read_only: true,
            ..Start::default()
        };
        let mut t = ready(start, "readOnly");
        t.send("go", false);
        t.line(news("turn/started", json!({"turn": {"id": "tu"}})));
        let sent = t.line(approval(json!(1), "fileChange", json!({"itemId": "f"})));
        assert_eq!(sent, [json!({"id": 1, "result": {"decision": "decline"}})]);
        let more = |fs: Value| json!({"permissions": {"fileSystem": fs}});
        let write = more(json!({"read": ["/a"], "write": ["/tmp/x"]}));
        let sent = t.line(approval(json!(2), "permissions", write));
        assert_eq!(sent, [json!({"id": 2, "result": {"permissions": {}}})]);
        assert!(t.chat.asking().is_none());
        // Reading elsewhere, or a command such as its tests: as always.
        let read = more(json!({"read": ["/a"], "write": null}));
        assert!(t.line(approval(json!(3), "permissions", read)).is_empty());
        t.pick("Deny", "");
        let run = json!({"command": "cargo test"});
        t.line(approval(json!(4), "commandExecution", run));
        assert!(t.chat.asking().is_some());
    }

    #[test]
    fn questions_forms_and_things_it_cannot_do() {
        let mut t = ready(Start::default(), "workspaceWrite");
        let ask = |id: u32| {
            let mut v = news(
                "item/tool/requestUserInput",
                json!({"questions": [
                {"id": "a", "header": "H", "question": "Which?",
                    "options": [{"label": "One", "description": ""}]},
                {"id": "b", "header": "H", "question": "Why?", "options": null}]}),
            );
            v["id"] = json!(id);
            v
        };
        t.line(ask(1));
        let sent = t.say(&[("a", &["One"])]);
        assert_eq!(
            sent[0]["result"]["answers"],
            json!({"a": {"answers": ["One"]}, "b": {"answers": []}}),
            "every question has an entry"
        );
        t.line(ask(2));
        t.say(&[]);
        assert_eq!(
            t.show(),
            [
                "question: Which? One; question: Why?  => One",
                "question: Which? One; question: Why?  => no: Not answered",
            ]
        );
        let mut form = news("mcpServer/elicitation/request", json!({}));
        form["id"] = json!(3);
        assert_eq!(t.line(form)[0]["result"]["action"], "decline");
        let mut other = news("something/new", json!({}));
        other["id"] = json!(4);
        assert_eq!(t.line(other)[0]["error"]["code"], -32601);
    }

    #[test]
    fn a_question_it_does_not_wait_for() {
        let mut t = ready(Start::default(), "workspaceWrite");
        let ask = |id: &str| {
            item(
                true,
                json!({"id": id, "type": "agentMessage", "text": "Which one?",
                    "delivery": "async", "questions": [
                        {"title": "Which one?", "options": ["Red", "Blue"]},
                        {"title": "Why?", "options": null}]}),
            )
        };
        // From before this run: nobody waits for an answer.
        t.line(ask("old"));
        assert!(t.chat.asking().is_none());
        t.send("go", false);
        t.line(news("turn/started", json!({"turn": {"id": "tu"}})));
        assert!(t.line(ask("m")).is_empty(), "nothing to reply to");
        assert_eq!(
            t.show()[1..],
            [
                "says: Which one?",
                "question: Which one? Red | Blue; question: Why? "
            ]
        );
        assert!(!t.chat.held_up());
        // One without questions is a message like any other.
        t.line(item(
            true,
            json!({"id": "n", "type": "agentMessage", "text": "By the way",
                "delivery": "async", "questions": null}),
        ));
        assert_eq!(t.show().len(), 4);
    }

    #[test]
    fn stop_and_the_ends_of_a_turn() {
        let mut t = ready(Start::default(), "workspaceWrite");
        t.send("go", false);
        t.line(news("turn/started", json!({"turn": {"id": "tu"}})));
        t.line(item(
            false,
            json!({"id": "c", "type": "commandExecution", "command": "sleep 9"}),
        ));
        t.line(approval(
            json!(1),
            "commandExecution",
            json!({"command": "ls"}),
        ));
        let sent = t.stop();
        assert_eq!(sent[0]["method"], "turn/interrupt");
        assert_eq!(sent[0]["params"]["turnId"], "tu");
        t.line(news(
            "turn/completed",
            json!({"turn": {"id": "tu", "status": "interrupted",
            "durationMs": 9}}),
        ));
        assert_eq!(
            t.show(),
            [
                "Run sleep 9 [stopped 0]",
                "asks: Run this command? ls () Allow | !Deny => no: Stopped",
                "end stopped 9",
            ]
        );
        assert!(t.stop().is_empty(), "no turn, nothing to stop");
        t.line(news(
            "error",
            json!({"willRetry": true, "error": {"message": "timeout"}}),
        ));
        assert_eq!(t.chat.activity, "Reconnecting");
        t.line(news(
            "turn/completed",
            json!({"turn": {"id": "tv", "status": "failed",
            "error": {"message": "Usage limit"}}}),
        ));
        assert_eq!(t.show()[3..], ["error: Usage limit", "end failed 0"]);
        assert_eq!(t.chat.activity, "");
        assert_eq!(t.last.limit, None, "only its code tells");
        // The plan's limit, with what was told about it before.
        let over = || {
            news(
                "turn/completed",
                json!({"turn": {"id": "tv", "status": "failed",
                "error": {"message": "x", "codexErrorInfo": "usageLimitExceeded"}}}),
            )
        };
        let told = |id: &str, primary: Value, secondary: Value| {
            news(
                "account/rateLimits/updated",
                json!({"rateLimits": {"limitId": id, "primary": primary, "secondary": secondary}}),
            )
        };
        t.line(over());
        assert_eq!(t.last.limit, Some(0));
        t.line(told(
            "codex",
            json!({"usedPercent": 40, "resetsAt": 5_000}),
            json!({"usedPercent": 60, "resetsAt": 9_000}),
        ));
        t.line(over());
        assert_eq!(t.last.limit, Some(0), "neither is used up");
        t.line(told("codex", json!({"usedPercent": 97}), Value::Null));
        t.line(told(
            "other-model",
            json!({"usedPercent": 100}),
            Value::Null,
        ));
        t.line(over());
        assert_eq!(t.last.limit, Some(5_000_000));
        t.line(told(
            "codex",
            json!({"usedPercent": 100}),
            json!({"usedPercent": 100}),
        ));
        t.line(over());
        assert_eq!(t.last.limit, Some(9_000_000), "the later one holds it");
        // It can't start.
        let (mut t, _) = Talk::new(Codex::new(Start::default()));
        t.line(refusal(1, "not signed in"));
        assert_eq!(
            t.last.fatal.as_deref(),
            Some("Codex didn't start: not signed in")
        );
    }

    #[test]
    fn a_resumed_thread_brings_its_turns() {
        let start = Start {
            cwd: "/w".into(),
            resume: Some("th".into()),
            ..Start::default()
        };
        let (mut t, _) = Talk::new(Codex::new(start));
        let sent = t.line(reply(1, json!({})));
        assert_eq!(methods(&sent)[2], "thread/resume");
        assert_eq!(sent[2]["params"]["threadId"], "th");
        let sent = t.line(reply(
            3,
            json!({"thread": {"id": "th"}, "model": "big",
            "sandbox": {"type": "readOnly"}, "approvalPolicy": "on-request"}),
        ));
        assert_eq!(sent[0]["method"], "thread/turns/list");
        let turn = |n: &str| {
            let ms: u32 = n.parse().unwrap();
            json!({"id": n, "status": "completed", "durationMs": ms, "items": [
            {"id": format!("u{n}"), "type": "userMessage",
                "content": [{"type": "text", "text": format!("ask {n}")}]},
            {"id": format!("m{n}"), "type": "agentMessage", "text": format!("answer {n}")}]})
        };
        assert!(!t.last.ready, "the first message comes after them");
        assert_eq!(t.chat.state, State::Starting, "it isn't shown yet");
        // The newest first.
        t.line(reply(5, json!({"data": [turn("2"), turn("1")]})));
        assert!(t.last.ready);
        assert_eq!(t.chat.state, State::Idle);
        assert_eq!(t.points(), ["1", "2"]);
        assert_eq!(
            t.show(),
            [
                "you: ask 1",
                "says: answer 1",
                "end done 1",
                "you: ask 2",
                "says: answer 2",
                "end done 2",
            ]
        );
        assert!(!t.last.turn_over, "no turn ended now");
    }

    #[test]
    fn an_old_turn_is_history() {
        let start = Start {
            cwd: "/w".into(),
            resume: Some("th".into()),
            ..Start::default()
        };
        let (mut t, _) = Talk::new(Codex::new(start));
        t.line(reply(1, json!({})));
        t.line(reply(
            3,
            json!({"thread": {"id": "th"}, "model": "big",
            "sandbox": {"type": "readOnly"}, "approvalPolicy": "on-request"}),
        ));
        let ask = json!({"id": "u", "type": "userMessage",
            "content": [{"type": "text", "text": "go"}]});
        let turn = json!({"id": "t", "status": "failed", "items": [ask],
            "startedAt": 100, "completedAt": 160,
            "error": {"message": "Usage limit reached", "codexErrorInfo": "usageLimitExceeded"}});
        let mut out = Out::default();
        let listed = reply(5, json!({"data": [turn]}));
        t.a.line(&listed, 1_000_000, &mut out);
        assert_eq!(out.limit, None, "that was then");
        assert!(out.ready && !out.turn_over);
        let states = out.ops.iter().filter_map(|op| match op {
            Op::Set(p) => p.state,
            _ => None,
        });
        assert_eq!(states.collect::<Vec<_>>(), [State::Idle], "once");
        assert!(matches!(out.ops.last(), Some(Op::Set(_))), "and last");
        for op in out.ops {
            t.chat.apply(op);
        }
        assert_eq!(
            t.show(),
            ["you: go", "error: Usage limit reached", "end failed 0"]
        );
        let times = t.chat.items.iter().filter_map(|i| match i.kind {
            Kind::User { at, .. } | Kind::End { at, .. } => Some(at),
            _ => None,
        });
        assert_eq!(times.collect::<Vec<_>>(), [100_000, 160_000]);
    }

    #[test]
    fn a_copy_of_a_thread_ends_with_a_turn() {
        for (at, wanted) in [("", Value::Null), ("t1", json!("t1"))] {
            let start = Start {
                cwd: "/w".into(),
                resume: Some("th".into()),
                copy: Some(at.into()),
                ..Start::default()
            };
            let (mut t, _) = Talk::new(Codex::new(start));
            let sent = t.line(reply(1, json!({})));
            assert_eq!(methods(&sent)[2], "thread/fork");
            let p = &sent[2]["params"];
            assert_eq!((&p["threadId"], &p["lastTurnId"]), (&json!("th"), &wanted));
            let sent = t.line(reply(
                3,
                json!({"thread": {"id": "new", "name": "Its name"}, "model": "big",
                "sandbox": {"type": "readOnly"}, "approvalPolicy": "on-request"}),
            ));
            // Its turns, and a name of its own later.
            assert_eq!(sent[0]["params"]["threadId"], "new");
            assert_eq!(
                (t.chat.session.as_str(), t.chat.title.as_str()),
                ("new", "")
            );
            assert!(t.chat.copies);
            t.line(refusal(5, "no such thread"));
            assert!(t.last.ready, "one can talk without the old messages");
            assert_eq!(t.chat.state, State::Idle);
        }
    }

    #[test]
    fn a_thread_that_goes_on_here_is_not_told_again() {
        // Its program ended, the chat still shows what was said.
        let start = Start {
            cwd: "/w".into(),
            resume: Some("th".into()),
            shown: true,
            ..Start::default()
        };
        let (mut t, _) = Talk::new(Codex::new(start));
        t.line(reply(1, json!({})));
        let sent = t.line(reply(
            3,
            json!({"thread": {"id": "th"}, "model": "big",
            "sandbox": {"type": "readOnly"}, "approvalPolicy": "on-request"}),
        ));
        assert!(methods(&sent).is_empty(), "{sent:?}");
        assert!(t.last.ready);
        assert_eq!(t.chat.state, State::Idle);
    }
}
