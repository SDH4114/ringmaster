//! Claude Code's stream-json protocol (`claude -p --input-format
//! stream-json --output-format stream-json`), checked against 2.1.356:
//! messages and tool results as JSON lines, control requests for
//! permissions, the model, interrupting.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use super::model::{
    Ask, Choice, Command, Item, Kind, Patch, Question, Setting, State, Status, Task, Todo, Tool,
    ToolKind, shorten,
};
use super::{Adapter, Answer, Out, Start, s, tools};
use crate::spending::store::Used;

/// A question of the agent that waits for its answer.
struct Pending {
    request: String,
    input: Value,
    tool_use: String,
    suggestions: Value,
    ask: Ask,
}

/// What a control request of ours was for.
#[derive(Clone, Copy, PartialEq)]
enum Sent {
    Init,
    Settings,
    Context,
    /// A change that may be refused (its error is shown).
    Change,
    Interrupt,
}

pub struct Claude {
    start: Start,
    cwd: String,
    next: u64,
    sent: HashMap<String, Sent>,
    /// Settings as they were before a change that isn't confirmed yet.
    before: HashMap<String, Vec<(String, String)>>,
    /// The text or thought being streamed: item id, is a thought.
    open: Option<(String, bool)>,
    message: String,
    tools: HashMap<String, Tool>,
    /// When a tool started, Unix ms.
    began: HashMap<String, u64>,
    pending: HashMap<String, Pending>,
    settings: Vec<Setting>,
    models: Vec<Value>,
    tasks: Vec<Task>,
    todos: Vec<(String, Todo)>,
    /// Something was said in this turn (else the result's text is shown).
    said: bool,
    stopping: bool,
    turn_at: u64,
    spent: f64,
    /// The session's tokens and costs as of the last turn, a model each.
    counted: Vec<Used>,
    /// `counted` and `spent` are what the agent counts from.
    known: bool,
    /// The model that spoke last.
    speaks: String,
    counter: u64,
    /// Tool calls the person refused: not failures.
    refused: HashSet<String>,
    /// The plan's limits that are used up: which, and when it resets
    /// (Unix milliseconds, 0 = not told).
    limits: HashMap<String, u64>,
    /// This turn ran into one.
    limited: bool,
    /// Leave out the flags older versions don't know.
    plain: bool,
    /// The last thing it said: the conversation through there.
    point: String,
    /// The turn of a saved session that is being read: when it began, when
    /// its last line was written, whether it was interrupted.
    reading: Option<(u64, u64, bool)>,
}

impl Claude {
    pub fn new(start: Start) -> Claude {
        let counted = start.counted.clone().unwrap_or_default();
        Claude {
            cwd: start.cwd.clone(),
            spent: counted.iter().filter_map(|u| u.cost).sum(),
            known: start.resume.is_none() || start.counted.is_some(),
            counted,
            speaks: String::new(),
            start,
            next: 0,
            sent: HashMap::new(),
            before: HashMap::new(),
            open: None,
            message: String::new(),
            tools: HashMap::new(),
            began: HashMap::new(),
            pending: HashMap::new(),
            settings: Vec::new(),
            models: Vec::new(),
            tasks: Vec::new(),
            todos: Vec::new(),
            said: false,
            stopping: false,
            turn_at: 0,
            counter: 0,
            refused: HashSet::new(),
            limits: HashMap::new(),
            limited: false,
            plain: false,
            point: String::new(),
            reading: None,
        }
    }

