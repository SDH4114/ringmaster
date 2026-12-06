//! The core: a background process that owns terminals (PTY + parsed
//! screen) so they outlive windows. `ring core` runs it; clients start it
//! on demand (see `daemon::connect`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::proto::{self, Display, ErrorBody, Info, Op, Req, Run};
use crate::config::UserLayer;
use crate::engine::grid::{Request, Term};
use crate::engine::parser::Parser;
use crate::engine::pty::Pty;
use crate::engine::shell::{self, ShellOptions, SpawnSpec};
use crate::engine::status::Report;

/// Size of a terminal nobody looks at yet.
const HEADLESS: (u16, u16) = (200, 50);
const DEFAULT_WAIT: f64 = 180.0;

type ConnId = u64;

struct Terminal {
    id: u32,
    name: Option<String>,
    command: String,
    cwd: PathBuf,
    pty: Pty,
    term: Term,
    parser: Parser,
    /// Graphics sent as a file, temp file or shared memory become data
    /// here, so windows parsing the same output get the image too.
    inliner: crate::engine::graphics::Inliner,
    exit: Option<i32>,
    /// The program's own status (OSC 7501, record without id).
    status: Option<Report>,
    /// Child records (subagents) by id.
    records: BTreeMap<String, Report>,
    parent: Option<u32>,
    outlive_parent: bool,
    rm: bool,
    notify: bool,
    window: bool,
    labels: BTreeMap<String, String>,
    created: u64,
    viewers: HashSet<ConnId>,
    display: Display,
    cols: u16,
    rows: u16,
    /// `wait --output` watchers: (waiter id, needle, text seen since).
    watchers: Vec<(u64, String, String)>,
    /// Bumped on every status change or exit (for waits).
    generation: u64,
    /// When it last printed something.
    last_output: Option<Instant>,
    /// Whether a template's first message got through.
    first_message: Option<Value>,
}

impl Terminal {
    fn tid(&self) -> String {
        format!("t{}", self.id)
    }

    fn live(&self) -> bool {
        self.exit.is_none()
    }

    /// Still busy, for waits: working, or a plain program still running.
    fn busy(&self) -> bool {
        match &self.status {
            Some(s) => self.live() && s.state == "working",
            None => self.live(),
        }
    }

    fn info(&self) -> Info {
        let where_ = self
            .term
            .cwd
            .clone()
            .or_else(|| self.pty.cwd().map(|p| p.to_string_lossy().into_owned()));
        Info {
            id: self.tid(),
            name: self.name.clone(),
            command: self.command.clone(),
            cwd: self.cwd.to_string_lossy().into_owned(),
            where_: if self.live() { where_ } else { None },
            pid: self.pty.pid(),
            state: if self.live() { "live" } else { "finished" }.into(),
            exit_code: self.exit,
            status: self.status.clone(),
            parent: self.parent.map(|p| format!("t{p}")),
            labels: self.labels.clone(),
            title: self.term.title.clone(),
            foreground: if self.live() {
                self.pty.running_program()
            } else {
                None
            },
            cols: self.cols,
            rows: self.rows,
            created: self.created,
            window: self.window,
            viewers: self.viewers.len(),
            first_message: self.first_message.clone(),
        }
    }
}

struct Core {
    terms: BTreeMap<u32, Terminal>,
    next_id: u32,
    conns: HashMap<ConnId, Sender<String>>,
    /// Connections that asked for lifecycle events.
    subscribers: HashSet<ConnId>,
    /// Connections of Ringmaster window apps (they run `do` actions).
    apps: HashSet<ConnId>,
    next_waiter: u64,
    /// `ring window` callers waiting for a window app: query -> (conn, request id).
    window_queries: HashMap<u64, (ConnId, u64)>,
    user: UserLayer,
    socket: PathBuf,
    /// Lifecycle events for plugin hooks (run on their own thread).
    hooks: Option<Sender<Value>>,
}

struct Shared {
    core: Mutex<Core>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn err(kind: &str, message: impl Into<String>) -> ErrorBody {
    ErrorBody {
        kind: kind.into(),
        message: message.into(),
    }
}

impl Core {
    /// `t3`, `3` or a name (the newest live one with that name wins).
    fn resolve(&self, target: &str) -> Result<u32, ErrorBody> {
        let num = target.strip_prefix('t').unwrap_or(target);
        if let Ok(n) = num.parse::<u32>()
            && self.terms.contains_key(&n)
        {
            return Ok(n);
        }
        let named = |live: bool| {
            self.terms
                .values()
                .rev()
                .find(|t| t.name.as_deref() == Some(target) && t.live() == live)
                .map(|t| t.id)
        };
        named(true)
            .or_else(|| named(false))
            .ok_or_else(|| err("not_found", format!("no terminal `{target}`")))
    }

    fn term(&mut self, target: &str) -> Result<&mut Terminal, ErrorBody> {
        let id = self.resolve(target)?;
        Ok(self.terms.get_mut(&id).expect("resolved"))
    }

    fn send_to(&self, conn: ConnId, line: String) {
        if let Some(tx) = self.conns.get(&conn) {
            let _ = tx.send(line);
        }
    }

