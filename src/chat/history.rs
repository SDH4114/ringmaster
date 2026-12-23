//! Saved sessions of the agents: what `--resume` continues. Claude Code's
//! are files it keeps per folder; Codex and ACP agents are asked.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::claude::Claude;
use super::model::{Chat, EARLIER, Item, Kind, MAX_OUTPUT};
use super::{Out, Start, acp, s};
use crate::profiles::{self, Profile};
use crate::spending::store::Used;

/// Items of a long session that are shown (the last ones).
const MAX_ITEMS: usize = 600;
/// Tool output kept per call when a session is loaded.
const OLD_OUTPUT: usize = MAX_OUTPUT / 4;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Saved {
    /// What continues it: an agent, or a profile of agents.toml.
    pub agent: String,
    pub id: String,
    pub title: String,
    /// Last used, Unix seconds.
    pub at: i64,
    pub cwd: String,
}

/// Where Claude Code keeps the sessions of `of`.
fn claude_dir(of: &Profile) -> Option<PathBuf> {
    const DIR: &str = "CLAUDE_CONFIG_DIR";
    let own = of.env().find(|(k, _)| *k == DIR);
    own.map(|(_, v)| v.into())
        .or_else(|| std::env::var_os(DIR))
        .map(PathBuf::from)
        .or_else(|| Some(dirs::home_dir()?.join(".claude")))
        .map(|d| d.join("projects"))
}

/// Claude Code's folder name for a project.
fn slug(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn claude_file(of: &Profile, cwd: &str, id: &str) -> Option<PathBuf> {
    // The id names a file: nothing that leaves the folder.
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let dir = claude_dir(of)?;
    let name = format!("{id}.jsonl");
    let here = dir.join(slug(cwd)).join(&name);
    if here.is_file() {
        return Some(here);
    }
    // Resumed from another folder.
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|d| d.path().join(&name))
        .find(|p| p.is_file())
}

/// Puts a saved session's messages into the chat, up to the point `until`.
/// Only Claude Code's: the others replay theirs when they load.
pub fn fill(of: &Profile, cwd: &str, id: &str, until: Option<&str>, chat: &mut Chat) {
    if of.agent != "claude" {
        return;
    }
    let Some(file) = claude_file(of, cwd, id).and_then(|p| std::fs::File::open(p).ok()) else {
        return;
    };
    fill_from(BufReader::new(file), cwd, until, chat);
}

/// What Claude Code counts from when it goes on with a session: the totals
/// it left in the file when it ended the last time.
pub fn counted(of: &Profile, cwd: &str, id: &str) -> Option<Vec<Used>> {
    if of.agent != "claude" {
        return None;
    }
    let file = std::fs::File::open(claude_file(of, cwd, id)?).ok()?;
    counted_in(BufReader::new(file))
}

fn counted_in(file: impl BufRead) -> Option<Vec<Used>> {
    const MARK: &[u8] = b"\"cost-state\"";
    let lines = file.split(b'\n').map_while(Result::ok);
    let near = |l: &Vec<u8>| l[..l.len().min(64)].windows(MARK.len()).any(|w| w == MARK);
    let last = lines.filter(near).last()?;
    super::claude::counted(&serde_json::from_slice(&last).ok()?)
}

/// What every line of a session file says about its place in the
/// conversation. Some lines are megabytes long: the rest isn't kept.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Head<'a> {
    #[serde(rename = "type")]
    kind: Option<&'a str>,
    subtype: Option<&'a str>,
    uuid: Option<&'a str>,
    #[serde(rename = "parentUuid")]
    parent: Option<&'a str>,
    #[serde(rename = "isSidechain")]
    aside: Option<bool>,
}

/// The turns of a session file that count: going back to a message in
/// Claude Code's terminal leaves the turns after it in the file.
#[derive(Default)]
struct Turns {
    /// The turn a line belongs to, by the line's uuid.
    of: HashMap<String, usize>,
    /// Those that count, with their first message.
    kept: Vec<(usize, String)>,
    count: usize,
}

