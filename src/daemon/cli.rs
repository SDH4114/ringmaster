//! `ring run / ls / get / read / send / keys / wait / attach / ...`: the
//! core from a shell, for people and for agents (like herdr-core's `hc`).
//! Piped output is JSON (except `run` and `read`, which print text).

use std::io::{IsTerminal, Read, Write};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

use super::proto::{self, Info, Op, Run};
use super::{Client, connect, connect_existing, data_event, pretty};

pub const HELP: &str = "Terminals that keep running (the Ringmaster core):

  ring run [--bg] [--name N] [--cwd DIR] [--rm] [--no-notify]
           [--outlive-parent] [--timeout S] [--] [command...]
                         start a terminal (no command = your shell); without
                         --bg, stream its output and exit with its code
  ring run --bg --name review reviewer \"task\"
                         start an agent from a template (~/.config/ringmaster/
                         templates/reviewer.md) and send it role + task
  ring templates         list templates
  ring status <state> [--app A] [--msg M]   report this terminal's agent status
  ring integration install|uninstall|status [claude|codex|antigravity]
                         Claude Code hooks that report its status to Ringmaster
  ring do <action> [--t T]  run a window action (keybind syntax) in the
                         open window, e.g. new_tab, open_space:work,
                         new_split:right, start_agent:claude, goto_space:2
  ring edit [file[:line]...]  a code editor in this terminal (ring edit --help)
  ring view <file> [page]     pictures and PDFs in this terminal (ring view --help)
  ring chat <agent>      talk to an agent in a chat Ringmaster draws
                         (ring chat --help; --list: saved sessions)
  ring review            look through a diff, stage parts of it and comment on
                         lines for an agent (ring review --help)
  ring pr [NUMBER]       the branch's pull request: checks, comments, merge, or
                         a form that opens one; ring pr status (ring pr --help)
  ring conflicts [FILE]  settle what a merge or rebase stopped at: take a
                         side, decide on files, continue or abort
  ring worktrees [--all] which worktrees can go, and removing them safely;
                         ring worktrees list (ring worktrees --help)
  ring top [--ports]     CPU and memory of every terminal, who listens on
                         which port; ring top list (ring top --help)
  ring schedules         agents that get a prompt at a time, and what came of
                         it; list, add, run... (ring schedules --help)
  ring markdown PATH     preview Markdown in the terminal
  ring checkpoint [--dir DIR] [--note TEXT] [--status STATUS] [--json]
                         read or update the worktree note and status
  ring inbox [--working] list blocked or failed agents, or those working
  ring window            open windows, spaces, tabs and panes as JSON
  ring skills [name]     how an agent makes Ringmaster themes, plugins, commands
  ring usage             5-hour and weekly plan limits of Claude Code and Codex
  ring plugin list|new|check|run|log|link|unlink
                         plugins in ~/.config/ringmaster/plugins (ring-plugin.toml)
  ring ls [--all]        live terminals (--all: finished ones too)
  ring get <t>           one terminal's state and status
  ring read <t> [--lines N]
                         its screen, plus N lines of history
  ring send <t> <text> [--no-enter] [--force]
                         (--no-enter: only typed; in a chat it waits in the
                         composer)
                         type text into it (as a paste) and press Enter
  ring keys <t> <key>... enter, tab, esc, up, down, ctrl-c, or text
  ring wait [<t>] [--output TEXT] [--children all|any] [--timeout S]
                         until it stops working or exits / prints TEXT /
                         your children are done; with what came of them
  ring attach <t>        take it over in this terminal (Ctrl+\\ detaches)
  ring interrupt <t>     stop its current turn (Esc for agents, else Ctrl+C)
  ring kill <t>          end it;  ring rm <t>  forget it
  ring label <t> key=value | key=
  ring rename <t> <name>
  ring events            follow changes (JSON lines)
  ring core start|stop|status

Agents directing helper agents (from inside a Ringmaster terminal):
  ring agent start <agent|template> --task T [--worktree BRANCH] [--name N]
                         a helper in its own git worktree (branch BRANCH,
                         default ring/<name>), as a tab in your space; it
                         gets T as its first message, and its answer
                         comes back to you as a message. At most
                         agent_helpers_max (config) helpers at once
                         <agent> may be a table of agents.toml
  ring agent exec <name> [arguments]
                         become the agent of that table, here
  ring agent list        your helpers: state, branch, worktree
  ring agent finish <t> --merge|--keep|--drop
                         end a helper: merge its branch into the main
                         checkout (it must have committed), keep the
                         worktree and branch, or throw both away
  ring asks <t>          the permission dialog it shows (JSON: question,
                         command, ready)
  ring approve <t>       allow it (Enter); ring deny <t> [reason]  refuse
                         (Esc, then the reason as a message). An agent may
                         answer only its own helpers, as agent_approvals
                         says: safe (listed commands) / all / off
  ring link <a> <b>      let two agents message and steer each other (the
                         user only; also right-click an agent > Link With).
                         Unlinked, an agent's ring send to another agent
                         waits for the user's Allow; keys, interrupt, kill,
                         approve are refused. ring unlink <a> <b>; ring links

<t> is an id (t3), a name, or a number. Inside a Ringmaster terminal,
$RING_TERMINAL_ID is your own id: terminals you start are your children.";

/// Handles a core command. None if `cmd` isn't one.
pub fn run(args: &[String]) -> Option<i32> {
    let (cmd, rest) = args.split_first()?;
    let known = [
        "status",
        "integration",
        "plugin",
        "skills",
        "statusline",
        "usage",
        "do",
        "window",
        "templates",
        "run",
        "ls",
        "inbox",
        "get",
        "read",
        "send",
        "keys",
        "wait",
        "attach",
        "interrupt",
        "kill",
        "rm",
        "label",
        "rename",
        "events",
        "agent",
        "asks",
        "approve",
        "deny",
        "link",
        "unlink",
        "links",
        "core",
    ];
    if !known.contains(&cmd.as_str()) {
        return None;
    }
    Some(match dispatch(cmd, rest) {
        Ok(code) => code,
        Err(e) => {
            if std::io::stdout().is_terminal() {
                eprintln!("ring: {}", e.message);
            } else {
                eprintln!(
                    "{}",
                    json!({"error": {"kind": e.kind, "message": e.message}})
                );
            }
            proto::exit_code(&e.kind)
        }
    })
}

type Res = Result<i32, proto::ErrorBody>;