    /// A lifecycle event for every subscriber (and the terminal's viewers).
    fn event(&self, id: u32, ev: Value) {
        if let Some(hooks) = &self.hooks
            && matches!(ev["ev"].as_str(), Some("created" | "exit" | "status"))
        {
            let _ = hooks.send(ev.clone());
        }
        let line = ev.to_string();
        let mut sent = HashSet::new();
        for conn in self.subscribers.iter().copied() {
            sent.insert(conn);
            self.send_to(conn, line.clone());
        }
        if let Some(t) = self.terms.get(&id) {
            for conn in t.viewers.iter().filter(|c| !sent.contains(c)) {
                self.send_to(*conn, line.clone());
            }
        }
    }
}

/// Runs the core in this process until `stop` (never returns normally).
pub fn run() -> Result<(), String> {
    let socket = super::socket_path();
    super::prepare_dir(&socket)?;
    if UnixStream::connect(&socket).is_ok() {
        return Err(format!("a core is already running at {}", socket.display()));
    }
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600));
    // Nobody to hang up on us, but be sure.
    // SAFETY: ignoring signals is always fine.
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
    }
    eprintln!(
        "ring core {} listening on {}",
        env!("CARGO_PKG_VERSION"),
        socket.display()
    );

    let shared = Arc::new(Shared {
        core: Mutex::new(Core {
            terms: BTreeMap::new(),
            next_id: 1,
            conns: HashMap::new(),
            subscribers: HashSet::new(),
            apps: HashSet::new(),
            next_waiter: 1,
            window_queries: HashMap::new(),
            user: UserLayer::load(),
            socket,
            hooks: Some(start_plugins()),
        }),
        changed: Condvar::new(),
    });
    let mut next_conn: ConnId = 1;
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let conn = next_conn;
        next_conn += 1;
        let shared = shared.clone();
        let _ = thread::Builder::new()
            .name(format!("ring-core-conn-{conn}"))
            .spawn(move || serve(shared, conn, stream));
    }
    Ok(())
}

/// Runs plugins' startup hooks, then their event hooks as events come.
fn start_plugins() -> Sender<Value> {
    let (tx, rx) = mpsc::channel::<Value>();
    let _ = thread::Builder::new()
        .name("ring-core-plugins".into())
        .spawn(move || {
            super::plugins::startup();
            for ev in rx {
                super::plugins::fire(&ev);
            }
        });
    tx
}

fn serve(shared: Arc<Shared>, conn: ConnId, stream: UnixStream) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let (tx, rx) = mpsc::channel::<String>();
    shared.lock().conns.insert(conn, tx.clone());
    let writer_thread = thread::spawn(move || {
        for mut line in rx {
            line.push('\n');
            if writer.write_all(line.as_bytes()).is_err() {
                break;
            }
        }
    });

    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let req: Req = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                // Answer the request's own id when it has one (an op this
                // core doesn't know), so the caller doesn't wait forever.
                let id = serde_json::from_str::<Value>(&line)
                    .ok()
                    .and_then(|v| v["id"].as_u64())
                    .unwrap_or(0);
                let _ = tx
                    .send(json!({"id": id, "err": err("bad_request", e.to_string())}).to_string());
                continue;
            }
        };
        let id = req.id;
        match handle(&shared, conn, id, req.op) {
            Reply::Now(Ok(v)) => {
                let _ = tx.send(json!({"id": id, "ok": v}).to_string());
            }
            Reply::Now(Err(e)) => {
                let _ = tx.send(json!({"id": id, "err": e}).to_string());
            }
            Reply::Later => {}
            Reply::Stop => {
                let _ = tx.send(json!({"id": id, "ok": true}).to_string());
                thread::sleep(Duration::from_millis(100));
                stop(&shared);
            }
        }
    }

    let mut core = shared.lock();
    core.conns.remove(&conn);
    core.subscribers.remove(&conn);
    core.apps.remove(&conn);
    for t in core.terms.values_mut() {
        t.viewers.remove(&conn);
    }
    drop(core);
    drop(tx);
    let _ = writer_thread.join();
}

enum Reply {
    Now(Result<Value, ErrorBody>),
    /// A thread answers (waits).
    Later,
    Stop,
}