impl Turns {
    /// Takes a line in. When the person went back, returns the message from
    /// which on nothing counts any more.
    fn line(&mut self, h: &Head, message: bool) -> Option<String> {
        let uuid = h.uuid?;
        let current = self.kept.last().map_or(0, |t| t.0);
        let from = match h.parent {
            Some(p) => self.of.get(p).copied().unwrap_or(current),
            // Compacting starts the chain of lines anew.
            None if h.subtype == Some("compact_boundary") => current,
            None => 0,
        };
        if !message {
            self.of.insert(uuid.to_string(), from);
            return None;
        }
        let keep = match from {
            0 => Some(0),
            _ => self.kept.iter().position(|t| t.0 == from).map(|i| i + 1),
        };
        let gone = keep.and_then(|n| Some((n, self.kept.get(n)?.1.clone())));
        if let Some((n, _)) = &gone {
            self.kept.truncate(*n);
        }
        self.count += 1;
        self.kept.push((self.count, uuid.to_string()));
        self.of.insert(uuid.to_string(), self.count);
        gone.map(|g| g.1)
    }
}

fn fill_from(lines: impl BufRead, cwd: &str, until: Option<&str>, chat: &mut Chat) {
    let mut reader = Claude::new(Start {
        cwd: cwd.to_string(),
        ..Start::default()
    });
    let mut turns = Turns::default();
    let mut cut = false;
    for line in lines.lines() {
        let Ok(line) = line else { break };
        let Ok(head) = serde_json::from_str::<Head>(&line) else {
            continue;
        };
        if head.aside == Some(true) {
            continue;
        }
        let shown = matches!(
            head.kind,
            Some("user" | "assistant" | "system" | "ai-title" | "custom-title")
        );
        let v = match shown {
            true => serde_json::from_str::<Value>(&line).unwrap_or_default(),
            false => Value::Null,
        };
        if let Some(first) = turns.line(&head, Claude::is_message(&v)) {
            // An older one than those still here: they all come after it.
            let n = chat.items.iter().position(|i| i.id == first).unwrap_or(0);
            chat.items.truncate(n);
            reader.went_back(chat.point(n).unwrap_or_default());
        }
        let at = crate::usage::rfc3339_secs(s(&v, "timestamp")).unwrap_or(0) as u64 * 1000;
        let mut out = Out::default();
        reader.saved(&v, at, &mut out);
        for op in out.ops {
            chat.apply(op);
        }
        if chat.items.len() > 2 * MAX_ITEMS {
            chat.items.drain(..chat.items.len() - MAX_ITEMS);
            cut = true;
        }
        if until.is_some() && head.uuid == until {
            break;
        }
    }
    let mut out = Out::default();
    reader.turn_read(None, &mut out);
    for op in out.ops {
        chat.apply(op);
    }
    if chat.title.is_empty()
        && let Some(said) = chat.items.iter().find_map(|i| match &i.kind {
            Kind::User { text, .. } => Some(super::host::title_of(text)),
            _ => None,
        })
    {
        chat.title = said;
    }
    let extra = chat.items.len().saturating_sub(MAX_ITEMS);
    chat.items.drain(..extra);
    if cut || extra > 0 {
        let text = "Earlier messages are not shown".to_string();
        let kind = Kind::Notice { text, error: false };
        chat.items.insert(0, Item::new(EARLIER, kind));
    }
    for i in &mut chat.items {
        if let Kind::Tool(t) = &mut i.kind {
            if t.output.len() > OLD_OUTPUT {
                let mut cut = OLD_OUTPUT;
                while !t.output.is_char_boundary(cut) {
                    cut -= 1;
                }
                t.output.truncate(cut);
                t.output.push_str("\n…");
            }
            // It isn't running any more.
            if t.status == super::model::Status::Running {
                t.status = super::model::Status::Stopped;
            }
        }
    }
}

/// Sessions of `cwd` for an agent, the newest first.
pub fn list(of: &Profile, cwd: &str) -> Vec<Saved> {
    let mut all = match of.agent.as_str() {
        "claude" => claude_list(of, cwd),
        "codex" => codex_list(of, cwd),
        _ => acp_list(of, cwd),
    };
    for s in &mut all {
        s.agent = of.id.clone();
    }
    all.sort_by_key(|s| std::cmp::Reverse(s.at));
    all
}