fn plugin_cmd(rest: &[String]) -> Res {
    use super::plugins;
    let arg = rest.get(1).map(String::as_str);
    match (rest.first().map(String::as_str), arg) {
        (Some("list") | None, _) => {
            let (found, broken) = plugins::discover();
            if found.is_empty() && broken.is_empty() {
                println!("no plugins in {}", plugins::dir().display());
            }
            for p in found {
                let m = &p.manifest;
                println!("{} {}  {}", m.id, m.version, m.description);
                for a in &m.actions {
                    println!("  action {}.{}  {}", m.id, a.id, a.title);
                }
                for e in &m.panes {
                    println!("  pane   {}.{}  {} ({})", m.id, e.id, e.title, e.placement);
                }
                for h in &m.events {
                    println!("  on     {}", h.on);
                }
            }
            for (root, e) in broken {
                println!("broken {}: {e}", root.display());
            }
            Ok(0)
        }
        // In the foreground, with its output here: for trying actions out.
        (Some("run"), Some(name)) => {
            let (p, action) = plugins::find_action(name)
                .ok_or_else(|| not_found(format!("no plugin action {name}")))?;
            let mut extra = vec![("RING_PLUGIN_ACTION_ID", name.to_string())];
            if let Ok(t) = std::env::var("RING_TERMINAL_ID") {
                extra.push(("RING_PLUGIN_TERMINAL", t));
            }
            if let Ok(cwd) = std::env::current_dir() {
                extra.push(("RING_PLUGIN_CWD", cwd.to_string_lossy().into_owned()));
            }
            let status = p
                .command(&action.command, &p.env(&extra))
                .map_err(bad)?
                .status()
                .map_err(|e| bad(format!("{}: {e}", action.command[0])))?;
            Ok(status.code().unwrap_or(1))
        }
        (Some("link"), Some(folder)) => {
            let folder =
                std::fs::canonicalize(folder).map_err(|e| bad(format!("{folder}: {e}")))?;
            let text = std::fs::read_to_string(plugins::manifest_in(&folder))
                .map_err(|e| bad(format!("{}: {e}", plugins::MANIFEST)))?;
            let m = plugins::parse(&text).map_err(bad)?;
            let link = plugins::dir().join(&m.id);
            std::fs::create_dir_all(plugins::dir()).map_err(|e| bad(e.to_string()))?;
            if link.exists() || link.is_symlink() {
                return Err(bad(format!("{} exists already", link.display())));
            }
            std::os::unix::fs::symlink(&folder, &link).map_err(|e| bad(e.to_string()))?;
            println!("linked {} -> {}", m.id, folder.display());
            Ok(0)
        }
        // A working plugin to start from.
        (Some("new"), Some(id)) => {
            let folder = match rest.iter().position(|a| a == "--dir") {
                Some(i) => std::path::PathBuf::from(
                    rest.get(i + 1).ok_or_else(|| bad("--dir needs a folder"))?,
                ),
                None => plugins::dir().join(id),
            };
            plugins::scaffold(&folder, id).map_err(bad)?;
            println!("made {}", folder.display());
            if !folder.starts_with(plugins::dir()) {
                println!("install it with: ring plugin link {}", folder.display());
            }
            println!("check it with:   ring plugin check {id}");
            println!("try it with:     ring plugin run {id}.hello");
            Ok(0)
        }
        // Everything that would keep it from working, before it runs.
        (Some("check"), Some(target)) => {
            let root = plugins::locate(target)
                .ok_or_else(|| not_found(format!("no plugin {target} (an id or a folder)")))?;
            let problems = plugins::check(&root, &plugins::on_path);
            if problems.is_empty() {
                println!("ok: {}", root.display());
                return Ok(0);
            }
            for p in &problems {
                println!("problem: {p}");
            }
            Ok(1)
        }
        // What its event and startup hooks printed.
        (Some("log"), Some(id)) => {
            let (found, _) = plugins::discover();
            let p = found
                .into_iter()
                .find(|p| p.manifest.id == id)
                .ok_or_else(|| not_found(format!("no plugin {id}")))?;
            let log = p.state_dir().join("log");
            match std::fs::read_to_string(&log) {
                Ok(text) => {
                    // The end is what matters.
                    let lines: Vec<&str> = text.lines().collect();
                    for l in &lines[lines.len().saturating_sub(200)..] {
                        println!("{l}");
                    }
                }
                Err(_) => println!("no log yet ({})", log.display()),
            }
            Ok(0)
        }
        (Some("unlink"), Some(id)) => {
            let link = plugins::dir().join(id);
            if !link.is_symlink() {
                return Err(not_found(format!(
                    "{} is not a linked plugin",
                    link.display()
                )));
            }
            std::fs::remove_file(&link).map_err(|e| bad(e.to_string()))?;
            println!("unlinked {id}");
            Ok(0)
        }
        _ => Err(bad(
            "usage: ring plugin list | new <id> [--dir <folder>] | check <id|folder> | run <id.action> | log <id> | link <folder> | unlink <id>",
        )),
    }
}

fn bad(message: impl Into<String>) -> proto::ErrorBody {
    proto::ErrorBody {
        kind: "bad_request".into(),
        message: message.into(),
    }
}

fn not_found(message: impl Into<String>) -> proto::ErrorBody {
    proto::ErrorBody {
        kind: "not_found".into(),
        message: message.into(),
    }
}

fn client() -> Result<Client, proto::ErrorBody> {
    let stream = connect().map_err(|m| proto::ErrorBody {
        kind: "no_core".into(),
        message: m,
    })?;
    Client::open(stream, |_| {}).map_err(bad)
}

/// Flags and positional arguments. `--` ends flags.
struct Args {
    flags: Vec<(String, Option<String>)>,
    pos: Vec<String>,
}

impl Args {
    /// `with_value`: flags that take the next argument.
    fn parse(args: &[String], with_value: &[&str]) -> Args {
        let mut flags = Vec::new();
        let mut pos = Vec::new();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if a == "--" {
                pos.extend(it.by_ref().cloned());
                break;
            }
            if let Some(name) = a.strip_prefix("--") {
                if let Some((k, v)) = name.split_once('=') {
                    flags.push((k.to_string(), Some(v.to_string())));
                } else if with_value.contains(&name) {
                    flags.push((name.to_string(), it.next().cloned()));
                } else {
                    flags.push((name.to_string(), None));
                }
            } else {
                pos.push(a.clone());
                // After the command starts, everything is its argument
                // (`ring run`: the only one that takes --cwd).
                if with_value.contains(&"cwd") && pos.len() == 1 {
                    pos.extend(it.by_ref().cloned());
                    break;
                }
            }
        }
        Args { flags, pos }
    }

    fn has(&self, name: &str) -> bool {
        self.flags.iter().any(|(k, _)| k == name)
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.flags
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .and_then(|(_, v)| v.as_deref())
    }

    fn target(&self) -> Result<String, proto::ErrorBody> {
        self.pos.first().cloned().ok_or_else(|| proto::ErrorBody {
            kind: "needs_target".into(),
            message: "which terminal? (an id like t3, or a name)".into(),
        })
    }
}

fn me() -> Option<String> {
    std::env::var("RING_TERMINAL_ID")
        .ok()
        .filter(|v| !v.is_empty())
}

fn json_out(args: &Args) -> bool {
    args.has("json") || !std::io::stdout().is_terminal()
}