fn handle(shared: &Arc<Shared>, conn: ConnId, req_id: u64, op: Op) -> Reply {
    let mut core = shared.lock();
    let result = match op {
        Op::Hello => Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "pid": std::process::id(),
        })),
        Op::Reload => {
            core.user = UserLayer::load();
            let clear = core.user.config.clear_to_scrollback;
            for t in core.terms.values_mut() {
                t.term.clear_to_scrollback = clear;
            }
            Ok(json!(true))
        }
        Op::Run(run) => {
            drop(core);
            let info = match spawn(shared, run.clone()) {
                Ok(info) => info,
                Err(e) => return Reply::Now(Err(e)),
            };
            if run.task.is_none() {
                return Reply::Now(Ok(json!(info)));
            }
            // An agent with a first message: answer once it's delivered
            // (or now, with `answer_now`; it is delivered all the same).
            let answer_now = run.answer_now;
            let now_info = info.clone();
            let shared = shared.clone();
            thread::spawn(move || {
                let id = info.id.trim_start_matches('t').parse().unwrap_or(0);
                let first = deliver_first(&shared, id, &run);
                let mut core = shared.lock();
                let mut info = info;
                if let Some(t) = core.terms.get_mut(&id) {
                    t.first_message = Some(first.clone());
                    info = t.info();
                }
                if !answer_now {
                    core.send_to(conn, json!({"id": req_id, "ok": info}).to_string());
                }
            });
            if answer_now {
                return Reply::Now(Ok(json!(now_info)));
            }
            return Reply::Later;
        }
        Op::Ls { all } => Ok(json!(
            core.terms
                .values()
                .filter(|t| all || t.live())
                .map(Terminal::info)
                .collect::<Vec<_>>()
        )),
        Op::Get { t } => core.term(&t).map(|t| json!(t.info())),
        Op::Read { t, lines } => core.term(&t).map(|t| {
            let history = lines.unwrap_or(0);
            let screen_top = t.term.scrollback_len();
            let from = screen_top.saturating_sub(history);
            json!({"text": t.term.text_range(from, t.term.total_lines())})
        }),
        Op::Send {
            t,
            text,
            no_enter,
            force,
            from,
        } => send(&mut core, &t, &text, no_enter, force, from.as_deref()),
        Op::Keys { t, keys } => core.term(&t).and_then(|t| {
            if !t.live() {
                return Err(err("finished", format!("{} has exited", t.tid())));
            }
            let bytes: Vec<u8> = keys.iter().flat_map(|k| key_bytes(k)).collect();
            t.pty.write(&bytes);
            Ok(json!(true))
        }),
        Op::Input { t, data } => core.term(&t).map(|t| {
            if let Some(bytes) = crate::engine::grid::base64_decode(&data) {
                t.pty.write(&bytes);
            }
            json!(true)
        }),
        Op::Resize {
            t,
            cols,
            rows,
            cell_w,
            cell_h,
        } => core
            .term(&t)
            .map(|t| (t.id, resize(t, cols, rows, cell_w, cell_h)))
            .map(|(id, changed)| {
                if changed {
                    resized_event(&core, id, None);
                }
                json!(true)
            }),
        Op::Attach {
            t,
            cols,
            rows,
            display,
        } => core
            .term(&t)
            .map(|t| {
                if let Some(d) = display {
                    t.display = d;
                }
                let (cw, ch) = (t.display.cell_w, t.display.cell_h);
                // 0×0 = keep the size (the viewer resizes once it knows its own).
                if t.live() && cols > 0 && rows > 0 {
                    resize(t, cols, rows, cw, ch);
                }
                t.viewers.insert(conn);
                json!({
                    "info": t.info(),
                    "snapshot": proto::b64(&t.term.snapshot()),
                })
            })
            .map(|v| {
                // Queued while still locked, so no `data` event for this
                // terminal can get ahead of the snapshot.
                core.send_to(conn, json!({"id": req_id, "ok": v}).to_string());
                if let Some(id) = v["info"]["id"]
                    .as_str()
                    .and_then(|t| t.strip_prefix('t')?.parse().ok())
                {
                    // Other windows showing it follow the new size.
                    resized_event(&core, id, Some(conn));
                }
                Value::Null
            })
            .map(|_| LATER),
        Op::Detach { t } => core.term(&t).map(|t| {
            t.viewers.remove(&conn);
            json!(true)
        }),
        Op::Interrupt { t } => core.term(&t).map(|t| {
            // Agents stop a turn on Escape; plain programs on Ctrl+C.
            let key: &[u8] = if t.status.is_some() { b"\x1b" } else { b"\x03" };
            t.pty.write(key);
            json!(true)
        }),
        Op::Kill { t } => core.term(&t).map(|t| {
            kill(t);
            json!(true)
        }),
        Op::Rm { t } => core.resolve(&t).map(|id| {
            if let Some(mut t) = core.terms.remove(&id) {
                kill(&mut t);
                core.event(id, json!({"ev": "removed", "t": format!("t{id}")}));
            }
            json!(true)
        }),
        Op::Wait {
            t,
            output,
            children,
            from,
            timeout,
        } => {
            let target = match t.as_deref().map(|t| core.resolve(t)).transpose() {
                Ok(t) => t,
                Err(e) => return Reply::Now(Err(e)),
            };
            let parent = from.as_deref().and_then(|f| core.resolve(f).ok());
            if target.is_none() && (children.is_none() || parent.is_none()) {
                return Reply::Now(Err(err(
                    "needs_target",
                    "wait needs a terminal, or --children from inside a Ringmaster terminal",
                )));
            }
            let waiter = core.next_waiter;
            core.next_waiter += 1;
            if let (Some(id), Some(needle)) = (target, &output)
                && let Some(t) = core.terms.get_mut(&id)
            {
                t.watchers.push((waiter, needle.clone(), String::new()));
            }
            drop(core);
            let shared = shared.clone();
            let timeout = Duration::from_secs_f64(timeout.unwrap_or(DEFAULT_WAIT).max(0.0));
            thread::spawn(move || {
                let reply = wait(
                    &shared,
                    waiter,
                    target,
                    output.is_some(),
                    children,
                    parent,
                    timeout,
                );
                let core = shared.lock();
                core.send_to(conn, json!({"id": req_id, "ok": reply}).to_string());
            });
            return Reply::Later;
        }
        Op::Label { t, key, value } => core.term(&t).map(|t| {
            match value {
                Some(v) => t.labels.insert(key, v),
                None => t.labels.remove(&key),
            };
            json!(t.info())
        }),
        // An agent's hook reporting for it (no terminal escape needed).
        Op::Status { t, report } => {
            let (id, was, changed) = match core.term(&t) {
                Ok(term) => {
                    let was = term.status.as_ref().map(|s| s.state.clone());
                    let changed = apply_status(term, report);
                    if changed {
                        term.generation += 1;
                    }
                    (term.id, was, changed)
                }
                Err(e) => return Reply::Now(Err(e)),
            };
            if changed {
                if let Some(term) = core.terms.get(&id) {
                    let ev = json!({"ev": "status", "t": term.tid(), "status": term.status, "records": term.records});
                    core.event(id, ev);
                }
                note_parent(&mut core, id, was.as_deref());
                shared.changed.notify_all();
            }
            Ok(json!(core.terms.get(&id).map(Terminal::info)))
        }
        Op::Rename { t, name } => core.term(&t).map(|t| {
            t.name = Some(name).filter(|n| !n.is_empty());
            json!(t.info())
        }),
        Op::Events => {
            core.subscribers.insert(conn);
            Ok(json!(
                core.terms.values().map(Terminal::info).collect::<Vec<_>>()
            ))
        }
        Op::WindowApp => {
            core.apps.insert(conn);
            core.subscribers.insert(conn);
            Ok(json!(true))
        }
        Op::Do { action, t } => {
            if core.apps.is_empty() {
                Err(ErrorBody {
                    kind: "not_found".into(),
                    message: "no Ringmaster window is open".into(),
                })
            } else {
                let t = match t.as_deref().map(|t| core.resolve(t)).transpose() {
                    Ok(id) => id.map(|id| format!("t{id}")),
                    Err(e) => return Reply::Now(Err(e)),
                };
                let line = json!({"ev": "do", "action": action, "t": t}).to_string();
                for conn in core.apps.iter().copied() {
                    core.send_to(conn, line.clone());
                }
                Ok(json!({"sent": core.apps.len()}))
            }
        }
        Op::Window => {
            if core.apps.is_empty() {
                return Reply::Now(Err(err("not_found", "no Ringmaster window is open")));
            }
            let q = core.next_waiter;
            core.next_waiter += 1;
            core.window_queries.insert(q, (conn, req_id));
            // Every window app (normally one) is asked; the first answer wins.
            let line = json!({"ev": "window", "q": q}).to_string();
            for app in core.apps.iter().copied() {
                core.send_to(app, line.clone());
            }
            drop(core);
            let shared = shared.clone();
            thread::spawn(move || {
                thread::sleep(WINDOW_TIMEOUT);
                let mut core = shared.lock();
                if let Some((conn, id)) = core.window_queries.remove(&q) {
                    let e = err("timeout", "the window app did not answer");
                    core.send_to(conn, json!({"id": id, "err": e}).to_string());
                }
            });
            return Reply::Later;
        }
        Op::WindowState { q, state } => {
            if let Some((caller, id)) = core.window_queries.remove(&q) {
                core.send_to(caller, json!({"id": id, "ok": state}).to_string());
            }
            Ok(json!(true))
        }
        Op::Stop => return Reply::Stop,
    };
    match result {
        Ok(v) if v == LATER => Reply::Later,
        other => Reply::Now(other),
    }
}