    fn wanted(&self, id: &str) -> Option<&str> {
        self.start
            .settings
            .iter()
            .find(|(k, _)| k == id)
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.is_empty())
    }

    /// Asks Claude Code for something; the request's id.
    fn control(&mut self, what: Sent, request: Value, out: &mut Out) -> String {
        self.next += 1;
        let id = format!("ring-{}", self.next);
        self.sent.insert(id.clone(), what);
        out.lines.push(json!({
            "type": "control_request", "request_id": id, "request": request,
        }));
        id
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

    // ----- settings -----

    fn learn(&mut self, r: &Value, out: &mut Out) {
        let commands = r["commands"].as_array().map(|list| {
            list.iter()
                .map(|c| Command {
                    name: s(c, "name").to_string(),
                    about: s(c, "description").to_string(),
                    hint: s(c, "argumentHint").to_string(),
                })
                .collect()
        });
        self.models = r["models"].as_array().cloned().unwrap_or_default();
        let mode = self
            .wanted("mode")
            .or(r["current_permission_mode"].as_str())
            .unwrap_or("default")
            .to_string();
        let model = self.wanted("model").unwrap_or("default").to_string();
        let effort = self.wanted("effort").unwrap_or("").to_string();
        self.settings = vec![
            Setting {
                id: "model".into(),
                name: "Model".into(),
                value: model,
                choices: model_choices(&self.models),
            },
            Setting {
                id: "effort".into(),
                name: "Effort".into(),
                value: effort,
                choices: Vec::new(),
            },
            Setting {
                id: "mode".into(),
                name: "Permissions".into(),
                value: mode,
                choices: Vec::new(),
            },
        ];
        self.fit_to_model();
        out.set(Patch {
            commands,
            settings: Some(self.settings.clone()),
            state: Some(State::Idle),
            steers: Some(true),
            images: Some(true),
            copies: Some(true),
            ..Patch::default()
        });
    }

    fn setting(&mut self, id: &str) -> Option<&mut Setting> {
        self.settings.iter_mut().find(|s| s.id == id)
    }

    /// The effort levels and modes the chosen model has.
    fn fit_to_model(&mut self) {
        let value = self
            .settings
            .iter()
            .find(|s| s.id == "model")
            .map(|s| s.value.clone())
            .unwrap_or_default();
        let model = self
            .models
            .iter()
            .find(|m| s(m, "value") == value || s(m, "resolvedModel") == value)
            .or(self.models.first())
            .cloned()
            .unwrap_or_default();
        let efforts: Vec<Choice> = model["supportedEffortLevels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|e| Choice {
                id: e.to_string(),
                label: effort_label(e),
                ..Choice::default()
            })
            .collect();
        let mut modes = vec![
            ("default", "Ask first", "Asks before edits and commands"),
            ("acceptEdits", "Accept edits", "Edits files without asking"),
            ("plan", "Plan", "Reads and plans, changes nothing"),
        ];
        if model["supportsAutoMode"].as_bool() == Some(true) {
            modes.push(("auto", "Auto", "Asks only before risky actions"));
        }
        modes.push(("bypassPermissions", "Full access", "Never asks"));
        let modes = modes
            .into_iter()
            .map(|(id, label, detail)| Choice {
                id: id.into(),
                label: label.into(),
                detail: detail.into(),
                no: false,
            })
            .collect();
        if let Some(e) = self.setting("effort") {
            if !e.value.is_empty() && !efforts.iter().any(|c| c.id == e.value) {
                e.value = String::new();
            }
            e.choices = efforts;
        }
        if let Some(m) = self.setting("mode") {
            m.choices = modes;
        }
    }

    /// A change was refused: shows what is really set.
    fn go_back(&mut self, before: Vec<(String, String)>, out: &mut Out) {
        // The model first: its effort levels decide what fits.
        for (id, value) in before {
            if let Some(x) = self.setting(&id) {
                x.value = value;
            }
            self.fit_to_model();
        }
        out.set(Patch {
            settings: Some(self.settings.clone()),
            ..Patch::default()
        });
    }

    fn mode_is(&mut self, mode: &str, out: &mut Out) {
        if let Some(m) = self.setting("mode")
            && m.value != mode
        {
            m.value = mode.to_string();
            out.set(Patch {
                settings: Some(self.settings.clone()),
                ..Patch::default()
            });
        }
    }

    fn replied(&mut self, what: Sent, ok: bool, r: &Value, error: &str, out: &mut Out) {
        match what {
            Sent::Init if ok => {
                self.learn(r, out);
                self.control(Sent::Settings, json!({"subtype": "get_settings"}), out);
                self.ask_context(out);
                out.ready = true;
            }
            Sent::Init => out.fatal = Some(format!("Claude Code didn't start: {error}")),
            Sent::Settings => {
                let applied = &r["applied"];
                let effort = s(applied, "effort").to_string();
                let named = s(applied, "model").to_string();
                // A model set in the user's settings, not the default.
                let first = self.models.first().cloned().unwrap_or_default();
                let known = self
                    .models
                    .iter()
                    .skip(1)
                    .find(|m| s(m, "resolvedModel") == named)
                    .map(|m| s(m, "value").to_string());
                if let Some(m) = self.setting("model")
                    && m.value == "default"
                    && s(&first, "resolvedModel") != named
                    && let Some(v) = known
                {
                    m.value = v;
                    self.fit_to_model();
                }
                if let Some(e) = self.setting("effort")
                    && e.value.is_empty()
                    && e.choices.iter().any(|c| c.id == effort)
                {
                    e.value = effort;
                }
                out.set(Patch {
                    settings: Some(self.settings.clone()),
                    ..Patch::default()
                });
            }
            Sent::Context if ok => out.set(Patch {
                used: r["totalTokens"].as_u64(),
                max: r["maxTokens"].as_u64(),
                ..Patch::default()
            }),
            Sent::Change if !ok => self.notice(format!("Not changed: {error}"), true, out),
            Sent::Context | Sent::Change | Sent::Interrupt => {}
        }
    }

    fn ask_context(&mut self, out: &mut Out) {
        self.control(
            Sent::Context,
            json!({"subtype": "get_context_usage", "detail": "summary"}),
            out,
        );
    }

    // ----- messages -----

    fn stream(&mut self, v: &Value, now: u64, out: &mut Out) {
        // A subagent's own words stay in its card.
        if v["parent_tool_use_id"].is_string() {
            return;
        }
        let e = &v["event"];
        match s(e, "type") {
            "message_start" => {
                self.message = s(&e["message"], "id").to_string();
                self.open = None;
            }
            "content_block_start" => {
                let b = &e["content_block"];
                let id = format!("{}-{}", self.message, e["index"]);
                match s(b, "type") {
                    "text" => {
                        self.said = true;
                        self.open = Some((id.clone(), false));
                        out.put(Item::new(
                            id,
                            Kind::Text {
                                text: s(b, "text").to_string(),
                                live: true,
                            },
                        ));
                    }
                    "thinking" => {
                        self.open = Some((id.clone(), true));
                        out.put(Item::new(
                            id,
                            Kind::Thought {
                                text: String::new(),
                                live: true,
                                ms: 0,
                            },
                        ));
                    }
                    "tool_use" => {
                        self.open = None;
                        self.tool(s(b, "id"), s(b, "name"), &b["input"], "", now, out);
                    }
                    _ => self.open = None,
                }
            }
            "content_block_delta" => {
                let d = &e["delta"];
                let text = match s(d, "type") {
                    "text_delta" => s(d, "text"),
                    "thinking_delta" => s(d, "thinking"),
                    _ => return,
                };
                if let Some((id, _)) = &self.open {
                    out.append(id, text);
                }
            }
            _ => {}
        }
    }

    /// Shows a tool call (again with its full arguments when they came).
    fn tool(&mut self, id: &str, name: &str, input: &Value, parent: &str, now: u64, out: &mut Out) {
        if hidden(name) {
            return;
        }
        let mut t = Tool {
            name: name.to_string(),
            kind: tools::kind(name),
            status: Status::Running,
            parent: parent.to_string(),
            ..Tool::default()
        };
        tools::describe(&mut t, input, &self.cwd);
        self.began.entry(id.to_string()).or_insert(now);
        self.tools.insert(id.to_string(), t.clone());
        out.put(Item::new(id, Kind::Tool(t)));
    }

    fn assistant(&mut self, v: &Value, now: u64, out: &mut Out) {
        let parent = s(v, "parent_tool_use_id").to_string();
        let m = &v["message"];
        // What it says about an error of its own is no part of the talk.
        let told = s(v, "error").is_empty() && v["isApiErrorMessage"] != true;
        if parent.is_empty() && told {
            self.point = s(v, "uuid").to_string();
        }
        if parent.is_empty() && s(v, "error") == "rate_limit" {
            self.limited = true;
            self.plan_limit(&v["api_error_params"]["rate_limit_info"]);
        }
        for (i, b) in m["content"].as_array().into_iter().flatten().enumerate() {
            match s(b, "type") {
                "text" | "thinking" if parent.is_empty() => {
                    let thought = s(b, "type") == "thinking";
                    let text = s(b, if thought { "thinking" } else { "text" }).to_string();
                    let id = match self.open.take() {
                        Some((id, t)) if t == thought => id,
                        _ => format!("{}-{i}", s(v, "uuid")),
                    };
                    self.said |= !thought;
                    if text.trim().is_empty() {
                        out.ops.push(super::model::Op::Remove { id });
                        continue;
                    }
                    let kind = if thought {
                        Kind::Thought {
                            text,
                            live: false,
                            ms: v["thinking_duration_ms"].as_u64().unwrap_or(0),
                        }
                    } else {
                        Kind::Text { text, live: false }
                    };
                    out.put(Item::new(id, kind));
                }
                "tool_use" => {
                    let name = s(b, "name");
                    self.plan_tool(s(b, "id"), name, &b["input"], out);
                    self.tool(s(b, "id"), name, &b["input"], &parent, now, out);
                }
                _ => {}
            }
        }
        let u = &m["usage"];
        // What it says itself ("<synthetic>") is no model's.
        if parent.is_empty() && !matches!(s(m, "model"), "" | "<synthetic>") {
            self.speaks = s(m, "model").to_string();
        }
        if parent.is_empty() && u.is_object() {
            let n = |k: &str| u[k].as_u64().unwrap_or(0);
            let used = n("input_tokens")
                + n("cache_creation_input_tokens")
                + n("cache_read_input_tokens")
                + n("output_tokens");
            if used > 0 {
                out.set(Patch {
                    used: Some(used),
                    ..Patch::default()
                });
            }
        }
    }

    /// The todo tools fill the panel above the composer.
    fn plan_tool(&mut self, id: &str, name: &str, input: &Value, out: &mut Out) {
        let status = |v: &str| match v {
            "completed" => Status::Done,
            "in_progress" => Status::Running,
            _ => Status::Stopped,
        };
        match name {
            "TodoWrite" => {
                self.todos = input["todos"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|t| {
                        let todo = Todo {
                            text: s(t, "content").to_string(),
                            status: status(s(t, "status")),
                        };
                        (String::new(), todo)
                    })
                    .collect();
            }
            // Its number comes with the result ("Task #3 created").
            "TaskCreate" => {
                let todo = Todo {
                    text: s(input, "subject").to_string(),
                    status: Status::Stopped,
                };
                self.todos.push((id.to_string(), todo));
            }
            "TaskUpdate" => {
                let task = s(input, "taskId");
                if s(input, "status") == "deleted" {
                    self.todos.retain(|(k, _)| k != task);
                } else if let Some((_, t)) = self.todos.iter_mut().find(|(k, _)| k == task) {
                    if input["status"].is_string() {
                        t.status = status(s(input, "status"));
                    }
                    if input["subject"].is_string() {
                        t.text = s(input, "subject").to_string();
                    }
                }
            }
            _ => return,
        }
        self.show_todos(out);
    }

    fn show_todos(&self, out: &mut Out) {
        out.set(Patch {
            todos: Some(self.todos.iter().map(|(_, t)| t.clone()).collect()),
            ..Patch::default()
        });
    }

    /// Tool results; also what a command printed.
    fn user(&mut self, v: &Value, now: u64, out: &mut Out) {
        let result = if v["tool_use_result"].is_null() {
            &v["toolUseResult"] // in saved sessions
        } else {
            &v["tool_use_result"]
        };
        for b in v["message"]["content"].as_array().into_iter().flatten() {
            if s(b, "type") != "tool_result" {
                continue;
            }
            let id = s(b, "tool_use_id");
            let text = content_text(&b["content"]);
            // "Task #3 created successfully: …"
            if let Some((k, _)) = self.todos.iter_mut().find(|(k, _)| k == id)
                && let Some(n) = text.split('#').nth(1)
            {
                *k = n.chars().take_while(char::is_ascii_digit).collect();
            }
            let Some(mut t) = self.tools.remove(id) else {
                continue;
            };
            let failed = b["is_error"].as_bool() == Some(true);
            t.status = match failed {
                true if self.refused.remove(id)
                    || text.contains("doesn't want to")
                    || self.stopping =>
                {
                    Status::Stopped
                }
                true => Status::Failed,
                false => Status::Done,
            };
            if let Some(from) = self.began.remove(id)
                && now > 0
            {
                t.ms = now.saturating_sub(from);
            }
            if let Some(patch) = result["structuredPatch"].as_array()
                && !patch.is_empty()
            {
                let lines = patch.iter().flat_map(|h| {
                    let head = format!(
                        "@@ -{},{} +{},{} @@",
                        h["oldStart"], h["oldLines"], h["newStart"], h["newLines"]
                    );
                    let body = h["lines"].as_array().into_iter().flatten();
                    std::iter::once(head).chain(body.filter_map(|l| Some(l.as_str()?.to_string())))
                });
                t.diffs = vec![super::model::Diff::new(t.target.clone(), lines.collect())];
            }
            t.output = match t.kind {
                // The diff says it; a read shows the file, not a summary.
                ToolKind::Edit if !failed => String::new(),
                _ => shorten(strip_tags(&text).trim_end()),
            };
            out.put(Item::new(id, Kind::Tool(t)));
        }
    }

    // ----- questions -----

    fn may_i(&mut self, request: &str, r: &Value, out: &mut Out) {
        let name = s(r, "tool_name");
        let input = r["input"].clone();
        let suggestions = r["permission_suggestions"].clone();
        let choice = |id: &str, label: &str, no: bool| Choice {
            id: id.into(),
            label: label.into(),
            detail: String::new(),
            no,
        };
        let ask = match name {
            "AskUserQuestion" => Ask::Questions {
                questions: questions(&input),
                meanwhile: false,
            },
            "ExitPlanMode" => Ask::Plan {
                text: s(&input, "plan").to_string(),
                choices: vec![
                    choice("allow", "Start", false),
                    choice("edits", "Start, accept edits", false),
                    choice("deny", "Keep planning", true),
                ],
            },
            _ => {
                let mut t = Tool {
                    name: name.to_string(),
                    kind: tools::kind(name),
                    ..Tool::default()
                };
                tools::describe(&mut t, &input, &self.cwd);
                let mut choices = vec![choice("allow", "Allow", false)];
                if let Some(label) = always_label(&suggestions) {
                    choices.push(choice("always", &label, false));
                }
                choices.push(choice("deny", "Deny", true));
                let why = [s(r, "decision_reason"), &t.about, s(r, "description")]
                    .into_iter()
                    .find(|w| !w.is_empty() && *w != t.target)
                    .unwrap_or("")
                    .to_string();
                Ask::Permission {
                    title: ask_title(&t),
                    target: t.target.clone(),
                    kind: t.kind,
                    why,
                    diffs: t.diffs.clone(),
                    choices,
                }
            }
        };
        let id = format!("ask-{request}");
        self.pending.insert(
            id.clone(),
            Pending {
                request: request.to_string(),
                input,
                tool_use: s(r, "tool_use_id").to_string(),
                suggestions,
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

    fn close_ask(p: Ask, id: &str, answer: String, refused: bool, out: &mut Out) {
        out.put(Item::new(
            id,
            Kind::Ask {
                ask: p,
                answer: Some(answer),
                refused,
            },
        ));
    }

    fn system(&mut self, v: &Value, out: &mut Out) {
        if let Some(mode) = v["permissionMode"].as_str() {
            self.mode_is(mode, out);
        }
        match s(v, "subtype") {
            "init" => out.set(Patch {
                session: Some(s(v, "session_id").to_string()),
                ..Patch::default()
            }),
            "status" => {
                let busy = s(v, "status") == "compacting";
                out.set(Patch {
                    activity: Some(if busy { "Compacting" } else { "" }.into()),
                    ..Patch::default()
                });
            }
            "compact_boundary" => {
                self.notice("Context compacted", false, out);
                self.ask_context(out);
            }
            "local_command_output" => {
                let text = strip_tags(s(v, "content"));
                if !text.trim().is_empty() {
                    self.said = true;
                    let id = self.fresh("out");
                    out.put(Item::new(id, Kind::Text { text, live: false }));
                }
            }
            "task_started" => {
                let id = s(v, "task_id").to_string();
                self.tasks.retain(|t| t.id != id);
                let name = [s(v, "name"), s(v, "subagent_type"), s(v, "agent_type")]
                    .into_iter()
                    .find(|n| !n.is_empty())
                    .unwrap_or(match s(v, "task_type") {
                        "local_bash" => "Command",
                        _ => "Agent",
                    });
                self.tasks.push(Task {
                    id,
                    name: name.to_string(),
                    about: s(v, "description").to_string(),
                    status: Status::Running,
                });
                out.tasks(&self.tasks);
            }
            "task_updated" | "task_notification" => {
                let status = v["patch"]["status"].as_str().unwrap_or(s(v, "status"));
                if matches!(status, "completed" | "failed" | "killed" | "stopped") {
                    let id = s(v, "task_id");
                    self.tasks.retain(|t| t.id != id);
                    out.tasks(&self.tasks);
                }
            }
            _ => {}
        }
    }

    /// The state of one of the plan's limits, told with an answer or
    /// with a refusal.
    fn plan_limit(&mut self, info: &Value) {
        let which = s(info, "rateLimitType").to_string();
        // Paid usage beyond the plan goes on.
        let extra = info["isUsingOverage"] == true
            || matches!(s(info, "overageStatus"), "allowed" | "allowed_warning");
        match s(info, "status") {
            "" => {}
            "rejected" if !extra => {
                let resets = info["resetsAt"].as_u64().unwrap_or(0) * 1000;
                self.limits.insert(which, resets);
                self.limited = true;
            }
            _ => {
                self.limits.remove(&which);
            }
        }
    }

    /// When the limit resets that ended this turn; None: something else
    /// did.
    fn ended_at_limit(&self, v: &Value) -> Option<u64> {
        let status = v["api_error_status"].as_u64();
        let text = s(v, "result");
        let told = text.starts_with("You've hit your") && text.contains("limit");
        if !matches!(status, None | Some(429)) || !(self.limited || told) {
            return None;
        }
        // The one that resets last holds the chat.
        let known = self.limits.values().all(|at| *at > 0);
        let last = self.limits.values().max().filter(|_| known);
        Some(last.copied().unwrap_or(0))
    }

    /// What this turn used, and its cost. A result has the turn's own
    /// tokens only without subagents (`usage`); `modelUsage` and the total
    /// cost have everything, but of the whole session: also of its turns
    /// before it was resumed.
    fn used(&mut self, v: &Value) -> (Option<Vec<Used>>, f64) {
        let totals = totals(&v["modelUsage"]);
        let total = v["total_cost_usd"].as_f64();
        let known = std::mem::replace(&mut self.known, true);
        // Nothing asked a model (or it crashed and says zeros).
        let priced = total.filter(|t| *t > 0.0 && known);
        if totals.iter().all(Used::is_empty) {
            self.known = known;
            let cost = priced.map_or(0.0, |t| (t - self.spent).max(0.0));
            self.spent = priced.unwrap_or(self.spent);
            return (None, cost);
        }
        let own = Used {
            model: self.speaks.clone(),
            ..tokens(&v["usage"], SNAKE)
        };
        let all: u64 = totals.iter().map(Used::tokens).sum();
        let before = std::mem::replace(&mut self.counted, totals.clone());
        let mut spent = self.spent;
        self.spent = total.unwrap_or(spent);
        if !known && all > own.tokens() {
            // Earlier turns may be in the totals, nobody knows how much.
            return ((own.tokens() > 0).then(|| vec![own]), 0.0);
        }
        let find = |u: &Used| before.iter().find(|b| b.model == u.model);
        // Counting began anew: all of it is new.
        let gone = |b: &Used| !totals.iter().any(|u| u.model == b.model);
        let fell = totals.iter().any(|u| find(u).is_some_and(|b| u.fell(b)));
        let anew = fell || before.iter().any(gone);
        if anew {
            spent = 0.0;
        }
        let none = Used::default();
        let news = totals.iter().map(|u| match find(u).filter(|_| !anew) {
            Some(b) => u.since(b),
            None => u.since(&none),
        });
        let news: Vec<Used> = news.filter(|u| !u.is_empty()).collect();
        let cost = total.map_or(0.0, |t| (t - spent).max(0.0));
        ((!news.is_empty()).then_some(news), cost)
    }

    fn result(&mut self, v: &Value, now: u64, out: &mut Out) {
        let failed = v["is_error"].as_bool() == Some(true);
        let text = s(v, "result");
        if failed && !self.stopping {
            out.limit = self.ended_at_limit(v);
        } else if !failed {
            // Nothing holds it any more (another model, for one).
            self.limits.clear();
        }
        if self.stopping {
            // What Stop cut short.
        } else if failed {
            let errors: Vec<&str> = v["errors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let why = if errors.is_empty() {
                text.to_string()
            } else {
                errors.join("\n")
            };
            // An API error was already said as a message.
            if !self.said || !errors.is_empty() {
                let why = if why.is_empty() {
                    "The turn failed".to_string()
                } else {
                    why
                };
                self.notice(why, true, out);
            }
        } else if !self.said && !text.trim().is_empty() {
            // Commands like /cost only answer here.
            let id = self.fresh("out");
            out.put(Item::new(
                id,
                Kind::Text {
                    text: text.to_string(),
                    live: false,
                },
            ));
        }
        // A tool or thought Stop left open.
        for (id, mut t) in self.tools.drain() {
            t.status = Status::Stopped;
            out.put(Item::new(id, Kind::Tool(t)));
        }
        if let Some((id, true)) = self.open.take() {
            out.ops.push(super::model::Op::Remove { id });
        }
        let (used, cost) = self.used(v);
        out.used = used;
        let ms = match v["duration_ms"].as_u64() {
            Some(ms) => ms,
            None => now.saturating_sub(self.turn_at),
        };
        let id = self.fresh("end");
        out.put(Item::new(
            id,
            Kind::End {
                ms,
                status: match (self.stopping, failed) {
                    (true, _) => Status::Stopped,
                    (_, true) => Status::Failed,
                    _ => Status::Done,
                },
                cost,
                at: now,
                point: self.point.clone(),
                changes: None,
            },
        ));
        let max = v["modelUsage"]
            .as_object()
            .and_then(|m| m.values().filter_map(|u| u["contextWindow"].as_u64()).max());
        out.set(Patch {
            state: Some(State::Idle),
            activity: Some(String::new()),
            cost: v["total_cost_usd"].as_f64(),
            max,
            ..Patch::default()
        });
        self.stopping = false;
        self.said = false;
        self.began.clear();
        out.turn_over = true;
        self.ask_context(out);
    }

    /// A line of a saved session (`~/.claude/projects/…jsonl`).
    pub fn saved(&mut self, v: &Value, at: u64, out: &mut Out) {
        if v["isSidechain"].as_bool() == Some(true) || v["isMeta"].as_bool() == Some(true) {
            return;
        }
        match s(v, "type") {
            "assistant" => {
                self.reading.get_or_insert((at, at, false)).1 = at;
                self.assistant(v, at, out);
            }
            "user" => {
                let c = &v["message"]["content"];
                if holds_result(c) {
                    self.reading.get_or_insert((at, at, false)).1 = at;
                    self.user(v, at, out);
                } else if v["isCompactSummary"].as_bool() == Some(true) {
                    self.notice("Context compacted", false, out);
                } else {
                    let text = content_text(c);
                    if let Some(turn) = &mut self.reading
                        && text.starts_with(INTERRUPTED)
                    {
                        turn.2 = true;
                    }
                    let text = spoken(&text);
                    if !text.is_empty() {
                        self.turn_read(None, out);
                        self.reading = Some((at, at, false));
                        out.put(Item::new(
                            s(v, "uuid"),
                            Kind::User {
                                text,
                                images: Vec::new(),
                                at,
                                steer: false,
                            },
                        ));
                    }
                }
            }
            "system" if s(v, "subtype") == "turn_duration" => {
                self.reading.get_or_insert((at, at, false)).1 = at;
                self.turn_read(v["durationMs"].as_u64(), out);
            }
            "ai-title" | "custom-title" => out.set(Patch {
                title: v["customTitle"]
                    .as_str()
                    .or(v["aiTitle"].as_str())
                    .map(String::from),
                ..Patch::default()
            }),
            _ => {}
        }
    }

    /// Whether a line of a saved session is a message of the person.
    pub fn is_message(v: &Value) -> bool {
        let c = &v["message"]["content"];
        let told = |k: &str| v[k].as_bool() == Some(true);
        s(v, "type") == "user"
            && !["isSidechain", "isMeta", "isCompactSummary"]
                .into_iter()
                .any(told)
            && !holds_result(c)
            && !spoken(&content_text(c)).is_empty()
    }

    /// The turn being read doesn't count any more: the person went back
    /// to `point`.
    pub fn went_back(&mut self, point: &str) {
        self.reading = None;
        self.point = point.to_string();
    }

    /// The end of a turn of a saved session: most say when a turn ended
    /// only by the next message.
    pub fn turn_read(&mut self, took: Option<u64>, out: &mut Out) {
        let Some((began, last, interrupted)) = self.reading.take() else {
            return;
        };
        let id = self.fresh("end");
        out.put(Item::new(
            id,
            Kind::End {
                ms: took.unwrap_or(last.saturating_sub(began)),
                status: match interrupted {
                    true => Status::Stopped,
                    false => Status::Done,
                },
                cost: 0.0,
                at: last,
                point: self.point.clone(),
                changes: None,
            },
        ));
    }
}

/// What the fields of the tokens are called: input, output, read from the
/// cache, written to it.
const SNAKE: [&str; 4] = [
    "input_tokens",
    "output_tokens",
    "cache_read_input_tokens",
    "cache_creation_input_tokens",
];
const CAMEL: [&str; 4] = [
    "inputTokens",
    "outputTokens",
    "cacheReadInputTokens",
    "cacheCreationInputTokens",
];

fn tokens(u: &Value, names: [&str; 4]) -> Used {
    let [input, output, read, write] = names.map(|k| u[k].as_u64().unwrap_or(0));
    Used {
        input,
        output,
        read,
        write,
        turns: 1,
        ..Used::default()
    }
}

/// `modelUsage` of a result, or of the totals Claude Code leaves in a
/// session's file. The cost is its own estimate at API prices; it says when
/// it doesn't know a model's.
fn totals(of: &Value) -> Vec<Used> {
    let all = of.as_object().into_iter().flatten();
    let one = |(model, u): (&String, &Value)| Used {
        model: model.clone(),
        cost: u["costUSD"]
            .as_f64()
            .filter(|_| u["costBasis"] != "unknown"),
        ..tokens(u, CAMEL)
    };
    all.map(one).collect()
}

/// The totals a session's file ends with (`cost-state`): where the next
/// start of this session, or of a copy, counts from.
pub fn counted(line: &Value) -> Option<Vec<Used>> {
    (s(line, "type") == "cost-state").then(|| totals(&line["modelUsage"]))
}

/// The content of a user line that is a tool's answer.
fn holds_result(c: &Value) -> bool {
    let blocks = c.as_array().into_iter().flatten();
    blocks.into_iter().any(|b| s(b, "type") == "tool_result")
}

/// How Claude Code notes that a turn was stopped.
const INTERRUPTED: &str = "[Request interrupted";

/// Tools the chat shows in another way.
fn hidden(name: &str) -> bool {
    matches!(
        name,
        "TodoWrite"
            | "TaskCreate"
            | "TaskUpdate"
            | "TaskList"
            | "TaskGet"
            | "AskUserQuestion"
            | "ExitPlanMode"
            | "EnterPlanMode"
    )
}

/// The default model under its real name, then the others.
fn model_choices(models: &[Value]) -> Vec<Choice> {
    let default = models.iter().find(|m| s(m, "value") == "default");
    let resolved = default.map_or("", |m| s(m, "resolvedModel"));
    let twin = models
        .iter()
        .find(|m| s(m, "value") != "default" && s(m, "resolvedModel") == resolved);
    models
        .iter()
        .filter(|m| {
            // One row for the default and the same model by its name.
            !twin.is_some_and(|t| s(t, "value") == s(m, "value"))
        })
        .map(|m| {
            let is_default = s(m, "value") == "default";
            let named = if is_default { twin.unwrap_or(m) } else { m };
            let detail = s(named, "description");
            Choice {
                id: s(m, "value").to_string(),
                label: s(named, "displayName").to_string(),
                detail: if is_default {
                    format!("Default · {detail}")
                } else {
                    detail.to_string()
                },
                no: false,
            }
        })
        .collect()
}

pub(super) fn effort_label(e: &str) -> String {
    match e {
        "xhigh" => "Extra high".into(),
        "none" => "Off".into(),
        _ => {
            let mut c = e.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    }
}

/// "Allow edits in this session", "Always allow npm test": what the
/// agent's suggestion would change (only for this session).
fn always_label(suggestions: &Value) -> Option<String> {
    let first = suggestions.as_array()?.first()?;
    Some(match s(first, "type") {
        "setMode" if s(first, "mode") == "acceptEdits" => "Allow edits in this session".into(),
        "addRules" => {
            let rule = &first["rules"][0];
            let what = match s(rule, "ruleContent") {
                "" => s(rule, "toolName"),
                c => c.trim_end_matches(":*").trim_end_matches(" *"),
            };
            let mut short: String = what.chars().take(28).collect();
            if short.len() < what.len() {
                short.push('…');
            }
            format!("Allow “{short}” in this session")
        }
        "addDirectories" => "Allow this folder in this session".into(),
        _ => "Allow in this session".into(),
    })
}

/// "Run this command?", "Edit main.rs?"...
pub(super) fn ask_title(t: &Tool) -> String {
    match t.kind {
        ToolKind::Run => "Run this command?".into(),
        ToolKind::Edit => "Change this file?".into(),
        ToolKind::Read | ToolKind::List | ToolKind::Search => "Read this?".into(),
        ToolKind::Web => "Open this page?".into(),
        ToolKind::Agent => "Start this agent?".into(),
        _ => format!("Use {}?", t.name.replace("__", " ")),
    }
}

fn questions(input: &Value) -> Vec<Question> {
    input["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|q| Question {
            // Claude's answers are keyed by the question's text.
            id: s(q, "question").to_string(),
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
            many: q["multiSelect"].as_bool() == Some(true),
        })
        .collect()
}

/// The text of a message's or tool result's content.
fn content_text(c: &Value) -> String {
    match c {
        Value::String(t) => t.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| match s(b, "type") {
                "text" => Some(s(b, "text").to_string()),
                "image" => Some("[image]".to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Without the tags Claude Code wraps errors and reminders in.
fn strip_tags(text: &str) -> String {
    let mut out = text.to_string();
    while let Some(a) = out.find("<system-reminder>")
        && let Some(b) = out[a..].find("</system-reminder>")
    {
        out.replace_range(a..a + b + "</system-reminder>".len(), "");
    }
    for tag in [
        "tool_use_error",
        "local-command-stdout",
        "local-command-stderr",
    ] {
        out = out
            .replace(&format!("<{tag}>"), "")
            .replace(&format!("</{tag}>"), "");
    }
    out
}

/// What the person typed: a saved slash command as `/name args`, and
/// nothing for messages Claude Code wrote itself.
fn spoken(text: &str) -> String {
    let inside = |tag: &str| {
        let from = text.find(&format!("<{tag}>"))? + tag.len() + 2;
        let to = text[from..].find(&format!("</{tag}>"))? + from;
        Some(text[from..to].trim().to_string())
    };
    if let Some(name) = inside("command-name") {
        let args = inside("command-args").unwrap_or_default();
        return format!("{name} {args}").trim().to_string();
    }
    let t = strip_tags(text);
    let t = t.trim();
    if t.starts_with("<local-command") || t.starts_with(INTERRUPTED) {
        return String::new();
    }
    t.to_string()
}

impl Adapter for Claude {
    fn argv(&self) -> Vec<String> {
        let mut a: Vec<String> = [
            "claude",
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
        ]
        .map(String::from)
        .to_vec();
        a.extend(match self.start.read_only {
            // The mode by name: the person's own default may be to ask for
            // nothing.
            true => vec![
                "--disallowedTools=Edit,Write,NotebookEdit".to_string(),
                "--permission-mode=default".into(),
            ],
            false => vec!["--allow-dangerously-skip-permissions".into()],
        });
        for (id, flag) in [
            ("model", "--model"),
            ("effort", "--effort"),
            ("mode", "--permission-mode"),
        ] {
            if let Some(v) = self.wanted(id).filter(|v| *v != "default") {
                a.extend([flag.to_string(), v.to_string()]);
            }
        }
        if !self.plain {
            // Readable thoughts (2.1.94+, not in --help).
            a.extend(["--thinking-display".to_string(), "summarized".into()]);
        }
        if let Some(r) = &self.start.resume {
            a.extend(["--resume".to_string(), r.clone()]);
            if let Some(at) = &self.start.copy {
                if !at.is_empty() {
                    a.extend(["--resume-session-at".to_string(), at.clone()]);
                }
                a.push("--fork-session".into());
            }
        }
        a
    }

    fn try_again(&mut self, why: &str) -> bool {
        let old = why.contains("unknown option") && !self.plain;
        self.plain |= old;
        old
    }

    fn start(&mut self, out: &mut Out) {
        self.control(Sent::Init, json!({"subtype": "initialize"}), out);
    }

    fn line(&mut self, v: &Value, now: u64, out: &mut Out) {
        match s(v, "type") {
            "stream_event" => self.stream(v, now, out),
            "assistant" => self.assistant(v, now, out),
            "user" => self.user(v, now, out),
            "system" => self.system(v, out),
            "result" => self.result(v, now, out),
            "control_response" => {
                let r = &v["response"];
                if let Some(what) = self.sent.remove(s(r, "request_id")) {
                    let ok = s(r, "subtype") == "success";
                    let before = self.before.remove(s(r, "request_id"));
                    if let Some(b) = before.filter(|_| !ok) {
                        self.go_back(b, out);
                    }
                    self.replied(what, ok, &r["response"], s(r, "error"), out);
                }
            }
            "control_request" => {
                let (id, r) = (s(v, "request_id"), &v["request"]);
                match s(r, "subtype") {
                    "can_use_tool" => self.may_i(id, r, out),
                    other => out.lines.push(json!({
                        "type": "control_response",
                        "response": {"subtype": "error", "request_id": id,
                            "error": format!("{other} is not supported")},
                    })),
                }
            }
            // Answered elsewhere, or not needed any more.
            "control_cancel_request" => {
                let id = format!("ask-{}", s(v, "request_id"));
                if self.pending.remove(&id).is_some() {
                    out.ops.push(super::model::Op::Remove { id });
                }
            }
            "rate_limit_event" => {
                let info = &v["rate_limit_info"];
                out.usage = crate::usage::from_claude_stream(info, crate::usage::now());
                self.plan_limit(info);
            }
            _ => {}
        }
        if self.turn_at == 0 {
            self.turn_at = now;
        }
    }

    fn send(&mut self, text: &str, images: &[String], steer: bool, out: &mut Out) {
        if !steer {
            self.turn_at = 0;
            self.said = false;
            self.limited = false;
        }
        let mut content = Vec::new();
        for path in images {
            match super::host::read_image(path) {
                Ok((mime, data)) => content.push(json!({
                    "type": "image",
                    "source": {"type": "base64", "media_type": mime, "data": data},
                })),
                Err(e) => self.notice(format!("{path}: {e}"), true, out),
            }
        }
        if !text.is_empty() {
            content.push(json!({"type": "text", "text": text}));
        }
        out.lines.push(json!({
            "type": "user",
            "message": {"role": "user", "content": content},
            "parent_tool_use_id": null,
        }));
    }

    fn stop(&mut self, out: &mut Out) {
        self.stopping = true;
        // Open questions end with the turn.
        for (id, p) in std::mem::take(&mut self.pending) {
            Self::close_ask(p.ask, &id, "Stopped".into(), true, out);
        }
        self.control(Sent::Interrupt, json!({"subtype": "interrupt"}), out);
    }

    fn answer(&mut self, a: &Answer, out: &mut Out) {
        let Some(p) = self.pending.remove(&a.id) else {
            return;
        };
        let deny =
            |why: String| json!({"behavior": "deny", "message": why, "toolUseID": p.tool_use});
        let mut words = String::new();
        let mut refused = false;
        let reply = match (&p.ask, a.choice.as_str()) {
            (Ask::Questions { questions, .. }, _) => {
                let mut answers = serde_json::Map::new();
                for (id, picked) in &a.answers {
                    let many = questions.iter().any(|q| q.id == *id && q.many);
                    if picked.is_empty() {
                        continue;
                    }
                    if !words.is_empty() {
                        words.push_str(" · ");
                    }
                    words.push_str(&picked.join(", "));
                    let v = if many {
                        json!(picked)
                    } else {
                        json!(picked[0])
                    };
                    answers.insert(id.clone(), v);
                }
                if answers.is_empty() {
                    refused = true;
                    words = "Not answered".into();
                    deny("The user dismissed these questions without answering. End your turn and wait for them.".into())
                } else {
                    let mut input = p.input.clone();
                    input["answers"] = Value::Object(answers);
                    json!({"behavior": "allow", "updatedInput": input, "toolUseID": p.tool_use})
                }
            }
            (ask, "deny" | "") => {
                refused = true;
                self.refused.insert(p.tool_use.clone());
                let plan = matches!(ask, Ask::Plan { .. });
                words = match (plan, a.note.is_empty()) {
                    (true, true) => "Kept planning".into(),
                    (true, false) => format!("Kept planning: {}", a.note),
                    (false, true) => "Denied".into(),
                    (false, false) => format!("Denied: {}", a.note),
                };
                deny(match (plan, a.note.is_empty()) {
                    (true, true) => {
                        "The user asked you to keep planning. Revise the plan and call ExitPlanMode again.".into()
                    }
                    (true, false) => format!("The user asked you to keep planning and said:\n{}", a.note),
                    (false, true) => "User denied this action.".into(),
                    (false, false) => format!("The user denied this action and said:\n{}", a.note),
                })
            }
            (ask, choice) => {
                words = match (ask, choice) {
                    (Ask::Plan { .. }, _) => "Approved".into(),
                    (_, "always") => "Allowed in this session".into(),
                    _ => "Allowed".into(),
                };
                let mut r = json!({
                    "behavior": "allow", "updatedInput": p.input, "toolUseID": p.tool_use,
                });
                if choice == "always"
                    && let Some(list) = p.suggestions.as_array()
                {
                    // Never written into the user's settings files.
                    let session: Vec<Value> = list
                        .iter()
                        .map(|x| {
                            let mut x = x.clone();
                            x["destination"] = json!("session");
                            x
                        })
                        .collect();
                    r["updatedPermissions"] = json!(session);
                }
                r
            }
        };
        out.lines.push(json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": p.request, "response": reply},
        }));
        Self::close_ask(p.ask, &a.id, words, refused, out);
        if a.choice == "edits" {
            self.set("mode", "acceptEdits", out);
        }
    }

    fn set(&mut self, id: &str, value: &str, out: &mut Out) {
        let request = match id {
            "model" => json!({"subtype": "set_model", "model": value}),
            "mode" => json!({"subtype": "set_permission_mode", "mode": value}),
            "effort" => {
                json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": value}})
            }
            _ => return,
        };
        // A model may take the effort with it.
        let before = [id, "effort"]
            .iter()
            .filter_map(|k| self.setting(k).map(|x| (x.id.clone(), x.value.clone())))
            .collect();
        let request = self.control(Sent::Change, request, out);
        self.before.insert(request, before);
        if let Some(o) = self.setting(id) {
            o.value = value.to_string();
        }
        if id == "model" {
            self.fit_to_model();
            self.ask_context(out);
        }
        out.set(Patch {
            settings: Some(self.settings.clone()),
            ..Patch::default()
        });
    }

    fn compact(&mut self, out: &mut Out) {
        self.send("/compact", &[], false, out);
    }

    fn stop_task(&mut self, id: &str, out: &mut Out) {
        self.control(
            Sent::Change,
            json!({"subtype": "stop_task", "task_id": id}),
            out,
        );
    }

    fn rename(&mut self, title: &str, out: &mut Out) {
        self.control(
            Sent::Change,
            json!({"subtype": "rename_session", "title": title}),
            out,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::talk::Talk;
    use super::*;

    fn model(value: &str, resolved: &str, name: &str, efforts: &[&str], auto: bool) -> Value {
        json!({
            "value": value, "resolvedModel": resolved, "displayName": name,
            "description": format!("About {name}"),
            "supportedEffortLevels": efforts, "supportsAutoMode": auto,
        })
    }

    /// The answer to our control request number `n`.
    fn reply(n: u32, response: Value) -> Value {
        json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": format!("ring-{n}"), "response": response}})
    }

    fn refusal(n: u32, error: &str) -> Value {
        json!({"type": "control_response", "response": {
            "subtype": "error", "request_id": format!("ring-{n}"), "error": error}})
    }

    /// A session in /w that is ready for the first message.
    fn ready(settings: &[(&str, &str)]) -> Talk<Claude> {
        let start = Start {
            cwd: "/w".into(),
            settings: settings
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..Start::default()
        };
        let (mut t, first) = Talk::new(Claude::new(start));
        assert_eq!(first[0]["request"]["subtype"], "initialize");
        let asked = t.line(reply(
            1,
            json!({
                "commands": [{"name": "review", "description": "Look it over",
                    "argumentHint": "<path>"}],
                "current_permission_mode": "default",
                "models": [
                    model("default", "big-1", "Default", &["low", "high"], true),
                    model("big", "big-1", "Big 1", &["low", "high"], true),
                    model("small", "small-1", "Small 1", &[], false),
                ],
            }),
        ));
        assert!(t.last.ready);
        let what: Vec<&str> = asked.iter().map(|l| s(&l["request"], "subtype")).collect();
        assert_eq!(what, ["get_settings", "get_context_usage"]);
        t.line(reply(
            2,
            json!({"applied": {"model": "big-1", "effort": "high"}}),
        ));
        t.line(reply(3, json!({"totalTokens": 900, "maxTokens": 2000})));
        t
    }

    fn event(e: Value) -> Value {
        json!({"type": "stream_event", "event": e, "parent_tool_use_id": null})
    }

    fn block(i: u32, b: Value) -> Value {
        event(json!({"type": "content_block_start", "index": i, "content_block": b}))
    }

    fn delta(i: u32, kind: &str, key: &str, text: &str) -> Value {
        event(json!({"type": "content_block_delta", "index": i,
            "delta": {"type": kind, key: text}}))
    }

    fn says(content: Value) -> Value {
        json!({"type": "assistant", "uuid": "u1", "parent_tool_use_id": null,
            "message": {"id": "m1", "content": content}})
    }

    fn done(id: &str, text: &str, error: bool) -> Value {
        json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "content": text, "is_error": error}]}})
    }

    fn may_i(id: &str, tool: &str, input: Value, suggestions: Value) -> Value {
        json!({"type": "control_request", "request_id": id, "request": {
            "subtype": "can_use_tool", "tool_name": tool, "input": input,
            "tool_use_id": format!("use-{id}"), "permission_suggestions": suggestions}})
    }

    /// A result with the totals of the session: (model, output, cost); and
    /// the turn's own output.
    fn totals_are(of: &[(&str, u64, f64)], own: u64) -> Value {
        let models: serde_json::Map<String, Value> = of
            .iter()
            .map(|(m, out, cost)| {
                let u = json!({"inputTokens": 1, "outputTokens": out, "costUSD": cost,
                    "cacheReadInputTokens": 0, "cacheCreationInputTokens": 0});
                (m.to_string(), u)
            })
            .collect();
        let total: f64 = of.iter().map(|x| x.2).sum();
        json!({"type": "result", "subtype": "success", "result": "ok",
            "total_cost_usd": total, "modelUsage": models,
            "usage": {"input_tokens": 1, "output_tokens": own}})
    }

    fn turn(t: &mut Talk<Claude>, v: Value) -> Vec<(String, u64, Option<f64>)> {
        t.send("go", false);
        t.line(v);
        let cents = |c: f64| (c * 100.0).round() / 100.0;
        let used = t.last.used.take().into_iter().flatten();
        used.map(|u| (u.model, u.output, u.cost.map(cents)))
            .collect()
    }

    fn one(model: &str, output: u64, cost: f64) -> (String, u64, Option<f64>) {
        (model.into(), output, Some(cost))
    }

    #[test]
    fn a_turn_counts_only_what_it_used_itself() {
        let mut t = ready(&[]);
        let first = turn(&mut t, totals_are(&[("big", 100, 1.0)], 100));
        assert_eq!(first, [one("big", 100, 1.0)]);
        // The next one had a helper with a smaller model.
        let next = totals_are(&[("big", 150, 1.5), ("small", 30, 0.1)], 50);
        let next = turn(&mut t, next);
        assert_eq!(next, [one("big", 50, 0.5), one("small", 30, 0.1)]);
        let ends = t.chat.items.iter().filter_map(|i| match i.kind {
            Kind::End { cost, .. } => Some((cost * 100.0).round()),
            _ => None,
        });
        assert_eq!(ends.collect::<Vec<_>>(), [100.0, 60.0]);
        // A command of its own asks no model; a crash says zeros.
        let same = totals_are(&[("big", 150, 1.5), ("small", 30, 0.1)], 0);
        assert_eq!(turn(&mut t, same), []);
        assert_eq!(turn(&mut t, totals_are(&[], 0)), []);
        let after = totals_are(&[("big", 151, 1.6), ("small", 30, 0.1)], 1);
        assert_eq!(turn(&mut t, after), [one("big", 1, 0.1)]);
        // It began to count anew.
        let anew = totals_are(&[("big", 7, 0.2)], 7);
        assert_eq!(turn(&mut t, anew), [one("big", 7, 0.2)]);
        // It doesn't know what this model costs.
        let mut v = totals_are(&[("big", 9, 0.2), ("own", 5, 0.0)], 7);
        v["modelUsage"]["own"]["costBasis"] = json!("unknown");
        let own = ("own".to_string(), 5, None);
        assert_eq!(turn(&mut t, v), [one("big", 2, 0.0), own]);
    }

    #[test]
    fn a_resumed_session_isnt_counted_twice() {
        let resumed = |counted: Option<Vec<Used>>| {
            Talk::new(Claude::new(Start {
                resume: Some("old".into()),
                counted,
                ..Start::default()
            }))
            .0
        };
        // Its file says where it stopped counting.
        let line = json!({"type": "cost-state", "totalCostUSD": 9.0, "modelUsage": {
            "big": {"inputTokens": 0, "outputTokens": 900, "costUSD": 9.0}}});
        let mut t = resumed(counted(&line));
        assert!(counted(&json!({"type": "user"})).is_none());
        let first = turn(&mut t, totals_are(&[("big", 910, 9.25)], 10));
        assert_eq!(first, [one("big", 10, 0.25)]);
        // An older version starts at zero.
        let mut t = resumed(counted(&line));
        let first = turn(&mut t, totals_are(&[("big", 10, 0.25)], 10));
        assert_eq!(first, [one("big", 10, 0.25)]);
        // Nothing in the file, but there was something: only the turn's own
        // tokens are sure, its cost isn't.
        let mut t = resumed(None);
        t.line(json!({"type": "assistant", "parent_tool_use_id": null,
            "message": {"id": "m", "model": "big", "content": []}}));
        let first = turn(&mut t, totals_are(&[("big", 910, 9.25)], 10));
        assert_eq!(first, [("big".to_string(), 10, None)]);
        let next = turn(&mut t, totals_are(&[("big", 930, 9.5)], 20));
        assert_eq!(next, [one("big", 20, 0.25)]);
        // And there was nothing.
        let mut t = resumed(None);
        let first = turn(&mut t, totals_are(&[("big", 10, 0.25)], 10));
        assert_eq!(first, [one("big", 10, 0.25)]);
    }

    #[test]
    fn learns_what_the_agent_offers() {
        let mut t = ready(&[]);
        assert_eq!(t.chat.state, State::Idle);
        assert_eq!((t.chat.used, t.chat.max), (900, 2000));
        assert_eq!(t.chat.commands[0].hint, "<path>");
        // The default and the same model by its name are one row.
        assert_eq!(t.setting("model"), "model=default (default, small)");
        let first = &t.chat.setting("model").unwrap().choices[0];
        assert_eq!(
            (&*first.label, &*first.detail),
            ("Big 1", "Default · About Big 1")
        );
        assert_eq!(t.setting("effort"), "effort=high (low, high)");
        let modes = "default, acceptEdits, plan";
        assert_eq!(
            t.setting("mode"),
            format!("mode=default ({modes}, auto, bypassPermissions)")
        );
        // The other model has no levels and no Auto.
        let sent = t.set("model", "small");
        assert_eq!(
            sent[0]["request"],
            json!({"subtype": "set_model", "model": "small"})
        );
        assert_eq!(t.setting("effort"), "effort= ()");
        assert_eq!(
            t.setting("mode"),
            format!("mode=default ({modes}, bypassPermissions)")
        );
    }

    #[test]
    fn a_refused_change_goes_back() {
        let mut t = ready(&[]);
        t.set("mode", "bypassPermissions");
        assert!(t.setting("mode").starts_with("mode=bypassPermissions"));
        t.line(refusal(4, "not here"));
        assert!(t.setting("mode").starts_with("mode=default"));
        assert_eq!(t.show(), ["error: Not changed: not here"]);
        // A model takes its effort levels with it, and back.
        t.set("model", "small");
        t.line(refusal(5, "no such model"));
        assert_eq!(t.setting("model"), "model=default (default, small)");
        assert_eq!(t.setting("effort"), "effort=high (low, high)");
    }

    #[test]
    fn a_model_from_the_users_settings_shows() {
        let start = Start::default();
        let (mut t, _) = Talk::new(Claude::new(start));
        t.line(reply(
            1,
            json!({"models": [
                model("default", "big-1", "Default", &["low"], false),
                model("small", "small-1", "Small 1", &["low"], false),
            ]}),
        ));
        t.line(reply(
            2,
            json!({"applied": {"model": "small-1", "effort": "low"}}),
        ));
        assert_eq!(t.setting("model"), "model=small (default, small)");
        assert_eq!(t.setting("effort"), "effort=low (low)");
    }

    #[test]
    fn a_turn_streams_thoughts_text_and_tools() {
        let mut t = ready(&[]);
        let sent = t.send("fix it", false);
        assert_eq!(
            sent[0]["message"]["content"],
            json!([{"type": "text", "text": "fix it"}])
        );
        t.lines([
            event(json!({"type": "message_start", "message": {"id": "m1"}})),
            block(0, json!({"type": "thinking", "thinking": ""})),
            delta(0, "thinking_delta", "thinking", "Look first"),
        ]);
        assert_eq!(t.show(), ["thinks 0: Look first …"]);
        t.line(
            json!({"type": "assistant", "uuid": "u", "parent_tool_use_id": null,
            "thinking_duration_ms": 700,
            "message": {"id": "m1", "content": [{"type": "thinking", "thinking": "Look first."}]}}),
        );
        t.lines([
            block(1, json!({"type": "text", "text": ""})),
            delta(1, "text_delta", "text", "I'll "),
            delta(1, "text_delta", "text", "look"),
        ]);
        assert_eq!(t.show()[1], "says: I'll look …");
        t.line(says(json!([{"type": "text", "text": "I'll look."}])));
        // The call shows at once, its arguments a moment later.
        t.line(block(
            2,
            json!({"type": "tool_use", "id": "a", "name": "Bash", "input": {}}),
        ));
        assert_eq!(t.show()[2], "Run  [running 0]");
        t.line(says(json!([{"type": "tool_use", "id": "a", "name": "Bash",
            "input": {"command": "cd /w && npm test", "description": "Run the tests"}}])));
        t.line(done(
            "a",
            "2 passed\n<system-reminder>be good</system-reminder>\n",
            false,
        ));
        t.line(says(json!([{"type": "text", "text": "Works."}])));
        t.line(
            json!({"type": "result", "is_error": false, "result": "Works.",
            "duration_ms": 1500, "total_cost_usd": 0.02}),
        );
        assert_eq!(
            t.show(),
            [
                "thinks 700: Look first.",
                "says: I'll look.",
                "Run npm test [done 200] > 2 passed",
                "says: Works.",
                "end done 1500",
            ]
        );
        assert!(t.last.turn_over);
        assert_eq!((t.chat.state, t.chat.cost), (State::Idle, 0.02));
    }

    #[test]
    fn edits_show_what_changed() {
        let mut t = ready(&[]);
        t.line(says(
            json!([{"type": "tool_use", "id": "e", "name": "Edit", "input": {
            "file_path": "/w/src/a.rs", "old_string": "one", "new_string": "two\nthree"}}]),
        ));
        // What it wants to change, then what it did change.
        assert_eq!(t.show(), ["Edit src/a.rs [running 0] src/a.rs +2 -1"]);
        let mut result = done("e", "The file was updated.", false);
        result["tool_use_result"] = json!({"structuredPatch": [{
            "oldStart": 3, "oldLines": 2, "newStart": 3, "newLines": 3,
            "lines": [" fn a", "-one", "+two", "+three", "\\ No newline at end of file"]}]});
        t.line(result);
        assert_eq!(t.show(), ["Edit src/a.rs [done 100] src/a.rs +2 -1"]);
        let Kind::Tool(e) = &t.chat.items[0].kind else {
            panic!()
        };
        assert_eq!(e.diffs[0].lines[0], "@@ -3,2 +3,3 @@");
        // An edit that failed says why.
        t.line(says(
            json!([{"type": "tool_use", "id": "f", "name": "Write",
            "input": {"file_path": "/etc/x", "content": "y"}}]),
        ));
        t.line(done(
            "f",
            "<tool_use_error>No access</tool_use_error>",
            true,
        ));
        assert_eq!(
            t.show()[1],
            "Edit /etc/x [failed 100] /etc/x +1 -0 > No access"
        );
    }

    #[test]
    fn permissions_and_what_they_answer() {
        let mut t = ready(&[]);
        let rule = json!([{"type": "addRules", "behavior": "allow", "destination": "localSettings",
            "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}]}]);
        let input = json!({"command": "npm test", "description": "Run the tests"});
        t.line(may_i("1", "Bash", input.clone(), rule));
        let head = "asks: Run this command? npm test (Run the tests) Allow";
        let all = format!("{head} | Allow “npm test” in this session | !Deny");
        assert_eq!(t.show(), [&all[..]]);
        let sent = t.pick("Allow “npm test” in this session", "");
        let r = &sent[0]["response"];
        assert_eq!((s(r, "subtype"), s(r, "request_id")), ("success", "1"));
        assert_eq!(r["response"]["behavior"], "allow");
        assert_eq!(r["response"]["updatedInput"], input);
        // For this session, never written into the user's files.
        assert_eq!(
            r["response"]["updatedPermissions"][0]["destination"],
            "session"
        );
        assert_eq!(t.show(), [format!("{all} => Allowed in this session")]);

        // Refused with words; the call that comes back is no failure.
        t.line(says(
            json!([{"type": "tool_use", "id": "use-2", "name": "Bash",
            "input": {"command": "rm -r x"}}]),
        ));
        t.line(may_i(
            "2",
            "Bash",
            json!({"command": "rm -r x"}),
            Value::Null,
        ));
        let sent = t.pick("Deny", "keep it");
        let r = &sent[0]["response"]["response"];
        assert_eq!(s(r, "behavior"), "deny");
        assert_eq!(
            s(r, "message"),
            "The user denied this action and said:\nkeep it"
        );
        t.line(done("use-2", "denied", true));
        assert_eq!(
            t.show()[1..],
            [
                "Run rm -r x [stopped 200] > denied",
                "asks: Run this command? rm -r x () Allow | !Deny => no: Denied: keep it",
            ]
        );
        // Answered somewhere else: the question goes away.
        t.line(may_i(
            "3",
            "WebFetch",
            json!({"url": "https://a.b"}),
            Value::Null,
        ));
        assert!(t.chat.asking().is_some());
        t.line(json!({"type": "control_cancel_request", "request_id": "3"}));
        assert!(t.chat.asking().is_none());
        assert_eq!(t.show().len(), 3);
    }

    #[test]
    fn questions_and_plans() {
        let mut t = ready(&[]);
        let input = json!({"questions": [
            {"question": "Which one?", "header": "Pick", "multiSelect": false,
                "options": [{"label": "A", "description": "first"}, {"label": "B"}]},
            {"question": "What else?", "header": "More", "multiSelect": true,
                "options": [{"label": "C"}, {"label": "D"}]},
        ]});
        t.line(may_i("1", "AskUserQuestion", input, Value::Null));
        let sent = t.say(&[("Which one?", &["B"]), ("What else?", &["C", "my own"])]);
        assert_eq!(
            sent[0]["response"]["response"]["updatedInput"]["answers"],
            json!({"Which one?": "B", "What else?": ["C", "my own"]})
        );
        assert_eq!(
            t.show(),
            ["question: Which one? A | B; question: What else? C | D => B · C, my own"]
        );
        // Dismissed.
        t.line(may_i(
            "2",
            "AskUserQuestion",
            json!({"questions": [{"question": "Sure?", "options": []}]}),
            Value::Null,
        ));
        let sent = t.say(&[]);
        assert_eq!(sent[0]["response"]["response"]["behavior"], "deny");

        t.line(may_i(
            "3",
            "ExitPlanMode",
            json!({"plan": "1. Do it"}),
            Value::Null,
        ));
        let sent = t.pick("Start, accept edits", "");
        assert_eq!(sent[0]["response"]["response"]["behavior"], "allow");
        assert_eq!(sent[1]["request"]["mode"], "acceptEdits");
        assert!(t.setting("mode").starts_with("mode=acceptEdits"));
        t.line(may_i(
            "4",
            "ExitPlanMode",
            json!({"plan": "2. More"}),
            Value::Null,
        ));
        let sent = t.pick("Keep planning", "shorter");
        assert!(s(&sent[0]["response"]["response"], "message").ends_with("said:\nshorter"));
        assert_eq!(
            t.show()[2..],
            [
                "plan: 1. Do it Start | Start, accept edits | !Keep planning => Approved",
                "plan: 2. More Start | Start, accept edits | !Keep planning \
                 => no: Kept planning: shorter",
            ]
        );
    }

    #[test]
    fn stop_closes_everything_open() {
        let mut t = ready(&[]);
        t.send("go", false);
        t.line(says(json!([{"type": "tool_use", "id": "a", "name": "Bash",
            "input": {"command": "sleep 9"}}])));
        t.line(may_i("1", "Bash", json!({"command": "ls"}), Value::Null));
        let sent = t.stop();
        assert_eq!(sent[0]["request"]["subtype"], "interrupt");
        t.lines([
            event(json!({"type": "message_start", "message": {"id": "m2"}})),
            block(0, json!({"type": "thinking", "thinking": ""})),
        ]);
        t.line(
            json!({"type": "result", "is_error": true, "errors": ["aborted"],
            "duration_ms": 900}),
        );
        assert_eq!(
            t.show(),
            [
                "Run sleep 9 [stopped 0]",
                "asks: Run this command? ls () Allow | !Deny => no: Stopped",
                "end stopped 900",
            ]
        );
        // The next turn is a normal one again.
        t.send("again", false);
        t.line(json!({"type": "result", "is_error": true, "errors": ["Overloaded"]}));
        assert_eq!(t.show()[3], "error: Overloaded");
        assert!(t.show()[4].starts_with("end failed"));
    }

    #[test]
    fn todos_subagents_and_background_work() {
        let mut t = ready(&[]);
        t.line(says(
            json!([{"type": "tool_use", "id": "c1", "name": "TaskCreate",
            "input": {"subject": "Write it"}}]),
        ));
        t.line(done("c1", "Task #7 created successfully: Write it", false));
        t.line(says(
            json!([{"type": "tool_use", "id": "c2", "name": "TaskUpdate",
            "input": {"taskId": "7", "status": "in_progress"}}]),
        ));
        assert_eq!(t.chat.todos[0].text, "Write it");
        assert_eq!(t.chat.todos[0].status, Status::Running);
        assert!(t.show().is_empty(), "they have their own place");
        t.line(says(
            json!([{"type": "tool_use", "id": "c3", "name": "TaskUpdate",
            "input": {"taskId": "7", "status": "deleted"}}]),
        ));
        assert!(t.chat.todos.is_empty());

        // A subagent's calls are in its card, its words are not here.
        t.line(says(
            json!([{"type": "tool_use", "id": "s", "name": "Agent",
            "input": {"description": "Look around", "subagent_type": "Explore"}}]),
        ));
        let mut inside = says(json!([
            {"type": "text", "text": "I am looking"},
            {"type": "tool_use", "id": "r", "name": "Read", "input": {"file_path": "/w/a"}},
        ]));
        inside["parent_tool_use_id"] = json!("s");
        t.line(inside);
        assert_eq!(
            t.show(),
            ["Agent Look around [running 0]", "Read a [running 0] in s"]
        );
        t.line(
            json!({"type": "system", "subtype": "task_started", "task_id": "b1",
            "task_type": "local_bash", "description": "npm run dev"}),
        );
        assert_eq!(t.chat.tasks[0].name, "Command");
        t.line(
            json!({"type": "system", "subtype": "task_notification", "task_id": "b1",
            "status": "completed"}),
        );
        assert!(t.chat.tasks.is_empty());
    }

    #[test]
    fn commands_and_errors_that_only_the_result_tells() {
        let mut t = ready(&[]);
        t.send("/cost", false);
        t.line(json!({"type": "result", "is_error": false, "result": "$0.10", "duration_ms": 5}));
        t.send("hi", false);
        t.line(
            json!({"type": "result", "is_error": true, "result": "Overloaded",
            "duration_ms": 6}),
        );
        assert_eq!(t.last.limit, None);
        assert_eq!(
            t.show(),
            [
                "says: $0.10",
                "end done 5",
                "error: Overloaded",
                "end failed 6",
            ]
        );
        // Compacting.
        t.line(json!({"type": "system", "subtype": "status", "status": "compacting"}));
        assert_eq!(t.chat.activity, "Compacting");
        let asked = t.line(json!({"type": "system", "subtype": "compact_boundary"}));
        assert_eq!(asked[0]["request"]["subtype"], "get_context_usage");
        assert_eq!(t.show()[4], "note: Context compacted");
    }

    #[test]
    fn a_turn_that_ends_at_the_plans_limit_says_when_it_resets() {
        let told = |which: &str, status: &str, resets: u64| {
            json!({"type": "rate_limit_event", "rate_limit_info": {
                "rateLimitType": which, "status": status, "resetsAt": resets,
                "overageStatus": "rejected", "isUsingOverage": false}})
        };
        let failed = |status: Option<u64>, text: &str| {
            json!({"type": "result", "is_error": true, "result": text,
                "api_error_status": status, "duration_ms": 6})
        };
        const HIT: &str = "You've hit your session limit · resets 7am";
        let mut t = ready(&[]);
        t.send("hi", false);
        t.line(told("five_hour", "rejected", 2_000));
        t.line(
            json!({"type": "assistant", "error": "rate_limit", "uuid": "a",
            "message": {"content": [{"type": "text", "text": HIT}]}}),
        );
        t.line(failed(Some(429), HIT));
        assert_eq!(t.last.limit, Some(2_000_000));
        assert!(t.last.turn_over);
        assert_eq!(t.show(), [format!("says: {HIT}"), "end failed 6".into()]);
        // The week is used up too, and resets later. The first one isn't
        // told again.
        t.send("again", false);
        t.line(told("seven_day", "rejected", 9_000));
        t.line(failed(None, HIT));
        assert_eq!(t.last.limit, Some(9_000_000));
        // One of them doesn't say when.
        t.send("again", false);
        t.line(told("seven_day_opus", "rejected", 0));
        t.line(failed(None, HIT));
        assert_eq!(t.last.limit, Some(0));
        // It works again, then something else breaks.
        t.send("again", false);
        for which in ["five_hour", "seven_day", "seven_day_opus"] {
            t.line(told(which, "allowed", 20_000));
        }
        t.line(failed(None, "Connection lost"));
        assert_eq!(t.last.limit, None);
        t.send("again", false);
        t.line(told("five_hour", "rejected", 2_000));
        t.line(failed(Some(529), "Overloaded"));
        assert_eq!(t.last.limit, None, "the server's trouble");
        // Paid usage goes on; only the words tell.
        t.send("again", false);
        t.line(told("five_hour", "allowed", 20_000));
        t.line(json!({"type": "rate_limit_event", "rate_limit_info": {
            "rateLimitType": "five_hour", "status": "rejected", "resetsAt": 3_000,
            "overageStatus": "allowed"}}));
        t.line(failed(None, "Connection lost"));
        assert_eq!(t.last.limit, None);
        t.send("again", false);
        t.line(failed(None, "You've hit your monthly spend limit"));
        assert_eq!(t.last.limit, Some(0));
        // An answer: the old refusals don't count any more.
        t.send("again", false);
        t.line(told("seven_day_opus", "rejected", 90_000));
        t.line(json!({"type": "result", "is_error": false, "result": "Hi", "duration_ms": 1}));
        t.send("again", false);
        t.line(told("five_hour", "rejected", 30_000));
        t.line(failed(Some(429), HIT));
        assert_eq!(t.last.limit, Some(30_000_000));
        // Stopped by the person: it doesn't go on by itself.
        t.send("again", false);
        t.line(told("five_hour", "rejected", 30_000));
        t.stop();
        t.line(failed(Some(429), HIT));
        assert_eq!(t.last.limit, None);
    }

    #[test]
    fn a_turn_ends_at_the_last_thing_said_in_it() {
        let says = |uuid: &str, more: Value| {
            let mut v = json!({"type": "assistant", "uuid": uuid,
                "message": {"content": [{"type": "text", "text": "x"}]}});
            for (k, x) in more.as_object().into_iter().flatten() {
                v[k] = x.clone();
            }
            v
        };
        let over = json!({"type": "result", "result": "x", "duration_ms": 5});
        let mut t = ready(&[]);
        t.line(says("a1", json!({})));
        t.line(says("a2", json!({})));
        t.line(says("sub", json!({"parent_tool_use_id": "t"})));
        t.line(over.clone());
        // Nothing for the agent to remember: /cost, an error of the API.
        t.line(over.clone());
        t.line(says("bad", json!({"error": "server_error"})));
        t.line(over.clone());
        t.line(says("a3", json!({})));
        t.line(over);
        assert_eq!(t.points(), ["a2", "a2", "a2", "a3"]);
        assert!(t.chat.copies);
    }

    #[test]
    fn starts_with_the_flags_this_version_knows() {
        let start = Start {
            cwd: "/w".into(),
            resume: Some("abc".into()),
            settings: vec![
                ("model".into(), "small".into()),
                ("effort".into(), String::new()),
                ("mode".into(), "default".into()),
            ],
            ..Start::default()
        };
        let mut c = Claude::new(start);
        let line = c.argv().join(" ");
        assert!(line.contains(" --model small "), "{line}");
        assert!(!line.contains("--effort") && !line.contains("--permission-mode"));
        assert!(!line.contains("--disallowedTools"), "{line}");
        c.start.read_only = true;
        let reads = c.argv().join(" ");
        let no = "--disallowedTools=Edit,Write,NotebookEdit --permission-mode=default";
        assert!(reads.contains(no) && !reads.contains("skip-permissions"));
        c.start.read_only = false;
        assert!(
            line.ends_with("--thinking-display summarized --resume abc"),
            "{line}"
        );
        // A copy of it, whole and up to a point.
        c.start.copy = Some(String::new());
        assert!(c.argv().join(" ").ends_with("--resume abc --fork-session"));
        c.start.copy = Some("u-1".into());
        let line = c.argv().join(" ");
        assert!(
            line.ends_with("--resume abc --resume-session-at u-1 --fork-session"),
            "{line}"
        );
        assert!(!c.try_again("No conversation found"));
        assert!(c.try_again("error: unknown option '--thinking-display'"));
        assert!(!c.argv().join(" ").contains("--thinking-display"));
        assert!(!c.try_again("error: unknown option"), "only once");
        // It can't start at all.
        let (mut t, _) = Talk::new(Claude::new(Start::default()));
        t.line(refusal(1, "not signed in"));
        assert_eq!(
            t.last.fatal.as_deref(),
            Some("Claude Code didn't start: not signed in")
        );
        // What nobody here can answer is refused, not left waiting.
        let sent = t.line(json!({"type": "control_request", "request_id": "9",
            "request": {"subtype": "hook_callback"}}));
        assert_eq!(sent[0]["response"]["subtype"], "error");
    }
}