fn dispatch(cmd: &str, rest: &[String]) -> Res {
    match cmd {
        "agent" => agent_cmd(rest),
        "asks" => {
            let a = Args::parse(rest, &[]);
            let v = client()?.call(Op::Asks { t: a.target()? })?;
            println!("{}", pretty(&v));
            Ok(if v["dialog"].as_bool() == Some(true) {
                0
            } else {
                1
            })
        }
        "link" | "unlink" => {
            let a = Args::parse(rest, &[]);
            let [x, y] = a.pos.as_slice() else {
                return Err(bad(format!("usage: ring {cmd} <a> <b>")));
            };
            client()?.call(Op::Link {
                a: x.clone(),
                b: y.clone(),
                on: cmd == "link",
                from: me(),
            })?;
            let done = if cmd == "link" { "linked" } else { "unlinked" };
            println!("{x} and {y} {done}");
            Ok(0)
        }
        "links" => {
            let list: Vec<Info> =
                serde_json::from_value(client()?.call(Op::Ls { all: false })?).unwrap_or_default();
            let mut any = false;
            for i in &list {
                for l in i.links.iter().filter(|l| i.id < **l) {
                    any = true;
                    println!("{} <-> {l}", i.id);
                }
            }
            if !any {
                println!("no links (ring link <a> <b>)");
            }
            Ok(0)
        }
        "approve" | "deny" => {
            let a = Args::parse(rest, &[]);
            let t = a.target()?;
            let reason = Some(a.pos[1..].join(" ")).filter(|r| !r.is_empty());
            let v = client()?.call(Op::Answer {
                t,
                allow: cmd == "approve",
                from: me(),
                reason,
            })?;
            if json_out(&a) {
                println!("{}", pretty(&v));
            }
            Ok(0)
        }
        "core" => core_cmd(rest),
        "run" => run_cmd(rest),
        "inbox" => {
            let a = Args::parse(rest, &[]);
            let mut v = client()?.call(Op::Ls { all: false })?;
            let view = if a.has("working") {
                crate::activity::View::Working
            } else {
                crate::activity::View::Attention
            };
            if let Some(rows) = v.as_array_mut() {
                rows.retain(|i| {
                    i["status"]["state"]
                        .as_str()
                        .is_some_and(|s| view.matches(crate::sidebar::urgency(s)))
                });
            }
            if json_out(&a) {
                println!("{}", pretty(&v));
            } else {
                let list: Vec<Info> = serde_json::from_value(v).unwrap_or_default();
                print_table(&list);
            }
            Ok(0)
        }
        "ls" => {
            let a = Args::parse(rest, &[]);
            let v = client()?.call(Op::Ls { all: a.has("all") })?;
            if json_out(&a) {
                println!("{}", pretty(&v));
            } else {
                let list: Vec<Info> = serde_json::from_value(v).unwrap_or_default();
                print_table(&list);
            }
            Ok(0)
        }
        "get" => {
            let a = Args::parse(rest, &[]);
            let v = client()?.call(Op::Get { t: a.target()? })?;
            if json_out(&a) {
                println!("{}", pretty(&v));
            } else if let Ok(info) = serde_json::from_value::<Info>(v) {
                print_info(&info);
            }
            Ok(0)
        }
        "read" => {
            let a = Args::parse(rest, &["lines"]);
            let lines = a.get("lines").and_then(|l| l.parse().ok());
            let v = client()?.call(Op::Read {
                t: a.target()?,
                lines,
            })?;
            print!("{}", v.get("text").and_then(Value::as_str).unwrap_or(""));
            Ok(0)
        }
        "send" => {
            let a = Args::parse(rest, &[]);
            let t = a.target()?;
            let text = a.pos[1..].join(" ");
            if text.is_empty() {
                return Err(bad("send what? ring send <t> <text>"));
            }
            let v = client()?.call(Op::Send {
                t,
                text,
                no_enter: a.has("no-enter"),
                force: a.has("force"),
                from: me(),
            })?;
            // Held for the user's OK (an agent it isn't linked with).
            if let Some(why) = v.get("message").and_then(Value::as_str) {
                println!("{why}");
                return Ok(3);
            }
            Ok(0)
        }
        "keys" => {
            let a = Args::parse(rest, &[]);
            let t = a.target()?;
            client()?.call(Op::Keys {
                t,
                keys: a.pos[1..].to_vec(),
                from: me(),
            })?;
            Ok(0)
        }
        "wait" => wait_cmd(rest),
        "plugin" => plugin_cmd(rest),
        // Run a window action (keybind syntax) in the open Ringmaster window.
        "do" => {
            let a = Args::parse(rest, &["t"]);
            let Some(action) = a.pos.first().cloned() else {
                return Err(bad(
                    "usage: ring do <action> [--t T]   e.g. ring do new_tab, ring do open_space:work, ring do toggle_panel:changes",
                ));
            };
            crate::engine::action::Action::parse(&action).map_err(bad)?;
            // From inside a Ringmaster terminal: that terminal's window.
            let t = a.get("t").map(String::from).or_else(me);
            // No core means no window: don't start one.
            let stream =
                connect_existing().ok_or_else(|| not_found("no Ringmaster window is open"))?;
            let c = Client::open(stream, |_| {}).map_err(bad)?;
            if let Err(e) = c.call(Op::Do { action, t }) {
                if e.kind == "bad_request" && e.message.contains("unknown variant") {
                    let v = c.call(Op::Hello).ok();
                    let version = v
                        .as_ref()
                        .and_then(|v| v["version"].as_str())
                        .unwrap_or("old");
                    return Err(bad(format!(
                        "the running Ringmaster core ({version}) is older than this ring ({}) and has no `do`: restart it (Restart Core in Ringmaster's palette, or ring core stop; its terminals end)",
                        env!("CARGO_PKG_VERSION")
                    )));
                }
                return Err(e);
            }
            Ok(0)
        }
        // The open windows as JSON (spaces, tabs, panes), for scripts.
        "window" => {
            let stream =
                connect_existing().ok_or_else(|| not_found("no Ringmaster window is open"))?;
            let c = Client::open(stream, |_| {}).map_err(bad)?;
            let v = c.call(Op::Window).map_err(|e| {
                if e.kind == "bad_request" && e.message.contains("unknown variant") {
                    bad("the running Ringmaster core is older than this ring and has no `window`: restart it (Restart Core in Ringmaster's palette)")
                } else {
                    e
                }
            })?;
            println!("{}", pretty(&v));
            Ok(0)
        }
        // Claude Code's status line command (set by the integration).
        "statusline" => {
            use std::io::Read;
            let mut input = String::new();
            let _ = std::io::stdin().read_to_string(&mut input);
            let original = super::integration::statusline_original();
            print!("{}", crate::usage::statusline(&input, original.as_deref()));
            Ok(0)
        }
        // Plan limits Ringmaster knows: what the usage bar shows.
        "usage" => {
            let ids: Vec<String> = crate::usage::AGENTS
                .iter()
                .map(|(i, _)| i.to_string())
                .collect();
            let now = crate::usage::now();
            let all = crate::usage::read(&ids);
            if all.is_empty() {
                println!(
                    "no usage yet (Claude: `ring integration install claude`; Codex: run it once)"
                );
            }
            for (id, u) in all {
                let show = |l: Option<crate::usage::Limit>| match l.map(|l| l.at(now)) {
                    Some(l) => match l.resets_at {
                        Some(r) => {
                            format!("{:.0}% (resets in {})", l.used, crate::usage::until(r, now))
                        }
                        None => format!("{:.0}%", l.used),
                    },
                    None => "-".into(),
                };
                println!(
                    "{id:<8} 5h {:<24} week {:<24} reported {} ago",
                    show(u.five_hour),
                    show(u.week),
                    crate::usage::until(now, u.updated)
                );
            }
            Ok(0)
        }
        // For any agent: how to make Ringmaster themes, plugins and commands.
        "skills" => {
            use super::integration::SKILLS;
            match rest.first() {
                None => {
                    for (name, text) in SKILLS {
                        let about = text
                            .lines()
                            .find_map(|l| l.strip_prefix("description: "))
                            .unwrap_or("")
                            .trim_matches('"');
                        println!("{name:<14} {about}");
                    }
                    println!("\nring skills <name> prints one.");
                    Ok(0)
                }
                Some(n) => match SKILLS.iter().find(|(name, _)| name == n) {
                    Some((_, text)) => {
                        print!("{text}");
                        Ok(0)
                    }
                    None => Err(not_found(format!("no skill {n}"))),
                },
            }
        }
        // For agent hooks: quiet, never fails outside Ringmaster, never starts a core.
        "status" => {
            let a = Args::parse(rest, &["t", "app", "kind", "msg", "progress", "title"]);
            let Some(state) = a.pos.first().cloned() else {
                return Err(bad(
                    "usage: ring status <idle|working|done|blocked|error|clear> [--app A] [--kind K] [--msg M] [--progress N]",
                ));
            };
            if !crate::engine::status::STATES.contains(&state.as_str()) {
                return Err(bad(format!("unknown state {state:?}")));
            }
            // An agent in a chat: the chat reports for it.
            if std::env::var_os("RING_CHAT").is_some() {
                return Ok(0);
            }
            let Some(t) = a.get("t").map(String::from).or_else(me) else {
                return Ok(0); // not in a Ringmaster terminal
            };
            let Some(stream) = connect_existing() else {
                return Ok(0);
            };
            // --hook-input: a Claude Code hook's JSON on stdin says what is
            // asked (a permission, for what).
            let mut session = String::new();
            let (asked, about) = if a.has("hook-input") {
                let mut input = String::new();
                let _ = std::io::Read::read_to_string(
                    &mut std::io::Read::take(std::io::stdin(), 1 << 20),
                    &mut input,
                );
                session = super::integration::hook_session(&input);
                super::integration::hook_ask(&input)
            } else {
                (None, String::new())
            };
            let report = crate::engine::status::Report {
                state,
                app: a.get("app").unwrap_or_default().to_string(),
                kind: a.get("kind").map(String::from).or(asked),
                msg: a.get("msg").map(String::from).unwrap_or(about),
                title: a.get("title").unwrap_or_default().to_string(),
                progress: a.get("progress").and_then(|p| p.parse().ok()),
                id: String::new(),
                session,
            };
            let c = Client::open(stream, |_| {}).map_err(bad)?;
            c.call(Op::Status { t, report })?;
            Ok(0)
        }
        "integration" => {
            use super::integration;
            let agent = rest.get(1).map(String::as_str).unwrap_or("claude");
            let out = match rest.first().map(String::as_str) {
                Some("install") => integration::install(agent),
                Some("uninstall") => integration::uninstall(agent),
                Some("status") | None => {
                    for (name, on) in integration::status() {
                        println!(
                            "{name:<8} {}",
                            if on { "installed" } else { "not installed" }
                        );
                    }
                    return Ok(0);
                }
                Some(other) => Err(format!("unknown: {other} (install | uninstall | status)")),
            };
            println!("{}", out.map_err(bad)?);
            Ok(0)
        }
        "templates" => {
            let list = super::templates::list();
            if list.is_empty() {
                println!("no templates in {}", super::templates::dir().display());
            }
            for (name, t) in list {
                match t {
                    Ok(t) => println!("{name:<14} {}  ({})", t.description, t.command),
                    Err(e) => println!("{name:<14} broken: {e}"),
                }
            }
            Ok(0)
        }
        "attach" => {
            let a = Args::parse(rest, &[]);
            attach(&a.target()?)
        }
        "interrupt" | "kill" | "rm" => {
            let a = Args::parse(rest, &[]);
            let t = a.target()?;
            let op = match cmd {
                "interrupt" => Op::Interrupt { t, from: me() },
                "kill" => Op::Kill { t, from: me() },
                _ => Op::Rm { t, from: me() },
            };
            client()?.call(op)?;
            Ok(0)
        }
        "label" => {
            let a = Args::parse(rest, &[]);
            let t = a.target()?;
            let c = client()?;
            for kv in &a.pos[1..] {
                let (k, v) = kv
                    .split_once('=')
                    .ok_or_else(|| bad("labels are key=value"))?;
                c.call(Op::Label {
                    t: t.clone(),
                    key: k.to_string(),
                    value: Some(v.to_string()).filter(|v| !v.is_empty()),
                })?;
            }
            Ok(0)
        }
        "rename" => {
            let a = Args::parse(rest, &[]);
            let t = a.target()?;
            let name = a.pos.get(1).cloned().unwrap_or_default();
            client()?.call(Op::Rename { t, name })?;
            Ok(0)
        }
        "events" => {
            let stream = connect().map_err(bad)?;
            let (tx, rx) = mpsc::channel();
            let c = Client::open(stream, move |ev| {
                let _ = tx.send(ev);
            })
            .map_err(bad)?;
            let snapshot = c.call(Op::Events)?;
            println!("{}", json!({"ev": "snapshot", "terminals": snapshot}));
            while let Ok(Some(ev)) = rx.recv() {
                println!("{ev}");
            }
            Ok(0)
        }
        _ => Err(bad(format!("unknown command {cmd}"))),
    }
}