/// How long `ring window` waits for the window app.
const WINDOW_TIMEOUT: Duration = Duration::from_secs(3);

/// A result that was already sent from inside `handle`.
const LATER: Value = Value::String(String::new());

fn send(
    core: &mut Core,
    target: &str,
    text: &str,
    no_enter: bool,
    force: bool,
    from: Option<&str>,
) -> Result<Value, ErrorBody> {
    let sender = from.and_then(|f| core.resolve(f).ok()).and_then(|id| {
        core.terms.get(&id).map(|s| {
            format!(
                "{}{}",
                s.tid(),
                s.name.as_ref().map(|n| format!(" {n}")).unwrap_or_default()
            )
        })
    });
    let t = core.term(target)?;
    if !t.live() {
        return Err(err("finished", format!("{} has exited", t.tid())));
    }
    if !force && t.status.as_ref().is_some_and(|s| s.state == "blocked") {
        return Err(err(
            "blocked",
            format!(
                "{} is waiting for a person (use --force to send anyway)",
                t.tid()
            ),
        ));
    }
    let body = match sender {
        Some(s) => format!("<ring from=\"{s}\">{text}</ring>"),
        None => text.to_string(),
    };
    let submit: &[u8] = if no_enter { b"" } else { b"\r" };
    type_text(t, &body, submit.to_vec(), 60);
    Ok(json!(true))
}

/// Pastes `text` (bracketed if the program asked for it), then after
/// `gap_ms` (so full-screen apps see the paste end) the `submit` keys.
fn type_text(t: &mut Terminal, text: &str, submit: Vec<u8>, gap_ms: u64) {
    let mut bytes = Vec::new();
    if t.term.bracketed_paste {
        bytes.extend_from_slice(b"\x1b[200~");
        bytes.extend_from_slice(text.as_bytes());
        bytes.extend_from_slice(b"\x1b[201~");
    } else {
        bytes.extend_from_slice(text.as_bytes());
    }
    t.pty.write(&bytes);
    if !submit.is_empty() {
        let mut writer = t.pty.writer();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(gap_ms));
            let _ = writer.write_all(&submit);
        });
    }
}

/// Waits until a new agent is ready (its first status report, or output
/// that went quiet), then sends its first message. Returns what happened.
fn deliver_first(shared: &Shared, id: u32, run: &Run) -> Value {
    let task = run.task.clone().unwrap_or_default();
    let deadline = Instant::now() + Duration::from_secs(60);
    let quiet_for = Duration::from_millis(1500);
    let mut core = shared.lock();
    loop {
        let Some(t) = core.terms.get_mut(&id) else {
            return json!({"sent": false, "reason": "removed"});
        };
        if !t.live() {
            return json!({"sent": false, "reason": "exited"});
        }
        let ready = if run.ready_quiet {
            t.last_output.is_some_and(|at| at.elapsed() >= quiet_for)
        } else {
            t.status.is_some()
        };
        if ready {
            let submit: Vec<u8> = if run.submit.is_empty() {
                b"\r".to_vec()
            } else {
                run.submit.iter().flat_map(|k| key_bytes(k)).collect()
            };
            type_text(t, &task, submit, run.paste_gap_ms.unwrap_or(120));
            return json!({"sent": true});
        }
        let now = Instant::now();
        if now >= deadline {
            let why = if run.ready_quiet {
                "it kept printing"
            } else {
                "no status report (a trust dialog may be waiting: read its screen)"
            };
            return json!({"sent": false, "reason": format!("not ready after 60 s: {why}")});
        }
        let step = (deadline - now).min(Duration::from_millis(250));
        core = shared
            .changed
            .wait_timeout(core, step)
            .map(|(g, _)| g)
            .unwrap_or_else(|e| e.into_inner().0);
    }
}

/// `enter`, `tab`, `esc`, arrows, `ctrl-x`, or literal text.
fn key_bytes(key: &str) -> Vec<u8> {
    let named: Option<&[u8]> = match key.to_ascii_lowercase().as_str() {
        "enter" | "return" => Some(b"\r"),
        "tab" => Some(b"\t"),
        "esc" | "escape" => Some(b"\x1b"),
        "space" => Some(b" "),
        "backspace" => Some(b"\x7f"),
        "up" => Some(b"\x1b[A"),
        "down" => Some(b"\x1b[B"),
        "right" => Some(b"\x1b[C"),
        "left" => Some(b"\x1b[D"),
        "home" => Some(b"\x1b[H"),
        "end" => Some(b"\x1b[F"),
        "pageup" | "page_up" => Some(b"\x1b[5~"),
        "pagedown" | "page_down" => Some(b"\x1b[6~"),
        "delete" => Some(b"\x1b[3~"),
        _ => None,
    };
    if let Some(b) = named {
        return b.to_vec();
    }
    let lower = key.to_ascii_lowercase();
    if let Some(c) = lower
        .strip_prefix("ctrl-")
        .or_else(|| lower.strip_prefix("ctrl+"))
        && let [b] = c.as_bytes()
        && b.is_ascii_alphabetic()
    {
        return vec![b & 0x1f];
    }
    key.as_bytes().to_vec()
}