fn claude_list(of: &Profile, cwd: &str) -> Vec<Saved> {
    let Some(dir) = claude_dir(of).map(|d| d.join(slug(cwd))) else {
        return Vec::new();
    };
    let Ok(files) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(i64, PathBuf)> = files
        .flatten()
        .filter(|f| f.path().extension().is_some_and(|e| e == "jsonl"))
        .filter_map(|f| {
            let t = f.metadata().ok()?.modified().ok()?;
            let t = t.duration_since(std::time::UNIX_EPOCH).ok()?;
            Some((t.as_secs() as i64, f.path()))
        })
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    found
        .into_iter()
        .take(60)
        .filter_map(|(at, path)| {
            Some(Saved {
                agent: "claude".into(),
                id: path.file_stem()?.to_string_lossy().into_owned(),
                title: claude_title(&path)?,
                at,
                cwd: cwd.to_string(),
            })
        })
        .collect()
}

/// A session's title: the one Claude gave it (written again and again, so
/// the end of the file has it), else its first message. None = nothing
/// was said.
fn claude_title(path: &Path) -> Option<String> {
    const PART: u64 = 256 * 1024;
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut tail = Vec::new();
    f.seek(SeekFrom::Start(len.saturating_sub(PART))).ok()?;
    f.read_to_end(&mut tail).ok()?;
    let tail = String::from_utf8_lossy(&tail);
    let title = tail.lines().rev().find_map(|l| {
        if !l.contains("-title\"") {
            return None;
        }
        let v: Value = serde_json::from_str(l).ok()?;
        let t = v["customTitle"].as_str().or(v["aiTitle"].as_str())?;
        Some(t.to_string())
    });
    if title.is_some() {
        return title;
    }
    f.seek(SeekFrom::Start(0)).ok()?;
    let mut chat = Chat::default();
    fill_from(BufReader::new(f.take(PART)), "", None, &mut chat);
    chat.items.iter().find_map(|i| match &i.kind {
        Kind::User { text, .. } => {
            let line = text.lines().next().unwrap_or("");
            Some(line.chars().take(80).collect())
        }
        _ => None,
    })
}

static SHELL_PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// The PATH agents are found in: a window started from the Dock has a
/// short one of its own.
pub fn use_path(path: &str) {
    let _ = SHELL_PATH.set(path.to_string());
}

/// Runs an agent's server only to ask it something: sends `lines`,
/// returns the answer with the id `want`.
fn ask(of: &Profile, argv: Vec<String>, cwd: &str, lines: &[Value], want: u64) -> Option<Value> {
    let argv = of.argv(argv);
    let mut cmd = Command::new(argv.first()?);
    cmd.envs(of.env());
    if let Some(p) = SHELL_PATH.get() {
        cmd.env("PATH", p);
    }
    let mut child = cmd
        .args(&argv[1..])
        .current_dir(cwd)
        .env("RING_CHAT", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).split(b'\n') {
            let Ok(line) = line else { return };
            if let Ok(v) = serde_json::from_slice::<Value>(&line)
                && v["method"].is_null()
                && tx.send(v).is_err()
            {
                return;
            }
        }
    });
    let mut found = None;
    for l in lines {
        if writeln!(stdin, "{l}").and_then(|()| stdin.flush()).is_err() {
            break;
        }
        // Each question waits for its answer, notifications don't.
        let Some(id) = l["id"].as_u64() else { continue };
        let answer = loop {
            match rx.recv_timeout(Duration::from_secs(15)) {
                Ok(v) if v["id"].as_u64() == Some(id) => break Some(v),
                Ok(_) => {}
                Err(_) => break None,
            }
        };
        if id == want {
            found = answer;
            break;
        }
        if answer.is_none() {
            break;
        }
    }
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    found.map(|v| v["result"].clone())
}

fn codex_list(of: &Profile, cwd: &str) -> Vec<Saved> {
    let info = json!({"name": "ringmaster", "title": "Ringmaster",
        "version": env!("CARGO_PKG_VERSION")});
    let lines = [
        json!({"id": 1, "method": "initialize", "params": {"clientInfo": info}}),
        json!({"method": "initialized"}),
        json!({"id": 2, "method": "thread/list", "params": {"cwd": cwd, "limit": 60}}),
    ];
    let argv = vec!["codex".to_string(), "app-server".to_string()];
    let r = ask(of, argv, cwd, &lines, 2).unwrap_or_default();
    codex_threads(&r)
}