fn core_cmd(rest: &[String]) -> Res {
    match rest.first().map(String::as_str) {
        Some("serve") => match super::server::run() {
            Ok(()) => Ok(0),
            Err(e) => {
                eprintln!("ring core: {e}");
                Ok(1)
            }
        },
        Some("start") => {
            let c = client()?;
            let v = c.call(Op::Hello)?;
            println!("core running (pid {})", v["pid"]);
            Ok(0)
        }
        Some("stop") => {
            match connect_existing() {
                Some(stream) => {
                    let c = Client::open(stream, |_| {}).map_err(bad)?;
                    let _ = c.call(Op::Stop);
                    // The reply comes before the process is gone: wait, so
                    // the next command doesn't reach a dying core.
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
                    while connect_existing().is_some() && std::time::Instant::now() < deadline {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    println!("core stopped");
                }
                None => println!("core isn't running"),
            }
            Ok(0)
        }
        Some("status") | None => {
            match connect_existing() {
                Some(stream) => {
                    let c = Client::open(stream, |_| {}).map_err(bad)?;
                    let v = c.call(Op::Hello)?;
                    let n = c.call(Op::Ls { all: false })?;
                    println!(
                        "core {} running (pid {}), {} live terminals, socket {}",
                        v["version"].as_str().unwrap_or("?"),
                        v["pid"],
                        n.as_array().map_or(0, Vec::len),
                        super::socket_path().display()
                    );
                }
                None => println!("core isn't running"),
            }
            Ok(0)
        }
        Some(other) => Err(bad(format!("ring core {other}? (start, stop, status)"))),
    }
}

/// `ring agent start|list|finish`: helpers in their own worktrees.
fn agent_cmd(rest: &[String]) -> Res {
    if let [exec, id, args @ ..] = rest
        && exec == "exec"
    {
        return Err(bad(crate::profiles::exec(id, args)));
    }
    let a = Args::parse(rest, &["task", "worktree", "name"]);
    let sub = a.pos.first().map(String::as_str);
    let me = me()
        .ok_or_else(|| bad("ring agent works inside a Ringmaster terminal ($RING_TERMINAL_ID)"))?;
    let c = client()?;
    // Its helpers; `all` keeps ones that exited (their work waits to be
    // finished), else only running ones.
    let helpers = |c: &Client, all: bool| -> Result<Vec<Info>, proto::ErrorBody> {
        let list: Vec<Info> = serde_json::from_value(c.call(Op::Ls { all })?).unwrap_or_default();
        Ok(list
            .into_iter()
            .filter(|i| {
                i.parent.as_deref() == Some(me.as_str()) && i.labels.contains_key("worktree")
            })
            .collect())
    };
    match sub {
        Some("start") => {
            let what = a
                .pos
                .get(1)
                .ok_or_else(|| bad("usage: ring agent start <agent|template> --task T"))?;
            let task = a
                .get("task")
                .map(String::from)
                .or_else(|| Some(a.pos[2..].join(" ")).filter(|t| !t.is_empty()))
                .ok_or_else(|| bad("a helper needs a task: --task \"...\""))?;
            let user = crate::config::UserLayer::load();
            let cfg = &user.config;
            let running = helpers(&c, false)?;
            if running.len() >= cfg.agent_helpers_max {
                return Err(proto::ErrorBody {
                    kind: "too_many".into(),
                    message: format!(
                        "{} helpers already run (agent_helpers_max = {}): finish one first",
                        running.len(),
                        cfg.agent_helpers_max
                    ),
                });
            }
            let here = std::env::current_dir().map_err(|e| bad(e.to_string()))?;
            let source = crate::worktree::toplevel(&here).map_err(bad)?;
            let setup = crate::projectsetup::load(&source).map_err(bad)?;
            // The caller is an agent, so a flag it passes can't be the
            // person's consent: the person approves in the window. Older
            // callers may still pass --trust-project; it changes nothing.
            let teardown = setup
                .clone()
                .and_then(|c| c.teardown())
                .filter(|_| cfg.worktree_teardown != "skip");
            let asks = |s: &&crate::projectsetup::Config| !s.is_empty() || teardown.is_some();
            if let Some(config) = setup.as_ref().filter(asks) {
                eprintln!(
                    "ring agent: {} has workspace setup; waiting for approval in the Ringmaster window…",
                    source.display()
                );
                let answer = c.call(Op::TrustProject {
                    dir: source.display().to_string(),
                    summary: config.trust_summary(),
                    schedule: None,
                })?;
                if answer["allow"] != true {
                    return Err(bad(
                        "The project setup in ringmaster.toml was not approved.",
                    ));
                }
            }
            // A broken template stops here, before anything is made.
            let template = match super::templates::load(what) {
                Some(Ok(t)) => Some(t),
                Some(Err(e)) => return Err(bad(format!("template {what}: {e}"))),
                None => None,
            };
            // As the menus open it: a chat, where its kind of agent has
            // one. Only a chat's answer reaches the caller word for word.
            let chat = match template {
                None => {
                    let agent = crate::profiles::resolve(what).map_err(bad)?.agent;
                    cfg.agent_view == "chat" && crate::chat::supports(&agent)
                }
                Some(_) => false,
            };
            let base = what.rsplit('/').next().unwrap_or(what);
            let root = crate::worktree::expand(&cfg.worktree_dir);
            let taken = |name: &str| {
                crate::worktree::branch_exists(&here, &format!("ring/{name}"))
                    || crate::worktree::path_for(&here, &format!("ring/{name}"), &root)
                        .is_some_and(|p| p.exists())
            };
            let name = match a.get("name") {
                Some(n) => n.to_string(),
                None => (1..)
                    .map(|n| format!("{base}-{n}"))
                    .find(|n| !taken(n))
                    .expect("a free name"),
            };
            let branch = a
                .get("worktree")
                .map(String::from)
                .unwrap_or_else(|| format!("ring/{name}"));
            let new_branch = !crate::worktree::branch_exists(&here, &branch);
            let dir = crate::worktree::add(&here, &branch, &root).map_err(bad)?;
            if let Some(cfg) = &setup
                && let Err(e) = crate::projectsetup::prepare(&source, &dir, cfg)
                    .map(|skipped| {
                        if !skipped.is_empty() {
                            eprintln!(
                                "ring agent: not shared yet (missing in the source checkout): {}",
                                skipped.join(", ")
                            );
                        }
                    })
                    .and_then(|()| crate::projectsetup::run_setup(&source, &dir, &name, cfg, None))
            {
                return Err(bad(format!(
                    "Workspace preparation failed; checkout kept at {}: {e}",
                    dir.display()
                )));
            }
            let (argv, first) = match &template {
                Some(t) => (
                    vec![t.command.clone()],
                    super::templates::first_message(t, &task),
                ),
                None if chat => {
                    let argv = crate::tui::window::ring(&["chat", what]).map_err(bad)?;
                    (argv, task.clone())
                }
                None => {
                    let own = crate::profiles::load().0.iter().any(|p| p.id == *what);
                    let argv = match own {
                        true => crate::profiles::exec_words(what),
                        false => vec![what.clone()],
                    };
                    (argv, task.clone())
                }
            };
            let spec = (setup.is_some() || chat).then(|| {
                let mut spec = super::server::default_spec(&user, &argv, dir.clone());
                let mut env = Vec::new();
                if chat {
                    // Itself, not through a shell; it finds the agent where
                    // the caller would.
                    spec.program = argv[0].clone().into();
                    spec.argv = argv.clone();
                    env.extend(std::env::var("PATH").ok().map(|p| ("PATH".to_string(), p)));
                }
                if let Some(config) = &setup {
                    env.retain(|(key, _)| !config.env.contains_key(key));
                    env.extend(config.env.iter().map(|(k, v)| (k.clone(), v.clone())));
                }
                spec.env
                    .retain(|(key, _)| !env.iter().any(|(k, _)| k == key));
                spec.env.extend(env);
                spec
            });
            let run = Run {
                spec,
                argv,
                task: Some(first),
                // A chat says when it is up.
                ready_quiet: !chat && template.as_ref().is_none_or(|t| t.ready_quiet),
                submit: template
                    .as_ref()
                    .map(|t| t.submit.clone())
                    .unwrap_or_default(),
                paste_gap_ms: template.as_ref().and_then(|t| t.paste_gap_ms),
                answer_now: true,
                cwd: Some(dir.to_string_lossy().into_owned()),
                name: Some(name.clone()),
                parent: Some(me.clone()),
                notify: true,
                ..Run::default()
            };
            let started = c
                .call(Op::Run(run))
                .and_then(|v| serde_json::from_value::<Info>(v).map_err(|e| bad(e.to_string())));
            let info = match started {
                Ok(info) => info,
                Err(e) => {
                    // Nothing runs in it: take back the new worktree and branch.
                    let _ = crate::worktree::remove(&here, &dir, true);
                    if new_branch {
                        let _ = crate::worktree::delete_branch(&here, &branch, true);
                    }
                    return Err(e);
                }
            };
            for (k, v) in [
                ("worktree", dir.to_string_lossy().into_owned()),
                ("branch", branch.clone()),
                ("origin", source.to_string_lossy().into_owned()),
                // What the person said yes to, for `finish`.
                ("teardown", teardown.map(|t| t.command).unwrap_or_default()),
            ] {
                if v.is_empty() {
                    continue;
                }
                c.call(Op::Label {
                    t: info.id.clone(),
                    key: k.into(),
                    value: Some(v),
                })?;
            }
            // A tab in the window, in the space of the agent that started it.
            let _ = c.call(Op::Do {
                action: format!("open_terminal:{}", info.id),
                t: Some(me.clone()),
            });
            if json_out(&a) {
                println!(
                    "{}",
                    pretty(&json!({"t": info.id, "name": name, "branch": branch, "worktree": dir}))
                );
            } else {
                println!("{} {name}: branch {branch} in {}", info.id, dir.display());
            }
            Ok(0)
        }
        Some("list") | None => {
            let list = helpers(&c, true)?;
            if json_out(&a) {
                println!("{}", pretty(&json!(list)));
            } else if list.is_empty() {
                println!("no helpers (ring agent start <agent> --task T)");
            } else {
                for i in list {
                    let state = i.status.as_ref().map_or("running", |s| s.state.as_str());
                    println!(
                        "{} {:<14} {:<10} {} ({})",
                        i.id,
                        i.name.clone().unwrap_or_default(),
                        state,
                        i.labels.get("branch").cloned().unwrap_or_default(),
                        i.labels.get("worktree").cloned().unwrap_or_default()
                    );
                }
            }
            Ok(0)
        }
        Some("finish") => {
            let t = a
                .pos
                .get(1)
                .cloned()
                .ok_or_else(|| bad("usage: ring agent finish <t> --merge|--keep|--drop"))?;
            let how = ["merge", "keep", "drop"]
                .into_iter()
                .find(|h| a.has(h))
                .ok_or_else(|| bad("say what happens to its work: --merge, --keep or --drop"))?;
            let info: Info = serde_json::from_value(c.call(Op::Get { t: t.clone() })?)
                .map_err(|e| bad(e.to_string()))?;
            if info.parent.as_deref() != Some(me.as_str()) {
                return Err(bad(format!("{} isn't your helper", info.id)));
            }
            let (Some(wt), Some(branch)) = (info.labels.get("worktree"), info.labels.get("branch"))
            else {
                return Err(bad(format!(
                    "{} wasn't started by ring agent start",
                    info.id
                )));
            };
            let wt = std::path::PathBuf::from(wt);
            if how == "keep" {
                c.call(Op::Kill {
                    t: info.id.clone(),
                    from: Some(me.clone()),
                })?;
                c.call(Op::Rm {
                    t: info.id.clone(),
                    from: Some(me.clone()),
                })?;
                println!("{}: kept {branch} in {}", info.id, wt.display());
                return Ok(0);
            }
            let main = match info.labels.get("origin") {
                Some(path) => std::path::PathBuf::from(path),
                None => crate::worktree::main_checkout(&wt).map_err(bad)?,
            };
            let target = crate::worktree::toplevel(&main).map_err(bad)?;
            if !crate::worktree::list(&wt)
                .map_err(bad)?
                .iter()
                .any(|w| w.path == target)
            {
                return Err(bad(
                    "The original checkout no longer belongs to this repository",
                ));
            }
            if how == "merge" && !crate::worktree::is_clean(&target).map_err(bad)? {
                return Err(bad(format!(
                    "Merge destination has uncommitted changes: {}",
                    target.display()
                )));
            }
            if how == "merge" && !crate::worktree::is_clean(&wt).map_err(bad)? {
                return Err(bad(format!(
                    "{} has uncommitted changes in {}: have it commit (or --keep)",
                    info.id,
                    wt.display()
                )));
            }
            // It may have switched branches: its work is on what is checked
            // out there, not on the branch it got.
            if how == "merge" {
                let on = crate::worktree::current_branch(&wt).map_err(bad)?;
                if on.as_deref() != Some(branch.as_str()) {
                    return Err(bad(format!(
                        "{} is on {} in {}, not {branch}: merge it by hand (or --keep)",
                        info.id,
                        on.as_deref().unwrap_or("a detached HEAD"),
                        wt.display()
                    )));
                }
            }
            // Merge while the helper still runs: on a conflict nothing
            // changed and it can still be asked to rebase.
            if how == "merge" {
                eprintln!(
                    "Merge {branch} ({}) into {} ({})",
                    wt.display(),
                    crate::worktree::current_branch(&main)
                        .map_err(bad)?
                        .unwrap_or_else(|| "detached HEAD".into()),
                    main.display()
                );
                crate::worktree::merge(&main, branch).map_err(|e| {
                    bad(format!(
                        "{e}; {} still runs: ask it to rebase on {} (ring send), then finish again",
                        info.id,
                        crate::worktree::current_branch(&main)
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| "the main checkout".into())
                    ))
                })?;
            }
            // While it still runs: when this fails it can be finished again.
            if let Some(command) = info.labels.get("teardown") {
                let now = crate::projectsetup::teardown_of(&main).map_err(bad)?;
                let mode = crate::config::UserLayer::load().config.worktree_teardown;
                let now = now.filter(|_| mode != "skip");
                if let Some(t) = now {
                    if t.command != *command {
                        return Err(bad(format!(
                            "The teardown script in {}/ringmaster.toml isn't the one that was approved: finish with --keep",
                            main.display()
                        )));
                    }
                    eprintln!("Teardown: {command}");
                    t.run(&main, &wt, None).map_err(|e| {
                        bad(format!("{e}\nNothing was removed: finish again, or --keep"))
                    })?;
                    if how == "merge" && !crate::worktree::is_clean(&wt).map_err(bad)? {
                        return Err(bad(format!(
                            "The teardown script left changes in {}: --drop removes them (the work is merged)",
                            wt.display()
                        )));
                    }
                }
            }
            let _ = c.call(Op::Kill {
                t: info.id.clone(),
                from: Some(me.clone()),
            });
            let said = match how {
                "merge" => {
                    crate::worktree::remove(&main, &wt, false).map_err(bad)?;
                    crate::worktree::delete_branch(&main, branch, false).map_err(bad)?;
                    format!("merged {branch} into {}", main.display())
                }
                "drop" => {
                    crate::worktree::remove(&main, &wt, true).map_err(bad)?;
                    crate::worktree::delete_branch(&main, branch, true).map_err(bad)?;
                    format!("dropped {branch} and {}", wt.display())
                }
                _ => format!("kept {branch} in {}", wt.display()),
            };
            let _ = c.call(Op::Rm {
                t: info.id.clone(),
                from: Some(me.clone()),
            });
            println!("{}: {said}", info.id);
            Ok(0)
        }
        Some(other) => Err(bad(format!("ring agent {other}? (start, list, finish)"))),
    }
}