/// Returns true if the grid size changed (viewers must follow: see the
/// `resize` event).
fn resize(t: &mut Terminal, cols: u16, rows: u16, cell_w: u16, cell_h: u16) -> bool {
    let (cols, rows) = (cols.max(1), rows.max(1));
    if cell_w > 0 {
        t.display.cell_w = cell_w;
        t.display.cell_h = cell_h;
        t.term.cell_px = (cell_w as usize, cell_h as usize);
    }
    let changed = (cols, rows) != (t.cols, t.rows);
    if changed {
        t.cols = cols;
        t.rows = rows;
        t.term.resize(cols as usize, rows as usize);
    }
    t.pty.resize(cols, rows, t.display.cell_w, t.display.cell_h);
    changed
}

/// Tells viewers (except `skip`) the new size, in order with the output,
/// so their copies of the screen resize at the same point in the stream.
fn resized_event(core: &Core, id: u32, skip: Option<ConnId>) {
    let Some(t) = core.terms.get(&id) else { return };
    let line = json!({"ev": "resize", "t": t.tid(), "cols": t.cols, "rows": t.rows}).to_string();
    for conn in t.viewers.iter().filter(|c| Some(**c) != skip) {
        core.send_to(*conn, line.clone());
    }
}

fn kill(t: &mut Terminal) {
    if !t.live() {
        return;
    }
    t.pty.signal(libc::SIGHUP);
    t.pty.signal(libc::SIGTERM);
    let pid = t.pty.pid();
    let reaped = t.pty.reaped_flag();
    // Programs that ignore SIGHUP get SIGKILL a little later.
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(3));
        if !reaped.load(std::sync::atomic::Ordering::SeqCst) {
            // SAFETY: the child isn't reaped, so the pid is still ours.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
                libc::kill(pid, libc::SIGKILL);
            }
        }
    });
}

fn stop(shared: &Arc<Shared>) -> ! {
    let mut core = shared.lock();
    for t in core.terms.values_mut() {
        t.pty.signal(libc::SIGHUP);
    }
    let _ = std::fs::remove_file(&core.socket);
    eprintln!("ring core: stopped");
    std::process::exit(0);
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Starts a terminal and its reader thread.
fn spawn(shared: &Arc<Shared>, run: Run) -> Result<Info, ErrorBody> {
    let mut core = shared.lock();
    let id = core.next_id;
    let parent = match run.parent.as_deref() {
        Some(p) => core.resolve(p).ok(),
        None => None,
    };
    let cwd = run
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| core.user.config.start_dir());
    let mut spec = match run.spec {
        Some(spec) => spec,
        None => default_spec(&core.user, &run.argv, cwd.clone()),
    };
    let command = if run.argv.is_empty() {
        spec.argv.join(" ")
    } else {
        run.argv.join(" ")
    };
    spec.env
        .retain(|(k, _)| k != "RING_TERMINAL_ID" && k != "RING_SOCKET" && k != "RING_BIN_PATH");
    spec.env.push(("RING_TERMINAL_ID".into(), format!("t{id}")));
    // So hooks and scripts reach this Ringmaster even when `ring` isn't on PATH.
    if let Ok(exe) = std::env::current_exe() {
        spec.env
            .push(("RING_BIN_PATH".into(), exe.to_string_lossy().into_owned()));
    }
    spec.env.push((
        "RING_SOCKET".into(),
        core.socket.to_string_lossy().into_owned(),
    ));
    let (cols, rows) = (
        run.cols.unwrap_or(HEADLESS.0).max(1),
        run.rows.unwrap_or(HEADLESS.1).max(1),
    );
    let pty = Pty::spawn(&spec, cols, rows).map_err(|e| err("spawn_failed", e.to_string()))?;
    core.next_id += 1;
    let mut term = Term::new(
        cols as usize,
        rows as usize,
        core.user.config.scrollback_lines,
    );
    term.cell_px = (10, 20);
    term.clear_to_scrollback = core.user.config.clear_to_scrollback;
    let mut parser = Parser::new();
    if let Some(h) = run
        .history
        .as_deref()
        .and_then(crate::engine::grid::base64_decode)
    {
        parser.advance(&mut term, &h);
        term.responses.clear();
        term.requests.clear();
    }
    let terminal = Terminal {
        id,
        name: run.name.filter(|n| !n.is_empty()),
        command,
        cwd: spec.cwd.clone(),
        pty,
        term,
        parser,
        inliner: Default::default(),
        exit: None,
        status: None,
        records: BTreeMap::new(),
        parent,
        outlive_parent: run.outlive_parent,
        rm: run.rm,
        notify: run.notify,
        window: run.window,
        labels: BTreeMap::new(),
        created: now(),
        viewers: HashSet::new(),
        display: Display {
            fg: 0xe6e1dc,
            bg: 0x121012,
            cursor: 0xd94a4a,
            cell_w: 10,
            cell_h: 20,
        },
        cols,
        rows,
        watchers: Vec::new(),
        generation: 0,
        last_output: None,
        first_message: None,
    };
    let info = terminal.info();
    let wait_exit = terminal.pty.waiter();
    let (on_data, on_exit) = (shared.clone(), shared.clone());
    terminal
        .pty
        .spawn_reader(
            move |bytes| output(&on_data, id, &bytes),
            move || {
                let code = wait_exit();
                exited(&on_exit, id, code);
            },
        )
        .map_err(|e| err("spawn_failed", e.to_string()))?;
    core.terms.insert(id, terminal);
    core.event(id, json!({"ev": "created", "info": info}));
    Ok(info)
}