fn codex_threads(r: &Value) -> Vec<Saved> {
    r["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let title = match s(t, "name") {
                "" => s(t, "preview").lines().next().unwrap_or(""),
                n => n,
            };
            (!title.is_empty()).then(|| Saved {
                agent: "codex".into(),
                id: s(t, "id").to_string(),
                title: title.chars().take(80).collect(),
                at: t["updatedAt"].as_i64().unwrap_or(0),
                cwd: s(t, "cwd").to_string(),
            })
        })
        .collect()
}

fn acp_list(of: &Profile, cwd: &str) -> Vec<Saved> {
    let Some(argv) = acp::command(&of.agent) else {
        return Vec::new();
    };
    let lines = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": 1, "clientCapabilities": {}}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "session/list", "params": {"cwd": cwd}}),
    ];
    let r = ask(of, argv, cwd, &lines, 2).unwrap_or_default();
    acp_sessions(&of.agent, cwd, &r)
}

fn acp_sessions(agent: &str, cwd: &str, r: &Value) -> Vec<Saved> {
    r["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|x| s(x, "cwd").is_empty() || s(x, "cwd") == cwd)
        .filter_map(|x| {
            let title = s(x, "title").trim();
            // OpenCode's name for a session nobody named: with the time.
            let title = match title.starts_with("New session - ") {
                true => "New session",
                false => title,
            };
            (!title.is_empty()).then(|| Saved {
                agent: agent.to_string(),
                id: s(x, "sessionId").to_string(),
                title: title.chars().take(80).collect(),
                at: crate::usage::rfc3339_secs(s(x, "updatedAt")).unwrap_or(0),
                cwd: cwd.to_string(),
            })
        })
        .collect()
}

/// `ring chat [agent] --list [--json]`.
pub fn list_command(args: &[String]) -> i32 {
    let agent = args.iter().find(|a| !a.starts_with("--"));
    let cwd = std::env::current_dir()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let ids: Vec<&str> = match agent {
        Some(a) => vec![a],
        None => vec!["claude", "codex"],
    };
    let mut all = Vec::new();
    for id in ids {
        let of = profiles::resolve(id).and_then(|p| match super::supports(&p.agent) {
            true => Ok(p),
            false => Err(format!("{id} has no chat")),
        });
        match of {
            Ok(p) => all.extend(list(&p, &cwd)),
            Err(e) => {
                eprintln!("ring chat: {e}");
                return 2;
            }
        }
    }
    all.sort_by_key(|s| std::cmp::Reverse(s.at));
    if args.iter().any(|a| a == "--json") {
        println!("{}", serde_json::to_string_pretty(&all).unwrap_or_default());
        return 0;
    }
    let now = (super::host::now_ms() / 1000) as i64;
    for x in &all {
        println!(
            "{:<8} {:<10} {}  {}",
            x.agent,
            ago(now - x.at),
            x.id,
            x.title
        );
    }
    if all.is_empty() {
        println!("No saved sessions in {cwd}");
    }
    0
}

/// "5 min ago".
pub fn ago(secs: i64) -> String {
    match secs {
        ..60 => "now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86_400 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::model::Status;

    #[test]
    fn a_saved_claude_session_becomes_a_chat() {
        let lines = [
            r#"{"type":"mode","mode":"x"}"#,
            r#"{"type":"user","uuid":"u1","timestamp":"2026-12-22T20:00:00.000Z","message":{"role":"user","content":"Fix the test"}}"#,
            r#"{"type":"user","uuid":"u2","isMeta":true,"message":{"role":"user","content":"hidden"}}"#,
            r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-22T20:00:01.000Z","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Edit","input":{"file_path":"/w/a.rs","old_string":"x","new_string":"y"}}]}}"#,
            r#"{"type":"user","uuid":"u3","timestamp":"2026-12-22T20:00:03.000Z","toolUseResult":{"structuredPatch":[{"oldStart":4,"oldLines":1,"newStart":4,"newLines":1,"lines":["-x","+y"]}]},"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#,
            r#"{"type":"assistant","uuid":"a2","timestamp":"2026-12-22T20:00:04.000Z","message":{"role":"assistant","content":[{"type":"text","text":"Fixed."}]}}"#,
            r#"{"type":"system","subtype":"turn_duration","durationMs":4000,"timestamp":"2026-12-22T20:00:04.000Z"}"#,
            r#"{"type":"ai-title","aiTitle":"Fix a test"}"#,
        ];
        let mut chat = Chat::default();
        fill_from(lines.join("\n").as_bytes(), "/w", None, &mut chat);
        assert_eq!(chat.title, "Fix a test");
        assert_eq!(chat.items.len(), 4, "{:?}", chat.items);
        let Kind::Tool(t) = &chat.items[1].kind else {
            panic!("{:?}", chat.items[1])
        };
        assert_eq!((t.target.as_str(), t.status), ("a.rs", Status::Done));
        assert_eq!(t.ms, 2000);
        assert_eq!(t.diffs[0].lines[0], "@@ -4,1 +4,1 @@");
        assert_eq!(chat.last_text(), Some("Fixed."));
    }

    #[test]
    fn finds_what_the_agent_counts_from() {
        let state = |out: u64| {
            format!(
                r#"{{"type":"cost-state","sessionId":"s","modelUsage":{{"m":{{"outputTokens":{out},"costUSD":0.5}}}}}}"#
            )
        };
        let said = r#"{"type":"user","uuid":"u1","message":{"role":"user","content":"grep \"cost-state\" in the file"}}"#;
        let text = [state(5).as_str(), said, &state(7), said, "{cut"].join("\n");
        let found = counted_in(text.as_bytes()).unwrap();
        assert_eq!((found[0].output, found[0].cost), (7, Some(0.5)));
        assert_eq!(counted_in(said.as_bytes()), None);
    }

    /// Runs `lines` through a live adapter, as the host does.
    fn live(chat: &mut Chat, agent: &mut dyn crate::chat::Adapter, lines: &[Value]) {
        for l in lines {
            let mut out = Out::default();
            agent.line(l, 9_000, &mut out);
            for op in out.ops {
                chat.apply(op);
            }
        }
    }

    #[test]
    fn a_continued_session_adds_its_turns_at_the_end() {
        let lines = [
            r#"{"type":"user","uuid":"u1","message":{"role":"user","content":"One"}}"#,
            r#"{"type":"assistant","uuid":"a1","message":{"role":"assistant","content":[{"type":"text","text":"First."}]}}"#,
            r#"{"type":"system","subtype":"turn_duration","durationMs":4000}"#,
        ];
        let mut chat = Chat::default();
        fill_from(lines.join("\n").as_bytes(), "/w", None, &mut chat);
        let before = chat.items.clone();
        let mut agent = Claude::new(Start {
            cwd: "/w".into(),
            resume: Some("s".into()),
            run: 1,
            ..Start::default()
        });
        live(
            &mut chat,
            &mut agent,
            &[
                json!({"type": "assistant", "uuid": "a2",
                    "message": {"content": [{"type": "text", "text": "Second."}]}}),
                json!({"type": "result", "result": "Second.", "duration_ms": 7}),
            ],
        );
        assert_eq!(
            chat.items[..before.len()],
            before[..],
            "what was there stays"
        );
        assert!(
            matches!(chat.items.last().unwrap().kind, Kind::End { ms: 7, .. }),
            "{:?}",
            chat.items
        );
    }

    /// A line of a session file: "u2<a1 text" is the person's message u2
    /// after a1, "a…" the agent's words, others are bookkeeping.
    fn line(words: &str, secs: u32) -> String {
        let (id, text) = words.split_once(' ').unwrap_or((words, ""));
        let (id, parent) = id.split_once('<').unwrap_or((id, ""));
        let message = |role: &str| {
            json!({"type": role, "message":
            {"role": role, "content": [{"type": "text", "text": text}]}})
        };
        let mut v = match &id[..1] {
            "u" => message("user"),
            "a" => message("assistant"),
            "c" => json!({"type": "system", "subtype": "compact_boundary"}),
            _ => json!({"type": "attachment", "attachment": {}}),
        };
        v["uuid"] = json!(id);
        v["timestamp"] = json!(format!("2026-12-22T20:00:{secs:02}.000Z"));
        v["parentUuid"] = match parent {
            "" => Value::Null,
            p => json!(p),
        };
        v.to_string()
    }

    fn read(lines: &[&str], until: Option<&str>) -> Vec<String> {
        let all: Vec<String> = (0..).zip(lines).map(|(n, l)| line(l, n)).collect();
        let mut chat = Chat::default();
        fill_from(all.join("\n").as_bytes(), "/w", until, &mut chat);
        let show = chat.items.iter().map(|i| match &i.kind {
            Kind::User { text, .. } => format!("you: {text}"),
            Kind::Text { text, .. } => format!("says: {text}"),
            Kind::End {
                ms, status, point, ..
            } => format!("{status:?} {ms} {point}"),
            k => format!("{k:?}"),
        });
        show.collect()
    }

    #[test]
    fn turns_end_where_the_next_message_begins() {
        let file = [
            "u1 One",
            "a1<u1 First.",
            "a2<a1 Still first.",
            "u2<a2 Two",
            "a3<u2 Second.",
            "u3<a3 [Request interrupted by user]",
        ];
        let all = [
            "you: One",
            "says: First.",
            "says: Still first.",
            "Done 2000 a2",
            "you: Two",
            "says: Second.",
            "Stopped 1000 a3",
        ];
        assert_eq!(read(&file, None), all);
        // A copy up to the end of the first turn.
        assert_eq!(read(&file, Some("a2")), all[..4]);
    }

    #[test]
    fn turns_the_person_went_back_from_are_gone() {
        let file = [
            "x0",
            "u1<x0 One",
            "a1<u1 First.",
            "u2<a1 Two",
            "a2<u2 Second.",
            "u3<a2 Three",
            "a3<u3 Third.",
            // Back to before "Two": something is noted there first.
            "x1<a1",
            "u4<x1 Other two",
            "a4<u4 Other second.",
        ];
        let first = ["you: One", "says: First.", "Done 1000 a1"];
        let other = ["you: Other two", "says: Other second.", "Done 1000 a4"];
        assert_eq!(read(&file, None), [first, other].concat());
        // To before the first message.
        let again = [&file[..], &["u5<x0 Anew", "a5<u5 Hi."]].concat();
        assert_eq!(
            read(&again, None),
            ["you: Anew", "says: Hi.", "Done 1000 a5"]
        );
        // Compacting is no going back, though its line follows nothing.
        let after = ["u1 One", "a1<u1 First.", "c1", "u2<c1 Two", "a2<u2 Second."];
        assert_eq!(read(&after, None).len(), 6, "two whole turns");
    }

    #[test]
    fn a_long_session_says_that_it_begins_earlier() {
        let mut file = vec!["u0 First".to_string()];
        let mut last = "u0".to_string();
        for n in 1..=700 {
            file.push(format!("a{n}<{last} {n}"));
            last = format!("a{n}");
        }
        let lines: Vec<&str> = file.iter().map(String::as_str).collect();
        let shown = read(&lines, None);
        assert_eq!(shown.len(), MAX_ITEMS + 1);
        assert!(shown[0].contains("Earlier messages"), "{}", shown[0]);
    }

    #[test]
    fn ids_stay_in_the_folder() {
        let claude = Profile::plain("claude");
        assert_eq!(claude_file(&claude, "/w", "../../etc/passwd"), None);
        assert_eq!(claude_file(&claude, "/w", ""), None);
        assert_eq!(slug("/Users/a/my.app"), "-Users-a-my-app");
    }

    #[test]
    fn lists_read_what_the_agents_answer() {
        let r = json!({"data": [
            {"id": "a", "name": null, "preview": "Do it\nnow", "updatedAt": 5, "cwd": "/w"},
            {"id": "b", "name": "Named", "preview": "x", "updatedAt": 9, "cwd": "/w"},
            {"id": "c", "name": null, "preview": "", "updatedAt": 9, "cwd": "/w"},
        ]});
        let l = codex_threads(&r);
        assert_eq!(l.len(), 2, "nothing was said in the third");
        assert_eq!(
            (l[0].title.as_str(), l[1].title.as_str()),
            ("Do it", "Named")
        );
        let r = json!({"sessions": [
            {"sessionId": "s", "cwd": "/w", "title": "T", "updatedAt": "1970-01-01T00:01:00Z"},
            {"sessionId": "o", "cwd": "/other", "title": "O"},
        ]});
        let l = acp_sessions("opencode", "/w", &r);
        assert_eq!((l.len(), l[0].at), (1, 60));
    }
}