fn run_cmd(rest: &[String]) -> Res {
    let a = Args::parse(rest, &["name", "cwd", "timeout"]);
    let cwd = a.get("cwd").map(String::from).or_else(|| {
        std::env::current_dir()
            .ok()
            .map(|d| d.to_string_lossy().into_owned())
    });
    let size = tty_size().filter(|_| !a.has("bg"));
    // `ring run reviewer "task"`: a template's command, role and task.
    let template = match a.pos.first().map(|n| super::templates::load(n)) {
        Some(Some(Ok(t))) => Some(t),
        Some(Some(Err(e))) => return Err(bad(format!("template {}: {e}", a.pos[0]))),
        _ => None,
    };
    let (argv, task) = match &template {
        Some(t) => (
            vec![t.command.clone()],
            Some(super::templates::first_message(t, &a.pos[1..].join(" "))),
        ),
        None => (a.pos.clone(), None),
    };
    let run = Run {
        argv,
        task: task.filter(|t| !t.is_empty()),
        ready_quiet: template.as_ref().is_some_and(|t| t.ready_quiet),
        submit: template
            .as_ref()
            .map(|t| t.submit.clone())
            .unwrap_or_default(),
        paste_gap_ms: template.as_ref().and_then(|t| t.paste_gap_ms),
        cwd,
        name: a.get("name").map(String::from),
        cols: size.map(|s| s.0),
        rows: size.map(|s| s.1),
        parent: me(),
        outlive_parent: a.has("outlive-parent"),
        rm: a.has("rm"),
        notify: !a.has("no-notify"),
        ..Run::default()
    };
    if a.has("bg") {
        let v = client()?.call(Op::Run(run))?;
        if json_out(&a) {
            println!("{}", pretty(&v));
        } else {
            let info: Info = serde_json::from_value(v).map_err(|e| bad(e.to_string()))?;
            println!("{}", label(&info));
            if let Some(first) = &info.first_message
                && first["sent"] == false
            {
                eprintln!(
                    "[ring] first message NOT sent: {}",
                    first["reason"].as_str().unwrap_or("?")
                );
            }
        }
        return Ok(0);
    }

    // Foreground: stream output until it exits (or the timeout).
    let stream = connect().map_err(bad)?;
    let (tx, rx) = mpsc::channel::<Option<Value>>();
    let c = Client::open(stream, move |ev| {
        let _ = tx.send(ev);
    })
    .map_err(bad)?;
    let rm = run.rm;
    let info: Info =
        serde_json::from_value(c.call(Op::Run(run))?).map_err(|e| bad(e.to_string()))?;
    let (cols, rows) = size.unwrap_or((200, 50));
    let attached = c.call(Op::Attach {
        t: info.id.clone(),
        cols,
        rows,
        display: None,
    })?;
    let mut out = std::io::stdout();
    if let Some(snap) = attached["snapshot"]
        .as_str()
        .and_then(crate::engine::grid::base64_decode)
    {
        let _ = out.write_all(&plain_snapshot(&snap));
    }
    let _ = out.flush();
    let timeout = a
        .get("timeout")
        .and_then(|t| t.parse::<f64>().ok())
        .unwrap_or(180.0);
    let deadline = std::time::Instant::now() + Duration::from_secs_f64(timeout.max(0.0));
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let ev = match rx.recv_timeout(left) {
            Ok(Some(ev)) => ev,
            Ok(None) => return Err(bad("the core went away")),
            Err(_) => {
                eprintln!("[ring] still running as {}", info.id);
                return Ok(124);
            }
        };
        if let Some((t, bytes)) = data_event(&ev)
            && t == info.id
        {
            let _ = out.write_all(&bytes);
            let _ = out.flush();
        } else if ev["ev"] == "exit" && ev["t"] == info.id.as_str() {
            let code = ev["code"].as_i64().unwrap_or(1) as i32;
            if rm {
                let _ = c.call(Op::Rm {
                    t: info.id.clone(),
                    from: me(),
                });
            }
            return Ok(code);
        }
    }
}