/// The shell (no argv), one shell command (one argument), or a program
/// with arguments, run through the login shell so PATH is the user's.
pub fn default_spec(user: &UserLayer, argv: &[String], cwd: PathBuf) -> SpawnSpec {
    let cfg = &user.config;
    if argv.is_empty() {
        return shell::build(
            &ShellOptions {
                shell: &cfg.shell,
                login: true,
                prompt: &cfg.prompt,
                right_prompt: &cfg.right_prompt,
                integration: cfg.shell_integration,
                cursor: shell::prompt_cursor(cfg),
                cwd,
            },
            &shell::integration_dir(),
        );
    }
    let mut sh = shell::resolve_shell(&cfg.shell);
    let posix = sh
        .file_name()
        .is_some_and(|n| matches!(n.to_str(), Some("zsh" | "bash" | "sh" | "dash" | "ksh")));
    if !posix {
        sh = PathBuf::from("/bin/zsh");
    }
    let name = sh
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "sh".into());
    let mut args = vec![name, "-l".into(), "-c".into()];
    if let [one] = argv {
        args.push(one.clone());
    } else {
        args.push("exec \"$@\"".into());
        args.push("ring".into());
        args.extend(argv.iter().cloned());
    }
    SpawnSpec {
        program: sh,
        argv: args,
        cwd,
        env: {
            let mut env = vec![
                ("TERM".into(), "xterm-256color".into()),
                ("COLORTERM".into(), "truecolor".into()),
                ("TERM_PROGRAM".into(), "Ringmaster".into()),
                (
                    "TERM_PROGRAM_VERSION".into(),
                    env!("CARGO_PKG_VERSION").into(),
                ),
            ];
            if let Some(dir) = crate::engine::shell::bin_dir() {
                env.push(("RING_BIN_DIR".into(), dir));
            }
            env
        },
    }
}

/// New output from terminal `id`: update its screen, answer queries, keep
/// status, and pass the bytes to its viewers.
/// A child that got stuck can't report itself: tell its agent parent
/// (when the child's status just became blocked or error).
fn note_parent(core: &mut Core, id: u32, was: Option<&str>) {
    let Some(t) = core.terms.get(&id) else { return };
    let Some(s) = &t.status else { return };
    if !matches!(s.state.as_str(), "blocked" | "error") || was == Some(s.state.as_str()) {
        return;
    }
    let Some(parent) = t.parent else { return };
    if !core
        .terms
        .get(&parent)
        .is_some_and(|p| p.live() && p.status.is_some())
    {
        return;
    }
    let what = match (s.state.as_str(), s.msg.is_empty()) {
        ("blocked", true) => "is blocked waiting for a person (read its screen)".to_string(),
        ("blocked", false) => format!("is blocked: {}", s.msg),
        (_, true) => "reported an error".to_string(),
        (_, false) => format!("reported an error: {}", s.msg),
    };
    let from = t.tid();
    let _ = send(core, &format!("t{parent}"), &what, false, true, Some(&from));
}

fn output(shared: &Shared, id: u32, bytes: &[u8]) {
    let mut core = shared.lock();
    let Some(t) = core.terms.get_mut(&id) else {
        return;
    };
    let inlined = t.inliner.feed(bytes);
    let bytes = &inlined[..];
    if bytes.is_empty() {
        return;
    }
    t.parser.advance(&mut t.term, bytes);
    t.last_output = Some(Instant::now());
    let responses = std::mem::take(&mut t.term.responses);
    if !responses.is_empty() {
        t.pty.write(&responses);
    }
    let mut events = Vec::new();
    let mut changed = false;
    let was = t.status.as_ref().map(|s| s.state.clone());
    for request in std::mem::take(&mut t.term.requests) {
        match request {
            Request::ColorQuery(n) => {
                let color = match n {
                    10 => t.display.fg,
                    11 => t.display.bg,
                    _ => t.display.cursor,
                };
                let (r, g, b) = ((color >> 16) & 0xff, (color >> 8) & 0xff, color & 0xff);
                t.pty.write(
                    format!("\x1b]{n};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x1b\\")
                        .as_bytes(),
                );
            }
            Request::Status(report) => {
                changed |= apply_status(t, report);
            }
            // Back at the shell prompt: an agent that ended without
            // saying so has no status any more.
            Request::Prompt if t.status.is_some() || !t.records.is_empty() => {
                t.status = None;
                t.records.clear();
                changed = true;
            }
            // Clipboard, notifications and the bell are for the windows,
            // which parse the same bytes.
            _ => {}
        }
    }
    if changed {
        t.generation += 1;
        events
            .push(json!({"ev": "status", "t": t.tid(), "status": t.status, "records": t.records}));
    }
    if std::mem::take(&mut t.term.title_changed) {
        events.push(json!({"ev": "title", "t": t.tid(), "title": t.term.title}));
    }
    if !t.watchers.is_empty() {
        let text = strip_escapes(bytes);
        for (_, needle, seen) in &mut t.watchers {
            seen.push_str(&text);
            // Keep enough to match a needle split across chunks.
            if seen.len() > needle.len() * 4 + 4096 {
                let cut = seen.len() - needle.len() * 2;
                let cut = (cut..seen.len())
                    .find(|&i| seen.is_char_boundary(i))
                    .unwrap_or(0);
                seen.drain(..cut);
            }
        }
        changed = true;
    }
    let viewers: Vec<ConnId> = t.viewers.iter().copied().collect();
    let tid = t.tid();
    if !viewers.is_empty() {
        let line = json!({"ev": "data", "t": tid, "data": proto::b64(bytes)}).to_string();
        for conn in viewers {
            core.send_to(conn, line.clone());
        }
    }
    for ev in events {
        core.event(id, ev);
    }
    note_parent(&mut core, id, was.as_deref());
    drop(core);
    if changed {
        shared.changed.notify_all();
    }
}