/// The snapshot without its trailing mode switches (they'd change the
/// terminal `run` prints into) and without the empty rows below the output.
fn plain_snapshot(snap: &[u8]) -> Vec<u8> {
    // The screen text ends where the scroll-region reset begins.
    let marker = b"\x1b[0m\x1b[";
    let end = snap
        .windows(marker.len())
        .rposition(|w| w == marker)
        .unwrap_or(snap.len());
    let mut text = &snap[..end];
    loop {
        let trimmed = text
            .strip_suffix(b"\r\n")
            .or_else(|| text.strip_suffix(b"\x1b[0m"));
        match trimmed {
            Some(t) => text = t,
            None => break,
        }
    }
    let mut s = text.to_vec();
    if !s.is_empty() {
        s.extend_from_slice(b"\x1b[0m\r\n");
    }
    s
}

fn wait_cmd(rest: &[String]) -> Res {
    let a = Args::parse(rest, &["output", "children", "timeout"]);
    let children = a
        .get("children")
        .map(String::from)
        .or_else(|| a.has("children").then(|| "all".to_string()));
    let v = client()?.call(Op::Wait {
        t: a.pos.first().cloned(),
        output: a.get("output").map(String::from),
        children,
        from: me(),
        timeout: a.get("timeout").and_then(|t| t.parse().ok()),
    })?;
    let reason = v["reason"].as_str().unwrap_or("").to_string();
    if json_out(&a) {
        println!("{}", pretty(&v));
    } else {
        let info: Option<Info> = serde_json::from_value(v["info"].clone()).ok();
        match &info {
            Some(i) => println!("{reason}: {}", label(i)),
            None => println!("{reason}"),
        }
        for r in v["reports"].as_array().into_iter().flatten() {
            let of = |key: &str| r[key].as_str().unwrap_or("");
            println!("\n{} {} {}", of("t"), of("name"), of("text"));
        }
    }
    let exit = v["info"]["exit_code"].as_i64();
    Ok(match reason.as_str() {
        "timeout" => 124,
        "exited" => exit.unwrap_or(0) as i32,
        _ => 0,
    })
}

/// Takes over a terminal in this one until Ctrl+\ or until it exits.
fn attach(target: &str) -> Res {
    if !std::io::stdin().is_terminal() {
        return Err(bad("attach needs a terminal"));
    }
    let stream = connect().map_err(bad)?;
    let (tx, rx) = mpsc::channel::<Option<Value>>();
    let c = std::sync::Arc::new(
        Client::open(stream, move |ev| {
            let _ = tx.send(ev);
        })
        .map_err(bad)?,
    );
    // Refuse early (same check the core makes for every keystroke): an
    // agent may only attach to itself, its helpers, its parents and linked
    // agents. An empty input changes nothing.
    let from = me();
    c.call(Op::Input {
        t: target.to_string(),
        data: String::new(),
        from: from.clone(),
    })?;
    let (cols, rows) = tty_size().unwrap_or((80, 24));
    let v = c.call(Op::Attach {
        t: target.to_string(),
        cols,
        rows,
        display: None,
    })?;
    let info: Info = serde_json::from_value(v["info"].clone()).map_err(|e| bad(e.to_string()))?;
    let t = info.id.clone();
    let raw = RawMode::enter();
    let mut out = std::io::stdout();
    let _ = out.write_all(b"\x1b[?1049h\x1b[H\x1b[2J");
    if let Some(snap) = v["snapshot"]
        .as_str()
        .and_then(crate::engine::grid::base64_decode)
    {
        let _ = out.write_all(&snap);
    }
    let _ = out.flush();

    // Keys → terminal; Ctrl+\ detaches.
    let (quit_tx, quit_rx) = mpsc::channel::<()>();
    {
        let c = c.clone();
        let t = t.clone();
        let quit = quit_tx.clone();
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin();
            let mut buf = [0u8; 4096];
            loop {
                let n = match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let chunk = &buf[..n];
                if let Some(i) = chunk.iter().position(|&b| b == 0x1c) {
                    if i > 0 {
                        c.cast(Op::Input {
                            t: t.clone(),
                            data: proto::b64(&chunk[..i]),
                            from: from.clone(),
                        });
                    }
                    break;
                }
                c.cast(Op::Input {
                    t: t.clone(),
                    data: proto::b64(chunk),
                    from: from.clone(),
                });
            }
            let _ = quit.send(());
        });
    }
    // Follow this terminal's size.
    {
        let c = c.clone();
        let t = t.clone();
        std::thread::spawn(move || {
            let mut last = (cols, rows);
            loop {
                std::thread::sleep(Duration::from_millis(250));
                if let Some(size) = tty_size()
                    && size != last
                {
                    last = size;
                    c.cast(Op::Resize {
                        t: t.clone(),
                        cols: size.0,
                        rows: size.1,
                        cell_w: 0,
                        cell_h: 0,
                    });
                }
            }
        });
    }

    let mut exit_code = None;
    loop {
        if quit_rx.try_recv().is_ok() {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(Some(ev)) => {
                if let Some((id, bytes)) = data_event(&ev)
                    && id == t
                {
                    let _ = out.write_all(&bytes);
                    let _ = out.flush();
                } else if ev["ev"] == "exit" && ev["t"] == t.as_str() {
                    exit_code = ev["code"].as_i64();
                    break;
                }
            }
            Ok(None) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
    }
    let _ = c.call(Op::Detach { t: t.clone() });
    // Undo modes the program may have turned on, then leave the alt screen.
    let _ = out.write_all(
        b"\x1b[0m\x1b[r\x1b[?1l\x1b[?25h\x1b[?2004l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1004l\x1b[<u\x1b[?1049l",
    );
    let _ = out.flush();
    drop(raw);
    match exit_code {
        Some(code) => println!("[ring] {t} exited ({code})"),
        None => println!("[ring] detached from {t}"),
    }
    Ok(0)
}