/// Applies a 7501 report. True if anything changed.
fn apply_status(t: &mut Terminal, report: Report) -> bool {
    if report.id.is_empty() {
        if report.state == "clear" {
            let had = t.status.is_some() || !t.records.is_empty();
            t.status = None;
            t.records.clear();
            return had;
        }
        let changed = t.status.as_ref() != Some(&report);
        t.status = Some(report);
        return changed;
    }
    if report.state == "clear" {
        let prefix = format!("{}/", report.id);
        let before = t.records.len();
        t.records
            .retain(|k, _| k != &report.id && !k.starts_with(&prefix));
        return before != t.records.len();
    }
    if t.records.len() >= 256 && !t.records.contains_key(&report.id) {
        return false;
    }
    let changed = t.records.get(&report.id) != Some(&report);
    t.records.insert(report.id.clone(), report);
    changed
}

/// Text of output bytes without escape sequences (for `wait --output`).
fn strip_escapes(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']' | 'P' | '_') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if c == '\r' {
            continue;
        } else if !c.is_control() || c == '\n' || c == '\t' {
            out.push(c);
        }
    }
    out
}

fn exited(shared: &Shared, id: u32, code: i32) {
    let mut core = shared.lock();
    let Some(t) = core.terms.get_mut(&id) else {
        return;
    };
    t.exit = Some(code);
    t.generation += 1;
    let tid = t.tid();
    // Children end with their parent unless told otherwise.
    let children: Vec<u32> = core
        .terms
        .values()
        .filter(|c| c.parent == Some(id) && !c.outlive_parent && c.live())
        .map(|c| c.id)
        .collect();
    for c in children {
        if let Some(c) = core.terms.get_mut(&c) {
            kill(c);
        }
    }
    core.event(id, json!({"ev": "exit", "t": tid, "code": code}));
    // An agent parent hears about it as a message (a shell parent would
    // run the note as a command, so it doesn't get one).
    let note = core.terms.get(&id).and_then(|t| {
        let parent = t.parent?;
        t.notify
            .then(|| (parent, format!("exited with code {code}")))
    });
    if let Some((parent, text)) = note
        && core
            .terms
            .get(&parent)
            .is_some_and(|p| p.live() && p.status.is_some())
    {
        let _ = send(
            &mut core,
            &format!("t{parent}"),
            &text,
            false,
            true,
            Some(&tid),
        );
    }
    drop(core);
    shared.changed.notify_all();
}