/// The terminal's size (columns, rows) if stdout is one.
fn tty_size() -> Option<(u16, u16)> {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    // SAFETY: TIOCGWINSZ fills a winsize.
    let ok = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) } == 0;
    (ok && ws.ws_col > 0).then_some((ws.ws_col, ws.ws_row))
}

/// Puts stdin into raw mode until dropped.
struct RawMode(Option<libc::termios>);

impl RawMode {
    fn enter() -> RawMode {
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        // SAFETY: termios calls on our own stdin.
        unsafe {
            if libc::tcgetattr(libc::STDIN_FILENO, &mut t) != 0 {
                return RawMode(None);
            }
            let saved = t;
            libc::cfmakeraw(&mut t);
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &t);
            RawMode(Some(saved))
        }
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        if let Some(t) = &self.0 {
            // SAFETY: restoring what we saved.
            unsafe {
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, t);
            }
        }
    }
}

fn label(i: &Info) -> String {
    match &i.name {
        Some(n) => format!("{} {n}", i.id),
        None => i.id.clone(),
    }
}

fn status_word(i: &Info) -> String {
    if i.state == "finished" {
        return format!("exited {}", i.exit_code.unwrap_or(-1));
    }
    i.status
        .as_ref()
        .map(|s| s.shown().to_string())
        .unwrap_or_else(|| "-".into())
}

fn print_table(list: &[Info]) {
    if list.is_empty() {
        println!("no terminals");
        return;
    }
    println!(
        "{:<5} {:<14} {:<10} {:<28} COMMAND",
        "ID", "NAME", "STATUS", "WHERE"
    );
    for i in list {
        let home = dirs::home_dir().map(|h| h.to_string_lossy().into_owned());
        let mut place = i.where_.clone().unwrap_or_else(|| i.cwd.clone());
        if let Some(h) = &home
            && let Some(rest) = place.strip_prefix(h.as_str())
        {
            place = format!("~{rest}");
        }
        println!(
            "{:<5} {:<14} {:<10} {:<28} {}",
            i.id,
            i.name.as_deref().unwrap_or("-"),
            status_word(i),
            place,
            i.foreground.as_deref().unwrap_or(&i.command)
        );
    }
}

fn print_info(i: &Info) {
    println!("{}  {}", label(i), status_word(i));
    println!("  command  {}", i.command);
    println!("  folder   {}", i.where_.as_deref().unwrap_or(&i.cwd));
    println!("  pid      {}   size {}x{}", i.pid, i.cols, i.rows);
    if let Some(fg) = &i.foreground {
        println!("  running  {fg}");
    }
    if let Some(s) = &i.status {
        let mut line = format!("  status   {}", s.state);
        if !s.app.is_empty() {
            line.push_str(&format!(" ({})", s.app));
        }
        if let Some(p) = s.progress {
            line.push_str(&format!(" {p}%"));
        }
        if !s.msg.is_empty() {
            line.push_str(&format!(": {}", s.msg));
        }
        println!("{line}");
    }
    if let Some(p) = &i.parent {
        println!("  parent   {p}");
    }
    for (k, v) in &i.labels {
        println!("  label    {k}={v}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn run_args_stop_at_the_command() {
        let a = Args::parse(
            &s(&["--bg", "--name", "web", "bun", "dev", "--port", "3"]),
            &["name", "cwd", "timeout"],
        );
        assert!(a.has("bg"));
        assert_eq!(a.get("name"), Some("web"));
        assert_eq!(a.pos, s(&["bun", "dev", "--port", "3"]));
        let a = Args::parse(&s(&["--", "ls", "-la"]), &["name"]);
        assert_eq!(a.pos, s(&["ls", "-la"]));
    }

    #[test]
    fn plain_snapshot_drops_blank_rows_and_modes() {
        let mut t = crate::engine::grid::Term::new(20, 6, 10);
        crate::engine::parser::Parser::new().advance(&mut t, b"hi\r\nthere\r\n\x1b[?2004h");
        let out = String::from_utf8(plain_snapshot(&t.snapshot())).unwrap();
        assert!(out.ends_with("there\x1b[0m\r\n"), "{out:?}");
        assert!(!out.contains("2004"));
        assert!(plain_snapshot(&crate::engine::grid::Term::new(5, 3, 0).snapshot()).is_empty());
    }

    #[test]
    fn other_args_and_flags_mix() {
        let a = Args::parse(&s(&["t3", "--lines", "40"]), &["lines"]);
        assert_eq!(a.target().unwrap(), "t3");
        assert_eq!(a.get("lines"), Some("40"));
        let a = Args::parse(&s(&["review", "hello", "there", "--force"]), &[]);
        assert_eq!(a.pos, s(&["review", "hello", "there"]));
        assert!(a.has("force"));
        // `ring agent start`: flags after the agent's name are its own.
        let a = Args::parse(
            &s(&[
                "start", "codex", "--task", "fix it", "--name", "h1", "--merge",
            ]),
            &["task", "worktree", "name"],
        );
        assert_eq!(a.pos, s(&["start", "codex"]));
        assert_eq!(a.get("task"), Some("fix it"));
        assert_eq!(a.get("name"), Some("h1"));
        assert!(a.has("merge"));
    }
}