/// Blocks until the wait is over; returns its result.
fn wait(
    shared: &Shared,
    waiter: u64,
    target: Option<u32>,
    for_output: bool,
    children: Option<String>,
    parent: Option<u32>,
    timeout: Duration,
) -> Value {
    let deadline = Instant::now() + timeout;
    let mut core = shared.lock();
    let start_gen: HashMap<u32, (u64, bool)> = core
        .terms
        .values()
        .map(|t| (t.id, (t.generation, t.busy())))
        .collect();
    let any = children.as_deref() == Some("any");
    let result = loop {
        if let Some(id) = target {
            let Some(t) = core.terms.get_mut(&id) else {
                break json!({"reason": "removed", "t": format!("t{id}")});
            };
            if for_output {
                let hit = t
                    .watchers
                    .iter()
                    .any(|(w, needle, seen)| *w == waiter && seen.contains(needle.as_str()));
                if hit {
                    break json!({"reason": "output", "info": t.info()});
                }
            }
            if !t.live() {
                break json!({"reason": "exited", "info": t.info()});
            }
            if !for_output && t.status.as_ref().is_some_and(|s| s.state != "working") {
                break json!({"reason": "status", "info": t.info()});
            }
        } else if let Some(p) = parent {
            let kids: Vec<&Terminal> = core
                .terms
                .values()
                .filter(|t| t.parent == Some(p))
                .collect();
            if any {
                if let Some(k) = kids.iter().find(|k| {
                    let (g, was_busy) = start_gen.get(&k.id).copied().unwrap_or((0, true));
                    k.generation != g && was_busy && !k.busy()
                }) {
                    break json!({"reason": "child", "info": k.info()});
                }
                if !kids.iter().any(|k| k.busy()) {
                    break json!({"reason": "idle", "children": kids.iter().map(|k| k.info()).collect::<Vec<_>>()});
                }
            } else if !kids.iter().any(|k| k.busy()) {
                break json!({"reason": "done", "children": kids.iter().map(|k| k.info()).collect::<Vec<_>>()});
            }
        }
        let now = Instant::now();
        if now >= deadline {
            let info = target
                .and_then(|id| core.terms.get(&id))
                .map(Terminal::info);
            break json!({"reason": "timeout", "info": info});
        }
        core = shared
            .changed
            .wait_timeout(core, deadline - now)
            .map(|(g, _)| g)
            .unwrap_or_else(|e| e.into_inner().0);
    };
    if let Some(id) = target
        && let Some(t) = core.terms.get_mut(&id)
    {
        t.watchers.retain(|(w, _, _)| *w != waiter);
    }
    // `--rm`: drop the record once its exit code was handed out.
    if let Some(id) = target
        && core.terms.get(&id).is_some_and(|t| t.rm && !t.live())
    {
        core.terms.remove(&id);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_escapes() {
        assert_eq!(key_bytes("enter"), b"\r");
        assert_eq!(key_bytes("ctrl-c"), b"\x03");
        assert_eq!(key_bytes("Down"), b"\x1b[B");
        assert_eq!(key_bytes("y"), b"y");
        assert_eq!(
            strip_escapes(b"\x1b[1;31mready\x1b[0m\r\n\x1b]0;t\x07ok"),
            "ready\nok"
        );
    }
}

/// The real core on a private socket, driven through the client.
#[cfg(test)]
mod live {
    use super::super::{Client, proto::Op, proto::Run};
    use serde_json::Value;
    use std::time::Duration;

    #[test]
    fn run_wait_send_read_status_kill() {
        let sock = format!("/tmp/ring-test-{}.sock", std::process::id());
        // SAFETY: the only test that sets RING_SOCKET.
        unsafe { std::env::set_var("RING_SOCKET", &sock) };
        std::thread::spawn(|| {
            let _ = super::run();
        });
        let mut stream = None;
        for _ in 0..100 {
            if let Ok(s) = std::os::unix::net::UnixStream::connect(&sock) {
                stream = Some(s);
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let c = Client::open(stream.expect("core up"), |_| {}).unwrap();
        let run = |argv: &[&str], name: &str| {
            c.call(Op::Run(Run {
                argv: argv.iter().map(|s| s.to_string()).collect(),
                cwd: Some("/tmp".into()),
                name: Some(name.into()),
                cols: Some(60),
                rows: Some(10),
                ..Run::default()
            }))
            .unwrap()
        };
        let wait = |t: &str, output: Option<&str>| {
            c.call(Op::Wait {
                t: Some(t.into()),
                output: output.map(String::from),
                children: None,
                from: None,
                timeout: Some(10.0),
            })
            .unwrap()
        };

        // A program that prints, then exits with a code.
        run(&["/bin/sh", "-c", "echo hello; exit 3"], "short");
        let v = wait("short", None);
        assert_eq!(v["reason"], "exited", "{v}");
        assert_eq!(v["info"]["exit_code"], 3);
        let text = c
            .call(Op::Read {
                t: "short".into(),
                lines: Some(10),
            })
            .unwrap();
        assert!(text["text"].as_str().unwrap().contains("hello"), "{text}");

        // Waiting for output; status reported with OSC 7501.
        run(
            &[
                "/bin/sh",
                "-c",
                "sleep 0.3; printf '\\033]7501;state=working:app=fake\\033\\\\'; echo ready; read x; echo got $x; printf '\\033]7501;state=done\\033\\\\'; sleep 30",
            ],
            "agent",
        );
        assert_eq!(wait("agent", Some("ready"))["reason"], "output");
        let info = c.call(Op::Get { t: "agent".into() }).unwrap();
        assert_eq!(info["status"]["state"], "working", "{info}");
        assert_eq!(info["status"]["app"], "fake");
        c.call(Op::Send {
            t: "agent".into(),
            text: "pong".into(),
            no_enter: false,
            force: false,
            from: None,
        })
        .unwrap();
        let v = wait("agent", None);
        assert_eq!(v["reason"], "status", "{v}");
        assert_eq!(v["info"]["status"]["state"], "done");
        let text = c
            .call(Op::Read {
                t: "agent".into(),
                lines: None,
            })
            .unwrap();
        assert!(
            text["text"].as_str().unwrap().contains("got pong"),
            "{text}"
        );

        // Attach gives a snapshot; kill ends it; rm forgets it.
        let a = c
            .call(Op::Attach {
                t: "agent".into(),
                cols: 60,
                rows: 10,
                display: None,
            })
            .unwrap();
        assert!(a["snapshot"].as_str().is_some_and(|s| !s.is_empty()));
        c.call(Op::Kill { t: "agent".into() }).unwrap();
        let mut finished = false;
        for _ in 0..100 {
            let info = c.call(Op::Get { t: "agent".into() }).unwrap();
            if info["state"] == "finished" {
                finished = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(finished, "kill ends it");
        c.call(Op::Rm { t: "agent".into() }).unwrap();
        let ls: Value = c.call(Op::Ls { all: true }).unwrap();
        assert!(!ls.to_string().contains("\"agent\""), "{ls}");
        let err = c.call(Op::Get { t: "nope".into() }).unwrap_err();
        assert_eq!(err.kind, "not_found");
        // `ring do`: needs a window app; the app gets the action.
        let err = c
            .call(Op::Do {
                action: "new_tab".into(),
                t: None,
            })
            .unwrap_err();
        assert_eq!(err.kind, "not_found");
        let (tx, rx) = std::sync::mpsc::channel();
        let app = Client::open(
            std::os::unix::net::UnixStream::connect(&sock).unwrap(),
            move |ev| {
                if let Some(ev) = ev
                    && ev["ev"] == "do"
                {
                    let _ = tx.send(ev);
                }
            },
        )
        .unwrap();
        app.call(Op::WindowApp).unwrap();
        let sent = c
            .call(Op::Do {
                action: "open_space:work".into(),
                t: None,
            })
            .unwrap();
        assert_eq!(sent["sent"], 1);
        let ev = rx.recv_timeout(Duration::from_secs(2)).expect("do event");
        assert_eq!(ev["action"], "open_space:work");
        assert!(ev["t"].is_null());
        drop(app);
        // `ring window`: the core asks the window app and relays its answer.
        let (tx, rx) = std::sync::mpsc::channel();
        let app = std::sync::Arc::new(
            Client::open(
                std::os::unix::net::UnixStream::connect(&sock).unwrap(),
                move |ev| {
                    if let Some(ev) = ev
                        && ev["ev"] == "window"
                    {
                        let _ = tx.send(ev["q"].as_u64().unwrap());
                    }
                },
            )
            .unwrap(),
        );
        app.call(Op::WindowApp).unwrap();
        let answer = app.clone();
        let responder = std::thread::spawn(move || {
            let q = rx
                .recv_timeout(Duration::from_secs(2))
                .expect("window query");
            answer
                .call(Op::WindowState {
                    q,
                    state: serde_json::json!({"windows": [{"spaces": []}]}),
                })
                .unwrap();
        });
        let state = c.call(Op::Window).unwrap();
        responder.join().unwrap();
        assert_eq!(state["windows"][0]["spaces"], serde_json::json!([]));
        drop(app);
        // (No Op::Stop: it ends the process, i.e. the test runner.)
        let _ = std::fs::remove_file(&sock);
    }
}
